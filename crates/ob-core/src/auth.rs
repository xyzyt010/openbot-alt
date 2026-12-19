//! Provider/harness authentication: status detection, sign-in methods,
//! login command plans, device-code / paste / link prompt parsing, API key
//! storage and sign-out.

use crate::harness::{harness_def, key_env_for, normalize_harness_id, HarnessDef, HarnessKind, ModelInfo};
use crate::protocol::{AuthMethod, HarnessAuthState};
use crate::secrets::{mask_secret, SecretStore};
use base64::Engine as _;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;

// ---------- paths ----------

pub fn home_dir() -> PathBuf {
    directories::UserDirs::new().map(|u| u.home_dir().to_path_buf()).unwrap_or_else(|| PathBuf::from("/tmp"))
}
pub fn codex_home() -> PathBuf {
    std::env::var("CODEX_HOME").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from).unwrap_or_else(|| home_dir().join(".codex"))
}
pub fn claude_config_dir() -> PathBuf {
    std::env::var("CLAUDE_CONFIG_DIR").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from).unwrap_or_else(|| home_dir().join(".claude"))
}
pub fn grok_home() -> PathBuf {
    std::env::var("GROK_HOME").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from).unwrap_or_else(|| home_dir().join(".grok"))
}
pub fn pi_agent_dir() -> PathBuf {
    std::env::var("PI_CODING_AGENT_DIR").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from).unwrap_or_else(|| home_dir().join(".pi/agent"))
}
pub fn opencode_data_dir() -> PathBuf {
    let base = std::env::var("XDG_DATA_HOME").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local/share"));
    base.join("opencode")
}
pub fn opencode_config_dir() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".config"));
    base.join("opencode")
}
pub fn gemini_home() -> PathBuf {
    std::env::var("GEMINI_HOME").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from).unwrap_or_else(|| home_dir().join(".gemini"))
}
pub fn antigravity_app_data() -> PathBuf { gemini_home().join("antigravity-acp") }
pub fn copilot_home() -> PathBuf {
    std::env::var("COPILOT_HOME").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from).unwrap_or_else(|| home_dir().join(".copilot"))
}
pub fn vibe_home() -> PathBuf {
    std::env::var("VIBE_HOME").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from).unwrap_or_else(|| home_dir().join(".vibe"))
}
pub fn hermes_home() -> PathBuf {
    std::env::var("HERMES_HOME").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from).unwrap_or_else(|| home_dir().join(".hermes"))
}
pub fn devin_data_dir() -> PathBuf {
    let base = std::env::var("XDG_DATA_HOME").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local/share"));
    base.join("devin")
}
pub fn kimi_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    for var in ["KIMI_CODE_HOME", "KIMI_SHARE_DIR"] {
        if let Ok(p) = std::env::var(var) { if !p.trim().is_empty() { v.push(PathBuf::from(p)); } }
    }
    v.push(home_dir().join(".kimi-code"));
    v.push(home_dir().join(".kimi"));
    v
}
pub fn cursor_auth_files() -> Vec<PathBuf> {
    let cfg = std::env::var("XDG_CONFIG_HOME").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".config"));
    vec![cfg.join("cursor/auth.json"), home_dir().join(".cursor/auth.json")]
}
pub fn t3_userdata_dir() -> PathBuf {
    let home = std::env::var("T3CODE_HOME").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".t3"));
    home.join("userdata")
}

// ---------- small helpers ----------

fn now_ts() -> i64 { chrono::Utc::now().timestamp() }

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}
fn file_nonempty(path: &Path) -> bool {
    std::fs::metadata(path).map(|m| m.is_file() && m.len() > 1).unwrap_or(false)
}
fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    let pad = (4 - s.len() % 4) % 4;
    let padded = format!("{}{}", s, "=".repeat(pad));
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(padded)).ok()
}
pub fn email_from_jwt(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let bytes = b64url_decode(payload)?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    v.get("email").and_then(|e| e.as_str()).map(|s| s.to_string())
        .or_else(|| v.pointer("/https://api.openai.com/auth").and_then(|a| a.get("email")).and_then(|e| e.as_str()).map(|s| s.to_string()))
}
fn find_email_deep(v: &Value) -> Option<String> {
    match v {
        Value::Object(m) => {
            if let Some(e) = m.get("email").and_then(|x| x.as_str()).filter(|s| s.contains('@')) { return Some(e.to_string()); }
            if let Some(e) = m.get("emailAddress").and_then(|x| x.as_str()).filter(|s| s.contains('@')) { return Some(e.to_string()); }
            for val in m.values() { if let Some(e) = find_email_deep(val) { return Some(e); } }
            None
        }
        Value::Array(a) => a.iter().find_map(find_email_deep),
        _ => None,
    }
}

pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek() {
                Some('[') => { chars.next(); for n in chars.by_ref() { if ('\x40'..='\x7e').contains(&n) { break; } } }
                Some(']') => { chars.next(); for n in chars.by_ref() { if n == '\x07' || n == '\x1b' { break; } } }
                Some(_) => { chars.next(); }
                None => {}
            }
        } else if c.is_control() && c != '\n' && c != '\t' && c != '\r' {
            continue;
        } else {
            out.push(c);
        }
    }
    out
}

pub fn find_bin_for(id: &str) -> Option<PathBuf> {
    let def = harness_def(id)?;
    for var in def.env_overrides {
        if let Ok(p) = std::env::var(var) {
            if !p.trim().is_empty() {
                let p = PathBuf::from(p.trim());
                if p.exists() { return Some(p); }
            }
        }
    }
    for bin in def.binaries {
        let cand = crate::harness::managed_binary(def.id, bin);
        let cand = if cfg!(windows) { cand.with_extension("exe") } else { cand };
        if cand.exists() { return Some(cand); }
    }
    if def.id == "antigravity" { return None; }
    for bin in def.binaries {
        if let Some(p) = crate::harness::which(bin) { return Some(p); }
    }
    None
}

/// ACP server argv + env for a harness (also used for prompt execution and
/// model probing).
pub fn acp_launch_args(def: &HarnessDef, _bin: &Path) -> (Vec<String>, Vec<(String, String)>) {
    let mut args: Vec<String> = def.acp_args.iter().map(|s| s.to_string()).collect();
    let mut env: Vec<(String, String)> = Vec::new();
    match def.id {
        "antigravity" => {
            args = vec![
                "acp".into(),
                format!("--gemini-dir={}", gemini_home().display()),
                "--app-data-dir=antigravity-acp".into(),
            ];
            env.push(("WSL_DISTRO_NAME".into(), "OpenBot".into()));
            env.push(("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into()));
        }
        "grok" => {
            env.push(("GROK_OAUTH2_REFERRER".into(), "openbot".into()));
        }
        "cline" => {
            env.push(("CLINE_SESSION_BACKEND_MODE".into(), "local".into()));
            env.push(("CLINE_NO_AUTO_UPDATE".into(), "1".into()));
        }
        "kimi" => env.push(("KIMI_CLI_NO_AUTO_UPDATE".into(), "1".into())),
        "copilot" => env.push(("COPILOT_AUTO_UPDATE".into(), "false".into())),
        "mistral" => {
            env.push(("VIBE_ENABLE_TELEMETRY".into(), "false".into()));
            env.push(("VIBE_EXPERIMENTAL_ENABLE_MODEL_CATALOG".into(), "true".into()));
        }
        "opencode" => env.push(("OPENCODE_DISABLE_AUTOUPDATE".into(), "1".into())),
        _ => {}
    }
    (args, env)
}

/// Environment variables injecting saved API keys into a harness process.
pub fn key_env_overrides(harness: &str, secrets: &SecretStore) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let id = normalize_harness_id(harness);
    if let Some(k) = secrets.get(id).or_else(|| secrets.get(harness)) {
        match id {
            "codex" => out.push(("OPENAI_API_KEY".into(), k)),
            "claude" => out.push(("ANTHROPIC_API_KEY".into(), k)),
            "grok" => out.push(("XAI_API_KEY".into(), k)),
            "antigravity" => out.push(("GEMINI_API_KEY".into(), k)),
            "cursor" => {
                out.push(("CURSOR_API_KEY".into(), k));
                out.push(("CURSOR_AUTH_TOKEN".into(), String::new()));
                out.push(("AGENT_CLI_CREDENTIAL_STORE".into(), "memory".into()));
            }
            "deepseek" => out.push(("DEEPSEEK_API_KEY".into(), k)),
            "openrouter" => out.push(("OPENROUTER_API_KEY".into(), k)),
            "inception" => out.push(("INCEPTION_API_KEY".into(), k)),
            "muse" => out.push(("META_API_KEY".into(), k)),
            "mistral" => out.push(("MISTRAL_API_KEY".into(), k)),
            _ => {}
        }
    }
    out
}

// ---------- auth methods ----------

fn method(id: &str, label: &str, desc: &str, kind: &str, interactive: bool, requires_key: bool, key_env: Option<&str>, url: Option<&str>, target_required: bool, default_target: Option<&str>) -> AuthMethod {
    AuthMethod {
        id: id.into(), label: label.into(), description: desc.into(), kind: kind.into(),
        interactive, requires_key, key_env: key_env.map(|s| s.to_string()), url: url.map(|s| s.to_string()),
        target_required, default_target: default_target.map(|s| s.to_string()),
    }
}

pub fn methods_for(id: &str) -> Vec<AuthMethod> {
    let id = normalize_harness_id(id);
    let key = |env: &str| method("api_key", "API key", "Save an API key for this provider.", "api_key", false, true, Some(env), None, false, None);
    match id {
        "codex" => vec![
            method("device", "Sign in with ChatGPT (device code)", "Open the link on any device and enter the one-time code.", "device", true, false, None, Some("https://auth.openai.com/codex/device"), false, None),
            method("browser", "Sign in with ChatGPT (browser)", "Opens the ChatGPT sign-in page; completes when the browser returns.", "browser", true, false, None, None, false, None),
            key("OPENAI_API_KEY"),
        ],
        "claude" => vec![
            method("paste", "Sign in with Claude", "Open the link in a browser, then paste the authorization code here.", "paste", true, false, None, Some("https://claude.ai/login"), false, None),
            key("ANTHROPIC_API_KEY"),
        ],
        "grok" => vec![
            method("device", "Sign in with xAI (device code)", "Open the verification link and enter the one-time code.", "device", true, false, None, Some("https://accounts.x.ai"), false, None),
            method("browser", "Sign in with xAI (browser)", "Opens the xAI sign-in flow in the browser.", "browser", true, false, None, None, false, None),
            key("XAI_API_KEY"),
        ],
        "muse" => vec![
            method("device", "Sign in with Meta (device code)", "Open the Meta verification link and enter the one-time code.", "device", true, false, None, Some("https://www.meta.ai"), false, None),
            key("META_API_KEY"),
        ],
        "deepseek" => vec![key("DEEPSEEK_API_KEY")],
        "openrouter" => vec![
            key("OPENROUTER_API_KEY"),
            method("oauth", "Sign in with Pi (browser OAuth)", "Open the OpenRouter link in a browser, then paste the redirect URL or code here.", "paste", true, false, None, Some("https://openrouter.ai/auth"), false, None),
        ],
        "inception" => vec![key("INCEPTION_API_KEY")],
        "pi" => vec![
            method("oauth", "Sign in with Pi provider", "Pick a provider (e.g. openrouter, openai, anthropic), open the link and paste the redirect URL/code if asked.", "paste", true, false, None, None, true, Some("openrouter")),
            method("api_key", "Save a Pi provider API key", "Choose a provider and save its API key to Pi.", "api_key", false, true, None, None, true, Some("openrouter")),
        ],
        "opencode" => vec![
            method("account", "Sign in with OpenCode", "Device-code sign-in for your OpenCode account.", "device", true, false, None, Some("https://opencode.ai/console"), false, None),
            method("api_key", "Add a provider API key", "Import an API key into OpenCode for a provider/integration (e.g. opencode-go, openrouter).", "api_key", false, true, Some("OPENCODE_API_KEY"), None, true, Some("opencode-go")),
            method("cli", "OpenCode CLI login", "Run `opencode auth login` for a provider (advanced).", "browser", true, false, None, None, true, Some("opencode-go")),
        ],
        "antigravity" => vec![
            method("paste", "Sign in with Google", "Open the Google link, then paste the authorization code here.", "paste", true, false, None, Some("https://accounts.google.com"), false, None),
            key("GEMINI_API_KEY"),
        ],
        "cursor" => vec![
            method("link", "Sign in with Cursor", "Open the Cursor login link in a browser; the daemon waits here.", "link", true, false, None, Some("https://cursor.com"), false, None),
            key("CURSOR_API_KEY"),
        ],
        "cline" => vec![
            method("device", "Sign in with Cline", "Run Cline's device login and enter the code in the browser.", "device", true, false, None, Some("https://app.cline.bot"), false, None),
        ],
        "kimi" => vec![
            method("browser", "Sign in with Kimi", "Run `kimi login` and complete sign-in in the browser or with the printed code.", "browser", true, false, None, Some("https://www.kimi.ai"), false, None),
        ],
        "devin" => vec![
            method("browser", "Sign in with Devin", "Opens Devin's browser sign-in; the daemon waits for completion.", "browser", true, false, None, Some("https://app.devin.ai"), false, None),
        ],
        "copilot" => vec![
            method("device", "Sign in with GitHub Copilot (device code)", "Enter the printed code on github.com/login/device.", "device", true, false, None, Some("https://github.com/login/device"), false, None),
            method("browser", "Sign in with GitHub Copilot (browser)", "Opens the GitHub Copilot sign-in flow.", "browser", true, false, None, None, false, None),
        ],
        "mistral" => vec![
            method("browser", "Sign in with Mistral", "Opens the Mistral browser sign-in flow.", "browser", true, false, None, Some("https://console.mistral.ai"), false, None),
            method("device", "Sign in on another device", "Delegated browser sign-in for Mistral Vibe.", "link", true, false, None, None, false, None),
            key("MISTRAL_API_KEY"),
        ],
        "hermes" => vec![
            method("device", "Sign in with Nous Portal (device code)", "Adds Nous OAuth via `hermes auth add nous --type oauth --no-browser`.", "device", true, false, None, Some("https://portal.nousresearch.com"), false, None),
            method("browser", "Sign in with Nous Portal (browser)", "Runs `hermes auth add nous --type oauth` in the browser.", "browser", true, false, None, None, false, None),
        ],
        "t3code" => vec![
            method("external", "Manage providers in T3 Code", "Sign in or out of T3 Code's providers in the T3 Code app; OpenBot uses the running T3 Code server.", "external", false, false, None, None, false, None),
        ],
        _ => Vec::new(),
    }
}

// ---------- status detection ----------

fn base_state(id: &str, secrets: &SecretStore) -> HarnessAuthState {
    let secret = secrets.get(id);
    let env_key = std::env::var(key_env_for(normalize_harness_id(id))).ok().filter(|s| !s.is_empty());
    HarnessAuthState {
        status: "signed_out".into(),
        kind: String::new(),
        account: None,
        email: None,
        signed_in: false,
        api_key_saved: secret.is_some(),
        api_key_in_use: env_key.is_some(),
        api_key_hint: secret.as_deref().map(mask_secret),
        methods: methods_for(id),
        sign_in_hint: harness_def(id).map(|d| d.sign_in_hint.to_string()).unwrap_or_default(),
        message: None,
        checked_at: now_ts(),
        providers: Vec::new(),
    }
}

fn mark_signed_in(a: &mut HarnessAuthState, kind: &str, account: Option<String>, email: Option<String>) {
    a.status = "signed_in".into();
    a.signed_in = true;
    if !kind.is_empty() { a.kind = kind.into(); }
    if a.account.is_none() { a.account = account; }
    if a.email.is_none() { a.email = email; }
}

/// Synchronous local credential checks (files/env/secret store).
pub fn detect_local(id: &str, secrets: &SecretStore) -> HarnessAuthState {
    let id = normalize_harness_id(id);
    let def = harness_def(id);
    let mut a = base_state(id, secrets);
    let env_key = std::env::var(key_env_for(id)).ok().filter(|s| !s.is_empty());
    let secret = secrets.get(id);

    match id {
        "codex" => {
            let auth = codex_home().join("auth.json");
            if let Some(v) = read_json(&auth) {
                let tokens = v.get("tokens").cloned().unwrap_or(Value::Null);
                let has_tokens = ["access_token", "id_token", "refresh_token"].iter().any(|k| {
                    tokens.get(*k).and_then(|x| x.as_str()).map(|s| !s.is_empty()).unwrap_or(false)
                });
                let api_key_file = v.get("OPENAI_API_KEY").and_then(|x| x.as_str()).filter(|s| !s.is_empty());
                if has_tokens {
                    let email = tokens.get("id_token").and_then(|x| x.as_str()).and_then(email_from_jwt);
                    let account = email.clone().or_else(|| tokens.get("account_id").and_then(|x| x.as_str()).map(|s| s.to_string()));
                    mark_signed_in(&mut a, "chatgpt", account, email);
                } else if let Some(_k) = api_key_file {
                    mark_signed_in(&mut a, "api_key", Some("OpenAI API key".into()), None);
                }
                if api_key_file.is_some() { a.api_key_saved = true; }
            }
            if !a.signed_in {
                if secret.is_some() { mark_signed_in(&mut a, "api_key", Some("OpenAI API key".into()), None); a.api_key_in_use = true; }
                else if env_key.is_some() { mark_signed_in(&mut a, "api_key", Some("OPENAI_API_KEY (env)".into()), None); }
            }
        }
        "claude" => {
            let auth_env = ["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_AUTH_TOKEN"]
                .iter().any(|k| std::env::var(k).map(|v| !v.is_empty()).unwrap_or(false));
            let creds = claude_config_dir().join(".credentials.json");
            let mut signed_file = false;
            if let Some(v) = read_json(&creds) {
                if let Some(oauth) = v.get("claudeAiOauth") {
                    let has = oauth.get("refreshToken").and_then(|x| x.as_str()).map(|s| !s.is_empty()).unwrap_or(false)
                        || oauth.get("accessToken").and_then(|x| x.as_str()).map(|s| !s.is_empty()).unwrap_or(false);
                    if has { signed_file = true; }
                }
            }
            let email: Option<String> = read_json(&home_dir().join(".claude.json"))
                .and_then(|v| v.pointer("/oauthAccount/emailAddress").and_then(|e| e.as_str()).map(|s| s.to_string()))
                .or_else(|| read_json(&claude_config_dir().join(".config.json")).and_then(|v| find_email_deep(&v)));
            if signed_file { mark_signed_in(&mut a, "claude", email.clone(), email.clone()); }
            if env_key.is_some() || secret.is_some() {
                a.api_key_in_use = env_key.is_some();
                mark_signed_in(&mut a, "api_key", Some("Anthropic API key".into()), None);
            } else if auth_env && !a.signed_in {
                mark_signed_in(&mut a, "claude", Some("Claude environment token".into()), None);
            }
        }
        "grok" => {
            let f = grok_home().join("auth.json");
            if let Some(v) = read_json(&f) {
                let non_empty = v.as_object().map(|o| !o.is_empty()).unwrap_or(false);
                if non_empty {
                    let email = find_email_deep(&v);
                    mark_signed_in(&mut a, "grok", email.clone().or_else(|| Some("xAI account".into())), email);
                }
            }
            if !a.signed_in && (secret.is_some() || env_key.is_some()) {
                mark_signed_in(&mut a, "api_key", Some(if env_key.is_some() { "XAI_API_KEY (env)".into() } else { "xAI API key".into() }), None);
            }
        }
        "opencode" => {
            let cfg = read_json(&opencode_config_dir().join("opencode.json"));
            let mut names: Vec<String> = Vec::new();
            let mut providers: Vec<String> = Vec::new();
            if let Some(v) = cfg {
                if let Some(pmap) = v.get("providers").and_then(|p| p.as_object()) {
                    for (name, p) in pmap {
                        let mut configured = false;
                        if let Some(keyv) = p.pointer("/settings/apiKey").and_then(|x| x.as_str()) {
                            if let Some(path) = keyv.strip_prefix("{file:").and_then(|s| s.strip_suffix('}')) {
                                let expanded = if let Some(rest) = path.strip_prefix("~/") { home_dir().join(rest) } else { PathBuf::from(path) };
                                if file_nonempty(&expanded) { configured = true; }
                            } else if !keyv.is_empty() { configured = true; }
                        }
                        if let Some(envs) = p.get("env").and_then(|e| e.as_array()) {
                            for var in envs {
                                if let Some(var) = var.as_str() {
                                    if std::env::var(var).map(|v| !v.is_empty()).unwrap_or(false) { configured = true; }
                                }
                            }
                        }
                        if configured {
                            providers.push(name.clone());
                            names.push(p.get("name").and_then(|n| n.as_str()).unwrap_or(name).to_string());
                        }
                    }
                }
            }
            let saved = secrets.all().into_iter().filter(|(k, _)| k == "opencode" || k.starts_with("opencode:")).map(|(k, _)| k).collect::<Vec<_>>();
            if !providers.is_empty() || !saved.is_empty() || env_key.is_some() {
                a.providers = providers;
                let mut label = names.join(", ");
                if label.is_empty() && !saved.is_empty() { label = "OpenCode key".into(); }
                if env_key.is_some() { a.api_key_in_use = true; if label.is_empty() { label = "OPENCODE_API_KEY (env)".into(); } }
                if secrets.get("opencode").is_some() { a.api_key_saved = true; a.api_key_hint = secrets.fingerprint("opencode"); }
                mark_signed_in(&mut a, "opencode", Some(label), None);
            }
        }
        "pi" => {
            let entries = pi_auth_entries();
            if !entries.is_empty() {
                a.providers = entries.keys().cloned().collect();
                mark_signed_in(&mut a, "pi", Some(entries.keys().cloned().collect::<Vec<_>>().join(", ")), None);
            }
        }
        "deepseek" | "openrouter" | "inception" => {
            let entries = pi_auth_entries();
            a.providers = vec![id.to_string()];
            if secret.is_some() || env_key.is_some() {
                let acc = if env_key.is_some() { format!("{} (env)", key_env_for(id)) }
                    else { format!("API key {}", secret.as_deref().map(mask_secret).unwrap_or_default()) };
                mark_signed_in(&mut a, "api_key", Some(acc), None);
                a.api_key_saved = secret.is_some();
            } else if entries.contains_key(id) {
                mark_signed_in(&mut a, "pi", Some(format!("{id} (Pi login)")), None);
            }
            if !a.signed_in { a.providers.clear(); }
        }
        "muse" => {
            if secret.is_some() || env_key.is_some() {
                mark_signed_in(&mut a, "api_key", Some("Meta API key".into()), None);
            }
        }
        "antigravity" => {
            let token = antigravity_app_data().join("antigravity-oauth-token");
            if let Some(v) = read_json(&token) {
                let email = v.get("id_token_email").and_then(|e| e.as_str()).filter(|s| !s.is_empty())
                    .map(|s| s.to_string()).or_else(|| find_email_deep(&v));
                mark_signed_in(&mut a, "antigravity", Some("Google account".into()), email);
            }
            if secret.is_some() || env_key.is_some() {
                a.api_key_in_use = env_key.is_some() && secret.is_none();
                mark_signed_in(&mut a, "api_key", Some("Gemini API key".into()), None);
            }
        }
        "cursor" => {
            for f in cursor_auth_files() {
                if let Some(v) = read_json(&f) {
                    if v.as_object().map(|o| !o.is_empty()).unwrap_or(false) || v.as_str().map(|s| !s.is_empty()).unwrap_or(false) {
                        let email = find_email_deep(&v);
                        mark_signed_in(&mut a, "cursor", Some("Cursor account".into()), email);
                        break;
                    }
                }
            }
            if secret.is_some() || env_key.is_some() {
                mark_signed_in(&mut a, "api_key", Some("Cursor API key".into()), None);
            }
        }
        "cline" => {
            for dir in [home_dir().join(".cline"), home_dir().join(".config/cline"), opencode_data_dir().parent().unwrap_or(Path::new(".")).join("cline")] {
                if dir.is_dir() {
                    let has = std::fs::read_dir(&dir).map(|mut r| r.next().is_some()).unwrap_or(false);
                    if has { mark_signed_in(&mut a, "cline", Some("Cline account".into()), None); break; }
                }
            }
        }
        "kimi" => {
            let mut signed = false;
            for dir in kimi_dirs() {
                if !dir.exists() { continue; }
                let cred_dir = dir.join("credentials");
                if cred_dir.is_dir() && std::fs::read_dir(&cred_dir).map(|mut r| r.next().is_some()).unwrap_or(false) { signed = true; }
                if let Ok(s) = std::fs::read_to_string(dir.join("config.toml")) {
                    if s.contains("api_key") || s.contains("provider") || s.contains("access_token") { signed = true; }
                }
                if signed { break; }
            }
            if signed { mark_signed_in(&mut a, "kimi", Some("Kimi account".into()), None); }
        }
        "devin" => {
            let f = devin_data_dir().join("credentials.toml");
            if file_nonempty(&f) { mark_signed_in(&mut a, "devin", Some("Devin account".into()), None); }
        }
        "copilot" => {
            let f = copilot_home().join("config.json");
            if let Some(v) = read_json(&f) {
                if v.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
                    let email = find_email_deep(&v);
                    mark_signed_in(&mut a, "copilot", Some("GitHub Copilot".into()), email);
                }
            }
            if std::env::var("GH_TOKEN").map(|v| !v.is_empty()).unwrap_or(false) || std::env::var("GITHUB_TOKEN").map(|v| !v.is_empty()).unwrap_or(false) {
                mark_signed_in(&mut a, "copilot", Some("GitHub token (env)".into()), None);
            }
        }
        "mistral" => {
            let home = vibe_home();
            let env_nonempty = std::fs::read_to_string(home.join(".env")).map(|s| s.contains("MISTRAL") && s.lines().any(|l| l.contains('=') && !l.ends_with('='))).unwrap_or(false);
            let cfg_nonempty = file_nonempty(&home.join("config.toml"));
            if env_nonempty || cfg_nonempty || secret.is_some() || env_key.is_some() {
                mark_signed_in(&mut a, if secret.is_some() || env_key.is_some() { "api_key" } else { "mistral" }, Some("Mistral account".into()), None);
            }
        }
        "hermes" => {
            let home = hermes_home();
            let signed = ["auth.json", ".env", "config.yaml"].iter().any(|n| file_nonempty(&home.join(n)));
            if signed { mark_signed_in(&mut a, "hermes", Some("Nous Portal".into()), None); }
        }
        "t3code" => {
            if t3_running() { mark_signed_in(&mut a, "external", Some("T3 Code server".into()), None); }
            else if find_bin_for("t3code").is_some() {
                a.status = "signed_out".into();
                a.message = Some("T3 Code server is not running; start the T3 Code app or `t3 serve`.".into());
            }
        }
        "ollama" | "lmstudio" => {
            a.status = "not_required".into();
            a.signed_in = true;
            a.kind = "local".into();
        }
        _ => {
            if def.is_none() { a.status = "unknown".into(); }
            else if def.map(|d| d.cli_provider.is_some()).unwrap_or(false) { a.status = "signed_out".into(); }
            else { a.status = "external".into(); }
        }
    }
    if !a.signed_in && a.status == "signed_out" && def.map(|d| d.kind == HarnessKind::OpenAiCompat).unwrap_or(false) {
        a.status = "not_required".into();
    }
    a
}

fn t3_running() -> bool {
    let rt = read_json(&t3_userdata_dir().join("server-runtime.json"));
    let Some(rt) = rt else { return false };
    let pid = rt.get("pid").and_then(|p| p.as_i64());
    if let Some(pid) = pid {
        if pid > 0 && Path::new(&format!("/proc/{pid}")).exists() { return true; }
    }
    // If the runtime file has an origin/port, probe is async elsewhere; treat
    // existence on non-Linux as running.
    cfg!(not(target_os = "linux")) && rt.get("origin").is_some()
}

pub fn pi_auth_path() -> PathBuf { pi_agent_dir().join("auth.json") }

pub fn pi_auth_entries() -> serde_json::Map<String, Value> {
    match read_json(&pi_auth_path()) {
        Some(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    }
}

pub fn pi_write_key(provider: &str, key: &str) -> anyhow::Result<()> {
    let path = pi_auth_path();
    if let Some(d) = path.parent() { std::fs::create_dir_all(d)?; }
    let mut entries = pi_auth_entries();
    entries.insert(provider.to_string(), json!({"type": "api_key", "key": key.trim()}));
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&Value::Object(entries))?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

pub fn pi_remove_provider(provider: Option<&str>) -> anyhow::Result<()> {
    let path = pi_auth_path();
    if !path.exists() { return Ok(()); }
    let mut entries = pi_auth_entries();
    match provider {
        Some(p) => { entries.remove(p); }
        None => entries.clear(),
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&Value::Object(entries))?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

// ---------- opencode helpers ----------

pub struct OpenCodeCredential {
    pub integration_id: String,
    pub label: String,
    pub credential_type: String,
    pub email: Option<String>,
}

/// Read OpenCode's stored credentials metadata via `auth export` (keeps to
/// the daemon; only non-secret metadata is returned).
pub async fn opencode_credentials() -> Vec<OpenCodeCredential> {
    let Some(bin) = find_bin_for("opencode") else { return Vec::new() };
    let out = crate::harness::run_capture_env(&bin, &["--standalone".into(), "auth".into(), "export".into()], &[], Duration::from_secs(12)).await;
    let Ok(out) = out else { return Vec::new() };
    let start = out.find('[').unwrap_or(0);
    let end = out.rfind(']').map(|i| i + 1).unwrap_or(out.len());
    let Ok(arr) = serde_json::from_str::<Value>(&out[start..end]) else { return Vec::new() };
    let mut rows = Vec::new();
    for item in arr.as_array().into_iter().flatten() {
        let active = item.get("active").and_then(|a| a.as_bool()).unwrap_or(true);
        if !active { continue; }
        let integration_id = item.get("integrationID").or_else(|| item.get("integrationId")).and_then(|x| x.as_str()).unwrap_or("").to_string();
        if integration_id.is_empty() { continue; }
        let label = item.get("label").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let credential_type = item.pointer("/value/type").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let email = item.pointer("/value/metadata/email").and_then(|x| x.as_str()).map(|s| s.to_string());
        rows.push(OpenCodeCredential { integration_id, label, credential_type, email });
    }
    rows
}

pub async fn opencode_import_credential(integration: &str, label: Option<&str>, value: serde_json::Value) -> anyhow::Result<()> {
    let bin = find_bin_for("opencode").ok_or_else(|| anyhow::anyhow!("OpenCode CLI is not installed"))?;
    let cred = json!([{
        "id": format!("cred_{}", uuid::Uuid::new_v4().simple()),
        "integrationID": integration,
        "label": label.unwrap_or("default"),
        "active": true,
        "value": value,
    }]);
    let mut child = Command::new(&bin).args(["--standalone", "auth", "import"])
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped())
        .kill_on_drop(true).spawn()?;
    use tokio::io::AsyncWriteExt;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(cred.to_string().as_bytes()).await?;
        stdin.shutdown().await?;
    }
    let out = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output()).await
        .map_err(|_| anyhow::anyhow!("OpenCode auth import timed out"))??;
    if !out.status.success() {
        let msg = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        anyhow::bail!("OpenCode auth import failed: {}", msg.trim().chars().take(300).collect::<String>());
    }
    Ok(())
}

pub async fn opencode_import_key(integration: &str, key: &str, label: Option<&str>) -> anyhow::Result<()> {
    opencode_import_credential(integration, label, json!({"type": "key", "key": key.trim()})).await
}

/// Import an arbitrary (already validated) credential object into OpenCode's
/// credential store (used by the OpenCode account device flow).
pub async fn opencode_import_credential_value(integration: &str, label: Option<&str>, value: &serde_json::Value) -> anyhow::Result<()> {
    opencode_import_credential(integration, label, value.clone()).await
}

pub async fn opencode_logout(integration: Option<&str>) -> anyhow::Result<()> {
    let Some(bin) = find_bin_for("opencode") else { return Ok(()) };
    let creds = opencode_credentials().await;
    for c in creds {
        if let Some(only) = integration { if c.integration_id != only { continue; } }
        let credential = if c.label.is_empty() { "default".to_string() } else { c.label.clone() };
        let _ = crate::harness::run_capture_env(&bin,
            &["--standalone".into(), "auth".into(), "logout".into(), c.integration_id.clone(), credential.clone()],
            &[], Duration::from_secs(15)).await;
    }
    Ok(())
}

// ---------- rich async detection ----------

pub async fn detect(id: &str, secrets: &SecretStore, installed: bool) -> HarnessAuthState {
    let id = normalize_harness_id(id);
    let mut a = detect_local(id, secrets);
    if id == "opencode" && installed {
        let creds = opencode_credentials().await;
        if !creds.is_empty() {
            let mut providers: Vec<String> = creds.iter().map(|c| c.integration_id.clone()).collect();
            providers.sort(); providers.dedup();
            let labels: Vec<String> = creds.iter().map(|c| {
                let l = if c.label.is_empty() || c.label == c.integration_id { c.integration_id.clone() } else { c.label.clone() };
                l
            }).collect();
            a.providers = providers;
            let email = creds.iter().find_map(|c| c.email.clone());
            let has_key = creds.iter().any(|c| c.credential_type == "key");
            mark_signed_in(&mut a, "opencode", Some(labels.join(", ")), email);
            if !labels.is_empty() { a.account = Some(labels.join(", ")); }
            if has_key && a.api_key_hint.is_none() { a.api_key_in_use = true; }
        }
        // Refresh key hints for opencode:<integration> secrets.
        let keys = secrets.all();
        if a.api_key_hint.is_none() {
            if let Some((_, v)) = keys.iter().find(|(k, _)| k.starts_with("opencode:") || *k == "opencode") {
                a.api_key_saved = true;
                a.api_key_hint = Some(mask_secret(v));
            }
        }
    }
    if id == "muse" && installed {
        if let Some(bin) = find_bin_for("muse") {
            if let Ok(acc) = tokio::time::timeout(Duration::from_secs(12), crate::muse::read_account(&bin)).await.unwrap_or(Err(anyhow::anyhow!("timeout"))) {
                if acc.authenticated {
                    let label = acc.label.clone().unwrap_or_else(|| "Meta account".into());
                    mark_signed_in(&mut a, "muse", Some(label.clone()), acc.label.clone());
                } else if !a.api_key_saved && !a.api_key_in_use {
                    a.status = "signed_out".into();
                    a.signed_in = false;
                }
            }
        }
    }
    if id == "claude" && !a.signed_in && installed {
        if let Some(bin) = find_bin_for("claude") {
            if let Ok(out) = crate::harness::run_capture(&bin, &["auth", "status", "--json"], Duration::from_secs(8)).await {
                if let Ok(v) = serde_json::from_str::<Value>(out.trim()) {
                    if v.get("loggedIn").and_then(|x| x.as_bool()).unwrap_or(false) {
                        let email = find_email_deep(&v);
                        mark_signed_in(&mut a, "claude", email.clone(), email);
                    }
                }
            }
        }
    }
    if id == "t3code" && !a.signed_in && installed {
        // Probe the local T3 server origin if present.
        if let Some(rt) = read_json(&t3_userdata_dir().join("server-runtime.json")) {
            if let Some(origin) = rt.get("origin").and_then(|o| o.as_str()) {
                let client = reqwest::Client::builder().timeout(Duration::from_secs(2)).build().ok();
                if let Some(c) = client {
                    if c.get(format!("{origin}/health")).send().await.is_ok() {
                        mark_signed_in(&mut a, "external", Some("T3 Code server".into()), None);
                    }
                }
            }
        }
    }
    if !installed && id != "ollama" && id != "lmstudio" {
        a.status = "not_installed".into();
        a.signed_in = false;
        a.message = Some("CLI not installed".into());
    } else if id != "t3code" {
        if a.methods.is_empty() {
            a.status = "not_required".into();
            a.signed_in = true;
        }
        // clear stale message
    }
    a.checked_at = now_ts();
    a
}

// ---------- API key save / logout ----------

pub async fn save_api_key(id: &str, provider: Option<&str>, key: &str, label: Option<&str>, secrets: &SecretStore) -> anyhow::Result<HarnessAuthState> {
    let id = normalize_harness_id(id);
    let key = key.trim();
    if key.is_empty() { anyhow::bail!("API key is required"); }
    if key.len() > 4096 { anyhow::bail!("API key is too long"); }
    match id {
        "codex" => {
            let bin = find_bin_for("codex").ok_or_else(|| anyhow::anyhow!("Codex CLI is not installed"))?;
            let mut child = Command::new(&bin).args(["login", "--with-api-key"])
                .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped())
                .kill_on_drop(true).spawn()?;
            use tokio::io::AsyncWriteExt;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(format!("{key}\n").as_bytes()).await?;
                stdin.shutdown().await?;
            }
            let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output()).await
                .map_err(|_| anyhow::anyhow!("codex login timed out"))??;
            if !out.status.success() {
                let msg = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
                anyhow::bail!("Codex rejected the API key: {}", msg.trim().chars().take(300).collect::<String>());
            }
            secrets.set("codex", key)?;
        }
        "claude" | "grok" | "muse" | "antigravity" | "cursor" | "mistral" => {
            secrets.set(id, key)?;
            if id == "antigravity" {
                // Key is passed via GEMINI_API_KEY at runtime; nothing else needed.
            }
        }
        "deepseek" | "openrouter" | "inception" => {
            secrets.set(id, key)?;
            pi_write_key(id, key)?;
        }
        "pi" => {
            let provider = provider.map(|s| s.trim()).filter(|s| !s.is_empty()).unwrap_or("openrouter");
            pi_write_key(provider, key)?;
        }
        "opencode" => {
            let integration = provider.map(|s| s.trim()).filter(|s| !s.is_empty()).unwrap_or("opencode-go");
            opencode_import_key(integration, key, label).await?;
            secrets.set(&format!("opencode:{integration}"), key)?;
        }
        _ => anyhow::bail!("{id} does not support API key sign-in"),
    }
    let installed = find_bin_for(id).is_some();
    Ok(detect(id, secrets, installed).await)
}

pub async fn logout(id: &str, provider: Option<&str>, secrets: &SecretStore) -> anyhow::Result<HarnessAuthState> {
    let id = normalize_harness_id(id);
    // clear our stored secrets
    let keys: Vec<String> = secrets.all().into_keys().filter(|k| k == id || k.starts_with(&format!("{id}:"))).collect();
    for k in keys { let _ = secrets.remove(&k); }
    if env_override_id(id) {
        // no-op; env keys cannot be removed from here
    }
    match id {
        "codex" => {
            if let Some(bin) = find_bin_for("codex") {
                let _ = crate::harness::run_capture(&bin, &["logout"], Duration::from_secs(30)).await;
            }
            let _ = std::fs::remove_file(codex_home().join("auth.json"));
        }
        "claude" => {
            if let Some(bin) = find_bin_for("claude") {
                let _ = crate::harness::run_capture(&bin, &["auth", "logout"], Duration::from_secs(30)).await;
            }
            let _ = std::fs::remove_file(claude_config_dir().join(".credentials.json"));
        }
        "grok" => {
            if let Some(bin) = find_bin_for("grok") {
                let _ = crate::harness::run_capture(&bin, &["--no-auto-update", "logout"], Duration::from_secs(30)).await;
            }
            let _ = std::fs::remove_file(grok_home().join("auth.json"));
        }
        "opencode" => {
            let _ = opencode_logout(provider).await;
        }
        "pi" => {
            if let Some(bin) = find_bin_for("pi") {
                if let Some(p) = provider {
                    let _ = crate::harness::run_capture(&bin, &["auth", "logout", p], Duration::from_secs(20)).await;
                }
            }
            let _ = pi_remove_provider(provider);
        }
        "deepseek" | "openrouter" | "inception" => {
            let p = provider.unwrap_or(id);
            if let Some(bin) = find_bin_for("pi") {
                let _ = crate::harness::run_capture(&bin, &["auth", "logout", p], Duration::from_secs(20)).await;
            }
            let _ = pi_remove_provider(Some(p));
            let _ = pi_remove_provider(Some(id));
        }
        "muse" => {
            if let Some(bin) = find_bin_for("muse") {
                let mut cmd = Command::new(&bin);
                cmd.args(["logout"]).env("MUSE_NO_AUTO_UPDATE", "1");
                let _ = tokio::time::timeout(Duration::from_secs(30), cmd.output()).await;
            }
        }
        "antigravity" => {
            if let Some(bin) = find_bin_for("antigravity") {
                let (args, env) = acp_launch_args(harness_def("antigravity").unwrap(), &bin);
                let _ = crate::acp::acp_logout(&bin, &args, &env, None).await;
            }
            for f in ["antigravity-oauth-token", "antigravity-oauth-token-unified"] {
                let _ = std::fs::remove_file(antigravity_app_data().join(f));
            }
        }
        "cursor" => {
            if let Some(bin) = find_bin_for("cursor") {
                let _ = crate::harness::run_capture(&bin, &["logout"], Duration::from_secs(30)).await;
            }
        }
        "cline" => {
            if let Some(bin) = find_bin_for("cline") {
                let (args, env) = acp_launch_args(harness_def("cline").unwrap(), &bin);
                let _ = crate::acp::acp_logout(&bin, &args, &env, None).await;
            }
        }
        "kimi" => {
            if let Some(bin) = find_bin_for("kimi") {
                let _ = crate::harness::run_capture_env(&bin, &["logout".into()], &[("KIMI_CLI_NO_AUTO_UPDATE".into(), "1".into())], Duration::from_secs(30)).await;
            }
        }
        "devin" => {
            if let Some(bin) = find_bin_for("devin") {
                let _ = crate::harness::run_capture(&bin, &["auth", "logout"], Duration::from_secs(30)).await;
            }
        }
        "copilot" => {
            if let Some(bin) = find_bin_for("copilot") {
                let (args, env) = acp_launch_args(harness_def("copilot").unwrap(), &bin);
                let _ = crate::acp::acp_logout(&bin, &args, &env, None).await;
            }
        }
        "mistral" => {
            if let Some(bin) = find_bin_for("mistral") {
                let (args, env) = acp_launch_args(harness_def("mistral").unwrap(), &bin);
                let _ = crate::acp::acp_logout(&bin, &args, &env, Some("_auth/signOut")).await;
            }
        }
        "hermes" => {
            if let Some(bin) = find_bin_for("hermes") {
                let _ = crate::harness::run_capture(&bin, &["auth", "logout", "nous"], Duration::from_secs(20)).await;
            }
        }
        "ollama" | "lmstudio" | "t3code" => {}
        _ => {}
    }
    let installed = find_bin_for(id).is_some();
    Ok(detect(id, secrets, installed).await)
}

fn env_override_id(_id: &str) -> bool { false }

// ---------- login plans ----------

#[derive(Debug, Clone)]
pub struct CmdSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub stdin: Option<String>,
    pub close_stdin: bool,
    pub use_pty: bool,
    pub timeout_secs: u64,
}

#[derive(Debug, Clone)]
pub struct AcpLoginSpec {
    pub bin: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub method_id: String,
}

#[derive(Debug, Clone)]
pub enum LoginKind {
    Command(CmdSpec),
    Acp(AcpLoginSpec),
    OpenCodeDevice { server: String },
    OpenCodeCli { target: Option<String> },
    MuseDevice,
    External { message: String },
}

#[derive(Debug, Clone)]
pub struct LoginPlan {
    pub flow: String,
    pub kind: LoginKind,
}

fn require_bin(id: &str) -> anyhow::Result<PathBuf> {
    find_bin_for(id).ok_or_else(|| anyhow::anyhow!("{} CLI is not installed", harness_def(id).map(|d| d.name).unwrap_or(id)))
}

fn pi_login_spec(provider: &str, method: &str) -> anyhow::Result<LoginPlan> {
    let bin = require_bin("pi").map_err(|_| anyhow::anyhow!("Pi CLI is not installed"))?;
    let mut args = vec!["auth".to_string(), "login".to_string(), provider.to_string()];
    if matches!(method, "oauth" | "device" | "paste" | "browser") { args.push("--no-browser".into()); }
    Ok(LoginPlan {
        flow: "paste".into(),
        kind: LoginKind::Command(CmdSpec {
            program: bin, args, env: Vec::new(), stdin: None, close_stdin: false, use_pty: true, timeout_secs: 600,
        }),
    })
}

pub fn plan_login(id: &str, method: &str, provider: Option<&str>, server: Option<&str>) -> anyhow::Result<LoginPlan> {
    let id = normalize_harness_id(id);
    let def = harness_def(id).ok_or_else(|| anyhow::anyhow!("unknown harness {id}"))?;
    let method_lower = method.trim().to_lowercase();
    let method_norm: &str = match method_lower.as_str() {
        "" | "default" => "",
        "key" | "api-key" | "apikey" => "api_key",
        "code" | "device-code" | "device_code" => "device",
        "oauth" | "browser" => "browser",
        "paste" => "paste",
        "link" => "link",
        "terminal" => "terminal",
        other => other,
    };
    let methods = methods_for(id);
    let selected = if method_norm.is_empty() {
        methods.iter().find(|m| m.kind != "api_key" && m.kind != "external").or_else(|| methods.first())
            .map(|m| m.id.clone()).unwrap_or_default()
    } else {
        // allow aliasing browser<->oauth etc.
        let norm: Vec<&str> = match method_norm {
            "browser" => vec!["browser", "oauth", "paste", "link"],
            other => vec![other],
        };
        methods.iter().find(|m| norm.contains(&m.id.as_str()) || norm.contains(&m.kind.as_str()))
            .map(|m| m.id.clone()).unwrap_or_else(|| method_norm.to_string())
    };
    if selected == "api_key" {
        return Ok(LoginPlan { flow: "api_key".into(), kind: LoginKind::External {
            message: "Use the API key endpoint or pass a key with method=api_key.".into(),
        }});
    }
    if selected == "external" {
        let message = methods_for(id).iter().find(|m| m.id == "external")
            .map(|m| m.description.clone())
            .unwrap_or_else(|| "This provider manages sign-in in its own app.".into());
        return Ok(LoginPlan { flow: "external".into(), kind: LoginKind::External { message } });
    }
    match id {
        "codex" => {
            let bin = require_bin("codex")?;
            let flow = if selected == "device" { "device" } else { "browser" };
            let args = if selected == "device" { vec!["login".into(), "--device-auth".into()] } else { vec!["login".into()] };
            Ok(LoginPlan { flow: flow.into(), kind: LoginKind::Command(CmdSpec {
                program: bin, args, env: Vec::new(), stdin: None, close_stdin: false, use_pty: false, timeout_secs: 600,
            })})
        }
        "claude" => {
            let bin = require_bin("claude")?;
            Ok(LoginPlan { flow: "paste".into(), kind: LoginKind::Command(CmdSpec {
                program: bin, args: vec!["auth".into(), "login".into(), "--claudeai".into()],
                env: Vec::new(), stdin: None, close_stdin: false, use_pty: true, timeout_secs: 600,
            })})
        }
        "grok" => {
            let bin = require_bin("grok")?;
            let flow = if selected == "device" { "device" } else { "browser" };
            let mut args = vec!["--no-auto-update".into(), "login".into()];
            if selected == "device" { args.push("--device-auth".into()); }
            Ok(LoginPlan { flow: flow.into(), kind: LoginKind::Command(CmdSpec {
                program: bin, args, env: vec![("GROK_OAUTH2_REFERRER".into(), "openbot".into())],
                stdin: None, close_stdin: false, use_pty: selected != "device", timeout_secs: 600,
            })})
        }
        "opencode" => {
            if selected == "account" {
                Ok(LoginPlan { flow: "device".into(), kind: LoginKind::OpenCodeDevice {
                    server: server.unwrap_or("https://opencode.ai/console").trim_end_matches('/').to_string(),
                }})
            } else if selected == "cli" {
                let bin = require_bin("opencode")?;
                let mut args = vec!["--standalone".to_string(), "auth".to_string(), "login".to_string()];
                if let Some(p) = provider.filter(|p| !p.trim().is_empty()) { args.push(p.trim().to_string()); }
                Ok(LoginPlan { flow: "browser".into(), kind: LoginKind::Command(CmdSpec {
                    program: bin, args, env: Vec::new(), stdin: None, close_stdin: false, use_pty: true, timeout_secs: 600,
                })})
            } else {
                Ok(LoginPlan { flow: "device".into(), kind: LoginKind::External { message: "OpenCode sign-in method not supported".into() }})
            }
        }
        "pi" | "deepseek" | "openrouter" | "inception" => {
            let prov = provider.map(|s| s.trim()).filter(|s| !s.is_empty())
                .unwrap_or(if id == "pi" { "openrouter" } else { id });
            pi_login_spec(prov, selected.as_str())
        }
        "muse" => Ok(LoginPlan { flow: "device".into(), kind: LoginKind::MuseDevice }),
        "antigravity" => {
            let bin = require_bin("antigravity")?;
            let args = vec![
                "acp".into(),
                format!("--gemini-dir={}", gemini_home().display()),
                "--app-data-dir=antigravity-acp".into(),
                "--login".into(),
            ];
            let env = vec![
                ("WSL_DISTRO_NAME".into(), "OpenBot".into()),
                ("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into()),
                ("SSH_CONNECTION".into(), "127.0.0.1 0 127.0.0.1 0".into()),
            ];
            Ok(LoginPlan { flow: "paste".into(), kind: LoginKind::Command(CmdSpec {
                program: bin, args, env, stdin: None, close_stdin: false, use_pty: true, timeout_secs: 600,
            })})
        }
        "cursor" => {
            let bin = require_bin("cursor")?;
            Ok(LoginPlan { flow: "link".into(), kind: LoginKind::Command(CmdSpec {
                program: bin, args: vec!["login".into()],
                env: vec![("NO_OPEN_BROWSER".into(), "1".into())], stdin: None, close_stdin: false, use_pty: false, timeout_secs: 600,
            })})
        }
        "cline" => {
            let bin = require_bin("cline")?;
            Ok(LoginPlan { flow: "device".into(), kind: LoginKind::Command(CmdSpec {
                program: bin, args: vec!["auth".into(), "-p".into(), "cline".into()],
                env: vec![("CLINE_SESSION_BACKEND_MODE".into(), "local".into()), ("CLINE_NO_AUTO_UPDATE".into(), "1".into())],
                stdin: None, close_stdin: false, use_pty: true, timeout_secs: 600,
            })})
        }
        "kimi" => {
            let bin = require_bin("kimi")?;
            Ok(LoginPlan { flow: "browser".into(), kind: LoginKind::Command(CmdSpec {
                program: bin, args: vec!["login".into()],
                env: vec![("KIMI_CLI_NO_AUTO_UPDATE".into(), "1".into())],
                stdin: None, close_stdin: false, use_pty: true, timeout_secs: 600,
            })})
        }
        "devin" => {
            let bin = require_bin("devin")?;
            Ok(LoginPlan { flow: "browser".into(), kind: LoginKind::Acp(AcpLoginSpec {
                bin, args: vec!["acp".into()], env: Vec::new(), method_id: "devin-browser".into(),
            })})
        }
        "copilot" => {
            let bin = require_bin("copilot")?;
            let device = selected == "device";
            let args = if device { vec!["login".into(), "--device-code".into()] } else { vec!["login".into()] };
            Ok(LoginPlan { flow: if device { "device" } else { "browser" }.into(), kind: LoginKind::Command(CmdSpec {
                program: bin, args, env: vec![("COPILOT_AUTO_UPDATE".into(), "false".into())],
                stdin: None, close_stdin: device, use_pty: false, timeout_secs: 600,
            })})
        }
        "mistral" => {
            let bin = require_bin("mistral")?;
            let delegated = selected == "device" || selected == "link";
            let (args, env) = acp_launch_args(def, &bin);
            let mut env = env;
            let method_id = if delegated { "browser-auth-delegated" } else { "browser-auth" };
            if delegated { env.push(("VIBE_CLI_OIDC_FLOW".into(), "device".into())); }
            Ok(LoginPlan { flow: if delegated { "link".into() } else { "browser".into() }, kind: LoginKind::Acp(AcpLoginSpec {
                bin, args, env, method_id: method_id.into(),
            })})
        }
        "hermes" => {
            let bin = require_bin("hermes")?;
            let device = selected == "device";
            let mut args = vec!["auth".into(), "add".into(), "nous".into(), "--type".into(), "oauth".into()];
            if device { args.push("--no-browser".into()); }
            Ok(LoginPlan { flow: if device { "device" } else { "browser" }.into(), kind: LoginKind::Command(CmdSpec {
                program: bin, args, env: Vec::new(), stdin: None, close_stdin: device, use_pty: !device, timeout_secs: 600,
            })})
        }
        "t3code" => Ok(LoginPlan { flow: "external".into(), kind: LoginKind::External {
            message: "T3 Code sign-ins are managed in the T3 Code app (or via `t3`); OpenBot uses its running server and providers.".into(),
        }}),
        _ => Ok(LoginPlan { flow: "external".into(), kind: LoginKind::External {
            message: format!("{} has no interactive sign-in.", def.name),
        }}),
    }
}

// ---------- login output parsing ----------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedPrompt {
    pub verification_url: Option<String>,
    pub verification_url_complete: Option<String>,
    pub user_code: Option<String>,
    pub instructions: Option<String>,
}

fn find_urls(text: &str) -> Vec<String> {
    let re = regex::Regex::new(r#"https://[^\s"'<>]+"#).unwrap();
    re.find_iter(text).map(|m| {
        let mut u = m.as_str().to_string();
        while u.ends_with(['.', ',', ';', ')', ']', '}']) { u.pop(); }
        u.replace("&amp;", "&")
    }).collect()
}

fn find_user_code(text: &str) -> Option<String> {
    let patterns = [
        r#"(?i)enter (?:this )?(?:one[- ]?time )?code(?:[^:\n]{0,60}:)?\s*\n?\s*([A-Z0-9]{3,12}(?:-[A-Z0-9]{3,12})*)"#,
        r#"(?i)confirm this code[^\n]*\n\s*([A-Z0-9]{3,12}(?:-[A-Z0-9]{3,12})*)"#,
        r#"(?i)\bcode(?:\s+is)?\s*[:=]\s*([A-Z0-9]{3,12}(?:-[A-Z0-9]{3,12})*)"#,
        r#"(?i)user[_ ]code["'\s:=]+([A-Za-z0-9]{3,12}(?:-[A-Za-z0-9]{3,12})*)"#,
    ];
    for p in patterns {
        if let Ok(re) = regex::Regex::new(p) {
            if let Some(c) = re.captures(text) {
                if let Some(m) = c.get(1) {
                    let v = m.as_str().to_uppercase();
                    // Reject obvious non-codes like "code" words or URLs.
                    if !v.contains("HTTP") { return Some(v); }
                }
            }
        }
    }
    // standalone device-code line (e.g. ABCD-1234) near a URL
    let re = regex::Regex::new(r#"(?m)^\s*([A-Z0-9]{4,8}-[A-Z0-9]{4,8})\s*$"#).ok()?;
    re.captures(text).and_then(|c| c.get(1)).map(|m| m.as_str().to_string())
}

pub fn parse_login_prompt(flow: &str, raw: &str) -> Option<ParsedPrompt> {
    let text = strip_ansi(raw).replace('\r', "\n");
    let mut out = ParsedPrompt::default();
    // JSON device code event line (Codex/Grok style)
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('{') && l.contains("verification_url") {
            if let Ok(v) = serde_json::from_str::<Value>(l) {
                let url = v.pointer("/data/verification_url").and_then(|x| x.as_str())
                    .or_else(|| v.get("verification_url").and_then(|x| x.as_str()));
                let code = v.pointer("/data/user_code").and_then(|x| x.as_str())
                    .or_else(|| v.get("user_code").and_then(|x| x.as_str()));
                if let Some(u) = url { out.verification_url_complete = Some(u.to_string()); out.verification_url = Some(u.split('?').next().unwrap_or(u).to_string()); }
                if let Some(c) = code { out.user_code = Some(c.to_string()); }
            }
        }
    }
    let urls = find_urls(&text);
    if out.verification_url.is_none() {
        if let Some(u) = urls.first() {
            let base = u.split('?').next().unwrap_or(u).to_string();
            out.verification_url = Some(base);
            if u.contains('?') { out.verification_url_complete = Some(u.clone()); }
            // Prefer complete URL for user convenience when it carries user_code
            if u.contains("user_code=") || u.contains("code=") { out.verification_url_complete = Some(u.clone()); }
        }
    }
    if out.user_code.is_none() { out.user_code = find_user_code(&text); }
    let flow = if flow == "code" { "device" } else { flow };
    match flow {
        "device" => {
            if out.user_code.is_none() && out.verification_url.is_none() { return None; }
            out.instructions = Some("Open the verification link and enter the one-time code.".into());
        }
        "paste" => {
            let lower = text.to_lowercase();
            let mentions_paste = lower.contains("paste") && (lower.contains("code") || lower.contains("authoriz"));
            if out.verification_url.is_none() && !mentions_paste { return None; }
            out.instructions = Some("Open the link, sign in, then paste the authorization code below.".into());
        }
        "link" | "browser" => {
            if out.verification_url.is_none() { return None; }
            out.instructions = Some("Open the link in a browser to finish signing in.".into());
        }
        _ => {
            if out.verification_url.is_none() { return None; }
        }
    }
    Some(out)
}

/// Parse `codex --version` style etc. Tests live here for parsers.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codex_device_output() {
        let out = "Follow these steps to sign in with ChatGPT using device code authorization:\n1. Open this link in your browser and sign in to your account: https://auth.openai.com/codex/device\n2. Enter this one-time code (expires in 15 minutes): 1A2B-3C4D\n";
        let p = parse_login_prompt("device", out).unwrap();
        assert_eq!(p.verification_url.as_deref(), Some("https://auth.openai.com/codex/device"));
        assert_eq!(p.user_code.as_deref(), Some("1A2B-3C4D"));
    }
    #[test]
    fn parses_json_device_event() {
        let out = "{\"type\":\"verification_url\",\"data\":{\"verification_url\":\"https://example.com/device?code=ZZ\",\"user_code\":\"WXYZ-1234\"}}\n";
        let p = parse_login_prompt("device", out).unwrap();
        assert_eq!(p.verification_url_complete.as_deref(), Some("https://example.com/device?code=ZZ"));
        assert_eq!(p.user_code.as_deref(), Some("WXYZ-1234"));
    }
    #[test]
    fn parses_paste_url() {
        let out = "Visit https://claude.ai/oauth/authorize?code=true and paste the authorization code here";
        let p = parse_login_prompt("paste", out).unwrap();
        assert_eq!(p.verification_url.as_deref(), Some("https://claude.ai/oauth/authorize"));
        assert!(p.verification_url_complete.is_some());
    }
    #[test]
    fn parses_link_url() {
        let out = "Opening browser...\nhttps://cursor.com/login?state=abc\n";
        let p = parse_login_prompt("link", out).unwrap();
        assert_eq!(p.verification_url_complete.as_deref(), Some("https://cursor.com/login?state=abc"));
    }
    #[test]
    fn decodes_jwt_email() {
        // {"email":"a@b.com"} base64url
        assert_eq!(email_from_jwt("x.eyJlbWFpbCI6ImFAYi5jb20ifQ.sig").as_deref(), Some("a@b.com"));
    }
    #[test]
    fn strips_ansi() {
        assert_eq!(strip_ansi("\x1b[32mhello\x1b[0m").trim(), "hello");
    }
}

#[allow(dead_code)]
fn _unused(_: ModelInfo) {}
