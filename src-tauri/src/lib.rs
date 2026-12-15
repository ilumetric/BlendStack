mod assoc;
mod chat;
mod commands;
mod download;
mod error;
mod extract;
mod launch;
mod library;
mod model;
mod notifications;
mod recent;
mod settings;
mod sources;
mod state;
#[cfg(windows)]
mod toast;
mod tray;
mod updater;
mod watcher;
mod window;

use settings::{write_json, AppPaths, Settings};
use state::AppState;
use tauri::{Emitter, Manager, RunEvent, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_autostart::MacosLauncher;
use tauri_plugin_log::{Target, TargetKind};

const HIDDEN_FLAG: &str = "--minimized";
/// Must match `identifier` in tauri.conf.json.
const IDENTIFIER: &str = "io.github.ilumetric.blendstack";

/// `.blend` files among command-line arguments (file association / "Open with").
fn blend_files<I: IntoIterator<Item = String>>(args: I) -> Vec<String> {
    args.into_iter()
        .skip(1)
        .filter(|a| a.to_ascii_lowercase().ends_with(".blend") && std::path::Path::new(a).is_file())
        .collect()
}

/// Whether Blend Stack already runs; arguments then go to it through the
/// single-instance plugin, which holds this mutex while an instance runs.
fn already_running() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::OpenMutexW;
        const SYNCHRONIZE: u32 = 0x0010_0000;
        let name: Vec<u16> = format!("{IDENTIFIER}-sim")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { OpenMutexW(SYNCHRONIZE, 0, name.as_ptr()) };
        if handle.is_null() {
            return false;
        }
        unsafe { CloseHandle(handle) };
        true
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Opens .blend files in the build of the Blender version that saved them
/// before any window exists, so a double-clicked file starts Blender right
/// away. Returns the files the user has to pick a build for.
fn open_without_ui(paths: &AppPaths, files: Vec<String>) -> Vec<String> {
    let mut settings = Settings::load(&paths.settings_file());
    let installed = library::scan(&paths.library(&settings), &settings.external_builds);
    let mut rest = Vec::new();
    let mut launched = Vec::new();
    for file in files {
        let Some(build) =
            launch::build_for_file(std::path::Path::new(&file), &installed, &settings)
        else {
            rest.push(file);
            continue;
        };
        assoc::on_launch(build);
        match launch::launch(build, &settings, Some(&file)) {
            Ok(()) => launched.push(build.id.clone()),
            Err(_) => rest.push(file),
        }
    }
    if !launched.is_empty() {
        for id in launched {
            settings.last_launched.insert(id, model::now());
        }
        let _ = write_json(&paths.settings_file(), &settings);
    }
    rest
}

/// Process start, for startup timing in the log.
pub static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

pub fn since_start() -> u128 {
    STARTED.get().map(|t| t.elapsed().as_millis()).unwrap_or(0)
}

pub fn run() {
    STARTED.get_or_init(std::time::Instant::now);
    let launched_hidden = std::env::args().any(|a| a == HIDDEN_FLAG);
    // Resolved before anything starts so logs and the WebView profile land
    // in the app's own folder too.
    let paths = AppPaths::resolve(IDENTIFIER);
    if let Err(e) = paths.create_dirs() {
        eprintln!("cannot create data folders: {e}");
    }
    updater::cleanup_previous();

    let mut files = blend_files(std::env::args());
    if !files.is_empty() {
        // A file from Explorer may be the first one after "Open with → Always".
        assoc::adopt_file_type();
    }
    if !files.is_empty() && !already_running() {
        files = open_without_ui(&paths, files);
        if files.is_empty() {
            return;
        }
    }

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            let files = blend_files(argv);
            let given = !files.is_empty();
            let rest = commands::open_files(app, files);
            // A file that opened in Blender right away needs no window.
            if given && rest.is_empty() {
                return;
            }
            if !rest.is_empty() {
                let state = app.state::<AppState>();
                state.pending_files.lock().unwrap().extend(rest);
                let _ = app.emit("files:opened", ());
            }
            tray::show_main(app);
        }))
        .plugin(
            tauri_plugin_log::Builder::new()
                .clear_targets()
                .target(Target::new(TargetKind::Folder {
                    path: paths.log_dir(),
                    file_name: Some("blendstack".into()),
                }))
                .target(Target::new(TargetKind::Stdout))
                .level(log::LevelFilter::Info)
                .max_file_size(2_000_000)
                .build(),
        )
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![HIDDEN_FLAG]),
        ))
        .setup(move |app| {
            let settings = Settings::load(&paths.settings_file());
            let library_dir = paths.library(&settings);

            let hidden = launched_hidden && settings.start_minimized;
            let state = AppState::new(paths.clone(), settings.clone(), hidden)?;
            state.pending_files.lock().unwrap().extend(files);
            app.manage(state);

            // The window is created here rather than from the config so its
            // WebView profile can live next to the app data, and so it opens
            // with its final size, theme and material right away.
            let config = app
                .config()
                .app
                .windows
                .iter()
                .find(|w| w.label == "main")
                .cloned()
                .ok_or_else(|| error::msg("main window missing from tauri.conf.json"))?;
            let config = window::prepare(app.handle(), config, &settings, hidden);
            // Look hints for public/boot.js, so the first frame is already right.
            let hints = serde_json::json!({
                "os": std::env::consts::OS,
                "translucent": window::translucent(&settings),
                "theme": settings.theme,
            });
            let mut builder = WebviewWindowBuilder::from_config(app.handle(), &config)?
                .initialization_script(format!("window.__BLENDSTACK__ = {hints};"));
            if paths.root.is_some() {
                builder = builder.data_directory(paths.webview_dir());
            }
            builder.build()?;

            let cache_dir = paths.cache_dir.clone();
            std::thread::spawn(move || {
                library::sweep(&library_dir);
                recent::prune_thumbnails(&cache_dir);
            });
            assoc::repair_in_background(app.handle());
            tray::create(app.handle())?;
            #[cfg(windows)]
            {
                let handle = app.handle().clone();
                toast::init(move || notifications::clicked(&handle));
            }
            watcher::spawn(app.handle().clone());
            chat::spawn_background(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                window::save_geometry(window.app_handle());
                let state = window.state::<AppState>();
                if state.settings().close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
            WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
                window::remember_geometry(window.app_handle());
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_bootstrap,
            commands::app_ready,
            commands::get_system_info,
            commands::update_settings,
            commands::list_installed,
            commands::get_cached_builds,
            commands::get_builds,
            commands::get_cached_news,
            commands::get_news,
            commands::start_download,
            commands::cancel_download,
            commands::clear_downloads,
            commands::list_downloads,
            commands::launch_build,
            commands::delete_build,
            commands::import_build,
            commands::move_library,
            commands::reveal_path,
            commands::open_url,
            commands::get_recent_files,
            commands::get_thumbnail,
            commands::get_notifications,
            commands::mark_notifications_read,
            commands::clear_notifications,
            commands::check_now,
            commands::take_pending_files,
            assoc::register_blend_files,
            assoc::blend_handler,
            assoc::set_blend_handler,
            assoc::file_series,
            assoc::open_default_apps,
            chat::chat_show,
            chat::chat_hide,
            updater::check_app_update,
            updater::install_app_update,
        ])
        .build(tauri::generate_context!())
        .expect("error while starting Blend Stack");

    app.run(|handle, event| {
        if let RunEvent::ExitRequested { .. } = event {
            window::save_geometry(handle);
            #[cfg(windows)]
            toast::clear();
        }
    });
}
