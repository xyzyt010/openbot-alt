//! Reachability: Cloudflare Tunnel (primary) + Tailscale (secondary).
//!
//! OpenBot account/reachability model: a server is reachable at a stable
//! user-scoped URL, clients pair with a short code, and transport is
//! authenticated. Alt implementation, no account server:
//!  - Cloudflare (PRIMARY, public/secure): named tunnel `openbot-alt`
//!    (config YAML generated here). Production host is
//!    `https://bot.yellod.dpdns.org` (apex of the tunnel domain); every
//!    additional user/server install uses a further subdomain of it,
//!    `https://<user_id>.bot.yellod.dpdns.org`, routed by the same tunnel
//!    (wildcard ingress `*.bot.yellod.dpdns.org` + one-time
//!    `cloudflared tunnel route dns openbot-alt '*.bot.yellod.dpdns.org'`).
//!    All traffic is TLS-terminated at Cloudflare and the daemon still
//!    requires the Bearer pairing token, so per-user URLs are safe to
//!    share with that user's devices only. Fallback: credential-less quick
//!    tunnel (`cloudflared tunnel --url http://127.0.0.1:<port>`, random
//!    trycloudflare URL). `cloudflared` itself is a managed download.
//!  - Tailscale (PRIVATE, per-user): detection + guided setup only.
//!    Each user logs into their OWN tailnet (`tailscale up`, interactive
//!    browser auth), connects this app (Settings → Network → Tailscale),
//!    and the app then reports the MagicDNS URL
//!    `http://<magicdns>:<port>`. Usable locally with no Tailscale at all;
//!    cross-device over Tailscale requires the daemon machine to be up on
//!    that user's tailnet. No traffic leaves the tailnet.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelStatus {
    pub cloudflare_installed: bool,
    pub cloudflare_public_url: Option<String>,
    pub cloudflare_running: bool,
    /// Apex tunnel domain, e.g. `bot.yellod.dpdns.org`.
    pub cloudflare_domain: String,
    /// This install's user subdomain label (empty = apex host).
    pub user_id: String,
    pub tailscale_installed: bool,
    /// True when logged into a tailnet with a MagicDNS name + 100.x IP.
    pub tailscale_connected: bool,
    pub tailscale_magicdns: Option<String>,
    pub tailscale_ip: Option<String>,
    pub tailscale_url: Option<String>,
    pub cloudflared_path: Option<String>,
    /// OpenTunnel (blind TLS tunnel, anomalyco/opentunnel) — default pairing transport.
    #[serde(default)]
    pub opentunnel_installed: bool,
    #[serde(default)]
    pub opentunnel_running: bool,
    /// connected | starting | stopped | not_running | unavailable
    #[serde(default)]
    pub opentunnel_service: String,
    #[serde(default)]
    pub opentunnel_url: Option<String>,
    #[serde(default)]
    pub opentunnel_hostname: Option<String>,
    #[serde(default)]
    pub opentunnel_route: Option<String>,
    #[serde(default)]
    pub opentunnel_profile: String,
    #[serde(default)]
    pub opentunnel_error: Option<String>,
    /// Effective pairing preference: true when OpenTunnel should be preferred.
    #[serde(default)]
    pub prefer_opentunnel: bool,
}

pub fn cloudflared_bin() -> Option<PathBuf> {
    let managed = crate::harness::runtimes_dir().join("cloudflared").join("bin")
        .join(if cfg!(windows) { "cloudflared.exe" } else { "cloudflared" });
    if managed.exists() { return Some(managed); }
    crate::harness::which("cloudflared")
}

fn parse_credentials_tunnel_id(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let obj = value.as_object()?;
    for (key, candidate) in obj {
        if matches!(key.to_ascii_lowercase().as_str(), "tunnelid" | "tunnel_id" | "id") {
            if let Some(id) = candidate.as_str().map(str::trim).filter(|id| !id.is_empty()) {
                return Some(id.to_string());
            }
        }
    }
    None
}

/// Resolve the locally-managed tunnel credential file and its tunnel ID.
///
/// The canonical app-owned location is
/// `<config_dir>/cloudflared/<tunnel-name>.json` (0600 when provisioned by
/// the setup tooling). A caller-provided tunnel ID is honoured first, then
/// cloudflared's conventional `<tunnel-id>.json` locations. We intentionally
/// do **not** fall back to an arbitrary JSON file: picking another tunnel's
/// credentials would silently route this app through the wrong tunnel.
pub fn named_tunnel_credentials(
    cfg: &crate::config::Config,
    requested_tunnel_id: &str,
) -> Option<(PathBuf, String)> {
    let requested = requested_tunnel_id.trim();
    let config_cloudflared = crate::config_dir().join("cloudflared");
    let home_cloudflared = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".cloudflared"));

    let mut candidates: Vec<PathBuf> = Vec::new();
    if !requested.is_empty() {
        candidates.push(config_cloudflared.join(format!("{requested}.json")));
        if let Some(dir) = &home_cloudflared {
            candidates.push(dir.join(format!("{requested}.json")));
        }
    }
    candidates.push(config_cloudflared.join(format!("{}.json", cfg.cloudflare_tunnel_name)));
    if let Some(dir) = &home_cloudflared {
        candidates.push(dir.join(format!("{}.json", cfg.cloudflare_tunnel_name)));
    }

    for path in candidates {
        if let Some(id) = parse_credentials_tunnel_id(&path) {
            if requested.is_empty() || id == requested {
                return Some((path, id));
            }
        }
    }
    None
}

pub async fn tailscale_status(port: u16) -> (bool, Option<String>, Option<String>, Option<String>) {
    let Some(bin) = crate::harness::which("tailscale") else { return (false, None, None, None) };
    let Ok(out) = tokio::time::timeout(std::time::Duration::from_secs(5),
        Command::new(&bin).args(["status", "--json"]).stdin(Stdio::null()).output()).await else { return (true, None, None, None) };
    let Ok(out) = out else { return (true, None, None, None) };
    let txt = String::from_utf8_lossy(&out.stdout);
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) else { return (true, None, None, None) };
    let self_node = v.get("Self").cloned().unwrap_or(serde_json::Value::Null);
    let dns = self_node.get("DNSName").and_then(|d| d.as_str()).map(|s| s.trim_end_matches('.').to_string())
        .filter(|s| !s.is_empty());
    let ip = self_node.get("TailscaleIPs").and_then(|a| a.as_array())
        .and_then(|a| a.iter().find_map(|x| x.as_str()).map(|s| s.to_string()));
    let url = dns.as_ref().map(|d| format!("http://{d}:{port}"));
    (true, dns, ip, url)
}

pub async fn status(cfg: &crate::config::Config) -> TunnelStatus {
    let cf_path = cloudflared_bin();
    let (ts_inst, ts_dns, ts_ip, ts_url) = tailscale_status(cfg.port).await;
    let ot = opentunnel_status(cfg).await;
    TunnelStatus {
        cloudflare_installed: cf_path.is_some(),
        cloudflare_public_url: cfg.cloudflare_public_url(),
        cloudflare_running: false, // refined by server process tracking
        cloudflare_domain: crate::config::Config::normalize_host(&cfg.tunnel_domain),
        user_id: cfg.user_id.clone(),
        tailscale_installed: ts_inst,
        tailscale_connected: ts_dns.is_some() && ts_ip.is_some(),
        tailscale_magicdns: ts_dns,
        tailscale_ip: ts_ip,
        tailscale_url: ts_url,
        cloudflared_path: cf_path.map(|p| p.to_string_lossy().into_owned()),
        opentunnel_installed: ot.installed,
        opentunnel_running: ot.service == "connected",
        opentunnel_service: ot.service,
        opentunnel_url: ot.url,
        opentunnel_hostname: ot.hostname,
        opentunnel_route: ot.route,
        opentunnel_profile: ot.profile,
        opentunnel_error: ot.error,
        prefer_opentunnel: cfg.prefer_opentunnel,
    }
}

// ---------------------------------------------------------------------------
// OpenTunnel integration (https://github.com/anomalyco/opentunnel)
//
// OpenTunnel is a blind TLS tunnel: the public relay only forwards encrypted
// bytes and the local CLI terminates TLS with a certificate whose private key
// never leaves this machine. We drive the official `opentunnel` CLI using the
// shared on-disk profile layout (`$XDG_CONFIG_HOME/opentunnel/<profile>.toml`,
// `$XDG_DATA_HOME/opentunnel/<profile>/tunnel.json`), keep a foreground
// `serve` child when the OS service manager is unavailable, and expose the
// resulting `https://<route>.<id>.opentunnel.xyz` URL to pairing + settings.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct OpenTunnelLocal {
    pub installed: bool,
    pub profile: String,
    pub route: Option<String>,
    pub target: Option<String>,
    pub hostname: Option<String>,
    pub url: Option<String>,
    /// connected | starting | stopped | not_running | unavailable | error
    pub service: String,
    pub error: Option<String>,
}

fn xdg_home(env_key: &str, home_fallback: &str) -> PathBuf {
    if let Some(v) = std::env::var_os(env_key) {
        if !v.is_empty() { return PathBuf::from(v); }
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join(home_fallback)
}

pub fn opentunnel_profile(profile: &str) -> String {
    let mut p = String::new();
    for c in profile.trim().to_ascii_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' {
            p.push(c);
        } else if (c.is_whitespace() || c == '_' || c == '.') && !p.ends_with('-') && !p.is_empty() {
            p.push('-');
        }
    }
    let p = p.trim_matches('-').to_string();
    if p.is_empty() { "openbot-alt".into() } else { p }
}

pub fn opentunnel_config_path(profile: &str) -> PathBuf {
    xdg_home("XDG_CONFIG_HOME", ".config").join("opentunnel").join(format!("{}.toml", opentunnel_profile(profile)))
}
pub fn opentunnel_data_dir(profile: &str) -> PathBuf {
    xdg_home("XDG_DATA_HOME", ".local/share").join("opentunnel").join(opentunnel_profile(profile))
}
pub fn opentunnel_state_dir(profile: &str) -> PathBuf {
    xdg_home("XDG_STATE_HOME", ".local/state").join("opentunnel").join(opentunnel_profile(profile))
}

pub fn opentunnel_bin() -> Option<PathBuf> {
    let managed = crate::harness::runtimes_dir().join("opentunnel").join("bin")
        .join(if cfg!(windows) { "opentunnel.exe" } else { "opentunnel" });
    if managed.exists() { return Some(managed); }
    if let Some(p) = crate::harness::which("opentunnel") { return Some(p); }
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let local = home.join(".local").join("bin").join("opentunnel");
    if local.exists() { return Some(local); }
    None
}

/// Parse the small declarative OpenTunnel route config:
/// `name = "127.0.0.1:4319"` or `name = { target = "127.0.0.1:4319", ... }`.
pub fn parse_opentunnel_routes(toml: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut in_routes = false;
    for raw in toml.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() { continue; }
        if line.starts_with('[') {
            in_routes = line.trim_matches(|c| c == '[' || c == ']').trim() == "routes";
            continue;
        }
        if !in_routes { continue; }
        let Some((k, v)) = line.split_once('=') else { continue; };
        let key = k.trim().trim_matches('"').trim_matches('\'').to_string();
        let val = v.trim();
        let target = if val.starts_with('{') {
            let inner = val.trim_start_matches('{').trim_end_matches('}');
            let mut found = None;
            for part in inner.split(',') {
                if let Some((pk, pv)) = part.split_once('=') {
                    if pk.trim() == "target" {
                        found = Some(pv.trim().trim_matches('"').trim_matches('\'').to_string());
                    }
                }
            }
            found
        } else {
            Some(val.trim_matches('"').trim_matches('\'').to_string())
        };
        if let (false, Some(t)) = (key.is_empty(), target) {
            if !t.is_empty() { out.push((key, t)); }
        }
    }
    out
}

fn target_port(target: &str) -> Option<u16> {
    let t = target.trim().trim_start_matches("http://").trim_start_matches("https://");
    let t = t.split('/').next().unwrap_or(t);
    if let Some((_, p)) = t.rsplit_once(':') { p.parse::<u16>().ok() } else { t.parse::<u16>().ok() }
}

fn parse_tunnel_json(path: &Path) -> (Option<String>, Option<String>) {
    let Ok(text) = std::fs::read_to_string(path) else { return (None, None); };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return (None, None); };
    (
        v.get("hostname").and_then(|h| h.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()),
        v.get("id").and_then(|h| h.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()),
    )
}

pub fn opentunnel_public_url(route: &str, hostname: &str) -> String {
    let host = hostname.trim().trim_end_matches('.');
    let r = route.trim();
    if r.is_empty() || r == "@" { format!("https://{host}") } else { format!("https://{r}.{host}") }
}

fn classify_opentunnel_service_line(line: &str) -> (String, Option<String>) {
    // e.g. "Service: connected, 0 active connection(s) (pid 123, profile p)"
    // "Service: stopped (connect with: opentunnel up)"
    // "Service: running, waiting for routes (pid ..., profile ...)"
    let rest = line.trim_start_matches("Service:").trim();
    let low = rest.to_ascii_lowercase();
    if low.starts_with("connected") { ("connected".into(), None) }
    else if low.starts_with("running, waiting for certificate") { ("starting".into(), None) }
    else if low.starts_with("running, tunnel stopped") { ("error".into(), Some(rest.to_string())) }
    else if low.starts_with("running") && low.contains("waiting") { ("starting".into(), None) }
    else if low.starts_with("running") { ("starting".into(), None) }
    else if low.starts_with("stopped") { ("stopped".into(), None) }
    else if low.starts_with("no tunnel") { ("not_running".into(), None) }
    else { ("unavailable".into(), None) }
}

fn parse_opentunnel_status_text(text: &str) -> (String, Option<String>, Option<String>) {
    let mut service = "unavailable".to_string();
    let mut hostname = None;
    let mut error = None;
    for line in text.lines() {
        let l = line.trim();
        if let Some(h) = l.strip_prefix("Hostname:") {
            let h = h.trim();
            if !h.is_empty() { hostname = Some(h.to_string()); }
        } else if l.starts_with("Service:") {
            let (s, e) = classify_opentunnel_service_line(l);
            service = s;
            if let Some(e) = e { error = Some(e); }
        } else if let Some(e) = l.strip_prefix("Last error:") {
            let e = e.trim();
            if !e.is_empty() { error = Some(e.to_string()); }
        } else if l.starts_with("No tunnel exists") {
            service = "not_running".into();
        }
    }
    (service, hostname, error)
}

pub async fn read_opentunnel_local(cfg: &crate::config::Config, include_service: bool) -> OpenTunnelLocal {
    let profile = opentunnel_profile(&cfg.opentunnel_profile);
    let bin = opentunnel_bin();
    let route_cfg = std::fs::read_to_string(opentunnel_config_path(&profile)).unwrap_or_default();
    let routes = parse_opentunnel_routes(&route_cfg);
    let chosen = routes.iter().find(|(_, target)| target_port(target) == Some(cfg.port))
        .or_else(|| routes.first())
        .cloned();
    let (mut hostname, _id) = parse_tunnel_json(&opentunnel_data_dir(&profile).join("tunnel.json"));
    let mut route = chosen.as_ref().map(|(r, _)| r.clone());
    let target = chosen.as_ref().map(|(_, t)| t.clone());
    let mut service = "unavailable".to_string();
    let mut error = None;
    if let Some(bin) = bin.as_ref() {
        if !include_service {
            service = "stopped".into();
        } else {
            let fut = tokio::process::Command::new(bin)
                .args(["--profile", &profile, "status"])
                .stdin(Stdio::null()).output();
            match tokio::time::timeout(std::time::Duration::from_secs(5), fut).await {
                Ok(Ok(out)) => {
                    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
                    let (s, h, e) = parse_opentunnel_status_text(&text);
                    service = s; error = e;
                    if hostname.is_none() { hostname = h; }
                    // Prefer a route the CLI reports for our configured target.
                    for line in text.lines() {
                        if let Some((left, right)) = line.split_once('→') {
                            if target_port(right) == Some(cfg.port) {
                                let full = left.trim();
                                if let Some((r, _)) = full.split_once('.') { route = Some(r.to_string()); }
                            }
                        }
                    }
                }
                Ok(Err(e)) => { service = "error".into(); error = Some(format!("opentunnel status failed: {e}")); }
                Err(_) => { service = "error".into(); error = Some("opentunnel status timed out".into()); }
            }
        }
    } else if !include_service {
        service = "unavailable".into();
    }
    let url = match (route.as_deref(), hostname.as_deref()) {
        (Some(r), Some(h)) => Some(opentunnel_public_url(r, h)),
        _ => None,
    };
    OpenTunnelLocal { installed: bin.is_some(), profile, route, target, hostname, url, service, error }
}

pub async fn opentunnel_status(cfg: &crate::config::Config) -> OpenTunnelLocal {
    read_opentunnel_local(cfg, true).await
}

async fn run_opentunnel_cli(bin: &Path, profile: &str, args: &[&str], timeout_secs: u64) -> anyhow::Result<std::process::Output> {
    let fut = tokio::process::Command::new(bin)
        .arg("--profile").arg(profile)
        .args(args)
        .stdin(Stdio::null()).output();
    match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), fut).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) => Err(anyhow::anyhow!("could not run opentunnel: {e}")),
        Err(_) => Err(anyhow::anyhow!("opentunnel {} timed out after {timeout_secs}s", args.join(" "))),
    }
}

fn tail_text(bytes: &[u8], max: usize) -> String {
    let s = String::from_utf8_lossy(bytes);
    let s = s.trim();
    if s.chars().count() <= max { s.to_string() } else { s.chars().rev().take(max).collect::<String>().chars().rev().collect() }
}

/// Provision (first run) and connect OpenTunnel. Returns the latest local
/// state plus a foreground `serve` child when this process had to host the
/// bridge (no systemd/launchd user service available, e.g. containers/Xvfb).
pub async fn start_opentunnel(cfg: &crate::config::Config) -> anyhow::Result<(OpenTunnelLocal, Option<tokio::process::Child>)> {
    let profile = opentunnel_profile(&cfg.opentunnel_profile);
    let bin = opentunnel_bin().ok_or_else(|| anyhow::anyhow!("OpenTunnel CLI is not installed"))?;
    let target = format!("127.0.0.1:{}", cfg.port);
    let local = read_opentunnel_local(cfg, false).await;
    let mut log = String::new();
    if !local.route.is_some() || local.target.as_deref() != Some(target.as_str()) {
        // `route add` provisions identity + certificate using ACME on first use
        // (can take ~1–2 min) and starts the OS service; it prints progress.
        if let Ok(out) = run_opentunnel_cli(&bin, &profile, &["route", "add", &target], 180).await {
            log.push_str(&String::from_utf8_lossy(&out.stdout));
            log.push_str(&String::from_utf8_lossy(&out.stderr));
        } else {
            return Err(anyhow::anyhow!("OpenTunnel route add failed: {}", tail_text(log.as_bytes(), 240)));
        }
        let after = read_opentunnel_local(cfg, true).await;
        if after.route.is_none() {
            let detail = tail_text(log.as_bytes(), 300);
            anyhow::bail!("OpenTunnel could not create a route for 127.0.0.1:{}: {}", cfg.port, if detail.is_empty() { "no route in config".into() } else { detail });
        }
    }
    // Give an OS-managed service a few seconds to attach before we host the
    // bridge ourselves.
    let mut st = opentunnel_status(cfg).await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if st.service == "connected" { return Ok((st, None)); }
        // If no service is running at all, stop waiting and start foreground serve.
        if st.service == "stopped" || st.service == "not_running" || st.service == "unavailable" || st.service == "error" { break; }
        if tokio::time::Instant::now() >= deadline { break; }
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        st = opentunnel_status(cfg).await;
    }
    if st.service == "connected" { return Ok((st, None)); }
    // No service attached → run `opentunnel serve` as our child.
    let state_dir = opentunnel_state_dir(&profile);
    std::fs::create_dir_all(&state_dir).ok();
    let log_path = state_dir.join("openbot-serve.log");
    let log_file = std::fs::OpenOptions::new().create(true).append(true).open(&log_path).ok();
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.args(["--profile", &profile, "serve"]).stdin(Stdio::null()).kill_on_drop(true);
    if let Some(f) = log_file {
        if let Ok(f2) = f.try_clone() { cmd.stdout(Stdio::from(f)).stderr(Stdio::from(f2)); }
    }
    let mut child = cmd.spawn().map_err(|e| anyhow::anyhow!("could not start opentunnel serve: {e}"))?;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(25);
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        st = opentunnel_status(cfg).await;
        if st.service == "connected" { return Ok((st, Some(child))); }
        if let Ok(Some(status)) = child.try_wait() {
            anyhow::bail!("opentunnel serve exited early ({status}); see {}", log_path.display());
        }
        if tokio::time::Instant::now() >= deadline { break; }
    }
    let _ = child.kill().await;
    anyhow::bail!("OpenTunnel did not connect in time (state: {}, {})", st.service, st.error.clone().unwrap_or_else(|| "no error reported".into()))
}

pub async fn stop_opentunnel(cfg: &crate::config::Config) -> anyhow::Result<()> {
    let profile = opentunnel_profile(&cfg.opentunnel_profile);
    if let Some(bin) = opentunnel_bin() {
        let _ = run_opentunnel_cli(&bin, &profile, &["down"], 15).await;
    }
    Ok(())
}

/// Download the official OpenTunnel CLI release into the managed runtime
/// directory (`<data_dir>/runtimes/opentunnel/bin/opentunnel`) and verify the
/// published SHA-256 checksum.
pub async fn install_opentunnel() -> anyhow::Result<PathBuf> {
    let (os, arch) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => ("linux", "x64"),
        ("linux", "aarch64") => ("linux", "arm64"),
        ("macos", "x86_64") => ("darwin", "x64"),
        ("macos", "aarch64") => ("darwin", "arm64"),
        (os, arch) => anyhow::bail!("OpenTunnel CLI has no prebuilt binary for {os}/{arch}"),
    };
    let file = format!("opentunnel-{os}-{arch}.tar.gz");
    let base = "https://github.com/anomalyco/opentunnel/releases/latest/download";
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(120)).user_agent("openbot-alt").build()?;
    let tgz = client.get(format!("{base}/{file}")).send().await?.error_for_status()?.bytes().await?;
    if let Ok(sums) = client.get(format!("{base}/SHA256SUMS")).send().await {
        if let Ok(sums) = sums.error_for_status() {
            if let Ok(text) = sums.text().await {
                if let Some(expected) = text.lines().find_map(|l| {
                    let mut it = l.split_whitespace();
                    let sum = it.next()?;
                    let name = it.next().unwrap_or("");
                    if name.trim_start_matches('*') == file { Some(sum.to_ascii_lowercase()) } else { None }
                }) {
                    let got = crate::store::sha256_hex_bytes(&tgz);
                    if got != expected { anyhow::bail!("OpenTunnel checksum mismatch (expected {expected}, got {got})"); }
                }
            }
        }
    }
    let dir = crate::harness::runtimes_dir().join("opentunnel").join("bin");
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join("extract.tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    {
        use flate2::read::GzDecoder;
        let mut ar = tar::Archive::new(GzDecoder::new(&tgz[..]));
        ar.unpack(&tmp)?;
    }
    let found = ["opentunnel", "bin/opentunnel"].iter().map(|p| tmp.join(p)).find(|p| p.exists());
    let Some(found) = found else { let _ = std::fs::remove_dir_all(&tmp); anyhow::bail!("opentunnel binary missing from archive"); };
    let dest = dir.join("opentunnel");
    std::fs::copy(&found, &dest)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755))?;
    }
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(dest)
}

fn yaml_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Render the locally-managed cloudflared config YAML.
///
/// Hostnames are always quoted: an unquoted wildcard (`*.example.com`) is a
/// YAML alias token and cloudflared rejects the whole file (`did not find
/// expected alphabetic or numeric character`).
pub fn render_cloudflare_config(cfg: &crate::config::Config, credentials_file: &Path, tunnel_id: &str) -> String {
    let domain = crate::config::Config::normalize_host(&cfg.tunnel_domain);
    let host = cfg.cloudflare_public_url()
        .map(|u| u.trim_start_matches("https://").to_string())
        .unwrap_or_default();
    // Ingress: this install's exact host first, then the wildcard
    // `*.<domain>` (per-user subdomains share this tunnel), then the apex
    // domain — deduped. First match wins in cloudflared.
    let mut hosts: Vec<String> = Vec::new();
    let mut candidates = vec![host];
    if !domain.is_empty() {
        candidates.push(format!("*.{domain}"));
        candidates.push(domain);
    }
    for h in candidates {
        if !h.is_empty() && !hosts.contains(&h) { hosts.push(h); }
    }
    let ingress: String = hosts.iter()
        .map(|h| format!("  - hostname: {}\n    service: {}\n", yaml_quote(h), yaml_quote(&format!("http://127.0.0.1:{}", cfg.port))))
        .collect();
    format!(
        "tunnel: {}\ncredentials-file: {}\ningress:\n{}  - service: http_status:404\n",
        yaml_quote(tunnel_id),
        yaml_quote(&credentials_file.display().to_string()),
        ingress,
    )
}

/// Generate `cloudflared` config for a named tunnel routed at the user sub-url.
/// Returns config path. DNS: CNAME `<user_id>.<domain>` → `<tunnel-id>.cfargotunnel.com`.
pub fn write_cloudflare_config(cfg: &crate::config::Config, credentials_file: &Path, tunnel_id: &str) -> anyhow::Result<PathBuf> {
    let dir = crate::config_dir().join("cloudflared");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("config.yml");
    std::fs::write(&path, render_cloudflare_config(cfg, credentials_file, tunnel_id))?;
    Ok(path)
}

pub fn route_dns_command(tunnel_name: &str, cfg: &crate::config::Config) -> Option<String> {
    let url = cfg.cloudflare_public_url()?;
    let host = url.trim_start_matches("https://");
    Some(format!("cloudflared tunnel route dns {tunnel_name} {host}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_credentials_tunnel_id_accepts_cloudflared_and_snake_case() {
        let dir = std::env::temp_dir().join(format!("ob-tunnel-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.json");
        std::fs::write(&a, r#"{"AccountTag":"acct","TunnelID":"11111111-1111-1111-1111-111111111111","TunnelSecret":"c2VjcmV0"}"#).unwrap();
        assert_eq!(parse_credentials_tunnel_id(&a).as_deref(), Some("11111111-1111-1111-1111-111111111111"));

        let b = dir.join("b.json");
        std::fs::write(&b, r#"{"tunnel_id":"22222222-2222-2222-2222-222222222222"}"#).unwrap();
        assert_eq!(parse_credentials_tunnel_id(&b).as_deref(), Some("22222222-2222-2222-2222-222222222222"));

        let c = dir.join("c.json");
        std::fs::write(&c, r#"{"TunnelSecret":"c2VjcmV0"}"#).unwrap();
        assert_eq!(parse_credentials_tunnel_id(&c), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn render_cloudflare_config_quotes_wildcard_hostname() {
        let cfg = crate::config::Config::default();
        let yaml = render_cloudflare_config(&cfg, Path::new("/tmp/creds.json"), "11111111-1111-1111-1111-111111111111");
        assert!(yaml.contains("hostname: \"*.bot.yellod.dpdns.org\""), "wildcard must be quoted:\n{yaml}");
        assert!(yaml.contains("hostname: \"bot.yellod.dpdns.org\""), "{yaml}");
        assert!(yaml.contains("tunnel: \"11111111-1111-1111-1111-111111111111\""), "{yaml}");
        assert!(yaml.contains("credentials-file: \"/tmp/creds.json\""), "{yaml}");
        assert!(yaml.trim_end().ends_with("- service: http_status:404"), "{yaml}");
    }
    #[test]
    fn parses_opentunnel_routes_both_forms() {
        let toml = r#"
[routes]
eb52ed043686ccd1 = "127.0.0.1:4319"
"@" = { target = "127.0.0.1:8080", proxy_protocol = "v2" }
# comment
other = "127.0.0.1:3000"
"#;
        let routes = parse_opentunnel_routes(toml);
        assert_eq!(routes.len(), 3);
        assert_eq!(routes[0], ("eb52ed043686ccd1".into(), "127.0.0.1:4319".into()));
        assert_eq!(routes[1], ("@".into(), "127.0.0.1:8080".into()));
        assert_eq!(target_port(&routes[0].1), Some(4319));
        assert_eq!(opentunnel_public_url("eb52ed043686ccd1", "bfcorsws5t63.opentunnel.xyz"), "https://eb52ed043686ccd1.bfcorsws5t63.opentunnel.xyz");
        assert_eq!(opentunnel_public_url("@", "bfcorsws5t63.opentunnel.xyz"), "https://bfcorsws5t63.opentunnel.xyz");
    }

    #[test]
    fn classifies_opentunnel_service_lines() {
        assert_eq!(classify_opentunnel_service_line("Service: connected, 2 active connection(s) (pid 1, profile p)").0, "connected");
        assert_eq!(classify_opentunnel_service_line("Service: running, waiting for routes (pid 1, profile p)").0, "starting");
        assert_eq!(classify_opentunnel_service_line("Service: running, waiting for certificate verification (pid 1, profile p)").0, "starting");
        assert_eq!(classify_opentunnel_service_line("Service: stopped (connect with: opentunnel up)").0, "stopped");
        assert_eq!(classify_opentunnel_service_line("Service: running, tunnel stopped after an error (pid 1, profile p)").0, "error");
        let (svc, host, err) = parse_opentunnel_status_text("Hostname: abc.opentunnel.xyz\nService: connected, 0 active connection(s)\nLast error: boom\n");
        assert_eq!(svc, "connected");
        assert_eq!(host.as_deref(), Some("abc.opentunnel.xyz"));
        assert_eq!(err.as_deref(), Some("boom"));
    }

    #[test]
    fn sanitizes_opentunnel_profile() {
        assert_eq!(opentunnel_profile("OpenBot Alt!"), "openbot-alt");
        assert_eq!(opentunnel_profile(""), "openbot-alt");
    }

}
