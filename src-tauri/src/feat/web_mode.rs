//! Web mode: LAN-facing control port with a bundled dashboard, optional cloudflared exposure.
//!
//! The dashboard is served by Mihomo itself (`external-ui`). This module keeps the control
//! plane safe for LAN exposure (a strong `secret` instead of the shipped placeholder), fetches
//! the dashboard when the core could not, and assembles the status the settings UI shows.

use crate::{
    cmd::CommandFailure,
    config::{Config, IVerge},
    constants::network,
    core::{cloudflared::{self, CloudflaredStatus}, updater::DownloadEvent},
    utils::{dirs, network::{NetworkManager, ProxyType}},
};
use anyhow::{Context as _, Result, anyhow, bail};
use clash_verge_logging::{Type, logging};
use serde::Serialize;
use serde_yaml_ng::{Mapping, Value};
use std::{io::Cursor, path::{Path, PathBuf}};

const PLACEHOLDER_SECRET: &str = "set-your-secret";
const MAX_DASHBOARD_BYTES: usize = 64 * 1024 * 1024;
const DOWNLOAD_STALL_SECS: u64 = 30;

#[derive(Clone, Debug, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct WebModeStatus {
    pub enabled: bool,
    pub port: u16,
    pub remote_enabled: bool,
    pub domain: String,
    /// Dashboard access token; shown once in the settings dialog so the user can copy it.
    pub secret: String,
    pub dashboard_installed: bool,
    pub lan_addresses: Vec<String>,
    pub cloudflared: CloudflaredStatus,
}

pub fn dashboard_dir() -> Result<PathBuf> {
    Ok(dirs::app_home_dir()?.join(network::WEB_UI_DIR))
}

pub fn dashboard_installed() -> bool {
    dashboard_dir().is_ok_and(|dir| dir.join("index.html").is_file())
}

fn is_weak_secret(secret: Option<&str>) -> bool {
    match secret {
        None => true,
        Some(secret) => {
            let trimmed = secret.trim();
            trimmed.is_empty() || trimmed == PLACEHOLDER_SECRET
        }
    }
}

/// Generates a token that is safe to expose on a LAN; the shipped placeholder is public knowledge.
fn generate_secret() -> Result<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).context("failed to generate a web mode secret")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Applies the control-plane keys web mode depends on: a strong secret and a loopback
/// `external-controller` on the web mode port, so the desktop's own client info stays truthful.
/// Returns whether anything changed (the caller restarts the core once either way).
pub async fn prepare_control_plane(port: u16) -> Result<bool> {
    let clash = Config::clash().await;
    let latest = clash.latest_arc();
    let secret = latest.0.get("secret").and_then(Value::as_str).map(str::to_owned);
    let controller = latest
        .0
        .get("external-controller")
        .and_then(Value::as_str)
        .map(str::to_owned);
    drop(latest);

    let mut patch = Mapping::new();
    if is_weak_secret(secret.as_deref()) {
        patch.insert("secret".into(), Value::from(generate_secret()?));
    }
    let loopback = format!("127.0.0.1:{port}");
    if controller.as_deref() != Some(loopback.as_str()) {
        patch.insert("external-controller".into(), Value::from(loopback));
    }
    if patch.is_empty() {
        return Ok(false);
    }
    let touched: Vec<String> = patch.keys().filter_map(Value::as_str).map(str::to_owned).collect();
    logging!(info, Type::Config, "web mode: updating clash keys {}", touched.join(", "));
    super::patch_clash(&patch).await?;
    Ok(true)
}

/// Resolves the status for the settings dialog; never fails on a partially configured system.
pub async fn status() -> WebModeStatus {
    let verge = Config::verge().await.data_arc();
    let clash = Config::clash().await.data_arc();
    let secret = clash.0.get("secret").and_then(Value::as_str).unwrap_or_default().to_owned();
    let port = verge.web_mode_port();
    WebModeStatus {
        enabled: verge.web_mode_enabled.unwrap_or(false),
        port,
        remote_enabled: verge.web_mode_remote_enabled.unwrap_or(false),
        domain: verge.web_mode_domain(),
        secret,
        dashboard_installed: dashboard_installed(),
        lan_addresses: lan_addresses(),
        cloudflared: cloudflared::status().await,
    }
}

fn lan_addresses() -> Vec<String> {
    use network_interface::NetworkInterfaceConfig as _;

    let Ok(interfaces) = network_interface::NetworkInterface::show() else {
        return Vec::new();
    };
    let mut addresses: Vec<String> = interfaces
        .into_iter()
        .flat_map(|interface| interface.addr.into_iter())
        .filter_map(|address| match address {
            network_interface::Addr::V4(address) if !address.ip.is_loopback() => Some(address.ip.to_string()),
            _ => None,
        })
        .collect();
    addresses.sort();
    addresses.dedup();
    addresses
}

/// Saves every web mode switch in one go. The core restarts because the LAN binding changes;
/// the tunnel follows the committed settings.
pub async fn save_web_mode(enabled: bool, port: u16, remote_enabled: bool, domain: Option<String>) -> Result<()> {
    if enabled {
        prepare_control_plane(port).await?;
    }
    let patch = IVerge {
        web_mode_enabled: Some(enabled),
        web_mode_port: Some(port),
        web_mode_remote_enabled: Some(remote_enabled),
        web_mode_cf_domain: domain.map(Into::into),
        ..Default::default()
    };
    super::patch_verge(&patch, false).await
}

/// Called once the core is up: rotate a placeholder secret and bring the tunnel in line.
pub async fn reconcile_at_startup() {
    let verge = Config::verge().await.data_arc();
    if verge.web_mode_enabled.unwrap_or(false)
        && let Err(error) = prepare_control_plane(verge.web_mode_port()).await
    {
        logging!(warn, Type::Config, "web mode: could not prepare the control plane: {error:#}");
    }
    cloudflared::sync_with_config().await;
}

/// Fetches the dashboard into the external-ui directory for cores that cannot reach GitHub.
pub async fn install_dashboard<F: Fn(DownloadEvent) + Sync>(on_event: F) -> Result<()> {
    let target = dashboard_dir()?;
    let staging = target.with_extension("download");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;

    let mut last_error = None;
    for proxy in [ProxyType::Localhost, ProxyType::System, ProxyType::None] {
        on_event(DownloadEvent::Started { content_length: None });
        let attempt = NetworkManager::new()
            .get_bytes(network::WEB_UI_DOWNLOAD_URL, proxy, DOWNLOAD_STALL_SECS, MAX_DASHBOARD_BYTES, &|chunk, _| {
                on_event(DownloadEvent::Progress { chunk_length: chunk });
            })
            .await;
        match attempt {
            Ok(package) => {
                let mut archive = zip::ZipArchive::new(Cursor::new(package.as_slice()))
                    .context("the dashboard download is not a zip archive")?;
                archive.extract(&staging).context("failed to unpack the dashboard")?;
                let root = single_child(&staging).unwrap_or_else(|| staging.clone());
                if root.join("index.html").is_file() {
                    let _ = std::fs::remove_dir_all(&target);
                    std::fs::rename(&root, &target)
                        .with_context(|| format!("failed to move the dashboard into {}", target.display()))?;
                } else {
                    bail!("the dashboard archive does not contain an index.html");
                }
                on_event(DownloadEvent::Finished);
                return Ok(());
            }
            Err(error) => {
                logging!(debug, Type::Network, "dashboard download via {proxy:?} failed: {error:#}");
                last_error = Some(error);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&staging);
    Err(last_error.unwrap_or_else(|| anyhow!("failed to download the dashboard")))
}

/// GitHub source archives wrap the site in one folder; `extract` keeps that wrapper.
fn single_child(directory: &Path) -> Option<PathBuf> {
    let mut entries = std::fs::read_dir(directory).ok()?.flatten();
    let (first, second) = (entries.next()?, entries.next());
    let path = first.path();
    (second.is_none() && path.is_dir()).then_some(path)
}

pub fn dashboard_url(host: &str, port: u16, secret: &str) -> String {
    // metacubexd's setup screen pre-fills these query parameters.
    format!("http://{host}:{port}/ui/#/setup?hostname={host}&port={port}&secret={secret}")
}

pub fn remote_dashboard_url(domain: &str, secret: &str) -> String {
    format!("https://{domain}/ui/#/setup?hostname={domain}&port=443&secret={secret}")
}

pub fn missing_dashboard_failure() -> CommandFailure {
    CommandFailure::coded("WEB_DASHBOARD_MISSING", "the web dashboard has not been downloaded yet")
}
