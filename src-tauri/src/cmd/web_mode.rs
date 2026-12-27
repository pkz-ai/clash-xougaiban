use super::{CmdResult, StringifyErr as _, WithErrorCode as _};
use crate::{core::{cloudflared, updater::DownloadEvent}, feat};
use tauri::ipc::Channel;

#[tauri::command]
#[specta::specta]
pub async fn get_web_mode_status() -> CmdResult<feat::WebModeStatus> {
    Ok(feat::web_mode_status().await)
}

/// Applies enabled/port/remote/domain together so the core restarts once and the tunnel follows.
#[tauri::command]
#[specta::specta]
pub async fn save_web_mode(
    enabled: bool,
    port: u16,
    remote_enabled: bool,
    domain: Option<String>,
) -> CmdResult {
    feat::save_web_mode(enabled, port, remote_enabled, domain)
        .await
        .stringify_err()
}

/// Uses the system cloudflared when present; otherwise downloads it once into the app directory.
#[tauri::command]
#[specta::specta]
pub async fn ensure_cloudflared(on_event: Channel<DownloadEvent>) -> CmdResult<String> {
    cloudflared::ensure_binary(&|event| {
        let _ = on_event.send(event);
    })
    .await
    .map(|path| path.to_string_lossy().into_owned())
    .with_error_code("CLOUDFLARED_DOWNLOAD_FAILED")
}

/// Returns the browser URL for `cloudflared tunnel login`; poll `get_web_mode_status` for `cert_ready`.
#[tauri::command]
#[specta::specta]
pub async fn cloudflared_login() -> CmdResult<String> {
    cloudflared::login().await.stringify_err()
}

#[tauri::command]
#[specta::specta]
pub async fn cloudflared_setup_tunnel(domain: String) -> CmdResult<String> {
    cloudflared::setup_tunnel(&domain).await.stringify_err()
}

#[tauri::command]
#[specta::specta]
pub async fn reset_cloudflared_tunnel() -> CmdResult {
    cloudflared::reset_tunnel().await.stringify_err()
}

/// Fetches the dashboard for cores that cannot reach GitHub; returns false when cancelled.
#[tauri::command]
#[specta::specta]
pub async fn install_web_dashboard(on_event: Channel<DownloadEvent>) -> CmdResult<bool> {
    feat::install_dashboard(|event| {
        let _ = on_event.send(event);
    })
    .await
    .map(|()| true)
    .stringify_err()
}
