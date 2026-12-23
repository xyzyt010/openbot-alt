//! ob-core — shared brain of OpenBot Alt.
//!
//! Mirrors nightly-labs/openbot's architecture (local-first daemon/host,
//! per-agent harness sessions, FIFO queues, managed CLI runtimes, live model
//! catalogues, cloudflare/tailscale reachability) reimplemented in Rust.
//! See `docs/research-openbot-backend.md`.

pub mod acp;
pub mod auth;
pub mod bloub;
pub mod dotscope;
pub mod config;
pub mod harness;
pub mod muse;
pub mod protocol;
pub mod runner;
pub mod secrets;
pub mod stats;
pub mod store;
pub mod tunnel;
pub mod usage;

pub use config::Config;
pub use harness::{HarnessId, HarnessInfo, HarnessRegistry, ModelInfo};
pub use protocol::*;
pub use secrets::SecretStore;

/// Platform key in the style of openbot's `native-runtime.lock.json`
/// (`linux-x64`, `win32-x64`, `darwin-arm64`, …).
pub fn platform_key() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("windows", "x86_64") => "win32-x64",
        ("windows", "aarch64") => "win32-arm64",
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", "x86_64") => "darwin-x64",
        _ => "linux-x64",
    }
}

pub fn data_dir() -> std::path::PathBuf {
    directories::ProjectDirs::from("run", "openbot-alt", "openbot-alt")
        .map(|d| d.data_dir().to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from(".openbot-alt"))
}

/// Single-instance guard: exclusive file lock on `<data_dir>/<name>.lock`.
/// Returns the held file on success (keep it alive for the process lifetime);
/// `None` means another instance is already running.
pub fn instance_lock(name: &str) -> Option<std::fs::File> {
    use fs2::FileExt;
    let dir = data_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let mut f = std::fs::OpenOptions::new().create(true).write(true)
        .open(dir.join(format!("{name}.lock"))).ok()?;
    f.try_lock_exclusive().ok()?;
    Some(f)
}

pub fn config_dir() -> std::path::PathBuf {
    directories::ProjectDirs::from("run", "openbot-alt", "openbot-alt")
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from(".openbot-alt/config"))
}
