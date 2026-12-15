//! Background check for new builds and the notifications it produces.

use crate::model::{series, Channel, InstalledBuild, RemoteBuild};
use crate::notifications::AppNotification;
use crate::settings::{read_json, write_json};
use crate::sources::JUST_FETCHED_SECS;
use crate::state::AppState;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

/// Let the UI settle before the first network round-trip.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(6);

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Seen {
    channels: HashMap<String, Vec<String>>,
    last_check: i64,
    /// Last time GitHub was asked for a newer Blend Stack.
    app_checked: i64,
    /// Blend Stack version the user was already told about.
    app_notified: String,
}

const APP_CHECK_EVERY: i64 = 12 * 3600;
/// Older releases that turn up in the list (Settings → show old versions,
/// a folder that failed to load before) are not news.
const RELEASE_NEWS_AGE: i64 = 30 * 86_400;

pub fn spawn(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK_DELAY).await;
        loop {
            let state = app.state::<AppState>();
            let interval = state.settings().check_interval_minutes;
            if interval == 0 {
                state.watcher_wake.notified().await;
                continue;
            }
            check(&app).await;
            let wait = Duration::from_secs(u64::from(interval.max(5)) * 60);
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = state.watcher_wake.notified() => {}
            }
        }
    });
}

/// One check at a time: two would both read the same `seen.json` and
/// announce everything new twice.
static CHECKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Refreshes every list and notifies about what is new. Returns the new notifications.
pub async fn check(app: &AppHandle) -> Vec<AppNotification> {
    let _checking = CHECKING.lock().await;
    let state = app.state::<AppState>();
    let settings = state.settings();
    let installed = state.installed();
    let seen_file = state.paths.data_dir.join("seen.json");
    let mut seen: Seen = read_json(&seen_file);
    let mut fresh = Vec::new();

    let state = &*state;
    let legacy = settings.show_legacy_stable;
    let wants_experimental = settings.notify_experimental
        || installed.iter().any(|b| b.channel == Channel::Experimental);

    let channels = Channel::REMOTE
        .into_iter()
        .filter(|&c| c != Channel::Experimental || wants_experimental);
    let lists = futures_util::future::join_all(channels.map(|channel| async move {
        let list = state
            .cache
            .builds(&state.http, channel, JUST_FETCHED_SECS, legacy)
            .await;
        (channel, list)
    }))
    .await;
    for (channel, list) in lists {
        if list.error.is_some() || list.builds.is_empty() {
            continue;
        }
        let _ = app.emit("builds:updated", channel);

        let keys = keys_for(channel, &list.builds);
        let name = channel.dir_name().to_string();
        let Some(previous) = seen.channels.get(&name) else {
            // First run for this channel: remember everything silently.
            seen.channels.insert(name, keys.into_iter().collect());
            continue;
        };
        let previous: HashSet<&String> = previous.iter().collect();
        let new_keys: HashSet<&String> = keys.iter().filter(|k| !previous.contains(k)).collect();
        if !new_keys.is_empty() {
            fresh.extend(describe(
                channel,
                &list.builds,
                &new_keys,
                &installed,
                &settings,
            ));
        }
        let mut merged: Vec<String> = keys.iter().cloned().collect();
        if channel == Channel::Stable {
            // Stable keys never repeat; keep history so a re-listed version is not "new".
            merged.extend(previous.into_iter().cloned());
            merged.sort();
            merged.dedup();
        }
        seen.channels.insert(name, merged);
    }

    let now = crate::model::now();
    if now - seen.app_checked > APP_CHECK_EVERY {
        seen.app_checked = now;
        if let Ok(Some(update)) = crate::updater::available(state).await {
            let _ = app.emit("app-update:available", &update);
            if seen.app_notified != update.version {
                seen.app_notified = update.version.clone();
                fresh.push(AppNotification::new(
                    "app",
                    format!("Blend Stack {} is available", update.version),
                    "Open Settings to install it".into(),
                ));
            }
        }
    }

    seen.last_check = now;
    let _ = write_json(&seen_file, &seen);
    state.notifications.push(app, fresh.clone(), true);
    fresh
}

/// Keys that identify "something new" in a channel.
fn keys_for(channel: Channel, builds: &[RemoteBuild]) -> HashSet<String> {
    let mut keys = HashSet::new();
    for b in builds {
        match channel {
            Channel::Stable => {
                keys.insert(format!("v:{}", b.version));
            }
            Channel::Daily => {
                keys.insert(format!("m:{}-{}", series(&b.version), b.release_cycle));
                keys.insert(format!("b:{}", b.id));
            }
            _ => {
                keys.insert(format!("p:{}", b.patch.clone().unwrap_or_default()));
                keys.insert(format!("b:{}", b.id));
            }
        }
    }
    keys
}

pub fn cycle_label(cycle: &str) -> &'static str {
    match cycle {
        "alpha" => "Alpha",
        "beta" => "Beta",
        "candidate" | "rc" => "Release Candidate",
        _ => "",
    }
}

fn title_for(b: &RemoteBuild) -> String {
    let label = cycle_label(&b.release_cycle);
    if label.is_empty() {
        format!("Blender {}", b.version)
    } else {
        format!("Blender {} {label}", series(&b.version))
    }
}

fn describe(
    channel: Channel,
    builds: &[RemoteBuild],
    new_keys: &HashSet<&String>,
    installed: &[InstalledBuild],
    settings: &crate::settings::Settings,
) -> Vec<AppNotification> {
    let mut out = Vec::new();
    let mut make = |kind: &str, title: String, body: String, b: &RemoteBuild| {
        let mut n = AppNotification::new(kind, title, body);
        n.channel = Some(channel);
        n.build_id = Some(b.id.clone());
        out.push(n);
    };
    let installed_update = |b: &RemoteBuild| {
        installed.iter().any(|i| {
            i.channel == channel
                && match channel {
                    Channel::Experimental => i.patch.is_some() && i.patch == b.patch,
                    _ => series(&i.version) == series(&b.version),
                }
                && i.date.is_some_and(|d| d < b.date)
        })
    };

    for b in builds {
        match channel {
            Channel::Stable => {
                let recent = crate::model::now() - b.date < RELEASE_NEWS_AGE;
                if settings.notify_stable
                    && recent
                    && new_keys.contains(&format!("v:{}", b.version))
                {
                    let body = if b.lts {
                        "New LTS release is available".into()
                    } else {
                        "New stable release is available".into()
                    };
                    make("release", format!("Blender {}", b.version), body, b);
                }
            }
            Channel::Daily => {
                if !settings.notify_daily {
                    continue;
                }
                let milestone =
                    new_keys.contains(&format!("m:{}-{}", series(&b.version), b.release_cycle));
                let new_build = new_keys.contains(&format!("b:{}", b.id));
                if milestone {
                    make(
                        "build",
                        format!("{} is available", title_for(b)),
                        format!("New daily build from {}", b.branch),
                        b,
                    );
                } else if new_build && installed_update(b) {
                    make(
                        "update",
                        format!("Update for {}", title_for(b)),
                        "A newer daily build is ready to install".into(),
                        b,
                    );
                } else if new_build && settings.notify_daily_all {
                    make(
                        "build",
                        format!("New {} build", title_for(b)),
                        format!("{} · {}", b.branch, b.hash.clone().unwrap_or_default()),
                        b,
                    );
                }
            }
            _ => {
                let patch = b.patch.clone().unwrap_or_default();
                let new_build = new_keys.contains(&format!("b:{}", b.id));
                if new_build && installed_update(b) {
                    make(
                        "update",
                        format!("Update for experimental {patch}"),
                        title_for(b),
                        b,
                    );
                } else if settings.notify_experimental && new_keys.contains(&format!("p:{patch}")) {
                    make(
                        "build",
                        format!("New experimental build {patch}"),
                        title_for(b),
                        b,
                    );
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(version: &str, date: i64) -> RemoteBuild {
        serde_json::from_value(serde_json::json!({
            "id": format!("stable:{version}"), "channel": "stable", "version": version,
            "releaseCycle": "stable", "branch": "", "url": "", "fileName": "",
            "fileSize": 0, "date": date, "lts": false,
        }))
        .unwrap()
    }

    #[test]
    fn announces_only_recent_releases() {
        let now = crate::model::now();
        let builds = [release("5.2.1", now - 3600), release("2.79", 1_500_000_000)];
        let keys = keys_for(Channel::Stable, &builds);
        let news = describe(
            Channel::Stable,
            &builds,
            &keys.iter().collect(),
            &[],
            &crate::settings::Settings::default(),
        );
        let titles: Vec<_> = news.iter().map(|n| n.title.as_str()).collect();
        assert_eq!(titles, ["Blender 5.2.1"]);
    }
}
