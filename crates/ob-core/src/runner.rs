//! Harness prompt execution. One entry point (`run_prompt`) handles every
//! provider family and returns provider-reported token usage plus the native
//! session id for continuation:
//!
//! - Claude Code CLI (`claude -p --output-format json`, `--resume`)
//! - Codex (`codex exec --json`, `codex exec resume`, reasoning effort config)
//! - OpenCode (`opencode run --format json`, streaming JSON + step tokens, `--session`)
//! - Pi + key-only providers (DeepSeek / OpenRouter / Inception) via `pi -p --mode json`
//! - ACP harnesses (Grok, Cursor, Cline, Kimi, Devin, Copilot, Mistral,
//!   Hermes, Gemini/Antigravity, custom ACP agents)
//! - Muse Code over MSP
//! - T3 Code bridge (`t3 thread start/send --wait --json`)
//! - Local OpenAI-compatible endpoints (Ollama / LM Studio)
//!
//! Shared context: the agent's profile (`instructions`), server personality
//! rules, workspace instruction files (for harnesses that do not read them
//! natively) and the conversation. Same-provider turns continue the provider's
//! native session; switching provider/model hands off a bounded, clearly
//! labelled transcript (T3 Code's context handoff).

use crate::auth;
use crate::config::Config;
use crate::harness::{harness_def, key_env_for, normalize_harness_id, HarnessDef, HarnessKind, HarnessRegistry};
use crate::protocol::Agent;
use crate::secrets::SecretStore;
use crate::usage::{render_handoff, TokenUsage};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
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
    /// Native provider session id to resume (only used by harnesses that
    /// support native continuation).
    pub session_id: Option<&'a str>,
    /// True when switching provider/model: carry conversation as a T3-style
    /// context handoff transcript.
    pub handoff: bool,
    /// Context window from fetched model metadata, used only when the
    /// provider itself did not report one.
    pub context_window: Option<u64>,
    pub auto_compact_threshold: Option<u64>,
    /// Whether the selected model accepts a reasoning/thinking effort.
    pub reasoning_supported: bool,
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub text: String,
    pub usage: Option<TokenUsage>,
    pub session_id: Option<String>,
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

/// Build the prompt for one turn. With a resumed native session only the new
/// message (plus system profile) is sent; on a provider handoff (or for
/// harnesses without native sessions) a bounded transcript is carried over.
fn build_turn_prompt(
    req: &RunRequest<'_>, system: &str, include_system: bool, use_session: bool, from_label: &str,
) -> String {
    if use_session && req.session_id.is_some() {
        return build_prompt(system, &[], req.user_text, include_system);
    }
    if !req.prior.is_empty() {
        let to_label = crate::usage::provider_label(&req.agent.harness, &req.agent.model);
        if let Some(handoff) = render_handoff(&req.prior, from_label, &to_label) {
            let mut out = String::new();
            if include_system && !system.trim().is_empty() {
                out.push_str("<openbot_developer_instructions>\n");
                out.push_str(system.trim());
                out.push_str("\n</openbot_developer_instructions>\n\n");
            }
            out.push_str("<conversation_handoff>\n");
            out.push_str(&handoff);
            out.push_str("\n</conversation_handoff>\n\n");
            out.push_str("<user_message>\n");
            out.push_str(req.user_text);
            out.push_str("\n</user_message>");
            return out;
        }
    }
    build_prompt(system, &req.prior, req.user_text, include_system)
}

fn harness_supports_resume(id: &str) -> bool {
    matches!(normalize_harness_id(id), "claude" | "codex" | "opencode" | "pi" | "deepseek" | "openrouter" | "inception" | "t3code")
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

struct LineRun {
    success: bool,
    stdout: String,
    stderr: String,
}

/// Run a CLI that streams JSONL on stdout, invoking `on_line` for each line
/// as it arrives (live text deltas) while capturing stderr concurrently.
async fn run_jsonl<F>(
    bin: &Path, args: &[String], env: &[(String, String)], cwd: &Path,
    stdin_data: Option<&str>, timeout_secs: u64, mut on_line: F,
) -> anyhow::Result<LineRun>
where F: FnMut(&str),
{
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
    let stdout = child.stdout.take().ok_or_else(|| anyhow::anyhow!("no stdout pipe"))?;
    let stderr = child.stderr.take();
    let err_task = tokio::spawn(async move {
        let mut buf = String::new();
        if let Some(mut se) = stderr {
            let mut bytes = Vec::new();
            let _ = se.read_to_end(&mut bytes).await;
            buf = String::from_utf8_lossy(&bytes).into_owned();
        }
        buf
    });
    let future = async {
        let mut lines = BufReader::new(stdout).lines();
        let mut raw = String::new();
        while let Some(line) = lines.next_line().await? {
            on_line(&line);
            raw.push_str(&line);
            raw.push('\n');
        }
        let status = child.wait().await?;
        Ok::<_, anyhow::Error>((status.success(), raw))
    };
    let res = tokio::time::timeout(Duration::from_secs(timeout_secs), future).await;
    let (success, stdout_raw) = match res {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err(anyhow::anyhow!("{} timed out after {timeout_secs}s", bin.display())),
    };
    let stderr_buf = err_task.await.unwrap_or_default();
    Ok(LineRun { success, stdout: stdout_raw, stderr: stderr_buf })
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
    if let Some(msg) = v.get("errorMessage").and_then(|m| m.as_str()).map(str::trim).filter(|m| !m.is_empty()) {
        return Some((humanize_provider_error(msg), None));
    }
    None
}

/// Extract the first JSON `"message":"…"` field from a (possibly truncated)
/// provider error body, unescaping common sequences.
fn scan_first_json_message(body: &str) -> Option<String> {
    let pat = "\"message\"";
    let idx = body.find(pat)?;
    let rest = &body[idx + pat.len()..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('/') => out.push('/'),
                Some(other) => { out.push('\\'); out.push(other); }
                None => break,
            },
            '"' => break,
            c => out.push(c),
        }
        if out.len() > 600 { break; }
    }
    let out = out.trim().to_string();
    if out.is_empty() { None } else { Some(out) }
}

/// Turn a provider error string that may embed a JSON error body into a clean
/// human message with HTTP status when known.
fn humanize_provider_error(raw: &str) -> String {
    let s = raw.trim();
    let prefix_status = s.split(|c: char| !c.is_ascii_digit()).next()
        .and_then(|d| d.parse::<u64>().ok()).filter(|n| *n >= 400);
    if let Some(start) = s.find('{') {
        let body = &s[start..];
        // Full JSON first, then tolerate provider-truncated bodies by taking
        // the prefix up to the last closing brace.
        let parsed = serde_json::from_str::<serde_json::Value>(body).ok().or_else(|| {
            body.rfind('}').and_then(|end| serde_json::from_str::<serde_json::Value>(&body[..=end]).ok())
        });
        if let Some(v) = parsed {
            if let Some((m, st)) = json_error_message(&v) {
                let status = st.or_else(|| prefix_status);
                return format_error_msg("", &m, status);
            }
        }
        if let Some(m) = scan_first_json_message(body) {
            return format_error_msg("", &m, prefix_status);
        }
    }
    if let Some(m) = scan_first_json_message(s) {
        return format_error_msg("", &m, prefix_status);
    }
    // Strip a leading `NNN: ` status prefix so the status only appears once.
    let clean = if let Some(st) = prefix_status {
        let rest = s.trim_start_matches(|c: char| c.is_ascii_digit() || c == ':' || c.is_whitespace());
        if rest.len() + 16 < s.len() {
            format_error_msg("", rest, Some(st))
        } else { s.to_string() }
    } else { s.to_string() };
    clean
}

fn format_error_msg(prefix: &str, msg: &str, status: Option<u64>) -> String {
    let lower = msg.to_lowercase();
    let sign_in = lower.contains("sign in") || lower.contains("sign-in") || lower.contains("login") || lower.contains("auth")
        || lower.contains("unauthorized") || lower.contains("api key") || lower.contains("credential");
    let mut out = if prefix.is_empty() || prefix.ends_with(':') {
        format!("{prefix}{msg}")
    } else if sign_in {
        format!("{prefix}: sign-in required — {msg}")
    } else {
        format!("{prefix}: {msg}")
    };
    if sign_in && prefix.is_empty() && !out.to_lowercase().contains("sign-in required") {
        out = format!("sign-in required — {out}");
    }
    if let Some(st) = status {
        if !out.contains("HTTP") { out.push_str(&format!(" (HTTP {st})")); }
    }
    out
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
            return Some(format_error_msg(prefix, &msg, status));
        }
    }
    None
}

fn error_from_failure(prefix: &str, stdout: &str, stderr: &str) -> anyhow::Error {
    let raw = if stderr.trim().is_empty() { stdout } else { stderr };
    if let Some(friendly) = friendly_json_error(prefix, raw) {
        return anyhow::anyhow!(friendly);
    }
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
        anyhow::anyhow!("{prefix}: {}", humanize_provider_error(&tail))
    }
}

fn finish_usage(mut u: TokenUsage, req: &RunRequest<'_>, source: &str, model: &str, session: Option<&str>) -> TokenUsage {
    u.source = source.to_string();
    if u.model.is_empty() { u.model = model.to_string(); }
    if u.provider.is_empty() {
        let bare = model.rsplit('/').next().unwrap_or(model);
        if let Some((p, _)) = model.split_once('/') {
            if bare != model { u.provider = p.to_string(); }
        }
    }
    if u.session_id.is_none() { u.session_id = session.map(|s| s.to_string()); }
    if u.updated_at == 0 { u.updated_at = chrono::Utc::now().timestamp(); }
    if u.report_status.is_empty() { u.report_status = "complete".into(); }
    u.available = true;
    u.with_model_meta(req.context_window, req.auto_compact_threshold)
}

fn parse_num(v: &serde_json::Value, keys: &[&str]) -> u64 {
    for k in keys {
        if let Some(x) = v.get(*k) {
            if let Some(u) = x.as_u64() { return u; }
            if let Some(f) = x.as_f64().filter(|f| *f >= 0.0) { return f.round() as u64; }
        }
    }
    0
}

pub async fn run_prompt(req: RunRequest<'_>, on_delta: DeltaSink) -> anyhow::Result<RunOutcome> {
    let harness = normalize_harness_id(&req.agent.harness).to_string();
    // custom ACP agent?
    if let Some(c) = req.cfg.custom_acp_agents.iter().find(|c| c.id == req.agent.harness || c.id == harness) {
        let bin = crate::harness::which(&c.command)
            .ok_or_else(|| anyhow::anyhow!("custom ACP binary `{}` not found", c.command))?;
        let system = compose_system(req.agent, req.cfg, true);
        let from_label = crate::usage::provider_label(&req.agent.harness, "");
        let prompt = build_turn_prompt(&req, &system, true, false, &from_label);
        let model = if req.agent.model.is_empty() { None } else { Some(req.agent.model.as_str()) };
        let out = crate::acp::acp_prompt_env_full(&bin, &c.args, &[], Path::new(&req.agent.workspace), &prompt, model, |t| {
            on_delta(t);
        }).await?;
        let mut usage = out.usage;
        if let Some(u) = usage.as_mut() {
            *u = finish_usage(u.clone(), &req, &harness, &req.agent.model, out.session_id.as_deref());
        }
        return Ok(RunOutcome { text: out.text, usage, session_id: out.session_id });
    }
    let def = harness_def(&harness).ok_or_else(|| anyhow::anyhow!("unknown harness `{}`", req.agent.harness))?;
    let model = req.agent.model.trim();
    let effort = req.agent.reasoning_effort.trim();
    let workspace = Path::new(&req.agent.workspace);
    if !workspace.exists() {
        let _ = std::fs::create_dir_all(workspace);
    }
    let bin = resolve_bin(&req, def)?;
    let use_session = harness_supports_resume(&harness) && req.session_id.is_some();
    let from_label = crate::usage::provider_label(&req.agent.harness, req.agent.model.as_str());

    match def.id {
        "claude" => {
            let system = compose_system(req.agent, req.cfg, false);
            let prompt = build_turn_prompt(&req, &system, false, use_session, &from_label);
            let base_args = |json: bool| -> Vec<String> {
                let mut args: Vec<String> = vec!["-p".into()];
                if json { args.push("--output-format".into()); args.push("json".into()); }
                if !model.is_empty() { args.push("--model".into()); args.push(model.into()); }
                if !system.trim().is_empty() { args.push("--append-system-prompt".into()); args.push(system.clone()); }
                if let Some(sid) = req.session_id.filter(|_| use_session) {
                    args.push("--resume".into()); args.push(sid.into());
                }
                args.push("--dangerously-skip-permissions".into());
                args
            };
            let env = key_env(&req, "claude");
            let mut args = base_args(true);
            let mut r = run_output(&bin, &args, &env, workspace, Some(&prompt), 900).await?;
            if !r.0 && (r.2.contains("unknown option") || r.2.contains("unexpected argument") || r.2.contains("unrecognized")) {
                args.retain(|a| a != "--dangerously-skip-permissions");
                r = run_output(&bin, &args, &env, workspace, Some(&prompt), 900).await?;
            }
            if !r.0 {
                // Older CLI without JSON output: retry plain text once.
                if r.2.contains("unknown option") || r.2.contains("unexpected argument") || r.2.contains("unrecognized") {
                    let plain = base_args(false);
                    let r2 = run_output(&bin, &plain, &env, workspace, Some(&prompt), 900).await?;
                    if r2.0 {
                        let text = clean_output(&r2.1);
                        if !text.is_empty() { on_delta(&text); }
                        return Ok(RunOutcome { text, usage: None, session_id: req.session_id.map(|s| s.to_string()) });
                    }
                    return Err(error_from_failure("Claude failed", &r2.1, &r2.2));
                }
                return Err(error_from_failure("Claude failed", &r.1, &r.2));
            }
            let parsed = parse_claude_json(&r.1, &req, model, use_session.then_some(req.session_id).flatten());
            if let Some((text, usage, sid, is_err)) = parsed {
                if is_err { anyhow::bail!("Claude failed: {text}"); }
                if !text.is_empty() { on_delta(&text); }
                return Ok(RunOutcome { text, usage, session_id: sid.or_else(|| req.session_id.map(|s| s.to_string())) });
            }
            let text = clean_output(&r.1);
            if !text.is_empty() { on_delta(&text); }
            Ok(RunOutcome { text, usage: None, session_id: req.session_id.map(|s| s.to_string()) })
        }
        "codex" => {
            let system = compose_system(req.agent, req.cfg, false);
            let prompt = build_turn_prompt(&req, &system, true, use_session, &from_label);
            let mut args: Vec<String> = if use_session {
                let sid = req.session_id.unwrap_or("");
                vec!["exec".into(), "resume".into(), "--json".into(), "--skip-git-repo-check".into()]
                    .into_iter().chain(model_args_codex(model, effort, req.reasoning_supported))
                    .chain(std::iter::once(sid.to_string())).collect()
            } else {
                let mut v: Vec<String> = vec!["exec".into(), "--json".into(), "--skip-git-repo-check".into(), "--color".into(), "never".into()];
                v.extend(model_args_codex(model, effort, req.reasoning_supported));
                v
            };
            args.push(prompt);
            let env = key_env(&req, "codex");
            let mut thread_id: Option<String> = None;
            let mut text = String::new();
            let mut item_texts: std::collections::HashMap<String, String> = std::collections::HashMap::new();
            let mut usage: Option<TokenUsage> = None;
            let mut errors: Vec<String> = Vec::new();
            let mut saw_failed = false;
            let run = run_jsonl(&bin, &args, &env, workspace, None, 900, |line| {
                let l = line.trim();
                if !l.starts_with('{') { return; }
                let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else { return };
                let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
                match ty {
                    "thread.started" => {
                        if let Some(id) = v.get("thread_id").and_then(|x| x.as_str())
                            .or_else(|| v.pointer("/thread/id").and_then(|x| x.as_str()))
                            .or_else(|| v.get("session_id").and_then(|x| x.as_str())) {
                            thread_id = Some(id.to_string());
                        }
                    }
                    "item.updated" | "item.completed" => {
                        let item = v.get("item").unwrap_or(&v);
                        let itype = item.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if itype == "agent_message" || itype == "assistant_message" {
                            let id = item.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let t = item.get("text").and_then(|x| x.as_str()).unwrap_or("");
                            let prev = item_texts.get(&id).cloned().unwrap_or_default();
                            if t.starts_with(&prev) {
                                let delta = &t[prev.len()..];
                                if !delta.is_empty() {
                                    text.push_str(delta);
                                    on_delta(delta);
                                }
                            } else if prev.is_empty() && !t.is_empty() {
                                text.push_str(t);
                                on_delta(t);
                            }
                            item_texts.insert(id, t.to_string());
                        } else if itype == "error" && ty == "item.completed" {
                            if let Some(m) = item.get("message").and_then(|x| x.as_str()) {
                                errors.push(m.to_string());
                            }
                        }
                    }
                    "turn.completed" => {
                        if let Some(u) = v.get("usage").or_else(|| v.pointer("/turn/usage")) {
                            let input = parse_num(u, &["input_tokens", "inputTokens"]);
                            let cached = parse_num(u, &["cached_input_tokens", "cachedInputTokens"]);
                            let cache_write = parse_num(u, &["cache_write_input_tokens", "cacheCreationTokens"]);
                            let output = parse_num(u, &["output_tokens", "outputTokens"]);
                            let reasoning = parse_num(u, &["reasoning_output_tokens", "reasoningOutputTokens"]);
                            if input > 0 || output > 0 || cached > 0 {
                                let base = TokenUsage {
                                    used_tokens: input + output,
                                    input_tokens: input,
                                    cached_input_tokens: cached,
                                    cache_creation_tokens: cache_write,
                                    output_tokens: output,
                                    reasoning_output_tokens: reasoning,
                                    total_tokens: input + output,
                                    model: model.to_string(),
                                    updated_at: chrono::Utc::now().timestamp(),
                                    available: true,
                                    report_status: "complete".into(),
                                    ..Default::default()
                                };
                                usage = Some(finish_usage(base, &req, "codex", model, thread_id.as_deref()));
                            }
                        }
                    }
                    "turn.failed" => {
                        saw_failed = true;
                        if let Some((m, _)) = json_error_message(&v) { errors.push(m); }
                    }
                    "error" => {
                        if let Some((m, _)) = json_error_message(&v) { errors.push(m); }
                    }
                    _ => {}
                }
            }).await?;
            if !run.success || saw_failed {
                if let Some(first) = errors.first().filter(|e| !e.trim().is_empty()) {
                    anyhow::bail!("Codex failed: {}", humanize_provider_error(first));
                }
                return Err(error_from_failure("Codex failed", &run.stdout, &run.stderr));
            }
            if text.is_empty() {
                // Fallback: some versions emit the final message in a result event.
                for line in run.stdout.lines() {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) {
                        if let Some(t) = v.pointer("/result/text").and_then(|x| x.as_str()) {
                            if !t.is_empty() { text = t.to_string(); on_delta(&text); break; }
                        }
                    }
                }
            }
            Ok(RunOutcome { text, usage, session_id: thread_id.or_else(|| req.session_id.map(|s| s.to_string())) })
        }
        "opencode" => {
            let system = compose_system(req.agent, req.cfg, false);
            let prompt = build_turn_prompt(&req, &system, true, use_session, &from_label);
            let mut args: Vec<String> = vec!["--standalone".into(), "run".into(), "--auto".into(), "--format".into(), "json".into()];
            if let Some(sid) = req.session_id.filter(|_| use_session) {
                args.push("--session".into()); args.push(sid.into());
            }
            if !model.is_empty() {
                let mut m = model.to_string();
                if req.reasoning_supported && !effort.is_empty() && effort != "default" && !m.contains('#') {
                    m.push('#'); m.push_str(effort);
                }
                args.push("-m".into()); args.push(m);
            }
            args.push(prompt);
            let env = key_env(&req, "opencode");
            let mut session_id: Option<String> = req.session_id.map(|s| s.to_string());
            let mut full = String::new();
            let mut saw_text = false;
            let mut seen_steps: HashSet<String> = HashSet::new();
            let mut last_step: Option<(u64, u64, u64, u64, u64)> = None; // input_all, cached, cache_write, output, reasoning
            let mut turn_in = 0u64;
            let mut turn_out = 0u64;
            let mut turn_reasoning = 0u64;
            let mut turn_cost = 0f64;
            let mut errors: Vec<String> = Vec::new();
            let mut error_status: Option<u64> = None;
            let run = run_jsonl(&bin, &args, &env, workspace, None, 900, |line| {
                let l = line.trim();
                if !l.starts_with('{') { return; }
                let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else { return };
                if let Some(sid) = v.get("sessionID").and_then(|x| x.as_str()) {
                    if !sid.is_empty() { session_id = Some(sid.to_string()); }
                }
                let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
                let part = v.get("part").unwrap_or(&v);
                if ty == "error" || (v.get("error").is_some() && ty != "text" && ty != "step_finish" && ty != "step_start") {
                    if let Some((m, st)) = json_error_message(&v) {
                        errors.push(m);
                        if error_status.is_none() { error_status = st.or_else(|| v.get("response").and_then(json_error_status)); }
                    }
                    return;
                }
                if ty == "text" || part.get("type").and_then(|t| t.as_str()) == Some("text") {
                    if let Some(text) = part.get("text").and_then(|t| t.as_str()) {
                        saw_text = true;
                        if text.starts_with(&full) {
                            let delta = &text[full.len()..];
                            if !delta.is_empty() { full.push_str(delta); on_delta(delta); }
                        } else if !text.is_empty() {
                            // OpenCode emits one text part per block; append unknown blocks.
                            full.push_str(text);
                            on_delta(text);
                        }
                    }
                }
                if ty == "step_finish" || part.get("type").and_then(|t| t.as_str()) == Some("step-finish") {
                    let key = part.get("id").and_then(|x| x.as_str()).or_else(|| v.get("id").and_then(|x| x.as_str())).unwrap_or("").to_string();
                    if !key.is_empty() && !seen_steps.insert(key) { return; }
                    if let Some(tok) = part.get("tokens").or_else(|| v.get("tokens")) {
                        let input = parse_num(tok, &["input"]);
                        let output = parse_num(tok, &["output"]);
                        let reasoning = parse_num(tok, &["reasoning"]);
                        let cache_read = tok.pointer("/cache/read").and_then(|x| x.as_u64()).unwrap_or(0);
                        let cache_write = tok.pointer("/cache/write").and_then(|x| x.as_u64()).unwrap_or(0);
                        let input_all = input + cache_read + cache_write;
                        last_step = Some((input_all, cache_read, cache_write, output, reasoning));
                        turn_in += input_all;
                        turn_out += output;
                        turn_reasoning += reasoning;
                        if let Some(c) = part.get("cost").or_else(|| v.get("cost")).and_then(|c| c.as_f64()) { turn_cost += c; }
                    }
                }
            }).await?;
            if !run.success || !errors.is_empty() {
                if let Some(msg) = errors.first() {
                    return Err(anyhow::anyhow!(format_error_msg("OpenCode failed", &humanize_provider_error(msg), error_status)));
                }
                return Err(error_from_failure("OpenCode failed", &run.stdout, &run.stderr));
            }
            let text = if saw_text { full } else { clean_output(&run.stdout) };
            if !saw_text && !text.is_empty() { on_delta(&text); }
            let usage = last_step.map(|(input_all, cached, cache_write, output, reasoning)| {
                let base = TokenUsage {
                    used_tokens: input_all + output,
                    input_tokens: input_all,
                    cached_input_tokens: cached,
                    cache_creation_tokens: cache_write,
                    output_tokens: output,
                    reasoning_output_tokens: reasoning,
                    total_tokens: turn_in + turn_out + turn_reasoning,
                    cost_usd: if turn_cost > 0.0 { Some(turn_cost) } else { None },
                    model: model.to_string(),
                    session_id: session_id.clone(),
                    updated_at: chrono::Utc::now().timestamp(),
                    available: true,
                    report_status: "complete".into(),
                    ..Default::default()
                };
                finish_usage(base, &req, "opencode", model, session_id.as_deref())
            });
            Ok(RunOutcome { text, usage, session_id })
        }
        "pi" | "deepseek" | "openrouter" | "inception" => {
            let system = compose_system(req.agent, req.cfg, false);
            let prompt = build_turn_prompt(&req, &system, false, use_session, &from_label);
            let fixed_provider = if def.id == "pi" { None } else { Some(def.id) };
            // For the multi-provider Pi harness, model ids are `provider/model`.
            let (provider, bare_model): (Option<String>, String) = if let Some(p) = fixed_provider {
                let bare = model.strip_prefix(&format!("{p}/")).unwrap_or(model).to_string();
                let chosen = if bare.is_empty() {
                    if def.default_model.is_empty() { String::new() } else { def.default_model.to_string() }
                } else { bare };
                (Some(p.to_string()), chosen)
            } else if let Some((p, rest)) = model.split_once('/') {
                (Some(p.to_string()), rest.to_string())
            } else {
                (None, model.to_string())
            };
            let mut args: Vec<String> = vec!["-p".into(), "--mode".into(), "json".into()];
            if use_session {
                if let Some(sid) = req.session_id { args.push("--session-id".into()); args.push(sid.into()); }
            }
            if !system.trim().is_empty() { args.push("--append-system-prompt".into()); args.push(system.clone()); }
            let mut env = key_env(&req, if fixed_provider.is_some() { &harness } else { "pi" });
            let mut _ext_file: Option<PathBuf> = None;
            if let Some(p) = &provider {
                args.push("--provider".into()); args.push(p.clone());
                if !bare_model.is_empty() { args.push("--model".into()); args.push(bare_model.clone()); }
                if req.reasoning_supported && !effort.is_empty() && !matches!(effort, "default" | "none" | "off" | "")
                    && matches!(effort, "minimal" | "low" | "medium" | "high" | "xhigh" | "max") {
                    args.push("--thinking".into()); args.push(effort.into());
                }
                if p == "inception" {
                    if let Some(k) = req.secrets.get("inception").or_else(|| std::env::var(key_env_for("inception")).ok()) {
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
                    }
                } else if fixed_provider.is_some() {
                    if let Some(k) = req.secrets.get(def.id).or_else(|| std::env::var(key_env_for(def.id)).ok()) {
                        env.push((key_env_for(def.id).to_string(), k));
                    }
                }
            } else if !bare_model.is_empty() {
                args.push("--model".into()); args.push(bare_model.clone());
                if req.reasoning_supported && !effort.is_empty() && !matches!(effort, "default" | "none" | "off" | "")
                    && matches!(effort, "minimal" | "low" | "medium" | "high" | "xhigh" | "max") {
                    args.push("--thinking".into()); args.push(effort.into());
                }
            }
            args.push(prompt);

            let mut session_id: Option<String> = req.session_id.map(|s| s.to_string());
            let mut full = String::new();
            let mut final_text: Option<String> = None;
            let mut usage: Option<TokenUsage> = None;
            let mut errors: Vec<String> = Vec::new();
            let mut model_reported = model.to_string();
            let run = run_jsonl(&bin, &args, &env, workspace, None, 900, |line| {
                let l = line.trim();
                if !l.starts_with('{') { return; }
                let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else { return };
                let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
                match ty {
                    "session" => {
                        if let Some(id) = v.get("id").and_then(|x| x.as_str()) {
                            if !id.is_empty() && req.session_id.is_none() { session_id = Some(id.to_string()); }
                        }
                    }
                    "message_update" => {
                        if let Some(ev) = v.get("assistantMessageEvent") {
                            let et = ev.get("type").and_then(|t| t.as_str()).unwrap_or("");
                            if et == "text_delta" {
                                if let Some(delta) = ev.get("delta").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
                                    full.push_str(delta);
                                    on_delta(delta);
                                }
                            } else if et == "text_end" {
                                if let Some(content) = ev.get("content").and_then(|x| x.as_str()) {
                                    if full.is_empty() && !content.is_empty() {
                                        full.push_str(content);
                                        on_delta(content);
                                    }
                                }
                            }
                        }
                    }
                    "message_end" => {
                        let msg = v.get("message").unwrap_or(&v);
                        if msg.get("role").and_then(|r| r.as_str()) == Some("assistant") {
                            let mut text = String::new();
                            if let Some(arr) = msg.get("content").and_then(|c| c.as_array()) {
                                for block in arr {
                                    if block.get("type").and_then(|t| t.as_str()) == Some("text") {
                                        if let Some(t) = block.get("text").and_then(|t| t.as_str()) { text.push_str(t); }
                                    }
                                }
                            }
                            if msg.get("stopReason").and_then(|r| r.as_str()) == Some("error")
                                || msg.get("errorMessage").and_then(|e| e.as_str()).map(|e| !e.trim().is_empty()).unwrap_or(false)
                            {
                                if let Some(e) = msg.get("errorMessage").and_then(|e| e.as_str()) {
                                    errors.push(humanize_provider_error(e));
                                } else {
                                    errors.push("provider returned an error".to_string());
                                }
                            }
                            if !text.is_empty() {
                                final_text = Some(text.clone());
                                if full.is_empty() {
                                    full = text.clone();
                                    on_delta(&full);
                                } else if text.starts_with(&full) && text.len() > full.len() {
                                    let delta = &text[full.len()..];
                                    on_delta(delta);
                                    full = text.clone();
                                }
                            }
                            if let Some(u) = msg.get("usage") {
                                if let Some(parsed) = parse_pi_usage(u, &req, &model_reported, session_id.as_deref()) {
                                    usage = Some(parsed);
                                }
                            }
                            if let Some(m) = msg.get("responseModel").and_then(|x| x.as_str())
                                .or_else(|| msg.get("model").and_then(|x| x.as_str())) {
                                if !m.is_empty() { model_reported = m.to_string(); }
                            }
                        }
                    }
                    "turn_end" => {
                        if usage.is_none() {
                            if let Some(msg) = v.get("message") {
                                if let Some(u) = msg.get("usage") {
                                    usage = parse_pi_usage(u, &req, &model_reported, session_id.as_deref());
                                }
                            }
                        }
                    }
                    "error" => {
                        if let Some((m, _)) = json_error_message(&v) { errors.push(m); }
                    }
                    "agent_end" => {
                        if full.is_empty() {
                            if let Some(msgs) = v.get("messages").and_then(|m| m.as_array()) {
                                for msg in msgs.iter().rev() {
                                    if msg.get("role").and_then(|r| r.as_str()) != Some("assistant") { continue; }
                                    let mut text = String::new();
                                    if let Some(arr) = msg.get("content").and_then(|c| c.as_array()) {
                                        for block in arr {
                                            if block.get("type").and_then(|t| t.as_str()) == Some("text") {
                                                if let Some(t) = block.get("text").and_then(|t| t.as_str()) { text.push_str(t); }
                                            }
                                        }
                                    }
                                    if !text.is_empty() { full = text.clone(); final_text = Some(text); break; }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }).await?;
            if let Some(dir) = _ext_file { let _ = std::fs::remove_dir_all(dir); }
            if !run.success || !errors.is_empty() {
                if let Some(msg) = errors.first() {
                    anyhow::bail!("Pi failed: {msg}");
                }
                return Err(error_from_failure("Pi failed", &run.stdout, &run.stderr));
            }
            let text = final_text.unwrap_or(full);
            if let Some(u) = usage.as_mut() {
                u.model = model_reported.clone();
            }
            Ok(RunOutcome { text, usage, session_id })
        }
        "muse" => {
            let system = compose_system(req.agent, req.cfg, true);
            let prompt = build_turn_prompt(&req, &system, true, false, &from_label);
            let out = crate::muse::run_prompt_full(&bin, workspace, &prompt,
                if model.is_empty() { None } else { Some(model) },
                if effort.is_empty() { None } else { Some(effort) },
                |t| { on_delta(t); }).await?;
            let usage = out.usage.map(|u| finish_usage(u, &req, "muse", model, None));
            Ok(RunOutcome { text: out.text, usage, session_id: None })
        }
        "t3code" => run_t3(&req, &bin, model, effort, use_session, &from_label).await,
        "ollama" | "lmstudio" => run_openai_compat(&req, def, &from_label).await,
        _ => {
            let (args, env_base) = auth::acp_launch_args(def, &bin);
            let system = compose_system(req.agent, req.cfg, true);
            let prompt = build_turn_prompt(&req, &system, true, false, &from_label);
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
            let out = crate::acp::acp_prompt_env_full(&bin, &args, &env, workspace, &prompt, model_opt, |t| {
                on_delta(t);
            }).await?;
            let usage = out.usage.map(|u| finish_usage(u, &req, &harness, model, None));
            Ok(RunOutcome { text: out.text, usage, session_id: None })
        }
    }
}

fn model_args_codex(model: &str, effort: &str, reasoning_supported: bool) -> Vec<String> {
    let mut v = Vec::new();
    if !model.is_empty() { v.push("-m".into()); v.push(model.into()); }
    if reasoning_supported && !effort.is_empty() && !matches!(effort, "default" | "none" | "") {
        v.push("-c".into());
        v.push(format!("model_reasoning_effort=\"{}\"", effort));
    }
    v
}

fn parse_pi_usage(u: &serde_json::Value, req: &RunRequest<'_>, model: &str, session: Option<&str>) -> Option<TokenUsage> {
    let input_uncached = parse_num(u, &["input"]);
    let cache_read = parse_num(u, &["cacheRead"]);
    let cache_write = parse_num(u, &["cacheWrite"]);
    let output = parse_num(u, &["output"]);
    let reasoning = parse_num(u, &["reasoning"]);
    let total = u.get("totalTokens").and_then(|x| x.as_u64());
    if input_uncached == 0 && cache_read == 0 && cache_write == 0 && output == 0 && total.unwrap_or(0) == 0 {
        return None;
    }
    let input_all = input_uncached + cache_read + cache_write;
    let used = total.unwrap_or(input_all + output);
    let cost = u.pointer("/cost/total").and_then(|x| x.as_f64());
    let base = TokenUsage {
        used_tokens: used,
        input_tokens: input_all,
        cached_input_tokens: cache_read,
        cache_creation_tokens: cache_write,
        output_tokens: output,
        reasoning_output_tokens: reasoning.min(output.max(reasoning)),
        total_tokens: total.unwrap_or(input_all + output),
        cost_usd: cost,
        model: model.to_string(),
        session_id: session.map(|s| s.to_string()),
        updated_at: chrono::Utc::now().timestamp(),
        available: true,
        report_status: "complete".into(),
        ..Default::default()
    };
    Some(finish_usage(base, req, "pi", model, session))
}

fn parse_claude_json(
    raw: &str, req: &RunRequest<'_>, model: &str, session: Option<&str>,
) -> Option<(String, Option<TokenUsage>, Option<String>, bool)> {
    let trimmed = raw.trim();
    let v: serde_json::Value = serde_json::from_str(trimmed).ok()
        .or_else(|| {
            trimmed.lines().rev().find_map(|l| l.trim().starts_with('{').then(|| serde_json::from_str(l.trim()).ok()).flatten())
        })?;
    let subtype = v.get("subtype").and_then(|s| s.as_str()).unwrap_or("");
    let is_error = v.get("is_error").and_then(|b| b.as_bool()).unwrap_or(false) || subtype.starts_with("error");
    let sid = v.get("session_id").and_then(|s| s.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string());
    if is_error {
        let msg = v.get("result").and_then(|s| s.as_str()).filter(|s| !s.is_empty())
            .or_else(|| v.get("error").and_then(|s| s.as_str()))
            .or_else(|| v.pointer("/errors/0/message").and_then(|s| s.as_str()))
            .unwrap_or("Claude returned an error");
        return Some((humanize_provider_error(msg), None, sid, true));
    }
    let text = v.get("result").and_then(|s| s.as_str()).unwrap_or("").to_string();
    let usage_v = v.get("usage").filter(|u| u.is_object());
    let mut usage = None;
    if let Some(u) = usage_v {
        let input_uncached = parse_num(u, &["input_tokens"]);
        let cache_read = parse_num(u, &["cache_read_input_tokens"]);
        let cache_write = parse_num(u, &["cache_creation_input_tokens"]);
        let output = parse_num(u, &["output_tokens"]);
        let thinking = u.pointer("/output_tokens_details/thinking_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
        let input_all = input_uncached + cache_read + cache_write;
        if input_all > 0 || output > 0 {
            // Context window reported per model by Claude Code.
            let mut context_window: Option<u64> = None;
            let mut auto_compact: Option<u64> = None;
            if let Some(mu) = v.get("modelUsage").and_then(|m| m.as_object()) {
                let pick = |name: &str| -> Option<&serde_json::Value> {
                    mu.get(name).or_else(|| {
                        let stripped = name.trim_end_matches("[1m]").trim_end_matches("[1M]");
                        mu.get(stripped)
                    }).or_else(|| {
                        mu.iter().find(|(k, _)| {
                            let ks = k.trim_end_matches("[1m]").trim_end_matches("[1M]");
                            !name.is_empty() && (ks.ends_with(name) || name.ends_with(ks) || name.contains(ks) || ks.contains(name))
                        }).map(|(_, v)| v)
                    })
                };
                if let Some(entry) = pick(model) {
                    context_window = entry.get("contextWindow").and_then(|x| x.as_u64());
                    auto_compact = entry.get("autoCompactTokenLimit").and_then(|x| x.as_u64());
                }
            }
            let cost = v.get("total_cost_usd").and_then(|c| c.as_f64());
            let base = TokenUsage {
                used_tokens: input_all + output,
                max_tokens: context_window,
                input_tokens: input_all,
                cached_input_tokens: cache_read,
                cache_creation_tokens: cache_write,
                output_tokens: output,
                reasoning_output_tokens: thinking.min(output),
                total_tokens: input_all + output,
                cost_usd: cost,
                auto_compact_threshold: auto_compact,
                model: model.to_string(),
                session_id: sid.clone(),
                updated_at: chrono::Utc::now().timestamp(),
                available: true,
                report_status: if subtype == "success" { "complete".into() } else { "partial".into() },
                ..Default::default()
            };
            usage = Some(finish_usage(base, req, "claude", model, session));
        }
    }
    Some((text, usage, sid, false))
}

async fn run_openai_compat(req: &RunRequest<'_>, def: &HarnessDef, from_label: &str) -> anyhow::Result<RunOutcome> {
    let base = match def.id {
        "ollama" => "http://127.0.0.1:11434/v1".to_string(),
        "lmstudio" => "http://127.0.0.1:1234/v1".to_string(),
        _ => std::env::var("OPENBOT_ALT_OPENAI_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:11434/v1".into()),
    };
    let system = compose_system(req.agent, req.cfg, false);
    let mut messages: Vec<serde_json::Value> = Vec::new();
    if !system.trim().is_empty() { messages.push(serde_json::json!({"role": "system", "content": system})); }
    if !req.prior.is_empty() {
        if let Some(h) = render_handoff(&req.prior, from_label, &crate::usage::provider_label(&req.agent.harness, &req.agent.model)) {
            messages.push(serde_json::json!({"role": "user", "content": h}));
        }
    }
    messages.push(serde_json::json!({"role": "user", "content": req.user_text}));
    let mdl = if req.agent.model.trim().is_empty() {
        if def.id == "ollama" { "llama3.1" } else { "local-model" }
    } else { req.agent.model.trim() };
    let client = reqwest::Client::builder().timeout(Duration::from_secs(900)).build()?;
    let resp = client.post(format!("{base}/chat/completions"))
        .json(&serde_json::json!({"model": mdl, "messages": messages, "stream": false}))
        .send().await?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let v = serde_json::from_str::<serde_json::Value>(&body).ok();
        let msg = v.as_ref().and_then(json_error_message).map(|(m, _)| m).unwrap_or_else(|| body.chars().take(400).collect());
        anyhow::bail!("{} failed: {} (HTTP {})", def.name, humanize_provider_error(&msg), status.as_u16());
    }
    let v: serde_json::Value = resp.json().await?;
    let text = v.pointer("/choices/0/message/content").and_then(|c| c.as_str()).unwrap_or("").to_string();
    let mut usage = None;
    if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
        let prompt = parse_num(u, &["prompt_tokens", "input_tokens"]);
        let completion = parse_num(u, &["completion_tokens", "output_tokens"]);
        let cached = u.pointer("/prompt_tokens_details/cached_tokens").and_then(|x| x.as_u64())
            .or_else(|| u.pointer("/input_tokens_details/cached_tokens").and_then(|x| x.as_u64())).unwrap_or(0);
        let reasoning = u.pointer("/completion_tokens_details/reasoning_tokens").and_then(|x| x.as_u64())
            .or_else(|| u.pointer("/output_tokens_details/reasoning_tokens").and_then(|x| x.as_u64())).unwrap_or(0);
        if prompt > 0 || completion > 0 {
            let baseu = TokenUsage {
                used_tokens: prompt + completion,
                input_tokens: prompt,
                cached_input_tokens: cached,
                output_tokens: completion,
                reasoning_output_tokens: reasoning,
                total_tokens: parse_num(u, &["total_tokens"]).max(prompt + completion),
                model: mdl.to_string(),
                updated_at: chrono::Utc::now().timestamp(),
                available: true,
                report_status: "complete".into(),
                ..Default::default()
            };
            usage = Some(finish_usage(baseu, req, def.id, mdl, None));
        }
    }
    Ok(RunOutcome { text, usage, session_id: None })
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

fn extract_t3_thread_id(stdout: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).ok()?;
    for ptr in ["/threadId", "/thread/id", "/id", "/thread/threadId"] {
        if let Some(s) = v.pointer(ptr).and_then(|x| x.as_str()) {
            if !s.trim().is_empty() { return Some(s.to_string()); }
        }
    }
    None
}

async fn run_t3(
    req: &RunRequest<'_>, bin: &Path, model: &str, effort: &str, use_session: bool, from_label: &str,
) -> anyhow::Result<RunOutcome> {
    let system = compose_system(req.agent, req.cfg, false);
    let prompt = build_turn_prompt(req, &system, false, false, from_label);
    let workspace = if req.agent.workspace.is_empty() { ".".to_string() } else { req.agent.workspace.clone() };
    let sid = req.session_id.filter(|_| use_session);
    let mut args: Vec<String>;
    if let Some(sid) = sid {
        args = vec!["thread".into(), "send".into(), "--wait".into(), "--json".into()];
        args.push(sid.to_string());
        args.push("-".into());
    } else {
        args = vec!["thread".into(), "start".into(), "--wait".into(), "--json".into()];
        if !model.is_empty() {
            let provider = t3_provider_for(model);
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
        args.push(workspace);
        args.push("-".into());
    }
    let (ok, stdout, stderr) = run_output(bin, &args, &[], Path::new(&req.agent.workspace), Some(&prompt), 900).await?;
    if !ok { return Err(error_from_failure("T3 Code failed", &stdout, &stderr)); }
    let text = extract_t3_reply(&stdout).unwrap_or_else(|| clean_output(&stdout));
    let mut usage = serde_json::from_str::<serde_json::Value>(stdout.trim()).ok()
        .and_then(|v| crate::usage::parse_generic_usage(&v, "t3code", model));
    if let Some(u) = usage.as_mut() { *u = finish_usage(u.clone(), req, "t3code", model, sid); }
    let thread_id = extract_t3_thread_id(&stdout).or_else(|| sid.map(|s| s.to_string()));
    Ok(RunOutcome { text, usage, session_id: thread_id })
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

    #[test]
    fn humanizes_truncated_provider_error() {
        let raw = r#"402: {"message":"This request requires more credits, or fewer max_tokens.","code":402,"metadata":{"previous_errors":[{"code":402,"message":"This request requires more credits, o... [truncated 10619 chars]"#;
        let msg = humanize_provider_error(raw);
        assert!(msg.contains("This request requires more credits"), "{msg}");
        assert!(msg.contains("HTTP 402"), "{msg}");
        assert!(!msg.contains("metadata"), "{msg}");
        assert!(msg.len() < 200, "{msg}");
    }

    #[test]
    fn parses_pi_json_usage() {
        let raw = r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"pong"}],"model":"~deepseek/deepseek-flash-latest","usage":{"input":493,"output":12,"cacheRead":0,"cacheWrite":0,"reasoning":9,"totalTokens":505,"cost":{"total":0.00001106}},"stopReason":"stop"}}"#;
        let v: serde_json::Value = serde_json::from_str(raw).unwrap();
        let cfg = Config::default();
        let reg = HarnessRegistry::new(vec![]);
        let secrets = SecretStore::open();
        let a = agent();
        let req = RunRequest {
            agent: &a, user_text: "hi", prior: vec![], cfg: &cfg, registry: &reg, secrets: &secrets,
            session_id: None, handoff: false, context_window: Some(200_000), auto_compact_threshold: None,
            reasoning_supported: true,
        };
        let u = parse_pi_usage(&v["message"]["usage"], &req, "~deepseek/deepseek-flash-latest", Some("s1")).unwrap();
        assert_eq!(u.used_tokens, 505);
        assert_eq!(u.max_tokens, Some(200_000));
        assert_eq!(u.input_tokens, 493);
        assert_eq!(u.output_tokens, 12);
        assert_eq!(u.cached_input_tokens, 0);
        assert_eq!(u.session_id.as_deref(), Some("s1"));
    }

    #[test]
    fn parses_claude_json_usage_and_model_window() {
        let raw = r#"{"type":"result","subtype":"success","result":"Hello!","session_id":"abc","usage":{"input_tokens":100,"cache_read_input_tokens":1000,"cache_creation_input_tokens":50,"output_tokens":40,"output_tokens_details":{"thinking_tokens":10}},"modelUsage":{"claude-sonnet-5":{"contextWindow":200000,"autoCompactTokenLimit":160000}},"total_cost_usd":0.012}"#;
        let cfg = Config::default();
        let reg = HarnessRegistry::new(vec![]);
        let secrets = SecretStore::open();
        let a = agent();
        let req = RunRequest {
            agent: &a, user_text: "hi", prior: vec![], cfg: &cfg, registry: &reg, secrets: &secrets,
            session_id: None, handoff: false, context_window: None, auto_compact_threshold: None,
            reasoning_supported: true,
        };
        let (text, usage, sid, err) = parse_claude_json(raw, &req, "claude-sonnet-5", None).unwrap();
        assert_eq!(text, "Hello!");
        assert!(!err);
        assert_eq!(sid.as_deref(), Some("abc"));
        let u = usage.unwrap();
        assert_eq!(u.input_tokens, 1150);
        assert_eq!(u.cached_input_tokens, 1000);
        assert_eq!(u.cache_creation_tokens, 50);
        assert_eq!(u.output_tokens, 40);
        assert_eq!(u.reasoning_output_tokens, 10);
        assert_eq!(u.used_tokens, 1190);
        assert_eq!(u.max_tokens, Some(200_000));
        assert_eq!(u.auto_compact_threshold, Some(160_000));
    }
}
