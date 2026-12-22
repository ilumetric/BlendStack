//! Files for the Library: recent files from Blender's own `recent-files.txt`
//! lists, recovery files Blender leaves in its temp folder (autosaves and the
//! last session), backups next to recent files (`.blend1`, `.blend2`, …),
//! .blend files in folders the user added, and the thumbnails embedded in .blend files.

use crate::error::{msg, Result};
use base64::Engine;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RecentFile {
    pub path: String,
    /// Display name: the project name, without autosave or backup suffixes.
    pub name: String,
    pub folder: String,
    pub modified: i64,
    pub size: u64,
    /// Blender series that saved the file, e.g. `5.1`.
    pub series: String,
    /// `recent`, `autosave`, `session` (last session), `backup` or `file`
    /// (from a folder the user added).
    pub kind: String,
    /// Backup number for `.blendN` files.
    pub backup: Option<u32>,
}

/// Blender's internal files in its temp folder; never real projects.
const INTERNAL_FILES: &[&str] = &["quit.blend", "copybuffer.blend"];
/// Blender keeps at most 32 save versions.
const MAX_BACKUPS: u32 = 32;

/// Blender's per-user configuration root.
fn config_root() -> Option<PathBuf> {
    let base = dirs::config_dir()?;
    Some(if cfg!(target_os = "windows") {
        base.join("Blender Foundation").join("Blender")
    } else if cfg!(target_os = "macos") {
        base.join("Blender")
    } else {
        base.join("blender")
    })
}

fn normalized(path: &Path) -> String {
    let s = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

/// Files in the system temp folder are Blender's own (autosaves, last
/// session, copy buffer); they belong in Recovery, not in Recent.
fn in_temp_dir(path: &Path) -> bool {
    let temp = normalized(&std::env::temp_dir());
    let parent = path.parent().map(normalized).unwrap_or_default();
    parent.trim_end_matches(['\\', '/']) == temp.trim_end_matches(['\\', '/'])
}

fn entry(
    path: &Path,
    meta: &std::fs::Metadata,
    name: String,
    series: String,
    kind: &str,
) -> RecentFile {
    RecentFile {
        path: path.to_string_lossy().into_owned(),
        name,
        folder: path
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        modified: meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0),
        size: meta.len(),
        series,
        kind: kind.to_string(),
        backup: None,
    }
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Recent files from every Blender version's history, newest first.
pub fn list(limit: usize) -> Vec<RecentFile> {
    let Some(root) = config_root() else {
        return Vec::new();
    };
    let Ok(series_dirs) = std::fs::read_dir(&root) else {
        return Vec::new();
    };

    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for dir in series_dirs.flatten() {
        let series = dir.file_name().to_string_lossy().into_owned();
        let Ok(text) = std::fs::read_to_string(dir.path().join("config").join("recent-files.txt"))
        else {
            continue;
        };
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let path = Path::new(line);
            if is_internal(path) || !seen.insert(normalized(path)) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(path) else {
                continue;
            };
            if meta.is_file() {
                files.push(entry(path, &meta, stem(path), series.clone(), "recent"));
            }
        }
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.modified));
    files.truncate(limit);
    files
}

/// Autosaves (`Name_PID_autosave.blend`, `PID_autosave.blend`) and the last
/// session (`quit.blend`) from the temp folder, newest first.
pub fn recovery(limit: usize) -> Vec<RecentFile> {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for e in entries.flatten() {
        let file_name = e.file_name().to_string_lossy().into_owned();
        let lower = file_name.to_lowercase();
        let kind = if lower == "quit.blend" {
            "session"
        } else if lower.ends_with("_autosave.blend") {
            "autosave"
        } else {
            continue;
        };
        let Ok(meta) = e.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let path = e.path();
        // "Woodshed_27200_autosave.blend" → "Woodshed"; unsaved files have no name.
        let name = if kind == "autosave" {
            let base = &file_name[..file_name.len() - "_autosave.blend".len()];
            match base.rsplit_once('_') {
                Some((project, pid)) if pid.chars().all(|c| c.is_ascii_digit()) => {
                    project.to_string()
                }
                _ => String::new(),
            }
        } else {
            String::new()
        };
        let series = blend_series(&path).unwrap_or_default();
        files.push(entry(&path, &meta, name, series, kind));
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.modified));
    files.truncate(limit);
    files
}

/// Backups Blender keeps next to saved files: `Name.blend1` is the previous
/// save, `Name.blend2` the one before, and so on.
pub fn backups(limit: usize) -> Vec<RecentFile> {
    let mut files = Vec::new();
    for recent in list(60) {
        let path = PathBuf::from(&recent.path);
        for n in 1..=MAX_BACKUPS {
            let mut backup = path.clone().into_os_string();
            backup.push(n.to_string());
            let backup = PathBuf::from(backup);
            let Ok(meta) = std::fs::metadata(&backup) else {
                break;
            };
            // The series of the saved file; reading each backup could pull it from a cloud drive.
            let mut file = entry(
                &backup,
                &meta,
                recent.name.clone(),
                recent.series.clone(),
                "backup",
            );
            file.backup = Some(n);
            files.push(file);
        }
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.modified));
    files.truncate(limit);
    files
}

/// How long a folder is searched; a whole drive or a slow network share
/// shows what was found by then.
const FOLDER_TIME: Duration = Duration::from_secs(8);

/// .blend files in a folder and its subfolders, newest first. `None` when the
/// folder can't be read.
pub fn folder(root: &Path, limit: usize) -> Option<Vec<RecentFile>> {
    let started = Instant::now();
    let mut found = Vec::new();
    std::fs::read_dir(root).ok()?;
    let mut queue = VecDeque::from([root.to_path_buf()]);
    // Level by level, so files near the top are found first.
    'search: while let Some(dir) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            if started.elapsed() > FOLDER_TIME {
                log::warn!("stopped searching {} for files: too large", root.display());
                break 'search;
            }
            // Links are not followed: they may lead back up.
            let Ok(kind) = e.file_type() else { continue };
            let path = e.path();
            if kind.is_dir() {
                if !skipped_dir(&e) {
                    queue.push_back(path);
                }
            } else if path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("blend"))
            {
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                if meta.is_file() {
                    let online = online_only(&meta);
                    let file = entry(&path, &meta, stem(&path), String::new(), "file");
                    found.push((file, online));
                }
            }
        }
    }
    found.sort_by_key(|(f, _)| std::cmp::Reverse(f.modified));
    found.truncate(limit);

    // Headers are read side by side: one at a time is slow on a network share.
    let chunk = found.len().div_ceil(8).max(1);
    std::thread::scope(|s| {
        for part in found.chunks_mut(chunk) {
            s.spawn(move || {
                for (file, online) in part {
                    if !*online {
                        file.series = blend_series(Path::new(&file.path)).unwrap_or_default();
                    }
                }
            });
        }
    });
    Some(found.into_iter().map(|(f, _)| f).collect())
}

/// Hidden and system folders hold no projects (`.git`, `$RECYCLE.BIN`, …).
fn skipped_dir(e: &std::fs::DirEntry) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN: u32 = 0x2;
        if e.metadata()
            .is_ok_and(|m| m.file_attributes() & HIDDEN != 0)
        {
            return true;
        }
    }
    let name = e.file_name();
    let name = name.to_string_lossy();
    name.starts_with(['.', '$'])
}

/// A cloud drive's file that isn't on this computer: reading it downloads it.
fn online_only(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const OFFLINE: u32 = 0x1000;
        const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
        meta.file_attributes() & (OFFLINE | RECALL_ON_DATA_ACCESS) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// Blender series that wrote a .blend file, read from its header.
pub fn blend_series(path: &Path) -> Option<String> {
    let mut head = [0u8; 17];
    open_blend(path).ok()?.read_exact(&mut head).ok()?;
    if &head[..7] != b"BLENDER" {
        return None;
    }
    let digits = match head[7] {
        // Classic header: "BLENDER-v405".
        b'_' | b'-' => &head[9..12],
        // Blender 5 header: "BLENDER17-01v0502".
        b'0'..=b'9' => &head[13..17],
        _ => return None,
    };
    let version: u32 = std::str::from_utf8(digits).ok()?.parse().ok()?;
    Some(format!("{}.{}", version / 100, version % 100))
}

/// Blender's own files (last session, copy buffer, autosaves) — shown in
/// Recovery, never in Recent, even with a custom temp folder.
fn is_internal(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    in_temp_dir(path)
        || INTERNAL_FILES.contains(&name.as_str())
        || name.ends_with("_autosave.blend")
}

/// PNG data URL of the thumbnail embedded in a .blend file, cached on disk.
pub fn thumbnail(path: &Path, cache_dir: &Path) -> Result<Option<String>> {
    let meta = std::fs::metadata(path)?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key =
        hex::encode(&Sha256::digest(format!("{}|{mtime}|{}", path.display(), meta.len()))[..12]);
    let thumbs = cache_dir.join("thumbs");
    let cached = thumbs.join(format!("{key}.png"));
    let empty_marker = thumbs.join(format!("{key}.none"));

    let png = if let Ok(bytes) = std::fs::read(&cached) {
        bytes
    } else if empty_marker.exists() || online_only(&meta) {
        return Ok(None);
    } else {
        std::fs::create_dir_all(&thumbs)?;
        match read_blend_thumbnail(path)? {
            Some((w, h, rgba)) => {
                let png = encode_png(w, h, &rgba)?;
                let _ = std::fs::write(&cached, &png);
                png
            }
            None => {
                let _ = std::fs::write(&empty_marker, b"");
                return Ok(None);
            }
        }
    };
    Ok(Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png)
    )))
}

/// Every save of a .blend file gets a new cache entry; the oldest ones go.
pub fn prune_thumbnails(cache_dir: &Path) {
    const KEEP: usize = 500;
    let Ok(entries) = std::fs::read_dir(cache_dir.join("thumbs")) else {
        return;
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_unstable_by_key(|f| std::cmp::Reverse(f.0));
    for (_, path) in files.iter().skip(KEEP) {
        let _ = std::fs::remove_file(path);
    }
}

fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().map_err(|e| msg(e.to_string()))?;
        // Blender stores rows bottom-up.
        let row = (w * 4) as usize;
        let flipped: Vec<u8> = rgba.chunks_exact(row).rev().flatten().copied().collect();
        writer
            .write_image_data(&flipped)
            .map_err(|e| msg(e.to_string()))?;
    }
    Ok(out)
}

fn open_blend(path: &Path) -> Result<Box<dyn Read>> {
    let mut file = File::open(path)?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)?;
    file.rewind()?;
    Ok(match magic {
        [0x28, 0xB5, 0x2F, 0xFD] => Box::new(zstd::stream::read::Decoder::new(file)?),
        [0x1F, 0x8B, ..] => Box::new(flate2::read::GzDecoder::new(BufReader::new(file))),
        _ => Box::new(BufReader::new(file)),
    })
}

/// Walks the first blocks of a .blend file looking for the `TEST` (thumbnail) block.
/// Supports the classic 12-byte header and the 17-byte header introduced in Blender 5.0.
fn read_blend_thumbnail(path: &Path) -> Result<Option<(u32, u32, Vec<u8>)>> {
    let mut r = open_blend(path)?;
    let mut head = [0u8; 12];
    r.read_exact(&mut head)?;
    if &head[..7] != b"BLENDER" {
        return Ok(None);
    }

    enum Layout {
        Legacy { ptr: usize, little: bool },
        Large,
    }
    let layout = match head[7] {
        b'_' => Layout::Legacy {
            ptr: 4,
            little: head[8] == b'v',
        },
        b'-' => Layout::Legacy {
            ptr: 8,
            little: head[8] == b'v',
        },
        b'0'..=b'9' => {
            // "BLENDER17-01v0502": header size digits, '-', format version, endianness, version.
            let size: usize = std::str::from_utf8(&head[7..9])
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            if size < 12 || head[9] != b'-' {
                return Ok(None);
            }
            let mut rest = vec![0u8; size - 12];
            r.read_exact(&mut rest)?;
            if rest.first() != Some(&b'v') {
                return Ok(None);
            }
            Layout::Large
        }
        _ => return Ok(None),
    };

    let read_i32 = |b: &[u8], little: bool| {
        let a = [b[0], b[1], b[2], b[3]];
        if little {
            i32::from_le_bytes(a)
        } else {
            i32::from_be_bytes(a)
        }
    };

    for _ in 0..64 {
        let (code, len, little) = match layout {
            Layout::Legacy { ptr, little } => {
                let mut bh = vec![0u8; 16 + ptr];
                if r.read_exact(&mut bh).is_err() {
                    return Ok(None);
                }
                (
                    [bh[0], bh[1], bh[2], bh[3]],
                    read_i32(&bh[4..8], little) as i64,
                    little,
                )
            }
            Layout::Large => {
                let mut bh = [0u8; 32];
                if r.read_exact(&mut bh).is_err() {
                    return Ok(None);
                }
                let len = i64::from_le_bytes(bh[16..24].try_into().unwrap());
                ([bh[0], bh[1], bh[2], bh[3]], len, true)
            }
        };
        if len < 0 {
            return Ok(None);
        }
        match &code {
            b"TEST" => {
                let mut dims = [0u8; 8];
                r.read_exact(&mut dims)?;
                let w = read_i32(&dims[..4], little);
                let h = read_i32(&dims[4..], little);
                if !(1..=2048).contains(&w) || !(1..=2048).contains(&h) {
                    return Ok(None);
                }
                let mut rgba = vec![0u8; (w * h * 4) as usize];
                r.read_exact(&mut rgba)?;
                return Ok(Some((w as u32, h as u32, rgba)));
            }
            b"GLOB" | b"DNA1" | b"ENDB" => return Ok(None),
            _ => {
                std::io::copy(&mut (&mut r).take(len as u64), &mut std::io::sink())?;
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    /// Run with `BLEND_FILE=<path> cargo test -- --ignored` against a real file.
    #[test]
    #[ignore]
    fn reads_real_thumbnail() {
        let path = std::env::var("BLEND_FILE").expect("set BLEND_FILE");
        let thumb = super::read_blend_thumbnail(std::path::Path::new(&path)).unwrap();
        let (w, h, rgba) = thumb.expect("file has no thumbnail");
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        println!("thumbnail {w}x{h}");
    }
}

#[cfg(test)]
mod list_tests {
    #[test]
    fn finds_blend_files_in_a_folder() {
        let root = std::env::temp_dir().join(format!("bs-folder-{}", std::process::id()));
        let sub = root.join("Props").join("Chair");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join("Scene.blend"), b"BLENDER-v405rest of it").unwrap();
        std::fs::write(sub.join("Chair.BLEND"), b"BLENDER17-01v0502").unwrap();
        std::fs::write(root.join("Scene.blend1"), b"BLENDER-v405").unwrap();
        std::fs::write(root.join("notes.txt"), b"").unwrap();
        std::fs::write(root.join(".git").join("x.blend"), b"").unwrap();
        let files = super::folder(&root, 10);
        let limited = super::folder(&root, 1);
        std::fs::remove_dir_all(&root).unwrap();

        let mut found: Vec<_> = files
            .unwrap()
            .into_iter()
            .map(|f| (f.name, f.folder, f.series))
            .collect();
        found.sort();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], ("Chair".into(), "Chair".into(), "5.2".into()));
        assert_eq!((found[1].0.as_str(), found[1].2.as_str()), ("Scene", "4.5"));
        assert_eq!(limited.unwrap().len(), 1);
        assert!(super::folder(&root, 10).is_none());
    }

    /// `cargo test lists_real_files -- --ignored --nocapture` prints the
    /// three Library lists for the current user.
    #[test]
    #[ignore]
    fn lists_real_files() {
        for (name, files) in [
            ("recent", super::list(40)),
            ("recovery", super::recovery(60)),
            ("backups", super::backups(60)),
        ] {
            println!("== {name}: {}", files.len());
            for f in files.iter().take(6) {
                println!(
                    "  {:<22} {:<9} {:?} {:<4} {}",
                    f.name, f.kind, f.backup, f.series, f.path
                );
            }
        }
    }
}
