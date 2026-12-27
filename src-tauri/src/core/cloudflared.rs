//! Managed cloudflared tunnel for web mode.
//!
//! Everything lives under `<app home>/cloudflared`: the binary (downloaded once when the
//! system has none), the origin certificate from `tunnel login`, the named tunnel credentials
//! and its config. The tunnel is a child of the app, so it lives exactly as long as the web
//! mode it exposes; nothing is installed as a system service.

use crate::{
    config::{Config, IVerge},
    constants::network,
    core::updater::DownloadEvent,
    utils::network::{NetworkManager, ProxyType},
};
use anyhow::{Context as _, Result, anyhow, bail};
use clash_verge_logging::{Type, logging};
use std::{io::Cursor, path::{Path, PathBuf}, process::Stdio, sync::LazyLock};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader},
    process::{Child, Command},
    sync::Mutex,
};

const RELEASE_BASE: &str = "https://github.com/cloudflare/cloudflared/releases/latest/download";
const MAX_DOWNLOAD_BYTES: usize = 64 * 1024 * 1024;
const DOWNLOAD_STALL_SECS: u64 = 30;
const LOGIN_URL_TIMEOUT_SECS: u64 = 20;
/// Enough to show the connection state without growing with the process lifetime.
const LOG_TAIL_LINES: usize = 40;
const ENV_ORIGIN_CERT: &str = "TUNNEL_ORIGIN_CERT";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TunnelMode {
    /// `trycloudflare.com` address that changes on every start.
    Quick,
    /// Named tunnel bound to the user's Cloudflare zone.
    Named,
}

#[derive(Default)]
struct TunnelOutput {
    public_url: Option<String>,
    connected: bool,
    tail: Vec<String>,
}

struct State {
    child: Option<Child>,
    login: Option<Child>,
    mode: Option<TunnelMode>,
    domain: String,
    last_error: Option<String>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    Mutex::new(State {
        child: None,
        login: None,
        mode: None,
        domain: String::new(),
        last_error: None,
    })
});
static TUNNEL_OUTPUT: LazyLock<Mutex<TunnelOutput>> = LazyLock::new(|| {
    Mutex::new(TunnelOutput {
        public_url: None,
        connected: false,
        tail: Vec::new(),
    })
});
static LOGIN_URL: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

#[derive(Clone, Debug, serde::Serialize, specta::Type)]
pub struct CloudflaredStatus {
    pub installed: bool,
    pub binary_path: Option<String>,
    /// `cert.pem` from `cloudflared tunnel login`; required before a named tunnel can be created.
    pub cert_ready: bool,
    pub tunnel_id: Option<String>,
    pub tunnel_domain: Option<String>,
    pub running: bool,
    pub connected: bool,
    pub public_url: Option<String>,
    pub last_error: Option<String>,
    pub log_tail: Vec<String>,
}

pub fn dir() -> Result<PathBuf> {
    Ok(crate::utils::dirs::app_home_dir()?.join(network::CLOUDFLARED_DIR))
}

pub fn binary_path() -> Result<PathBuf> {
    let mut path = dir()?.join(exe_name());
    if cfg!(windows) {
        path.set_extension("exe");
    }
    Ok(path)
}

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "cloudflared.exe"
    } else {
        "cloudflared"
    }
}

fn cert_path() -> Result<PathBuf> {
    Ok(dir()?.join("cert.pem"))
}

fn config_path() -> Result<PathBuf> {
    Ok(dir()?.join("config.yml"))
}

fn domain_path() -> Result<PathBuf> {
    Ok(dir()?.join("domain"))
}

/// PATH first, so a distro or user install wins over a stale copy in the app directory.
pub fn find_binary() -> Option<PathBuf> {
    let name = exe_name();
    if let Some(paths) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&paths) {
            let candidate = directory.join(name);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    binary_path().ok().filter(|path| is_executable(path))
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn asset_name() -> Result<&'static str> {
    let name = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "cloudflared-linux-amd64"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "cloudflared-linux-arm64"
    } else if cfg!(all(target_os = "linux", target_arch = "arm")) {
        "cloudflared-linux-arm"
    } else if cfg!(all(target_os = "linux", target_arch = "x86")) {
        "cloudflared-linux-386"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "cloudflared-windows-amd64.exe"
    } else if cfg!(all(target_os = "windows", target_arch = "x86")) {
        "cloudflared-windows-386.exe"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "cloudflared-darwin-amd64.tgz"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "cloudflared-darwin-arm64.tgz"
    } else {
        return Err(anyhow!("cloudflared has no prebuilt binary for this platform"));
    };
    Ok(name)
}

/// Returns the system binary, or downloads one into the app directory exactly once.
pub async fn ensure_binary(on_event: &(dyn Fn(DownloadEvent) + Sync)) -> Result<PathBuf> {
    if let Some(found) = find_binary() {
        return Ok(found);
    }
    let asset = asset_name()?;
    let url = format!("{RELEASE_BASE}/{asset}");
    logging!(info, Type::Network, "web mode: downloading cloudflared from {url}");

    let mut last_error = None;
    for proxy in [ProxyType::Localhost, ProxyType::System, ProxyType::None] {
        let attempt = NetworkManager::new()
            .get_bytes(&url, proxy, DOWNLOAD_STALL_SECS, MAX_DOWNLOAD_BYTES, &|chunk, _| {
                on_event(DownloadEvent::Progress { chunk_length: chunk });
            })
            .await;
        match attempt {
            Ok(package) => {
                install_binary(&package, asset).await?;
                on_event(DownloadEvent::Finished);
                return binary_path();
            }
            Err(error) => {
                logging!(debug, Type::Network, "cloudflared download via {proxy:?} failed: {error:#}");
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("failed to download cloudflared")))
}

async fn install_binary(package: &[u8], asset: &str) -> Result<()> {
    let target = binary_path()?;
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let staged = target.with_extension("download");

    if asset.ends_with(".tgz") {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(Cursor::new(package)));
        let mut found = None;
        for entry in archive.entries()? {
            let mut entry = entry?;
            let path = entry.path()?.into_owned();
            if path.file_name().is_some_and(|name| name == "cloudflared") {
                let mut buffer = Vec::new();
                std::io::Read::read_to_end(&mut entry, &mut buffer)?;
                found = Some(buffer);
                break;
            }
        }
        let Some(binary) = found else {
            bail!("cloudflared archive does not contain a `cloudflared` binary");
        };
        write_executable(&staged, &binary).await?;
    } else {
        write_executable(&staged, package).await?;
    }
    tokio::fs::rename(&staged, &target)
        .await
        .with_context(|| format!("failed to move cloudflared into {}", target.display()))?;
    Ok(())
}

async fn write_executable(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = tokio::fs::File::create(path).await?;
    file.write_all(bytes).await?;
    file.sync_all().await?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut permissions = tokio::fs::metadata(path).await?.permissions();
        permissions.set_mode(0o755);
        tokio::fs::set_permissions(path, permissions).await?;
    }
    Ok(())
}

fn command(binary: &Path) -> Command {
    let mut command = Command::new(binary);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
}

/// Points cloudflared at the certificate inside the app directory, whichever flag spelling it expects.
fn origin_cert_env(command: &mut Command) -> Result<()> {
    command.env(ENV_ORIGIN_CERT, cert_path()?);
    Ok(())
}

fn tunnel_args() -> Result<Vec<String>> {
    Ok(vec![
        "tunnel".into(),
        "--origincert".into(),
        cert_path()?.to_string_lossy().into_owned(),
    ])
}

/// Starts `cloudflared tunnel login` and returns the URL the user must open.
pub async fn login() -> Result<String> {
    let binary = find_binary().context("cloudflared is not installed")?;
    if cert_path()?.is_file() {
        bail!("Cloudflare login already completed");
    }
    let mut args = tunnel_args()?;
    args.push("login".into());
    let mut command = command(&binary);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    origin_cert_env(&mut command)?;
    let mut child = command.spawn().context("failed to start cloudflared login")?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    *LOGIN_URL.lock().await = None;
    let mut state = STATE.lock().await;
    // A login still waiting for its browser is replaced; its URL may belong to a closed tab.
    if let Some(mut previous) = state.login.take() {
        let _ = previous.kill().await;
        let _ = previous.wait().await;
    }
    state.login = Some(child);
    drop(state);
    if let Some(stdout) = stdout {
        tokio::spawn(pump_login(stdout));
    }
    if let Some(stderr) = stderr {
        tokio::spawn(pump_login(stderr));
    }

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(LOGIN_URL_TIMEOUT_SECS);
    loop {
        if let Some(url) = LOGIN_URL.lock().await.clone() {
            return Ok(url);
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("cloudflared did not print a login URL");
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

async fn pump_login<R: tokio::io::AsyncRead + Unpin + Send + 'static>(stream: R) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        logging!(debug, Type::Network, "cloudflared login: {line}");
        if LOGIN_URL.lock().await.is_some() {
            continue;
        }
        if let Some(url) = extract_url(&line) {
            *LOGIN_URL.lock().await = Some(url);
        }
    }
}

fn extract_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let rest = &line[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '|' || c == '"')
        .unwrap_or(rest.len());
    Some(rest[..end].to_owned())
}

fn parse_tunnel_id(text: &str) -> Option<String> {
    let marker = "with id ";
    let start = text.find(marker)? + marker.len();
    let rest = &text[start..];
    let end = rest
        .find(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
        .unwrap_or(rest.len());
    let id = &rest[..end];
    (id.len() == 36).then(|| id.to_owned())
}

fn credentials_path(id: &str) -> Option<PathBuf> {
    let file = format!("{id}.json");
    if let Ok(local) = dir() {
        let candidate = local.join(&file);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join(".cloudflared").join(&file))
        .filter(|path| path.is_file())
}

fn read_tunnel_config() -> (Option<String>, Option<String>) {
    let id = std::fs::read_to_string(config_path().ok().unwrap_or_default())
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| {
                let rest = line.trim().strip_prefix("tunnel:")?;
                let id = rest.trim();
                (id.len() == 36).then(|| id.to_owned())
            })
        });
    let domain = std::fs::read_to_string(domain_path().ok().unwrap_or_default())
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    (id, domain)
}

/// Creates the named tunnel once and routes `domain` to it; later calls only rewrite config.
pub async fn setup_tunnel(domain: &str) -> Result<String> {
    let domain = domain.trim();
    if domain.is_empty() {
        bail!("a Cloudflare domain is required for a named tunnel");
    }
    let binary = find_binary().context("cloudflared is not installed")?;
    let cert = cert_path()?;
    if !cert.is_file() {
        bail!("Cloudflare login is required before creating a tunnel");
    }

    let (existing_id, existing_domain) = read_tunnel_config();
    if let (Some(id), Some(known)) = (&existing_id, &existing_domain)
        && known.eq_ignore_ascii_case(domain)
        && credentials_path(id).is_some()
    {
        return Ok(id.clone());
    }

    tokio::fs::create_dir_all(dir()?).await?;
    let mut args = tunnel_args()?;
    args.extend(["create".into(), network::CLOUDFLARED_TUNNEL_NAME.into()]);
    let mut command = command(&binary);
    command.args(&args);
    origin_cert_env(&mut command)?;
    let output = command.output().await.context("failed to run cloudflared tunnel create")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let Some(id) = parse_tunnel_id(&text) else {
        bail!("cloudflared did not report a tunnel id: {text}");
    };
    let credentials = credentials_path(&id)
        .with_context(|| format!("cloudflared did not write credentials for tunnel {id}"))?;

    let mut args = tunnel_args()?;
    args.extend(["route".into(), "dns".into(), id.clone(), domain.into()]);
    let mut command = command(&binary);
    command.args(&args);
    origin_cert_env(&mut command)?;
    let output = command.output().await.context("failed to route the domain to the tunnel")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // An existing record for the same tunnel is the desired end state, not a failure.
    if !output.status.success() && !text.contains("already") {
        bail!("cloudflared could not route {domain}: {text}");
    }

    let yaml = format!(
        "tunnel: {id}\ncredentials-file: {}\n",
        credentials.to_string_lossy()
    );
    tokio::fs::write(config_path()?, yaml).await?;
    tokio::fs::write(domain_path()?, domain).await?;
    logging!(info, Type::Network, "web mode: tunnel {id} serves https://{domain}");
    Ok(id)
}

/// Reconciles the tunnel process with the persisted settings; called after config changes and at startup.
pub async fn sync_with_config() {
    let verge = Config::verge().await.data_arc();
    let should_run = verge.web_mode_enabled.unwrap_or(false) && verge.web_mode_remote_enabled.unwrap_or(false);
    if !should_run {
        stop().await;
        return;
    }
    if let Err(error) = start(&verge).await {
        logging!(warn, Type::Network, "web mode: cloudflared tunnel failed: {error:#}");
        STATE.lock().await.last_error = Some(format!("{error:#}"));
    }
}

async fn start(verge: &IVerge) -> Result<()> {
    let port = verge.web_mode_port();
    let domain = verge.web_mode_domain();
    let desired_mode = if domain.is_empty() { TunnelMode::Quick } else { TunnelMode::Named };

    {
        let mut state = STATE.lock().await;
        let alive = state
            .child
            .as_mut()
            .is_some_and(|child| child.try_wait().map(|status| status.is_none()).unwrap_or(false));
        if alive && state.mode == Some(desired_mode) && state.domain == domain {
            return Ok(());
        }
        if alive {
            stop_locked(&mut state).await;
        }
    }

    let binary = ensure_binary(&|_| {}).await?;
    let mut args = vec!["tunnel".to_owned(), "--no-autoupdate".to_owned()];
    match desired_mode {
        TunnelMode::Quick => {
            args.extend(["--url".into(), format!("http://127.0.0.1:{port}")]);
        }
        TunnelMode::Named => {
            setup_tunnel(&domain).await?;
            args.extend(["--config".into(), config_path()?.to_string_lossy().into_owned(), "run".into()]);
        }
    }

    let mut command = command(&binary);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if desired_mode == TunnelMode::Named {
        origin_cert_env(&mut command)?;
    }
    let mut child = command.spawn().context("failed to start cloudflared")?;
    let stderr = child.stderr.take();
    let stdout = child.stdout.take();
    {
        let mut state = STATE.lock().await;
        state.child = Some(child);
        state.mode = Some(desired_mode);
        state.domain = domain.clone();
        state.last_error = None;
    }
    {
        let mut output = TUNNEL_OUTPUT.lock().await;
        output.public_url = None;
        output.connected = false;
        output.tail.clear();
    }
    if let Some(stream) = stderr {
        tokio::spawn(pump_tunnel(desired_mode, stream));
    }
    if let Some(stream) = stdout {
        tokio::spawn(pump_tunnel(desired_mode, stream));
    }
    logging!(info, Type::Network, "web mode: cloudflared {desired_mode:?} tunnel started on port {port}");
    Ok(())
}

async fn pump_tunnel<R: tokio::io::AsyncRead + Unpin + Send + 'static>(mode: TunnelMode, stream: R) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        logging!(debug, Type::Network, "cloudflared: {line}");
        let mut output = TUNNEL_OUTPUT.lock().await;
        if output.tail.len() >= LOG_TAIL_LINES {
            output.tail.remove(0);
        }
        output.tail.push(line.clone());
        if mode == TunnelMode::Quick
            && output.public_url.is_none()
            && let Some(url) = extract_url(&line)
            && url.contains("trycloudflare.com")
        {
            output.public_url = Some(url);
        }
        if line.contains("Registered tunnel connection") {
            output.connected = true;
        }
    }
}

async fn stop_locked(state: &mut State) {
    if let Some(mut child) = state.child.take()
        && child.try_wait().map(|status| status.is_none()).unwrap_or(false)
    {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    state.mode = None;
    state.domain.clear();
    let mut output = TUNNEL_OUTPUT.lock().await;
    output.public_url = None;
    output.connected = false;
}

pub async fn stop() {
    let mut state = STATE.lock().await;
    stop_locked(&mut state).await;
}

/// Forgets a tunnel that no longer matches the account; the next start creates a fresh one.
pub async fn reset_tunnel() -> Result<()> {
    stop().await;
    for path in [config_path()?, domain_path()?, cert_path()?] {
        let _ = tokio::fs::remove_file(path).await;
    }
    Ok(())
}

pub async fn status() -> CloudflaredStatus {
    let binary = find_binary();
    let cert_ready = cert_path().map(|path| path.is_file()).unwrap_or(false);
    let (tunnel_id, tunnel_domain) = read_tunnel_config();
    let (running, last_error) = {
        let mut state = STATE.lock().await;
        let running = state
            .child
            .as_mut()
            .is_some_and(|child| child.try_wait().map(|status| status.is_none()).unwrap_or(false));
        (running, state.last_error.clone())
    };
    let output = TUNNEL_OUTPUT.lock().await;
    CloudflaredStatus {
        installed: binary.is_some(),
        binary_path: binary.map(|path| path.to_string_lossy().into_owned()),
        cert_ready,
        tunnel_id,
        tunnel_domain,
        running,
        connected: running && output.connected,
        public_url: output
            .public_url
            .clone()
            .or_else(|| tunnel_domain.as_deref().map(|domain| format!("https://{domain}"))),
        last_error,
        log_tail: output.tail.clone(),
    }
}
