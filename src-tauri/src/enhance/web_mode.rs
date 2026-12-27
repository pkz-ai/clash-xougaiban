//! Web mode: the core's control port listens on the LAN and serves a bundled dashboard.
//!
//! The desktop window keeps talking to the core over its IPC socket; only the TCP listener
//! changes. Remote exposure (cloudflared) is handled in `core::cloudflared`, which reads the
//! same settings and points a tunnel at the port configured here.

use crate::config::IVerge;
use crate::constants::network;
use serde_yaml_ng::{Mapping, Value};

#[derive(Debug, Clone)]
pub(super) struct WebModeRuntime {
    pub port: u16,
    ui_dir: String,
}

impl WebModeRuntime {
    pub(super) fn from_verge(verge: &IVerge) -> Option<Self> {
        if !verge.web_mode_enabled.unwrap_or(false) {
            return None;
        }
        let ui_dir = crate::utils::dirs::app_home_dir()
            .ok()?
            .join(network::WEB_UI_DIR);
        Some(Self {
            port: verge.web_mode_port(),
            ui_dir: ui_dir.to_string_lossy().into_owned(),
        })
    }

    /// Bind address handed to Mihomo: every interface, so LAN peers and the tunnel can reach it.
    pub(super) fn bind_address(&self) -> String {
        format!("0.0.0.0:{}", self.port)
    }
}

/// Overrides the control-plane keys the desktop profile would otherwise keep loopback-only.
pub(super) fn apply(config: &mut Mapping, mode: &WebModeRuntime) {
    config.insert("external-controller".into(), Value::from(mode.bind_address()));
    config.insert("external-ui".into(), Value::from(mode.ui_dir.as_str()));
    // Mihomo fetches the dashboard itself when the directory above is still empty.
    config.insert("external-ui-url".into(), Value::from(network::WEB_UI_DOWNLOAD_URL));
}
