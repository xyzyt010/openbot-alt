//! Harness prompt execution. One entry point (`run_prompt`) handles every
//! provider family:
//!
//! - Claude Code CLI (`claude -p`, system prompt via `--append-system-prompt`)
//! - Codex (`codex exec`, model + reasoning effort config)
//! - OpenCode (`opencode run --format json`, streaming JSON deltas)
//! - Pi + key-only providers (DeepSeek / OpenRouter / Inception) via `pi -p`
//! - ACP harnesses (Grok, Cursor, Cline, Kimi, Devin, Copilot, Mistral,
//!   Hermes, Gemini/Antigravity, custom ACP agents)
//! - Muse Code over MSP
//! - T3 Code bridge (`t3 thread start --wait --json`)
//! - Local OpenAI-compatible endpoints (Ollama / LM Studio)
//!
//! Shared context: the agent's profile (`instructions`), server personality
//! rules, workspace instruction files (for harnesses that do not read them
//! natively), recent conversation history and finally the new user message.

use crate::auth;
use crate::config::Config;
use crate::harness::{harness_def, key_env_for, normalize_harness_id, HarnessDef, HarnessKind, HarnessRegistry};
use crate::protocol::Agent;
use crate::secrets::SecretStore;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub type DeltaSink = Arc<dyn Fn(&str) + Send + Sync>;

pub struct RunRequest<'a> {
    pub agent: &'a Agent,
    pub user_text: &'a str,
    /// Prior conversation turns as (role, text), oldest first.
    pub prior: Vec<(String, String)>,
    pub cfg: &'a Config,
    pub registry: &'a HarnessRegistry,
    pub secrets: &'a SecretStore,
}

fn truncate_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n).collect::<String>()) }
}

fn read_instruction_file(workspace: &str) -> Option<(String, String)> {
    let ws = Path::new(workspace);
    for name in ["AGENTS.md", "CLAUDE.md"] {
        let p = ws.join(name);
        if let Ok(text) = std::fs::read_to_string(&p) {
            let text = text.trim();
            if !text.is_empty() {
                return Some((name.to_string(), truncate_chars(text, 32_000)));
            }
        }
    }
    None
}

/// Compose the developer/system instruction text for an agent.
pub fn compose_system(agent: &Agent, cfg: &Config, include_workspace_file: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut profile = format!("<agent_profile>\nname: {}\n", agent.name);
    if !agent.instructions.trim().is_empty() {
        profile.push_str("instructions:\n");
        profile.push_str(agent.instructions.trim());
        profile.push('\n');
    }
    profile.push_str("</agent_profile>");
    parts.push(profile);
    let global = cfg.personality_instructions.trim();
    let preset = cfg.personality_preset.trim();
    if !global.is_empty() || (!preset.is_empty() && preset != "Friendly") {
        let mut rules = String::from("<rules_for_every_agent>\n");
        if !preset.is_empty() { rules.push_str(&format!("Response style: {preset}.\n")); }
        if !global.is_empty() { rules.push_str(global); rules.push('\n'); }
        rules.push_str("</rules_for_every_agent>");
        parts.push(rules);
    }
    if include_workspace_file {
        if let Some((name, text)) = read_instruction_file(&agent.workspace) {
            parts.push(format!("<agent_instructions file=\"{name}\">\n{text}\n</agent_instructions>"));
        }
    }
    parts.join("\n\n")
}

fn build_prompt(system: &str, prior: &[(String, String)], user_text: &str, include_system: bool) -> String {
    let mut out = String::new();
    if include_system && !system.trim().is_empty() {
        out.push_str("<openbot_developer_instructions>\n");
        out.push_str(system.trim());
        out.push_str("\n</openbot_developer_instructions>\n\n");
    }
    let prior = if prior.len() > 12 { &prior[prior.len() - 12..] } else { prior };
    if !prior.is_empty() {
        out.push_str("<conversation_history>\n");
        for (role, text) in prior {
            let who = if role == "user" { "USER" } else { "AGENT" };
            out.push_str(&format!("{who}: {}\n", truncate_chars(text, 2000)));
        }
        out.push_str("</conversation_history>\n\n");
    }
    out.push_str("<user_message>\n");
    out.push_str(user_text);
    out.push_str("\n</user_message>");
    out
}

fn resolve_bin(req: &RunRequest<'_>, def: &HarnessDef) -> anyhow::Result<PathBuf> {
    req.registry.resolve(def).0.ok_or_else(|| {
        anyhow::anyhow!("{} is not installed — download it on the Providers page or install the CLI", def.name)
    })
}

fn key_env(req: &RunRequest<'_>, harness: &str) -> Vec<(String, String)> {
    let h = normalize_harness_id(harness);
    let var = key_env_for(h);
    match req.secrets.get(h) {
        Some(k) if !k.is_empty() => vec![(var.to_string(), k)],
        _ => Vec::new(),
    }
}

async fn run_output(
    bin: &Path, args: &[String], env: &[(String, String)], cwd: &Path,
    stdin_data: Option<&str>, timeout_secs: u64,
) -> anyhow::Result<(bool, String, String)> {
    let mut cmd = Command::new(bin);
    cmd.args(args).current_dir(cwd)
        .stdin(if stdin_data.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    for (k, v) in env { cmd.env(k, v); }
    let mut child = cmd.spawn().map_err(|e| anyhow::anyhow!("failed to start {}: {e}", bin.display()))?;
    if let Some(data) = stdin_data {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(data.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }
    }
    let out = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait_with_output()).await
        .map_err(|_| anyhow::anyhow!("{} timed out after {timeout_secs}s", bin.display()))??;
    Ok((out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned()))
}

fn clean_output(s: &str) -> String {
    auth::strip_ansi(s).trim().to_string()
}

fn json_error_status(v: &serde_json::Value) -> Option<u64> {
    for key in ["status", "statusCode", "status_code", "code"] {
        if let Some(n) = v.get(key).and_then(|x| x.as_u64()) {
            if n >= 400 { return Some(n); }
        }
    }
    None
}

/// Pull a readable error message out of provider/CLI JSON payloads (for
/// example OpenCode's streamed `{"type":"error", "error":{...},
/// "response":{"body":"{\"message\":\"Free usage limit reached...\"}"}}`).
fn json_error_message(v: &serde_json::Value) -> Option<(String, Option<u64>)> {
    if let Some(err) = v.get("error") {
        if let Some(s) = err.as_str() {
            let s = s.trim();
            if s.starts_with('{') {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(s) {
                    if let Some((m, st)) = json_error_message(&parsed) {
                        return Some((m, st.or_else(|| json_error_status(v))));
                    }
                }
            }
            if !s.is_empty() { return Some((s.to_string(), json_error_status(v))); }
        }
        if let Some(msg) = err.get("message").and_then(|m| m.as_str()).map(str::trim).filter(|m| !m.is_empty()) {
            return Some((msg.to_string(), json_error_status(err).or_else(|| json_error_status(v))));
        }
        if let Some((m, st)) = json_error_message(err) {
            return Some((m, st.or_else(|| json_error_status(v))));
        }
    }
    if let Some(resp) = v.get("response") {
        if let Some(body) = resp.get("body") {
            if let Some(s) = body.as_str() {
                let s = s.trim();
                if s.starts_with('{') {
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(s) {
                        if let Some((m, st)) = json_error_message(&parsed) {
                            return Some((m, st.or_else(|| json_error_status(resp))));
                        }
                    }
                }
                if !s.is_empty() {
                    let short: String = s.chars().take(500).collect();
                    return Some((short, json_error_status(resp)));
                }
            }
            if let Some((m, st)) = json_error_message(body) {
                return Some((m, st.or_else(|| json_error_status(resp))));
            }
        }
        if let Some((m, st)) = json_error_message(resp) {
            return Some((m, st.or_else(|| json_error_status(resp))));
        }
    }
    if let Some(msg) = v.get("message").and_then(|m| m.as_str()).map(str::trim).filter(|m| !m.is_empty()) {
        return Some((msg.to_string(), json_error_status(v)));
    }
    None
}

fn friendly_json_error(prefix: &str, raw: &str) -> Option<String> {
    for line in raw.lines() {
        let l = line.trim();
        if !l.starts_with('{') { continue; }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else { continue };
        let is_error = v.get("type").and_then(|t| t.as_str()) == Some("error")
            || v.get("error").is_some()
            || v.get("response").is_some()
            || json_error_status(&v).is_some();
        if !is_error { continue; }
        if let Some((msg, status)) = json_error_message(&v) {
            let status = status.or_else(|| v.get("response").and_then(json_error_status));
            let lower = msg.to_lowercase();
            let mut out = if lower.contains("sign in") || lower.contains("sign-in") || lower.contains("login") || lower.contains("auth")
                || lower.contains("unauthorized") || lower.contains("api key") || lower.contains("credential") {
                format!("{prefix}: sign-in required — {msg}")
            } else {
                format!("{prefix}: {msg}")
            };
            if let Some(st) = status {
                if !out.contains("HTTP") { out.push_str(&format!(" (HTTP {st})")); }
            }
            return Some(out);
        }
    }
    None
}

fn error_from_failure(prefix: &str, stdout: &str, stderr: &str) -> anyhow::Error {
    let raw = if stderr.trim().is_empty() { stdout } else { stderr };
    if let Some(friendly) = friendly_json_error(prefix, raw) {
        return anyhow::anyhow!(friendly);
    }
    // Some CLIs put structured errors on stdout while stderr has a crash line;
    // try the other stream too before falling back to the raw tail.
    let other = if stderr.trim().is_empty() { "" } else { stdout };
    if !other.trim().is_empty() {
        if let Some(friendly) = friendly_json_error(prefix, other) {
            return anyhow::anyhow!(friendly);
        }
    }
    let text = clean_output(raw);
    let tail: String = text.chars().rev().take(900).collect::<String>().chars().rev().collect();
    let lower = tail.to_lowercase();
    if lower.contains("sign in") || lower.contains("sign-in") || lower.contains("login") || lower.contains("auth")
        || lower.contains("unauthorized") || lower.contains("api key") || lower.contains("credential") {
        anyhow::anyhow!("{prefix}: sign-in required — {tail}")
    } else if tail.is_empty() {
        anyhow::anyhow!("{prefix} failed")
    } else {
        anyhow::anyhow!("{prefix}: {tail}")
    }
}

pub async fn run_prompt(req: RunRequest<'_>, on_delta: DeltaSink) -> anyhow::Result<String> {
    let harness = normalize_harness_id(&req.agent.harness);
    // custom ACP agent?
    if let Some(c) = req.cfg.custom_acp_agents.iter().find(|c| c.id == req.agent.harness || c.id == harness) {
        let bin = crate::harness::which(&c.command)
            .ok_or_else(|| anyhow::anyhow!("custom ACP binary `{}` not found", c.command))?;
        let system = compose_system(req.agent, req.cfg, true);
        let prompt = build_prompt(&system, &req.prior, req.user_text, true);
        let mut d = String::new();
        let model = if req.agent.model.is_empty() { None } else { Some(req.agent.model.as_str()) };
        let out = crate::acp::acp_prompt_env(&bin, &c.args, &[], Path::new(&req.agent.workspace), &prompt, model, |t| {
            d.push_str(t);
            on_delta(t);
        }).await?;
        return Ok(if out.is_empty() { d } else { out });
    }
    let def = harness_def(&harness).ok_or_else(|| anyhow::anyhow!("unknown harness `{}`", req.agent.harness))?;
    let model = req.agent.model.trim();
    let effort = req.agent.reasoning_effort.trim();
    let workspace = Path::new(&req.agent.workspace);
    if !workspace.exists() {
        let _ = std::fs::create_dir_all(workspace);
    }
    let bin = resolve_bin(&req, def)?;

    match def.id {
        "claude" => {
            let system = compose_system(req.agent, req.cfg, false);
            let prompt = build_prompt(&system, &req.prior, req.user_text, false);
            let mut args: Vec<String> = vec!["-p".into()];
            if !model.is_empty() { args.push("--model".into()); args.push(model.into()); }
            if !system.trim().is_empty() { args.push("--append-system-prompt".into()); args.push(system); }
            args.push("--dangerously-skip-permissions".into());
            let env = key_env(&req, "claude");
            let (mut ok, mut stdout, mut stderr) = run_output(&bin, &args, &env, workspace, Some(&prompt), 900).await?;
            // Older CLIs may not know the permission flag: retry without it.
            if !ok && (stderr.contains("unknown option") || stderr.contains("unexpected argument") || stderr.contains("unrecognized")) {
                args.retain(|a| a != "--dangerously-skip-permissions");
                let r = run_output(&bin, &args, &env, workspace, Some(&prompt), 900).await?;
                ok = r.0; stdout = r.1; stderr = r.2;
            }
            if !ok { return Err(error_from_failure("Claude failed", &stdout, &stderr)); }
            let text = clean_output(&stdout);
            if !text.is_empty() { on_delta(&text); }
            Ok(text)
        }
        "codex" => {
            let system = compose_system(req.agent, req.cfg, false);
            let prompt = build_prompt(&system, &req.prior, req.user_text, true);
            let mut args: Vec<String> = vec!["exec".into(), "--skip-git-repo-check".into(), "--color".into(), "never".into()];
            if !model.is_empty() { args.push("-m".into()); args.push(model.into()); }
            if !effort.is_empty() && effort != "default" {
                args.push("-c".into());
                args.push(format!("model_reasoning_effort=\"{}\"", effort));
            }
            args.push(prompt);
            let env = key_env(&req, "codex");
            let (ok, stdout, stderr) = run_output(&bin, &args, &env, workspace, None, 900).await?;
            if !ok { return Err(error_from_failure("Codex failed", &stdout, &stderr)); }
            let text = clean_output(&stdout);
            if !text.is_empty() { on_delta(&text); }
            Ok(text)
        }
        "opencode" => {
            let system = compose_system(req.agent, req.cfg, false);
            let prompt = build_prompt(&system, &req.prior, req.user_text, true);
            let mut args: Vec<String> = vec!["--standalone".into(), "run".into(), "--auto".into(), "--format".into(), "json".into()];
            if !model.is_empty() { args.push("-m".into()); args.push(model.into()); }
            args.push(prompt);
            let env = key_env(&req, "opencode");
            let (ok, stdout, stderr) = run_output(&bin, &args, &env, workspace, None, 900).await?;
            if !ok && stdout.trim().is_empty() {
                return Err(error_from_failure("OpenCode failed", &stdout, &stderr));
            }
            // Parse streamed JSON events: {"type":"text","part":{"type":"text","text":"…"}}
            let mut full = String::new();
            let mut saw_json_text = false;
            for line in stdout.lines() {
                let line = line.trim();
                if line.is_empty() || !line.starts_with('{') { continue; }
                let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
                if v.get("type").and_then(|t| t.as_str()) == Some("text") {
                    if let Some(text) = v.pointer("/part/text").and_then(|t| t.as_str()) {
                        saw_json_text = true;
                        if text.starts_with(&full) {
                            let delta = &text[full.len()..];
                            if !delta.is_empty() { full.push_str(delta); on_delta(delta); }
                        } else {
                            full.push_str(text);
                            on_delta(text);
                        }
                    }
                }
            }
            if saw_json_text {
                if !ok { return Err(error_from_failure("OpenCode failed", &full, &stderr)); }
                Ok(full)
            } else {
                if !ok { return Err(error_from_failure("OpenCode failed", &stdout, &stderr)); }
                let text = clean_output(&stdout);
                if !text.is_empty() { on_delta(&text); }
                Ok(text)
            }
        }
        "pi" | "deepseek" | "openrouter" | "inception" => {
            let system = compose_system(req.agent, req.cfg, false);
            let prompt = build_prompt(&system, &req.prior, req.user_text, false);
            let provider = if def.id == "pi" { None } else { Some(def.id) };
            let mut args: Vec<String> = vec!["-p".into(), "--mode".into(), "text".into()];
            if !system.trim().is_empty() { args.push("--append-system-prompt".into()); args.push(system); }
            let mut env = key_env(&req, &harness);
            let mut _ext_file: Option<PathBuf> = None;
            if let Some(p) = provider {
                args.push("--provider".into()); args.push(p.into());
                let bare = model.strip_prefix(&format!("{p}/")).unwrap_or(model);
                let chosen = if bare.is_empty() {
                    let d = if def.default_model.is_empty() { "deepseek-v4-pro" } else { def.default_model };
                    d.to_string()
                } else { bare.to_string() };
                let mut m = chosen;
                if !effort.is_empty() && !m.contains(':') && matches!(effort, "off" | "minimal" | "low" | "medium" | "high" | "xhigh") {
                    m.push(':'); m.push_str(effort);
                }
                args.push("--model".into()); args.push(m);
                if let Some(k) = req.secrets.get(def.id).or_else(|| std::env::var(key_env_for(def.id)).ok()) {
                    if p == "inception" {
                        // Pi has no built-in Inception provider; register it via
                        // a throwaway extension (baseUrl + Mercury models + key).
                        let ext_dir = crate::data_dir().join("tmp").join(format!("pi-inception-{}", uuid::Uuid::new_v4()));
                        std::fs::create_dir_all(&ext_dir)?;
                        let ext = ext_dir.join("index.js");
                        let js = format!(r#"export default function (pi) {{
  const levels = {{ off: "instant", minimal: null, low: "low", medium: "medium", high: "high", xhigh: null, max: null }};
  const model = (id, name, contextWindow, maxTokens) => ({{ id, name, reasoning: true, input: ["text"], contextWindow, maxTokens, thinkingLevelMap: levels }});
  pi.registerProvider("inception", {{
    baseUrl: "https://api.inceptionlabs.ai/v1", api: "openai-completions", apiKey: {},
    models: [model("mercury-3", "Mercury 3", 1000000, 131072), model("mercury-2.5", "Mercury 2.5", 260000, 65536), model("mercury-2", "Mercury 2", 128000, 50000)],
  }});
}}
"#, serde_json::to_string(&k)?);
                        std::fs::write(&ext, js)?;
                        args.push("--extension".into()); args.push(ext.to_string_lossy().into_owned());
                        _ext_file = Some(ext_dir);
                    } else {
                        env.push((key_env_for(def.id).to_string(), k));
                    }
                }
            } else if !model.is_empty() {
                let mut m = model.to_string();
                if !m.contains(':') && !effort.is_empty() && matches!(effort, "off" | "minimal" | "low" | "medium" | "high" | "xhigh") {
                    m.push(':'); m.push_str(effort);
                }
                args.push("--model".into()); args.push(m);
            }
            args.push(prompt);
            let (ok, stdout, stderr) = run_output(&bin, &args, &env, workspace, None, 900).await?;
            if let Some(dir) = _ext_file { let _ = std::fs::remove_dir_all(dir); }
            if !ok { return Err(error_from_failure("Pi failed", &stdout, &stderr)); }
            let text = clean_output(&stdout);
            if !text.is_empty() { on_delta(&text); }
            Ok(text)
        }
        "muse" => {
            let system = compose_system(req.agent, req.cfg, true);
            let prompt = build_prompt(&system, &req.prior, req.user_text, true);
            let mut d = String::new();
            let out = crate::muse::run_prompt(&bin, workspace, &prompt,
                if model.is_empty() { None } else { Some(model) },
                if effort.is_empty() { None } else { Some(effort) },
                |t| { d.push_str(t); on_delta(t); }).await?;
            Ok(if out.is_empty() { d } else { out })
        }
        "t3code" => run_t3(&req, &bin, model, effort).await,
        "ollama" | "lmstudio" => run_openai_compat(&req, def).await,
        _ => {
            let (args, env_base) = auth::acp_launch_args(def, &bin);
            let system = compose_system(req.agent, req.cfg, true);
            let prompt = build_prompt(&system, &req.prior, req.user_text, true);
            let mut env = env_base;
            env.extend(key_env(&req, def.id));
            if harness == "cursor" && req.secrets.has("cursor") {
                env.push(("CURSOR_AUTH_TOKEN".into(), String::new()));
                env.push(("AGENT_CLI_CREDENTIAL_STORE".into(), "memory".into()));
            }
            if def.kind != HarnessKind::Acp {
                anyhow::bail!("harness {} is not executable yet", def.name);
            }
            let model_opt = if model.is_empty() { None } else { Some(model) };
            let mut local = String::new();
            let out = crate::acp::acp_prompt_env(&bin, &args, &env, workspace, &prompt, model_opt, |t| {
                local.push_str(t);
                on_delta(t);
            }).await?;
            Ok(if out.is_empty() { local } else { out })
        }
    }
}

async fn run_openai_compat(req: &RunRequest<'_>, def: &HarnessDef) -> anyhow::Result<String> {
    let base = match def.id {
        "ollama" => "http://127.0.0.1:11434/v1".to_string(),
        "lmstudio" => "http://127.0.0.1:1234/v1".to_string(),
        _ => std::env::var("OPENBOT_ALT_OPENAI_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:11434/v1".into()),
    };
    let system = compose_system(req.agent, req.cfg, false);
    let mut messages: Vec<serde_json::Value> = Vec::new();
    if !system.trim().is_empty() { messages.push(serde_json::json!({"role": "system", "content": system})); }
    let prior = if req.prior.len() > 12 { &req.prior[req.prior.len() - 12..] } else { &req.prior[..] };
    for (role, text) in prior {
        let role = if role == "user" { "user" } else { "assistant" };
        messages.push(serde_json::json!({"role": role, "content": truncate_chars(text, 2000)}));
    }
    messages.push(serde_json::json!({"role": "user", "content": req.user_text}));
    let mdl = if req.agent.model.trim().is_empty() {
        if def.id == "ollama" { "llama3.1" } else { "local-model" }
    } else { req.agent.model.trim() };
    let client = reqwest::Client::builder().timeout(Duration::from_secs(900)).build()?;
    let resp: serde_json::Value = client.post(format!("{base}/chat/completions"))
        .json(&serde_json::json!({"model": mdl, "messages": messages, "stream": false}))
        .send().await?.error_for_status()?.json().await?;
    let text = resp.pointer("/choices/0/message/content").and_then(|c| c.as_str()).unwrap_or("").to_string();
    if !text.is_empty() { /* delta emitted by caller on return */ }
    Ok(text)
}

fn t3_provider_for(model: &str) -> String {
    // Find which T3 provider instance owns this model slug from T3 settings.
    let home = std::env::var("T3CODE_HOME").map(PathBuf::from).unwrap_or_else(|_| auth::home_dir().join(".t3"));
    if let Ok(s) = std::fs::read_to_string(home.join("userdata/settings.json")) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
            if let Some(favs) = v.get("favorites").and_then(|f| f.as_array()) {
                for f in favs {
                    if f.get("model").and_then(|m| m.as_str()) == Some(model) {
                        if let Some(p) = f.get("provider").and_then(|p| p.as_str()) { return p.to_string(); }
                    }
                }
            }
            if let Some(inst) = v.get("providerInstances").and_then(|p| p.as_object()) {
                if inst.contains_key("opencode") { return "opencode".into(); }
                if let Some((first, _)) = inst.iter().next() { return first.clone(); }
            }
        }
    }
    "opencode".into()
}

async fn run_t3(req: &RunRequest<'_>, bin: &Path, model: &str, effort: &str) -> anyhow::Result<String> {
    let system = compose_system(req.agent, req.cfg, false);
    let prompt = build_prompt(&system, &req.prior, req.user_text, true);
    let mut args: Vec<String> = vec!["thread".into(), "start".into(), "--wait".into(), "--json".into()];
    let provider = if model.is_empty() { String::new() } else { t3_provider_for(model) };
    if !model.is_empty() {
        args.push("--provider".into()); args.push(provider.clone());
        args.push("--model".into()); args.push(model.into());
        if !effort.is_empty() && effort != "default" {
            let key = match provider.as_str() {
                "claude" | "claudeAgent" => Some("effort"),
                "codex" => Some("reasoningEffort"),
                "muse" => Some("reasoningEffort"),
                _ => None,
            };
            if let Some(key) = key {
                args.push("--option".into()); args.push(format!("{key}={effort}"));
            }
        }
    }
    let workspace = if req.agent.workspace.is_empty() { ".".to_string() } else { req.agent.workspace.clone() };
    args.push(workspace);
    args.push("-".into());
    let (ok, stdout, stderr) = run_output(bin, &args, &[], Path::new(&req.agent.workspace), Some(&prompt), 900).await?;
    if !ok { return Err(error_from_failure("T3 Code failed", &stdout, &stderr)); }
    let text = extract_t3_reply(&stdout).unwrap_or_else(|| clean_output(&stdout));
    Ok(text)
}

fn extract_t3_reply(stdout: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).ok()?;
    fn walk(v: &serde_json::Value, depth: u8) -> Option<String> {
        if depth == 0 { return None; }
        match v {
            serde_json::Value::Object(map) => {
                for k in ["reply", "assistantMessage", "assistantText", "output", "text", "message"] {
                    if let Some(s) = map.get(k).and_then(|x| x.as_str()) {
                        if !s.trim().is_empty() { return Some(s.to_string()); }
                    }
                }
                for (_, v) in map {
                    if let Some(s) = walk(v, depth - 1) { return Some(s); }
                }
                None
            }
            serde_json::Value::Array(arr) => {
                for v in arr.iter().rev() {
                    if let Some(s) = walk(v, depth - 1) { return Some(s); }
                }
                None
            }
            _ => None,
        }
    }
    walk(&v, 6)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::protocol::Agent;

    fn agent() -> Agent {
        Agent {
            id: "a".into(), name: "Buddy".into(), instructions: "Be concise.".into(),
            harness: "codex".into(), model: String::new(), reasoning_effort: "medium".into(),
            workspace: "/tmp".into(), avatar_seed: "a".into(), avatar_hue: None, avatar_color: None,
            avatar_shape: "cercle".into(), avatar_expression: "neutre".into(), created_at: 0, archived: false,
        }
    }

    #[test]
    fn composes_system_with_profile_and_rules() {
        let mut cfg = Config::default();
        cfg.personality_instructions = "Always answer in one paragraph.".into();
        let sys = compose_system(&agent(), &cfg, false);
        assert!(sys.contains("<agent_profile>"));
        assert!(sys.contains("Be concise."));
        assert!(sys.contains("Always answer in one paragraph."));
    }

    #[test]
    fn builds_prompt_with_history_and_message() {
        let p = build_prompt("SYS", &[("user".into(), "hi".into()), ("assistant".into(), "hello".into())], "next", true);
        assert!(p.contains("<openbot_developer_instructions>"));
        assert!(p.contains("USER: hi"));
        assert!(p.contains("AGENT: hello"));
        assert!(p.contains("<user_message>\nnext\n</user_message>"));
    }

    #[test]
    fn extracts_t3_reply() {
        let s = r#"{"thread":{"id":"t1"},"reply":"Done."}"#;
        assert_eq!(extract_t3_reply(s).as_deref(), Some("Done."));
    }
    #[test]
    fn extracts_friendly_message_from_opencode_json_error() {
        let raw = r#"{"type":"step_start","timestamp":"1","sessionID":"s"}
{"type":"error","timestamp":"2","sessionID":"s","error":{"type":"provider","message":"Free usage limit reached. Connect a provider."},"response":{"status":429,"body":"{\"type\":\"FreeUsageLimitError\",\"message\":\"Free usage limit reached. Connect a provider.\"}"}}"#;
        let err = error_from_failure("OpenCode failed", raw, "");
        let msg = err.to_string();
        assert!(msg.contains("Free usage limit reached"), "{msg}");
        assert!(msg.contains("HTTP 429"), "{msg}");
        assert!(!msg.contains("step_start"), "{msg}");
    }

}
