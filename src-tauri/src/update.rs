//! "Check for updates": compares this build's version with the latest GitHub release.

use serde::{Deserialize, Serialize};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

use crate::AppState;

const LATEST_API: &str = "https://api.github.com/repos/abyssalsoldier/lensofbabel/releases/latest";
pub const RELEASES_PAGE: &str = "https://github.com/abyssalsoldier/lensofbabel/releases/latest";

const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// This build's version. Debug builds can pretend to be another version with
/// LOB_PRETEND_VERSION (for example 0.1.0), to try the update window.
pub fn current() -> &'static str {
    #[cfg(debug_assertions)]
    {
        static PRETEND: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        if let Some(v) = PRETEND.get_or_init(|| std::env::var("LOB_PRETEND_VERSION").ok()) {
            return v.as_str();
        }
    }
    CURRENT
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub available: bool,
    /// Direct link to the new setup.exe, if the release has one.
    pub download_url: Option<String>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// Only links into this project's own releases are ever opened.
const DOWNLOAD_PREFIX: &str = "https://github.com/abyssalsoldier/lensofbabel/releases/download/";

/// How often the background check runs after the one at startup.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

pub async fn check() -> Result<UpdateInfo, String> {
    let http = reqwest::Client::builder()
        .user_agent(concat!("LensOfBabel/", env!("CARGO_PKG_VERSION"), " (Windows desktop app)"))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = http
        .get(LATEST_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Couldn't reach GitHub: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub answered {}", resp.status()));
    }
    let release: Release = resp.json().await.map_err(|e| format!("Unexpected answer from GitHub: {e}"))?;
    let latest = release.tag_name.trim_start_matches('v').to_string();
    let download_url = release
        .assets
        .into_iter()
        .find(|a| a.name.ends_with("-setup.exe") && a.browser_download_url.starts_with(DOWNLOAD_PREFIX))
        .map(|a| a.browser_download_url);
    Ok(UpdateInfo { available: is_newer(&latest, current()), current: current().to_string(), latest, download_url })
}

/// True when `latest` is a higher `x.y.z` version than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    fn parts(v: &str) -> Vec<u64> {
        v.split(['-', '+']).next().unwrap_or("").split('.').map(|p| p.parse().unwrap_or(0)).collect()
    }
    let (a, b) = (parts(latest), parts(current));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// Checks shortly after startup and then every few hours, while "check automatically" is on.
pub fn start_background(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Let startup finish (and the network come up after login) first.
        tokio_sleep(Duration::from_secs(20)).await;
        loop {
            let enabled = app.state::<AppState>().settings.lock().unwrap().auto_update_check;
            if enabled {
                if let Ok(info) = check().await {
                    if info.available {
                        found(&app, &info, true);
                    }
                }
            }
            tokio_sleep(CHECK_EVERY).await;
        }
    });
}

async fn tokio_sleep(d: Duration) {
    tokio::time::sleep(d).await;
}

/// Records a newer version: adds a download item to the tray menu and, with
/// `prompt`, opens the update window offering the download. The window opens once
/// per version per run ("Later" asks again next launch), and never for a version
/// the user chose to skip.
pub fn found(app: &AppHandle, info: &UpdateInfo, prompt: bool) {
    let state = app.state::<AppState>();
    *state.update_available.lock().unwrap() = Some(info.latest.clone());
    *state.update_url.lock().unwrap() = info.download_url.clone();
    crate::tray::refresh(app);
    if !prompt || state.settings.lock().unwrap().update_skipped == info.latest {
        return;
    }
    {
        let mut prompted = state.update_prompted.lock().unwrap();
        if prompted.as_deref() == Some(info.latest.as_str()) {
            return;
        }
        *prompted = Some(info.latest.clone());
    }
    let _ = app.emit_to("update", "update:found", info);
    crate::show_window(app, "update");
}

/// Downloads the new setup.exe in the default browser (or opens the release page
/// if there is no direct link). The app never downloads or runs installers itself.
pub fn download(app: &AppHandle) -> Result<(), String> {
    let url = app.state::<AppState>().update_url.lock().unwrap().clone();
    let url = url.filter(|u| u.starts_with(DOWNLOAD_PREFIX)).unwrap_or_else(|| RELEASES_PAGE.to_string());
    std::process::Command::new("explorer.exe").arg(url).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Opens the latest release page in the default browser.
pub fn open_releases_page() -> Result<(), String> {
    std::process::Command::new("explorer.exe")
        .arg(RELEASES_PAGE)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::{check, is_newer};

    #[test]
    #[ignore = "needs the network"]
    fn finds_latest_release() {
        let info = tauri::async_runtime::block_on(check()).unwrap();
        println!("{info:?}");
        assert!(info.download_url.unwrap().ends_with("-setup.exe"));
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.1.3", "0.1.2"));
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("1.0.0", "0.10.0"));
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(!is_newer("0.1.2", "0.1.2"));
        assert!(!is_newer("0.1.1", "0.1.2"));
        assert!(!is_newer("0.1", "0.1.0"));
    }
}
