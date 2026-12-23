//! Harness registry — mirrors and extends OpenBot's provider recognition.
//!
//! Every provider resolves its CLI as (1) `OPENBOT_<X>_PATH` env override,
//! (2) its managed download in the app data dir, (3) system CLI on PATH
//! (plus well-known user install folders). Versions are probed with
//! `--version`, model catalogues are pulled live from each harness where
//! possible and carry reasoning-effort / context metadata.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct HarnessId(pub String);
impl std::fmt::Display for HarnessId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{}", self.0) }
}
impl From<&str> for HarnessId {
    fn from(s: &str) -> Self { Self(s.into()) }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessKind {
    /// Codex app-server JSON-RPC / `codex exec`
    CodexAppServer,
    /// Generic Agent Client Protocol (JSON-RPC stdio)
    Acp,
    /// CLI prompt (`opencode run`, `claude -p`, `pi -p`, …)
    Cli,
    /// Muse Code MSP protocol (`muse serve`)
    Muse,
    /// T3 Code server CLI integration (`t3 thread …`)
    T3Code,
    /// OpenAI-compatible HTTP endpoint (custom endpoint / Ollama / LM Studio)
    OpenAiCompat,
}

#[derive(Debug, Clone)]
pub struct HarnessDef {
    pub id: &'static str,
    pub name: &'static str,
    pub kind: HarnessKind,
    pub binaries: &'static [&'static str],
    pub env_overrides: &'static [&'static str],
    pub version_args: &'static [&'static str],
    /// ACP server invocation if kind==Acp (for grok etc. we compute args in
    /// `harness_args` when env/paths matter).
    pub acp_args: &'static [&'static str],
    pub install: InstallSource,
    pub github_repo: Option<&'static str>,
    pub npm_package: Option<&'static str>,
    /// Provider id when this harness runs through another CLI (Pi key-only
    /// providers: deepseek/openrouter/inception → `pi`).
    pub cli_provider: Option<&'static str>,
    pub default_model: &'static str,
    /// curated fallback models (used only when live pull fails; marked source=curated)
    pub fallback_models: &'static [&'static str],
    pub description: &'static str,
    pub sign_in_hint: &'static str,
    pub instruction_files: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InstallSource { GithubRelease, Npm, Script, Manual }

const PI_OVERRIDES: &[&str] = &["OPENBOT_DEEPSEEK_PATH", "OPENBOT_ALT_DEEPSEEK_PATH", "OPENBOT_PI_PATH", "OPENBOT_ALT_PI_PATH"];
const PI_BIN: &[&str] = &["pi"];

pub const HARNESSES: &[HarnessDef] = &[
    HarnessDef {
        id: "claude", name: "Claude Code", kind: HarnessKind::Cli,
        binaries: &["claude"], env_overrides: &["OPENBOT_CLAUDE_PATH", "OPENBOT_ALT_CLAUDE_PATH"],
        version_args: &["--version"], acp_args: &[],
        install: InstallSource::Npm, github_repo: None, npm_package: Some("@anthropic-ai/claude-code"),
        cli_provider: None, default_model: "claude-haiku-5-5",
        fallback_models: &["claude-haiku-5-5", "claude-sonnet-5", "claude-opus-5", "claude-opus-5-5", "claude-fable-5", "claude-sonnet-4-5", "claude-opus-4-1"],
        description: "Claude Code CLI — agentic coding with Anthropic models.",
        sign_in_hint: "Sign in with Claude (browser + pasted code) or add an Anthropic API key.",
        instruction_files: &["CLAUDE.md"],
    },
    HarnessDef {
        id: "codex", name: "Codex", kind: HarnessKind::CodexAppServer,
        binaries: &["codex"], env_overrides: &["OPENBOT_CODEX_PATH", "OPENBOT_ALT_CODEX_PATH"],
        version_args: &["--version"], acp_args: &[],
        install: InstallSource::GithubRelease, github_repo: Some("openai/codex"), npm_package: Some("@openai/codex"),
        cli_provider: None, default_model: "gpt-6.3-astra",
        fallback_models: &["gpt-6.3-astra", "gpt-6-luna", "gpt-5.6-luna", "gpt-5.6-terra", "gpt-5.6-sol", "gpt-5-codex", "gpt-5"],
        description: "OpenAI Codex CLI — ChatGPT or API-key coding agent.",
        sign_in_hint: "Sign in with ChatGPT (device code or browser), or add an OpenAI API key.",
        instruction_files: &["AGENTS.md"],
    },
    HarnessDef {
        id: "opencode", name: "OpenCode", kind: HarnessKind::Cli,
        binaries: &["opencode"], env_overrides: &["OPENBOT_OPENCODE_PATH", "OPENBOT_ALT_OPENCODE_PATH"],
        version_args: &["--version"], acp_args: &["acp"],
        install: InstallSource::GithubRelease, github_repo: Some("anomalyco/opencode"), npm_package: Some("opencode-ai"),
        cli_provider: None, default_model: "",
        fallback_models: &["opencode/big-pickle", "opencode/deepseek-v4.1-flash-free", "opencode/flint-v1.1-free", "opencode/hy4-flash-free", "opencode/iceman-free", "opencode/mimo-v2.6-flash-free", "opencode/muse-ember-1.1-free", "opencode/nemotron-3.5-lightning-free", "opencode/nemotron-3.5-super-vl-free", "opencode/subq-savant-1.4-free", "opencode/beam-free"],
        description: "OpenCode CLI — free models require no account; connect accounts or provider keys.",
        sign_in_hint: "Free models work without an account. Sign in to an OpenCode account or add a provider API key.",
        instruction_files: &["AGENTS.md"],
    },
    HarnessDef {
        id: "pi", name: "Pi", kind: HarnessKind::Cli,
        binaries: PI_BIN, env_overrides: &["OPENBOT_PI_PATH", "OPENBOT_ALT_PI_PATH"],
        version_args: &["--version"], acp_args: &[],
        install: InstallSource::GithubRelease, github_repo: Some("earendil-works/pi"), npm_package: Some("@mariozechner/pi-coding-agent"),
        cli_provider: None, default_model: "",
        fallback_models: &[],
        description: "Pi coding agent — multi-provider harness with OAuth and API-key sign-in.",
        sign_in_hint: "Sign in to a provider with Pi (OAuth/device) or save a provider API key.",
        instruction_files: &["AGENTS.md", "CLAUDE.md"],
    },
    HarnessDef {
        id: "grok", name: "Grok Build", kind: HarnessKind::Acp,
        binaries: &["grok"], env_overrides: &["OPENBOT_GROK_PATH", "OPENBOT_ALT_GROK_PATH"],
        version_args: &["--version"], acp_args: &["--no-auto-update", "--permission-mode", "default", "agent", "stdio"],
        install: InstallSource::Script, github_repo: None, npm_package: None,
        cli_provider: None, default_model: "grok-4.7",
        fallback_models: &["grok-4.7", "grok-4", "grok-code-fast-1"],
        description: "xAI Grok CLI — ACP agent over stdio.",
        sign_in_hint: "Sign in with xAI (device code or browser), or add an XAI_API_KEY.",
        instruction_files: &[],
    },
    HarnessDef {
        id: "muse", name: "Muse Code", kind: HarnessKind::Muse,
        binaries: &["muse"], env_overrides: &["OPENBOT_MUSE_PATH", "OPENBOT_ALT_MUSE_PATH"],
        version_args: &["--version"], acp_args: &[],
        install: InstallSource::Manual, github_repo: None, npm_package: None,
        cli_provider: None, default_model: "",
        fallback_models: &["muse-spark-1.3", "muse-wonder-1.0", "muse-ember-1.1"],
        description: "Meta Muse Code CLI — device-code sign-in with Meta account or API key.",
        sign_in_hint: "Sign in with Meta (device code) or add a Meta API key.",
        instruction_files: &["AGENTS.md"],
    },
    HarnessDef {
        id: "deepseek", name: "DeepSeek", kind: HarnessKind::Cli,
        binaries: PI_BIN, env_overrides: PI_OVERRIDES,
        version_args: &["--version"], acp_args: &[],
        install: InstallSource::Manual, github_repo: None, npm_package: None,
        cli_provider: Some("pi"), default_model: "deepseek-v4-pro",
        fallback_models: &["deepseek-v4-pro", "deepseek-v4-flash", "deepseek-chat", "deepseek-reasoner"],
        description: "DeepSeek models run through the Pi CLI with a DeepSeek API key.",
        sign_in_hint: "Add a DeepSeek API key (saved for Pi) or run `pi auth login deepseek`.",
        instruction_files: &["AGENTS.md", "CLAUDE.md"],
    },
    HarnessDef {
        id: "openrouter", name: "OpenRouter", kind: HarnessKind::Cli,
        binaries: PI_BIN, env_overrides: &["OPENBOT_OPENROUTER_PATH", "OPENBOT_ALT_OPENROUTER_PATH", "OPENBOT_PI_PATH", "OPENBOT_ALT_PI_PATH"],
        version_args: &["--version"], acp_args: &[],
        install: InstallSource::Manual, github_repo: None, npm_package: None,
        cli_provider: Some("pi"), default_model: "anthropic/claude-sonnet-5.5",
        fallback_models: &["anthropic/claude-sonnet-5.5", "anthropic/claude-opus-5.5", "openai/gpt-6.3-astra", "deepseek/deepseek-v4-pro"],
        description: "OpenRouter models run through the Pi CLI with an OpenRouter API key.",
        sign_in_hint: "Add an OpenRouter API key or sign in through Pi.",
        instruction_files: &["AGENTS.md", "CLAUDE.md"],
    },
    HarnessDef {
        id: "inception", name: "Inception", kind: HarnessKind::Cli,
        binaries: PI_BIN, env_overrides: &["OPENBOT_INCEPTION_PATH", "OPENBOT_ALT_INCEPTION_PATH", "OPENBOT_PI_PATH", "OPENBOT_ALT_PI_PATH"],
        version_args: &["--version"], acp_args: &[],
        install: InstallSource::Manual, github_repo: None, npm_package: None,
        cli_provider: Some("pi"), default_model: "mercury-3",
        fallback_models: &["mercury-3", "mercury-2.5", "mercury-2"],
        description: "Inception Mercury models run through the Pi CLI with an Inception API key.",
        sign_in_hint: "Add an Inception API key (saved for Pi).",
        instruction_files: &["AGENTS.md", "CLAUDE.md"],
    },
    HarnessDef {
        id: "antigravity", name: "Gemini (Antigravity)", kind: HarnessKind::Acp,
        binaries: &["antigravity"], env_overrides: &["OPENBOT_ANTIGRAVITY_PATH", "OPENBOT_ALT_GEMINI_PATH"],
        version_args: &["--version"], acp_args: &[],
        install: InstallSource::GithubRelease, github_repo: Some("google-antigravity/antigravity-cli"), npm_package: None,
        cli_provider: None, default_model: "gemini-4-neon",
        fallback_models: &["gemini-4-neon", "gemini-4-argon", "gemini-4-hydrogen", "gemini-4-carbon", "gemini-3-flash"],
        description: "Google Gemini through the Antigravity CLI (ACP).",
        sign_in_hint: "Sign in with Google or add a Gemini API key.",
        instruction_files: &["AGENTS.md"],
    },
    HarnessDef {
        id: "cursor", name: "Cursor CLI", kind: HarnessKind::Acp,
        binaries: &["cursor-agent"], env_overrides: &["OPENBOT_CURSOR_PATH", "OPENBOT_ALT_CURSOR_PATH"],
        version_args: &["--version"], acp_args: &["acp"],
        install: InstallSource::Script, github_repo: None, npm_package: None,
        cli_provider: None, default_model: "",
        fallback_models: &["auto"],
        description: "Cursor coding agent CLI (ACP).",
        sign_in_hint: "Sign in with Cursor in the browser or add a CURSOR_API_KEY.",
        instruction_files: &["AGENTS.md"],
    },
    HarnessDef {
        id: "cline", name: "Cline CLI", kind: HarnessKind::Acp,
        binaries: &["cline"], env_overrides: &["OPENBOT_CLINE_PATH", "OPENBOT_ALT_CLINE_PATH"],
        version_args: &["--version"], acp_args: &["--acp"],
        install: InstallSource::Npm, github_repo: None, npm_package: Some("cline"),
        cli_provider: None, default_model: "",
        fallback_models: &[],
        description: "Cline coding agent CLI (ACP).",
        sign_in_hint: "Sign in with Cline (device code).",
        instruction_files: &["AGENTS.md"],
    },
    HarnessDef {
        id: "kimi", name: "Kimi Code", kind: HarnessKind::Acp,
        binaries: &["kimi"], env_overrides: &["OPENBOT_KIMI_PATH", "OPENBOT_ALT_KIMI_PATH"],
        version_args: &["--version"], acp_args: &["acp"],
        install: InstallSource::GithubRelease, github_repo: Some("MoonshotAI/kimi-cli"), npm_package: None,
        cli_provider: None, default_model: "",
        fallback_models: &["kimi-k2"],
        description: "Moonshot Kimi Code CLI (ACP).",
        sign_in_hint: "Sign in with Kimi (device code).",
        instruction_files: &["AGENTS.md"],
    },
    HarnessDef {
        id: "devin", name: "Devin CLI", kind: HarnessKind::Acp,
        binaries: &["devin"], env_overrides: &["OPENBOT_DEVIN_PATH", "OPENBOT_ALT_DEVIN_PATH"],
        version_args: &["--version"], acp_args: &["acp"],
        install: InstallSource::Manual, github_repo: None, npm_package: None,
        cli_provider: None, default_model: "",
        fallback_models: &[],
        description: "Devin CLI agent (ACP).",
        sign_in_hint: "Sign in with Devin in the browser.",
        instruction_files: &["AGENTS.md"],
    },
    HarnessDef {
        id: "copilot", name: "GitHub Copilot", kind: HarnessKind::Acp,
        binaries: &["copilot"], env_overrides: &["OPENBOT_COPILOT_PATH", "OPENBOT_ALT_COPILOT_PATH"],
        version_args: &["--version"], acp_args: &["--acp", "--no-auto-update"],
        install: InstallSource::GithubRelease, github_repo: Some("github/copilot-cli"), npm_package: None,
        cli_provider: None, default_model: "",
        fallback_models: &[],
        description: "GitHub Copilot CLI (ACP).",
        sign_in_hint: "Sign in with GitHub Copilot in the browser or via device code.",
        instruction_files: &["AGENTS.md"],
    },
    HarnessDef {
        id: "mistral", name: "Mistral Vibe", kind: HarnessKind::Acp,
        binaries: &["vibe-acp", "mistral-vibe"], env_overrides: &["OPENBOT_MISTRAL_PATH", "OPENBOT_ALT_MISTRAL_PATH"],
        version_args: &["--version"], acp_args: &[],
        install: InstallSource::GithubRelease, github_repo: Some("mistralai/mistral-vibe"), npm_package: None,
        cli_provider: None, default_model: "",
        fallback_models: &["mistral-medium-3.5"],
        description: "Mistral Vibe ACP agent.",
        sign_in_hint: "Sign in with Mistral in the browser.",
        instruction_files: &["AGENTS.md"],
    },
    HarnessDef {
        id: "hermes", name: "Hermes Agent", kind: HarnessKind::Acp,
        binaries: &["hermes"], env_overrides: &["OPENBOT_HERMES_PATH", "OPENBOT_ALT_HERMES_PATH"],
        version_args: &["--version"], acp_args: &["acp"],
        install: InstallSource::Script, github_repo: None, npm_package: None,
        cli_provider: None, default_model: "",
        fallback_models: &[],
        description: "Nous Research Hermes Agent (ACP).",
        sign_in_hint: "Sign in with Nous Portal (device code) via `hermes auth add nous`.",
        instruction_files: &["AGENTS.md"],
    },
    HarnessDef {
        id: "t3code", name: "T3 Code", kind: HarnessKind::T3Code,
        binaries: &["t3"], env_overrides: &["OPENBOT_T3CODE_PATH", "OPENBOT_ALT_T3CODE_PATH"],
        version_args: &["--version"], acp_args: &[],
        install: InstallSource::Script, github_repo: None, npm_package: None,
        cli_provider: None, default_model: "",
        fallback_models: &[],
        description: "Delegate turns to the local T3 Code server and its configured providers.",
        sign_in_hint: "Uses the running T3 Code server and its signed-in providers.",
        instruction_files: &["AGENTS.md"],
    },
    HarnessDef {
        id: "ollama", name: "Ollama (local)", kind: HarnessKind::OpenAiCompat,
        binaries: &["ollama"], env_overrides: &["OPENBOT_ALT_OLLAMA_PATH", "OPENBOT_OLLAMA_PATH"],
        version_args: &["--version"], acp_args: &[],
        install: InstallSource::Manual, github_repo: Some("ollama/ollama"), npm_package: None,
        cli_provider: None, default_model: "",
        fallback_models: &[],
        description: "Local models served by Ollama on port 11434.",
        sign_in_hint: "Run `ollama serve` (http://127.0.0.1:11434).",
        instruction_files: &["AGENTS.md"],
    },
    HarnessDef {
        id: "lmstudio", name: "LM Studio (local)", kind: HarnessKind::OpenAiCompat,
        binaries: &[], env_overrides: &[],
        version_args: &[], acp_args: &[],
        install: InstallSource::Manual, github_repo: None, npm_package: None,
        cli_provider: None, default_model: "",
        fallback_models: &[],
        description: "Local models served by LM Studio on port 1234.",
        sign_in_hint: "Start the LM Studio server (http://127.0.0.1:1234).",
        instruction_files: &["AGENTS.md"],
    },
];

/// Resolve provider aliases used by older agents/settings.
pub fn normalize_harness_id(id: &str) -> &str {
    match id {
        "gemini" | "antigravity-cli" => "antigravity",
        "claude-code" => "claude",
        "grok-build" | "grok-cli" => "grok",
        "muse-code" => "muse",
        "openai-compat" => "ollama",
        "t3" | "t3-code" => "t3code",
        "openai" => "codex",
        "anthropic" => "claude",
        other => other,
    }
}

pub fn harness_def(id: &str) -> Option<&'static HarnessDef> {
    let id = normalize_harness_id(id);
    HARNESSES.iter().find(|h| h.id == id)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessInfo {
    pub id: String,
    pub name: String,
    pub kind: HarnessKind,
    pub installed: bool,
    pub source: String, // env-override|managed|system|not-installed
    pub binary_path: Option<String>,
    pub version: Option<String>,
    pub managed_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub installable: bool,
    pub sign_in_hint: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub cli_provider: Option<String>,
    #[serde(default)]
    pub instruction_files: Vec<String>,
    #[serde(default)]
    pub auth: crate::protocol::HarnessAuthState,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ModelInfo {
    pub harness_id: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub is_free: bool,
    #[serde(default)]
    pub source: String, // live:<method>|curated-fallback
    #[serde(default)]
    pub fetched_at: i64,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub max_output: Option<u64>,
    #[serde(default)]
    pub auto_compact_threshold: Option<u64>,
    #[serde(default)]
    pub reasoning_efforts: Vec<String>,
    #[serde(default)]
    pub default_reasoning_effort: String,
    #[serde(default = "default_true")]
    pub reasoning_effort_configurable: bool,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub is_default: bool,
}

fn default_true() -> bool { true }

/// Provider-agnostic model row returned by live ACP/Codex probes.
#[derive(Debug, Clone, Default)]
pub struct CatalogModel {
    pub id: String,
    pub name: String,
    pub description: String,
    pub reasoning_efforts: Vec<String>,
    pub default_effort: String,
    pub is_default: bool,
    pub context_window: Option<u64>,
    pub max_output: Option<u64>,
    pub auto_compact_threshold: Option<u64>,
    pub vision: bool,
}

pub fn runtimes_dir() -> PathBuf { crate::data_dir().join("runtimes") }
pub fn managed_binary(id: &str, exe: &str) -> PathBuf { runtimes_dir().join(id).join("bin").join(exe) }

pub fn which(binary: &str) -> Option<PathBuf> {
    if binary.contains('/') || binary.contains('\\') {
        let p = PathBuf::from(binary);
        return if p.exists() { Some(p) } else { None };
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let mut cand = dir.join(binary);
        if cand.exists() { return Some(cand); }
        if cfg!(windows) {
            for ext in [".exe", ".cmd", ".bat"] {
                cand.set_extension(ext.trim_start_matches('.'));
                if cand.exists() { return Some(cand); }
                cand = dir.join(binary);
            }
        }
    }
    // Common user install folders (OpenBot's POSIX fallback list).
    let home = directories::UserDirs::new().map(|u| u.home_dir().to_path_buf());
    if let Some(h) = home {
        for sub in [
            ".local/bin", ".opencode/bin", ".claude/local", ".grok/bin", ".kimi-code/bin",
            ".npm-global/bin", ".volta/bin", ".bun/bin", ".pi/agent/bin", ".config/opencode/bin",
            "bin", ".cargo/bin",
        ] {
            let cand = h.join(sub).join(binary);
            if cand.exists() { return Some(cand); }
        }
    }
    for dir in ["/usr/local/bin", "/usr/bin", "/opt/homebrew/bin"] {
        let cand = Path::new(dir).join(binary);
        if cand.exists() { return Some(cand); }
    }
    None
}

pub async fn run_capture(bin: &Path, args: &[&str], timeout: Duration) -> anyhow::Result<String> {
    let out = tokio::time::timeout(timeout, Command::new(bin).args(args)
        .stdin(Stdio::null()).stderr(Stdio::piped()).output()).await
        .map_err(|_| anyhow::anyhow!("timeout running {bin:?} {args:?}"))??;
    let mut s = String::from_utf8_lossy(&out.stdout).to_string();
    if s.trim().is_empty() { s = String::from_utf8_lossy(&out.stderr).to_string(); }
    Ok(s)
}

/// Run a command with extra environment variables and capture stdout/stderr.
pub async fn run_capture_env(bin: &Path, args: &[String], env: &[(String, String)], timeout: Duration) -> anyhow::Result<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (k, v) in env { cmd.env(k, v); }
    let out = tokio::time::timeout(timeout, cmd.output()).await
        .map_err(|_| anyhow::anyhow!("timeout running {bin:?}"))??;
    let mut s = String::from_utf8_lossy(&out.stdout).to_string();
    if s.trim().is_empty() { s = String::from_utf8_lossy(&out.stderr).to_string(); }
    Ok(s)
}

pub fn parse_version(text: &str) -> Option<String> {
    for tok in text.split(|c: char| c.is_whitespace() || c == ',' || c == '(') {
        let t = tok.trim().trim_start_matches('v').trim_start_matches('V');
        if let Ok(_v) = semver::Version::parse(t) { return Some(t.to_string()); }
        let parts: Vec<&str> = t.split('.').collect();
        if parts.len() >= 2 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit() || c == '-')) {
            return Some(t.to_string());
        }
    }
    None
}

pub fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let pa = |s: &str| s.trim_start_matches('v').split('-').next().unwrap_or(s).split('.')
        .map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (x, y) = (pa(a), pa(b));
    for i in 0..x.len().max(y.len()) {
        let ord = (*x.get(i).unwrap_or(&0)).cmp(y.get(i).unwrap_or(&0));
        if ord != std::cmp::Ordering::Equal { return ord; }
    }
    std::cmp::Ordering::Equal
}

pub struct HarnessRegistry {
    pub custom: Vec<crate::config::CustomAcpAgent>,
    client: reqwest::Client,
}

impl HarnessRegistry {
    pub fn new(custom: Vec<crate::config::CustomAcpAgent>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .user_agent("openbot-alt/0.1")
            .build().unwrap_or_default();
        Self { custom, client }
    }

    /// Resolve per openbot precedence: env override > managed > system PATH.
    pub fn resolve(&self, def: &HarnessDef) -> (Option<PathBuf>, String) {
        for var in def.env_overrides {
            if let Ok(p) = std::env::var(var) {
                if !p.is_empty() { return (Some(PathBuf::from(p)), "env-override".into()); }
            }
        }
        for bin in def.binaries {
            let cand = managed_binary(def.id, bin);
            let cand_exe = if cfg!(windows) { cand.with_extension("exe") } else { cand };
            if cand_exe.exists() { return (Some(cand_exe), "managed".into()); }
        }
        // Upstream parity: Antigravity is NEVER resolved from PATH — the
        // `antigravity` command on PATH is the editor app.
        if def.id == "gemini" || def.id == "antigravity" { return (None, "not-installed".into()); }
        for bin in def.binaries {
            if let Some(p) = which(bin) { return (Some(p), "system".into()); }
        }
        (None, "not-installed".into())
    }

    pub async fn detect_one(&self, def: &HarnessDef) -> HarnessInfo {
        let (path, source) = self.resolve(def);
        let mut version = None;
        let mut managed_version = None;
        if let Some(p) = &path {
            if source == "managed" {
                let rec = managed_binary(def.id, def.binaries.first().cloned().unwrap_or(def.id))
                    .parent().and_then(|b| b.parent()).map(|d| d.join("openbot-install.json"));
                if let Some(rec) = rec {
                    if let Ok(s) = std::fs::read_to_string(&rec) {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
                            managed_version = v.get("version").and_then(|x| x.as_str()).map(|s| s.to_string());
                        }
                    }
                }
            }
            if def.id == "hermes" {
                if let Ok(out) = run_capture(p, &["acp", "--version"], Duration::from_secs(5)).await {
                    version = parse_version(&out);
                }
            }
            if version.is_none() && !def.version_args.is_empty() {
                if let Ok(out) = run_capture(p, def.version_args, Duration::from_secs(5)).await {
                    version = parse_version(&out);
                }
            }
        }
        if version.is_none() { version = managed_version.clone(); }
        HarnessInfo {
            id: def.id.into(), name: def.name.into(), kind: def.kind,
            installed: path.is_some(), source,
            binary_path: path.map(|p| p.to_string_lossy().into_owned()),
            version, managed_version, latest_version: None, update_available: false,
            installable: def.github_repo.is_some() || def.npm_package.is_some(),
            sign_in_hint: def.sign_in_hint.into(),
            description: def.description.into(),
            default_model: def.default_model.into(),
            cli_provider: def.cli_provider.map(|s| s.to_string()),
            instruction_files: def.instruction_files.iter().map(|s| s.to_string()).collect(),
            auth: crate::protocol::HarnessAuthState::default(),
        }
    }

    pub async fn detect_all(&self) -> Vec<HarnessInfo> {
        let mut out = futures_util::future::join_all(HARNESSES.iter().map(|d| self.detect_one(d))).await;
        for c in &self.custom {
            let path = which(&c.command);
            out.push(HarnessInfo {
                id: c.id.clone(), name: c.name.clone(), kind: HarnessKind::Acp,
                installed: path.is_some(), source: "custom-acp".into(),
                binary_path: path.map(|p| p.to_string_lossy().into_owned()),
                version: None, managed_version: None, latest_version: None, update_available: false,
                installable: false, sign_in_hint: "Sign in with the agent's own command.".into(),
                description: "Custom ACP agent.".into(), default_model: String::new(),
                cli_provider: None, instruction_files: Vec::new(),
                auth: crate::protocol::HarnessAuthState::default(),
            });
        }
        out
    }

    pub async fn latest_version(&self, def: &HarnessDef) -> Option<String> {
        if let Some(repo) = def.github_repo {
            let url = format!("https://api.github.com/repos/{repo}/releases/latest");
            if let Ok(r) = self.client.get(&url).send().await {
                if let Ok(resp) = r.json::<serde_json::Value>().await {
                    if let Some(tag) = resp.get("tag_name").and_then(|t| t.as_str()) {
                        return Some(tag.trim_start_matches('v').to_string());
                    }
                }
            }
        }
        if let Some(pkg) = def.npm_package {
            let url = format!("https://registry.npmjs.org/{pkg}/latest");
            if let Ok(r) = self.client.get(&url).send().await {
                if let Ok(resp) = r.json::<serde_json::Value>().await {
                    if let Some(v) = resp.get("version").and_then(|t| t.as_str()) { return Some(v.to_string()); }
                }
            }
        }
        None
    }

    pub async fn check_update(&self, id: &str) -> anyhow::Result<HarnessInfo> {
        let def = harness_def(id).ok_or_else(|| anyhow::anyhow!("unknown harness {id}"))?;
        let mut info = self.detect_one(def).await;
        info.latest_version = self.latest_version(def).await;
        if let (Some(cur), Some(latest)) = (&info.version, &info.latest_version) {
            info.update_available = version_cmp(latest, cur) == std::cmp::Ordering::Greater;
        }
        Ok(info)
    }
}

// ---------- model helpers ----------

/// Environment variable carrying the API key for a harness.
pub fn key_env_for(harness: &str) -> &'static str {
    match crate::harness::normalize_harness_id(harness) {
        "deepseek" => "DEEPSEEK_API_KEY",
        "openrouter" => "OPENROUTER_API_KEY",
        "inception" => "INCEPTION_API_KEY",
        "codex" => "OPENAI_API_KEY",
        "claude" => "ANTHROPIC_API_KEY",
        "grok" => "XAI_API_KEY",
        "antigravity" => "GEMINI_API_KEY",
        "cursor" => "CURSOR_API_KEY",
        "mistral" => "MISTRAL_API_KEY",
        "muse" => "META_API_KEY",
        "opencode" => "OPENCODE_API_KEY",
        _ => "OPENBOT_ALT_API_KEY",
    }
}

pub fn now_ts() -> i64 { chrono::Utc::now().timestamp() }

pub fn parse_size(s: &str) -> Option<u64> {
    let t = s.trim();
    if t.is_empty() { return None; }
    let (num, mult) = match t.chars().last()? {
        'K' | 'k' => (&t[..t.len() - 1], 1024u64),
        'M' | 'm' => (&t[..t.len() - 1], 1024u64 * 1024),
        'B' | 'b' => (&t[..t.len() - 1], 1u64),
        _ => (t, 1u64),
    };
    num.trim().parse::<f64>().ok().map(|n| (n * mult as f64) as u64)
}

pub fn pretty_model_name(id: &str) -> String {
    // claude-opus-5-5[1m] -> "Claude Opus 5.5 (1M context)"
    let lower = id.trim().to_lowercase();
    if let Some(rest) = lower.strip_prefix("claude-") {
        let mut parts: Vec<&str> = rest.split('-').collect();
        let mut variant = None;
        if let Some(last) = parts.last() {
            if let Some((base, v)) = last.split_once('[') {
                *parts.last_mut().unwrap() = base;
                variant = Some(v.trim_end_matches(']').to_uppercase());
            }
        }
        if let Some(family) = parts.first().copied() {
            let version: Vec<&str> = parts[1..].iter().filter(|p| p.chars().all(|c| c.is_ascii_digit())).copied().collect();
            if !version.is_empty() {
                let fam = format!("{}{}", family[..1].to_uppercase(), &family[1..]);
                let name = format!("Claude {fam} {}", version.join("."));
                return match variant { Some(v) => format!("{name} ({v} context)"), None => name };
            }
        }
    }
    if let Some(rest) = id.strip_prefix("gpt-") {
        let parts: Vec<&str> = rest.split('-').collect();
        let mut out = String::from("GPT-");
        out.push_str(&parts.iter().map(|p| {
            let mut c = p.chars();
            match c.next() { Some(f) => format!("{}{}", f.to_uppercase(), c.as_str()), None => String::new() }
        }).collect::<Vec<_>>().join(" "));
        return out;
    }
    // opencode/<name> or provider/model: keep tail pretty-ish
    if let Some(tail) = id.rsplit('/').next() {
        if tail != id {
            return tail.replace(['-', '_'], " ").split_whitespace()
                .map(|w| { let mut c = w.chars(); match c.next() { Some(f) => format!("{}{}", f.to_uppercase(), c.as_str()), None => String::new() } })
                .collect::<Vec<_>>().join(" ");
        }
    }
    id.to_string()
}

pub fn base_model(id: &str, harness: &str, source: &str) -> ModelInfo {
    let provider = id.split('/').next().filter(|_| id.contains('/')).map(|s| s.to_string());
    let lower = id.to_lowercase();
    let is_free = lower.contains("free") || (harness == "opencode" && lower.starts_with("opencode/"));
    ModelInfo {
        harness_id: harness.into(), id: id.into(), name: pretty_model_name(id), provider,
        is_free, source: source.into(), fetched_at: now_ts(),
        description: String::new(), context_window: None, max_output: None, auto_compact_threshold: None,
        reasoning_efforts: Vec::new(), default_reasoning_effort: "medium".into(),
        reasoning_effort_configurable: true, vision: false, is_default: false,
    }
}

/// Curated metadata mirroring OpenBot's fallback model table.
pub fn fallback_models(harness: &str) -> Vec<ModelInfo> {
    let ts = now_ts();
    let mk = |id: &str, name: &str, desc: &str, default_effort: &str, efforts: &[&str], extra: Option<(u64, u64)>| -> ModelInfo {
        let mut m = base_model(id, harness, "curated-fallback");
        m.name = name.into();
        m.description = desc.into();
        m.default_reasoning_effort = default_effort.into();
        m.reasoning_efforts = efforts.iter().map(|s| s.to_string()).collect();
        m.reasoning_effort_configurable = m.reasoning_efforts.len() > 1;
        if let Some((ctx, out)) = extra { m.context_window = Some(ctx); m.max_output = Some(out); }
        m.fetched_at = ts;
        m
    };
    let mut out = match harness {
        "codex" => vec![
            mk("gpt-6.3-astra", "GPT-6.3 Astra", "Most capable and intuitive model.", "medium", &["low", "medium", "high", "xhigh", "max", "ultra"], None),
            mk("gpt-6-luna", "GPT-6 Luna", "Fast and efficient for everyday agent work.", "low", &["low", "medium", "high", "xhigh", "max"], None),
            mk("gpt-5.6-luna", "GPT-5.6 Luna", "Older fast and efficient model.", "medium", &["low", "medium", "high", "xhigh", "max"], None),
            mk("gpt-5.6-terra", "GPT-5.6 Terra", "Balanced speed and capability for involved tasks.", "medium", &["low", "medium", "high", "xhigh", "max", "ultra"], None),
            mk("gpt-5.6-sol", "GPT-5.6 Sol", "Most capable for complex, long-running work.", "medium", &["low", "medium", "high", "xhigh", "max", "ultra"], None),
            mk("gpt-5-codex", "GPT-5 Codex", "Older Codex coding model.", "medium", &["low", "medium", "high"], None),
            mk("gpt-5", "GPT-5", "General-purpose GPT-5 model.", "medium", &["low", "medium", "high"], None),
        ],
        "claude" => vec![
            mk("claude-haiku-5-5", "Claude Haiku 5.5", "Fast Claude model for everyday agent work.", "medium", &["medium"], None),
            mk("claude-sonnet-5", "Claude Sonnet 5", "Balanced Claude model for general agent work.", "high", &["low", "medium", "high", "xhigh", "max"], None),
            mk("claude-opus-5", "Claude Opus 5", "Most capable Claude model for complex work.", "high", &["low", "medium", "high", "xhigh", "max"], None),
            mk("claude-opus-5-5", "Claude Opus 5.5", "Most capable Claude model for complex work.", "high", &["low", "medium", "high", "xhigh", "max"], None),
            mk("claude-fable-5", "Claude Fable 5", "Fast Claude model for everyday agent work.", "high", &["low", "medium", "high", "xhigh", "max"], None),
            mk("claude-sonnet-4-5", "Claude Sonnet 4.5", "Previous generation balanced Claude model.", "high", &["low", "medium", "high"], None),
            mk("claude-opus-4-1", "Claude Opus 4.1", "Previous generation Claude Opus model.", "high", &["low", "medium", "high"], None),
        ],
        "opencode" => vec![
            mk("opencode/big-pickle", "Big Pickle", "Free OpenCode model.", "medium", &[], Some((200_000, 32_000))),
            mk("opencode/deepseek-v4.1-flash-free", "DeepSeek V4.1 Flash Free", "Free OpenCode model.", "high", &["low", "high", "max"], Some((200_000, 32_000))),
            mk("opencode/flint-v1.1-free", "Flint V1.1 Free", "Free OpenCode model.", "medium", &[], Some((262_144, 262_144))),
            mk("opencode/hy4-flash-free", "HY4 Flash Free", "Free OpenCode model.", "high", &["none", "high"], Some((1_048_576, 65_536))),
            mk("opencode/iceman-free", "Iceman Free", "Free OpenCode model.", "medium", &[], Some((262_144, 131_072))),
            mk("opencode/mimo-v2.6-flash-free", "MiMo V2.6 Flash Free", "Free OpenCode model.", "medium", &[], Some((200_000, 32_000))),
            mk("opencode/muse-ember-1.1-free", "Muse Ember 1.1 Free", "Free OpenCode model.", "medium", &["minimal", "low", "medium", "high", "xhigh", "max"], Some((1_048_576, 270_000))),
            mk("opencode/nemotron-3.5-lightning-free", "Nemotron 3.5 Lightning Free", "Free OpenCode model.", "medium", &[], Some((262_144, 262_144))),
            mk("opencode/nemotron-3.5-super-vl-free", "Nemotron 3.5 Super VL Free", "Free OpenCode vision model.", "medium", &[], Some((1_048_576, 131_072))),
            mk("opencode/subq-savant-1.4-free", "SubQ Savant 1.4 Free", "Free OpenCode model.", "medium", &[], Some((4_194_304, 4_194_304))),
            mk("opencode/beam-free", "Beam Free", "Free OpenCode model.", "medium", &[], None),
        ],
        "grok" => vec![
            mk("grok-4.7", "Grok 4.7", "Latest Grok coding model.", "medium", &["low", "medium", "high"], Some((256_000, 32_000))),
            mk("grok-4", "Grok 4", "Grok 4 model.", "medium", &["low", "medium", "high"], None),
            mk("grok-code-fast-1", "Grok Code Fast 1", "Fast coding model.", "low", &["low", "medium", "high"], None),
        ],
        "muse" => vec![
            mk("muse-spark-1.3", "Muse Spark 1.3", "Meta Muse coding model.", "medium", &["minimal", "low", "medium", "high", "xhigh"], Some((1_000_000, 131_072))),
            mk("muse-wonder-1.0", "Muse Wonder 1.0", "Meta Muse large reasoning model.", "medium", &["minimal", "low", "medium", "high", "xhigh", "max"], Some((1_000_000, 131_072))),
            mk("muse-ember-1.1", "Muse Ember 1.1", "Meta Muse fast model.", "medium", &["minimal", "low", "medium", "high", "xhigh", "max"], Some((1_000_000, 270_000))),
        ],
        "deepseek" => vec![
            mk("deepseek-v4-pro", "DeepSeek V4 Pro", "DeepSeek flagship reasoning model.", "medium", &["low", "medium", "high"], Some((1_000_000, 393_216))),
            mk("deepseek-v4-flash", "DeepSeek V4 Flash", "Fast DeepSeek model.", "medium", &["low", "medium", "high"], Some((1_000_000, 943_718))),
            mk("deepseek-chat", "DeepSeek Chat", "General-purpose DeepSeek chat model.", "medium", &["low", "medium", "high"], None),
            mk("deepseek-reasoner", "DeepSeek Reasoner", "DeepSeek reasoning model.", "high", &["low", "medium", "high"], None),
        ],
        "openrouter" => vec![
            mk("anthropic/claude-sonnet-5.5", "Claude Sonnet 5.5", "Anthropic model via OpenRouter.", "high", &["low", "medium", "high", "xhigh", "max"], None),
            mk("anthropic/claude-opus-5.5", "Claude Opus 5.5", "Anthropic model via OpenRouter.", "high", &["low", "medium", "high", "xhigh", "max"], None),
            mk("openai/gpt-6.3-astra", "GPT-6.3 Astra", "OpenAI model via OpenRouter.", "medium", &["low", "medium", "high"], None),
            mk("deepseek/deepseek-v4-pro", "DeepSeek V4 Pro", "DeepSeek model via OpenRouter.", "medium", &["low", "medium", "high"], None),
        ],
        "inception" => vec![
            mk("mercury-3", "Mercury 3", "Inception Mercury 3 diffusion LLM.", "medium", &["minimal", "low", "medium", "high"], Some((1_000_000, 131_072))),
            mk("mercury-2.5", "Mercury 2.5", "Inception Mercury 2.5 diffusion LLM.", "medium", &["minimal", "low", "medium", "high"], Some((260_000, 65_536))),
            mk("mercury-2", "Mercury 2", "Inception Mercury 2 diffusion LLM.", "medium", &["minimal", "low", "medium", "high"], Some((128_000, 50_000))),
        ],
        "antigravity" => vec![
            mk("gemini-4-neon", "Gemini 4 Neon", "Google Gemini coding model.", "high", &["low", "medium", "high", "xhigh"], Some((1_048_576, 65_536))),
            mk("gemini-4-argon", "Gemini 4 Argon", "Google Gemini model.", "high", &["low", "medium", "high"], Some((1_048_576, 65_536))),
            mk("gemini-4-hydrogen", "Gemini 4 Hydrogen", "Google Gemini model.", "high", &["low", "medium", "high", "xhigh"], Some((1_048_576, 65_536))),
            mk("gemini-4-carbon", "Gemini 4 Carbon", "Google Gemini model.", "high", &["low", "medium", "high"], Some((1_048_576, 65_536))),
            mk("gemini-3-flash", "Gemini 3 Flash", "Google Gemini fast model.", "medium", &["minimal", "low", "medium", "high"], Some((1_048_576, 65_536))),
        ],
        "cursor" => vec![mk("auto", "Auto", "Cursor automatic model selection.", "medium", &["medium"], None)],
        "kimi" => vec![mk("kimi-k2", "Kimi K2", "Moonshot Kimi K2 model.", "medium", &["low", "medium", "high"], None)],
        "mistral" => vec![mk("mistral-medium-3.5", "Mistral Medium 3.5", "Mistral medium model.", "medium", &["none", "high"], None)],
        _ => Vec::new(),
    };
    if out.is_empty() {
        if let Some(def) = harness_def(harness) {
            for id in def.fallback_models {
                let mut m = base_model(id, harness, "curated-fallback");
                if harness == "opencode" {
                    m.reasoning_efforts = vec!["low".into(), "medium".into(), "high".into()];
                }
                if m.id == def.default_model { m.is_default = true; }
                out.push(m);
            }
        }
    }
    if let Some(def) = harness_def(harness) {
        if let Some(first) = out.iter_mut().find(|m| m.id == def.default_model) { first.is_default = true; }
    }
    out
}

/// Cached models.dev catalogue (context windows, max output, modalities,
/// reasoning flags for OpenCode / OpenRouter / Pi models). Refreshed daily.
async fn modelsdev_catalog() -> Option<serde_json::Value> {
    let cache = crate::data_dir().join("cache").join("models-dev.json");
    let fresh = cache.metadata().ok().and_then(|m| m.modified().ok())
        .and_then(|t| t.elapsed().ok()).map(|e| e.as_secs() < 86_400).unwrap_or(false);
    if fresh {
        if let Ok(s) = std::fs::read_to_string(&cache) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) { return Some(v); }
        }
    }
    let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).user_agent("openbot-alt").build().ok()?;
    match client.get("https://models.dev/api.json").send().await {
        Ok(r) if r.status().is_success() => {
            if let Ok(v) = r.json::<serde_json::Value>().await {
                if let Some(d) = cache.parent() { let _ = std::fs::create_dir_all(d); }
                let _ = std::fs::write(&cache, serde_json::to_string(&v).unwrap_or_default());
                return Some(v);
            }
            None
        }
        _ => std::fs::read_to_string(&cache).ok().and_then(|s| serde_json::from_str(&s).ok()),
    }
}

fn apply_modelsdev_entry(m: &mut ModelInfo, meta: &serde_json::Value, harness: &str) {
    if let Some(name) = meta.get("name").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        m.name = name.to_string();
    }
    if let Some(desc) = meta.get("description").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        if m.description.is_empty() { m.description = desc.to_string(); }
    }
    if let Some(ctx) = meta.pointer("/limit/context").and_then(|v| v.as_u64()).filter(|v| *v > 0) {
        m.context_window = Some(ctx);
    }
    if let Some(out) = meta.pointer("/limit/output").and_then(|v| v.as_u64()).filter(|v| *v > 0) {
        m.max_output = Some(out);
    }
    if let Some(mods) = meta.pointer("/modalities/input").and_then(|v| v.as_array()) {
        if mods.iter().any(|x| x.as_str() == Some("image")) { m.vision = true; }
    }
    // Exact reasoning options from models.dev when present (`reasoning_options`
    // lists the variant/effort values a model actually accepts). For OpenCode
    // these map directly to `model#variant`; never advertise unsupported
    // variants (OpenCode rejects them with "Variant unavailable").
    let mut option_values: Vec<String> = Vec::new();
    if let Some(opts) = meta.get("reasoning_options").and_then(|v| v.as_array()) {
        for opt in opts {
            if let Some(values) = opt.get("values").and_then(|v| v.as_array()) {
                for v in values {
                    if let Some(s) = v.as_str() {
                        let s = s.trim().to_lowercase();
                        if !s.is_empty() && !option_values.contains(&s) { option_values.push(s); }
                    }
                }
            }
        }
    }
    let reasoning = meta.get("reasoning").and_then(|v| v.as_bool()).unwrap_or(!option_values.is_empty());
    if harness == "opencode" {
        if !option_values.is_empty() {
            m.reasoning_efforts = option_values.clone();
            m.default_reasoning_effort = if option_values.iter().any(|v| v == "medium") { "medium".into() }
                else if option_values.iter().any(|v| v == "high") { "high".into() }
                else if option_values.iter().any(|v| v == "low") { "low".into() }
                else { option_values[0].clone() };
            m.reasoning_effort_configurable = option_values.len() > 1;
        } else {
            // Reasoning happens inside the model, but OpenCode exposes no
            // selectable variant for it (e.g. big-pickle, flint).
            m.reasoning_efforts.clear();
            m.reasoning_effort_configurable = false;
        }
    } else if harness == "pi" {
        if reasoning {
            if m.reasoning_efforts.is_empty() {
                m.reasoning_efforts = vec!["off".into(), "minimal".into(), "low".into(), "medium".into(), "high".into(), "xhigh".into(), "max".into()];
                m.default_reasoning_effort = "medium".into();
                m.reasoning_effort_configurable = true;
            }
        } else {
            m.reasoning_efforts.clear();
            m.reasoning_effort_configurable = false;
        }
    }
}

fn modelsdev_enrich(models: &mut [ModelInfo], catalog: &serde_json::Value, fill_all: bool) {
    for m in models.iter_mut() {
        let mut provider = m.provider.clone().unwrap_or_default();
        let mut key = m.id.clone();
        if provider.is_empty() {
            if let Some((p, rest)) = key.split_once('/') {
                provider = p.to_string();
                key = rest.to_string();
            }
        }
        // Strip the provider prefix from catalogue ids (opencode/<model>,
        // openrouter/<subprovider>/<model>, …). models.dev keys are provider-scoped.
        if let Some(rest) = key.strip_prefix(&format!("{provider}/")) {
            key = rest.to_string();
        }
        let entry = catalog.get(&provider).and_then(|p| p.get("models")).and_then(|ms| ms.as_object())
            .and_then(|obj| obj.get(&key).or_else(|| {
                // OpenRouter ids sometimes carry a leading "~" alias marker.
                key.strip_prefix('~').and_then(|k| obj.get(k))
            }));
        if let Some(meta) = entry {
            let h = m.harness_id.clone();
            if fill_all || m.name.is_empty() || m.name == m.id {
                apply_modelsdev_entry(m, meta, &h);
            } else {
                // Only fill fields the harness itself did not report.
                let mut tmp = m.clone();
                apply_modelsdev_entry(&mut tmp, meta, &h);
                if m.context_window.is_none() { m.context_window = tmp.context_window; }
                if m.max_output.is_none() { m.max_output = tmp.max_output; }
                if !m.vision { m.vision = tmp.vision; }
                if m.description.is_empty() { m.description = tmp.description; }
                if m.name.is_empty() || m.name == m.id { m.name = tmp.name; }
            }
        }
        // Always expose a sub-provider for grouped dropdowns.
        if m.provider.is_none() {
            if let Some((p, _)) = m.id.split_once('/') { m.provider = Some(p.to_string()); }
        }
    }
}

async fn anthropic_models(key: &str) -> anyhow::Result<Vec<ModelInfo>> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(15)).build()?;
    let resp = client.get("https://api.anthropic.com/v1/models?limit=100")
        .header("x-api-key", key)
        .header("anthropic-version", "2023-06-01")
        .send().await?;
    if !resp.status().is_success() { anyhow::bail!("anthropic models HTTP {}", resp.status()); }
    let v: serde_json::Value = resp.json().await?;
    let ts = now_ts();
    let mut out = Vec::new();
    if let Some(arr) = v.get("data").and_then(|d| d.as_array()) {
        for item in arr {
            let id = item.get("id").and_then(|x| x.as_str()).unwrap_or("").trim();
            if id.is_empty() { continue; }
            let mut m = base_model(id, "claude", "live:anthropic /v1/models");
            if let Some(n) = item.get("display_name").and_then(|x| x.as_str()) {
                if !n.trim().is_empty() { m.name = n.to_string(); }
            }
            m.provider = Some("anthropic".into());
            let lower = id.to_lowercase();
            let (efforts, def) = if lower.contains("haiku") {
                (vec!["low", "medium", "high"], "medium")
            } else {
                (vec!["low", "medium", "high", "xhigh", "max"], "high")
            };
            m.reasoning_efforts = efforts.iter().map(|s| s.to_string()).collect();
            m.default_reasoning_effort = def.into();
            m.reasoning_effort_configurable = true;
            if lower.ends_with("[1m]") { m.context_window = Some(1_000_000); }
            m.fetched_at = ts;
            out.push(m);
        }
    }
    Ok(out)
}

impl HarnessRegistry {
    /// Pull the model catalogue LIVE from the harness (never hard-coded first).
    pub async fn live_models(&self, id: &str) -> Vec<ModelInfo> {
        let id = normalize_harness_id(id);
        let def = harness_def(id);
        let ts = now_ts();
        let mut models: Vec<ModelInfo> = Vec::new();
        match id {
            "opencode" => {
                if let Some(def) = def {
                    if let Some(p) = self.resolve(def).0 {
                        let args = vec!["--standalone".to_string(), "models".to_string()];
                        if let Ok(out) = run_capture_env(&p, &args, &[], Duration::from_secs(25)).await {
                            for line in out.lines() {
                                let line = line.trim();
                                if line.is_empty() || line.starts_with("Warning:") || line.starts_with("Error") { continue; }
                                if !line.contains('/') { continue; }
                                let mut m = base_model(line, id, "live:cli `opencode models`");
                                m.provider = Some(line.split('/').next().unwrap_or("opencode").to_string());
                                // Exact variant/effort options are filled from models.dev below.
                                m.reasoning_efforts = Vec::new();
                                m.reasoning_effort_configurable = false;
                                m.fetched_at = ts;
                                models.push(m);
                            }
                        }
                        if !models.is_empty() {
                            if let Some(cat) = modelsdev_catalog().await {
                                modelsdev_enrich(&mut models, &cat, true);
                                for m in &mut models {
                                    m.source = "live:cli `opencode models` + models.dev".into();
                                }
                            }
                        } else {
                            // Fall back to models.dev's OpenCode catalogue when the CLI
                            // cannot enumerate (e.g. offline config init failures).
                            if let Some(cat) = modelsdev_catalog().await {
                                if let Some(entries) = cat.get("opencode").and_then(|p| p.get("models")).and_then(|m| m.as_object()) {
                                    for (mid, meta) in entries {
                                        let mut m = base_model(&format!("opencode/{mid}"), id, "live:models.dev opencode");
                                        m.provider = Some("opencode".into());
                                        apply_modelsdev_entry(&mut m, meta, id);
                                        m.fetched_at = ts;
                                        models.push(m);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "codex" => {
                if let Some(def) = def {
                    if let Some(bin) = self.resolve(def).0 {
                        if let Ok(list) = crate::acp::codex_model_list_rich(&bin).await {
                            for m in list {
                                let mut mi = base_model(&m.id, id, "live:app-server model/list");
                                if !m.name.is_empty() { mi.name = m.name; }
                                mi.description = m.description;
                                if !m.reasoning_efforts.is_empty() { mi.reasoning_efforts = m.reasoning_efforts; }
                                if !m.default_effort.is_empty() { mi.default_reasoning_effort = m.default_effort; }
                                mi.reasoning_effort_configurable = mi.reasoning_efforts.len() > 1;
                                mi.context_window = m.context_window;
                                mi.max_output = m.max_output;
                                mi.auto_compact_threshold = m.auto_compact_threshold;
                                mi.vision = m.vision;
                                mi.fetched_at = ts;
                                models.push(mi);
                            }
                        }
                    }
                }
            }
            "pi" | "deepseek" | "openrouter" | "inception" => {
                let provider = if id == "pi" { None } else { Some(id) };
                let mut list = pi_models(provider).await;
                if matches!(id, "pi" | "openrouter") {
                    if let Some(cat) = modelsdev_catalog().await {
                        modelsdev_enrich(&mut list, &cat, true);
                    }
                }
                models.extend(list);
            }
            "muse" => {
                // Muse MSP model/list — fall back to curated when the binary is
                // missing or the protocol probe fails.
                if let Some(def) = def {
                    if let Some(bin) = self.resolve(def).0 {
                        if let Ok(list) = crate::muse::probe_models(&bin).await {
                            for m in list {
                                let mut mi = base_model(&m.id, id, "live:muse model/list");
                                mi.name = if m.name.is_empty() { mi.name } else { m.name };
                                if !m.reasoning_efforts.is_empty() { mi.reasoning_efforts = m.reasoning_efforts; }
                                mi.context_window = m.context_window;
                                mi.max_output = m.max_output;
                                mi.auto_compact_threshold = m.auto_compact_threshold;
                                mi.vision = m.vision;
                                mi.fetched_at = ts;
                                models.push(mi);
                            }
                        }
                    }
                }
            }
            "claude" => {
                // Claude Code has no offline model-list command. When an Anthropic
                // API key is saved, fetch /v1/models directly; otherwise keep the
                // curated manifest (still real model metadata, never prompt estimates).
                if let Some(key) = crate::secrets::SecretStore::open().get("claude")
                    .or_else(|| std::env::var("ANTHROPIC_API_KEY").ok().filter(|s| !s.is_empty()))
                {
                    if let Ok(list) = anthropic_models(&key).await {
                        models.extend(list);
                    }
                }
            }
            "ollama" => { models.extend(ollama_models().await); }
            "lmstudio" => { models.extend(openai_compat_models(id, "http://127.0.0.1:1234").await); }
            "t3code" => {
                models.extend(t3_models(self).await);
            }
            _ => {
                if let Some(def) = def {
                    if def.kind == HarnessKind::Acp {
                        if let Some(bin) = self.resolve(def).0 {
                            let (args, env) = crate::auth::acp_launch_args(def, &bin);
                            if let Ok(list) = crate::acp::acp_probe_models(&bin, &args, &env, Duration::from_secs(20)).await {
                                for m in list {
                                let mut mi = base_model(&m.id, id, "live:acp session/new");
                                if !m.name.is_empty() { mi.name = m.name; }
                                mi.description = m.description;
                                if !m.reasoning_efforts.is_empty() { mi.reasoning_efforts = m.reasoning_efforts; }
                                if !m.default_effort.is_empty() { mi.default_reasoning_effort = m.default_effort; }
                                mi.reasoning_effort_configurable = mi.reasoning_efforts.len() > 1;
                                mi.context_window = m.context_window;
                                mi.max_output = m.max_output;
                                mi.auto_compact_threshold = m.auto_compact_threshold;
                                mi.vision = m.vision;
                                mi.fetched_at = ts;
                                models.push(mi);
                            }
                            }
                        }
                    }
                }
            }
        }
        if models.is_empty() {
            models = fallback_models(id);
        }
        if let Some(def) = def {
            if !def.default_model.is_empty() && !models.iter().any(|m| m.id == def.default_model) {
                // no-op: do not invent models when live succeeded; fallback already includes it
            }
            if models.len() > 1 && !models.iter().any(|m| m.is_default) {
                if let Some(pos) = models.iter().position(|m| m.id == def.default_model) {
                    models[pos].is_default = true;
                } else if id == "codex" || id == "claude" || id == "grok" || id == "muse" || id == "deepseek" || id == "antigravity" {
                    models[0].is_default = true;
                }
            }
        }
        models
    }
}

/// Parse `pi --list-models` (columns: provider, model, context, max-out,
/// thinking, images). Works for Pi itself and key-only providers.
async fn pi_models(only_provider: Option<&str>) -> Vec<ModelInfo> {
    let Some(bin) = which("pi").or_else(|| {
        std::env::var("OPENBOT_PI_PATH").ok().map(PathBuf::from).filter(|p| p.exists())
    }) else { return Vec::new() };
    let out = match run_capture(&bin, &["--list-models"], Duration::from_secs(20)).await { Ok(o) => o, Err(_) => return Vec::new() };
    let ts = now_ts();
    let mut models = Vec::new();
    let mut header_seen = false;
    for line in out.lines() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with("Warning:") { continue; }
        if line.starts_with("provider ") && line.contains("model") && line.contains("context") {
            header_seen = true;
            continue;
        }
        if !header_seen { continue; }
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 6 { continue; }
        let provider = cols[0];
        if let Some(only) = only_provider { if provider != only { continue; } }
        let model_col = cols[1];
        let ctx = parse_size(cols[cols.len() - 4]);
        let max_out = parse_size(cols[cols.len() - 3]);
        let thinking_col = cols[cols.len() - 2].to_ascii_lowercase();
        let vision_col = cols[cols.len() - 1].to_ascii_lowercase();
        if !matches!(thinking_col.as_str(), "yes" | "no") || !matches!(vision_col.as_str(), "yes" | "no") { continue; }
        let thinking = thinking_col == "yes";
        let vision = vision_col == "yes";
        let id = if only_provider.is_some() { model_col.to_string() } else { format!("{provider}/{model_col}") };
        let harness_id = only_provider.unwrap_or("pi");
        let mut m = base_model(&id, harness_id, "live:cli `pi --list-models`");
        if only_provider.is_some() { m.provider = Some(provider.to_string()); }
        m.context_window = ctx;
        m.max_output = max_out;
        m.vision = vision;
        if thinking {
            m.reasoning_efforts = vec!["off".into(), "minimal".into(), "low".into(), "medium".into(), "high".into(), "xhigh".into(), "max".into()];
            m.default_reasoning_effort = "medium".into();
            m.reasoning_effort_configurable = true;
        } else {
            m.reasoning_efforts = Vec::new();
            m.reasoning_effort_configurable = false;
        }
        m.provider = Some(provider.to_string());
        m.fetched_at = ts;
        models.push(m);
    }
    models
}

async fn t3_models(registry: &HarnessRegistry) -> Vec<ModelInfo> {
    // T3 Code CLI exposes no `models` subcommand; read its settings/favorite
    // and configured provider instances as a minimal curated view.
    let mut out = Vec::new();
    let home = directories::UserDirs::new().map(|u| u.home_dir().to_path_buf());
    if let Some(h) = home {
        let settings = std::env::var("T3CODE_HOME").map(|s| PathBuf::from(s).join("userdata"))
            .unwrap_or_else(|_| h.join(".t3/userdata")).join("settings.json");
        if let Ok(s) = std::fs::read_to_string(&settings) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
                if let Some(favs) = v.get("favorites").and_then(|f| f.as_array()) {
                    for f in favs {
                        let model = f.get("model").and_then(|m| m.as_str()).unwrap_or("");
                        let provider = f.get("provider").and_then(|p| p.as_str()).unwrap_or("");
                        if model.is_empty() { continue; }
                        let mut mi = base_model(model, "t3code", "live:t3 settings favorites");
                        mi.provider = Some(provider.to_string());
                        mi.fetched_at = now_ts();
                        out.push(mi);
                    }
                }
                if let Some(inst) = v.get("providerInstances").and_then(|p| p.as_object()) {
                    for (id, cfg) in inst {
                        let enabled = cfg.get("enabled").and_then(|e| e.as_bool()).unwrap_or(false);
                        if !enabled { continue; }
                        let _ = id;
                    }
                }
            }
        }
    }
    if out.is_empty() {
        let _ = registry;
    }
    out
}

async fn ollama_models() -> Vec<ModelInfo> {
    let mut out = Vec::new();
    let client = reqwest::Client::new();
    if let Ok(r) = client.get("http://127.0.0.1:11434/api/tags").timeout(Duration::from_secs(3)).send().await {
        if let Ok(v) = r.json::<serde_json::Value>().await {
            if let Some(arr) = v.get("models").and_then(|m| m.as_array()) {
                for m in arr {
                    if let Some(n) = m.get("name").and_then(|x| x.as_str()) {
                        let mut mi = base_model(n, "ollama", "live:http://127.0.0.1:11434/api/tags");
                        mi.provider = None;
                        out.push(mi);
                    }
                }
            }
        }
    }
    out
}

async fn openai_compat_models(harness: &str, base: &str) -> Vec<ModelInfo> {
    let mut out = Vec::new();
    let client = reqwest::Client::new();
    if let Ok(r) = client.get(format!("{base}/v1/models")).timeout(Duration::from_secs(3)).send().await {
        if let Ok(v) = r.json::<serde_json::Value>().await {
            if let Some(arr) = v.get("data").and_then(|m| m.as_array()) {
                for m in arr {
                    if let Some(n) = m.get("id").and_then(|x| x.as_str()) {
                        let mut mi = base_model(n, harness, &format!("live:{base}/v1/models"));
                        mi.provider = None;
                        out.push(mi);
                    }
                }
            }
        }
    }
    out
}

pub async fn probe_local_endpoints() -> Vec<ModelInfo> {
    let mut out = ollama_models().await;
    out.extend(openai_compat_models("lmstudio", "http://127.0.0.1:1234").await);
    out
}

// ---------- managed download / update install ----------

/// Download latest upstream into the managed runtimes dir (system CLI untouched).
pub async fn download_managed(id: &str) -> anyhow::Result<PathBuf> {
    let id = normalize_harness_id(id);
    let def = harness_def(id).ok_or_else(|| anyhow::anyhow!("unknown harness {id}"))?;
    let client = reqwest::Client::builder().timeout(Duration::from_secs(600)).build()?;
    let dest_dir = runtimes_dir().join(id);
    std::fs::create_dir_all(dest_dir.join("bin"))?;

    // npm path: registry metadata -> dist.tarball
    if let Some(pkg) = def.npm_package {
        if def.install == InstallSource::Npm || (def.github_repo.is_none() && def.id == "claude") {
            let meta: serde_json::Value = client.get(format!("https://registry.npmjs.org/{pkg}/latest")).send().await?.json().await?;
            let tarball = meta.get("dist").and_then(|d| d.get("tarball")).and_then(|t| t.as_str())
                .ok_or_else(|| anyhow::anyhow!("no dist.tarball for {pkg}"))?;
            let bytes = client.get(tarball).send().await?.bytes().await?;
            extract_targz(&bytes, &dest_dir)?;
            let exe = find_package_exe(&dest_dir, def);
            if let Some(exe) = exe {
                let primary = def.binaries.first().cloned().unwrap_or(def.id);
                let target = dest_dir.join("bin").join(if cfg!(windows) && !primary.ends_with(".exe") { format!("{primary}.exe") } else { primary.to_string() });
                if exe != target {
                    let _ = std::fs::create_dir_all(dest_dir.join("bin"));
                    std::fs::copy(&exe, &target)?;
                    #[cfg(unix)] { use std::os::unix::fs::PermissionsExt; let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)); }
                }
                write_install_record(&dest_dir, def, meta.get("version").and_then(|v| v.as_str()));
                return Ok(target);
            }
            anyhow::bail!("downloaded {pkg} but no executable found under {}", dest_dir.display());
        }
    }
    // GitHub release path
    if let Some(repo) = def.github_repo {
        let rel: serde_json::Value = client.get(format!("https://api.github.com/repos/{repo}/releases/latest"))
            .header("User-Agent", "openbot-alt/0.1").send().await?.json().await?;
        let tag = rel.get("tag_name").and_then(|t| t.as_str());
        let assets = rel.get("assets").and_then(|a| a.as_array()).cloned().unwrap_or_default();
        let pk = crate::platform_key();
        let mut best: Option<(String, String, u64)> = None;
        for a in &assets {
            let name = a.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let url = a.get("browser_download_url").and_then(|n| n.as_str()).unwrap_or("");
            let size = a.get("size").and_then(|n| n.as_u64()).unwrap_or(0);
            let plat_ok = name.contains("linux") && (name.contains("x86_64") || name.contains("amd64") || name.contains("x64"));
            let plat_ok_win = name.contains("windows") && (name.contains("x86_64") || name.contains("x64"));
            let ok = match pk { "linux-x64" => plat_ok, "win32-x64" => plat_ok_win, _ => name.contains(pk) };
            if ok && (name.ends_with(".tar.gz") || name.ends_with(".tgz")) { best = Some((name.to_string(), url.to_string(), size)); break; }
        }
        if let Some((_name, url, _size)) = best {
            let bytes = client.get(&url).header("User-Agent", "openbot-alt/0.1").send().await?.bytes().await?;
            extract_targz(&bytes, &dest_dir)?;
            if let Some(exe) = find_package_exe(&dest_dir, def) {
                let primary = def.binaries.first().cloned().unwrap_or(def.id);
                let target = dest_dir.join("bin").join(if cfg!(windows) && !primary.ends_with(".exe") { format!("{primary}.exe") } else { primary.to_string() });
                if exe != target {
                    let _ = std::fs::create_dir_all(dest_dir.join("bin"));
                    std::fs::copy(&exe, &target)?;
                    #[cfg(unix)] { use std::os::unix::fs::PermissionsExt; let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)); }
                }
                write_install_record(&dest_dir, def, tag.map(|t| t.trim_start_matches('v')));
                return Ok(target);
            }
            anyhow::bail!("extracted {repo} release but no executable found");
        }
        // npm fallback for GitHub-hosted providers that publish npm packages
        if let Some(pkg) = def.npm_package {
            if let Ok(meta) = client.get(format!("https://registry.npmjs.org/{pkg}/latest")).send().await {
                if let Ok(meta) = meta.json::<serde_json::Value>().await {
                    if let Some(tarball) = meta.get("dist").and_then(|d| d.get("tarball")).and_then(|t| t.as_str()) {
                        if let Ok(bytes) = client.get(tarball).send().await {
                            if let Ok(bytes) = bytes.bytes().await {
                                extract_targz(&bytes, &dest_dir)?;
                                if let Some(exe) = find_package_exe(&dest_dir, def) {
                                    let primary = def.binaries.first().cloned().unwrap_or(def.id);
                                    let target = dest_dir.join("bin").join(primary.to_string());
                                    let _ = std::fs::create_dir_all(dest_dir.join("bin"));
                                    std::fs::copy(&exe, &target)?;
                                    #[cfg(unix)] { use std::os::unix::fs::PermissionsExt; let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)); }
                                    write_install_record(&dest_dir, def, meta.get("version").and_then(|v| v.as_str()));
                                    return Ok(target);
                                }
                            }
                        }
                    }
                }
            }
        }
        anyhow::bail!("no release asset for {pk} in {repo}");
    }
    anyhow::bail!("harness {id} has no managed download source (install manually: {})", def.sign_in_hint)
}

fn write_install_record(dest: &Path, def: &HarnessDef, version: Option<&str>) {
    if let Some(v) = version {
        let rec = serde_json::json!({"layoutVersion": 1, "runtime": def.id, "version": v, "target": crate::platform_key()});
        let _ = std::fs::write(dest.join("openbot-install.json"), serde_json::to_string_pretty(&rec).unwrap_or_default());
    }
}

fn find_package_exe(root: &Path, def: &HarnessDef) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
        if depth > 6 { return; }
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                    if name == "node_modules" || name == ".git" { continue; }
                    walk(&p, out, depth + 1);
                } else { out.push(p); }
            }
        }
    }
    walk(root, &mut found, 0);
    for bin in def.binaries {
        for f in &found {
            let name = f.file_name().unwrap_or_default().to_string_lossy().to_string();
            if name == *bin || name == format!("{bin}.exe") || name == format!("{bin}.cmd") {
                #[cfg(unix)] { use std::os::unix::fs::PermissionsExt; let _ = std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o755)); }
                return Some(f.clone());
            }
        }
    }
    for f in &found {
        let n = f.file_name().unwrap_or_default().to_string_lossy().to_string();
        if n == "cli.js" && f.parent().map(|p| p.file_name().unwrap_or_default() == "package").unwrap_or(false) {
            return Some(f.clone());
        }
    }
    None
}

fn extract_targz(bytes: &[u8], dest: &Path) -> anyhow::Result<()> {
    use flate2::read::GzDecoder;
    let gz = GzDecoder::new(bytes);
    let mut tar = tar::Archive::new(gz);
    tar.unpack(dest)?;
    Ok(())
}

pub fn installed_versions_map(infos: &[HarnessInfo]) -> HashMap<String, Option<String>> {
    infos.iter().map(|i| (i.id.clone(), i.version.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_versions() {
        assert_eq!(parse_version("codex 0.174.0").as_deref(), Some("0.174.0"));
        assert_eq!(parse_version("2.1.337 (Claude Code)").as_deref(), Some("2.1.337"));
        assert_eq!(parse_version("t3 v0.1.16").as_deref(), Some("0.1.16"));
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("1M"), Some(1024 * 1024));
        assert_eq!(parse_size("163.8K"), Some((163.8 * 1024.0) as u64));
        assert_eq!(parse_size("256"), Some(256));
    }

    #[test]
    fn aliases_resolve() {
        assert_eq!(harness_def("gemini").map(|d| d.id), Some("antigravity"));
        assert_eq!(harness_def("claude-code").map(|d| d.id), Some("claude"));
        assert_eq!(harness_def("deepseek").map(|d| d.cli_provider), Some(Some("pi")));
    }

    #[test]
    fn reasoning_options_map_to_open_code_efforts() {
        let mut m = base_model("opencode/deepseek-v4.1-flash-free", "opencode", "live");
        let meta = serde_json::json!({
            "name": "DeepSeek V4.1 Flash 1214 Free",
            "reasoning": true,
            "reasoning_options": [{"type": "toggle"}, {"type": "effort", "values": ["low", "high", "max"]}],
            "limit": {"context": 200000, "output": 32000},
            "modalities": {"input": ["text", "image"]}
        });
        apply_modelsdev_entry(&mut m, &meta, "opencode");
        assert_eq!(m.reasoning_efforts, vec!["low", "high", "max"]);
        assert_eq!(m.default_reasoning_effort, "high");
        assert_eq!(m.context_window, Some(200_000));
        assert_eq!(m.max_output, Some(32_000));
        assert!(m.vision);
        let mut m2 = base_model("opencode/big-pickle", "opencode", "live");
        let meta2 = serde_json::json!({
            "name": "Big Pickle", "reasoning": true, "reasoning_options": [],
            "limit": {"context": 200000, "output": 32000}
        });
        apply_modelsdev_entry(&mut m2, &meta2, "opencode");
        assert!(m2.reasoning_efforts.is_empty());
        assert!(!m2.reasoning_effort_configurable);
        assert_eq!(m2.context_window, Some(200_000));
    }
}
