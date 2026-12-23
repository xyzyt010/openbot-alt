//! ACP (Agent Client Protocol) + Codex app-server clients.
//!
//! OpenBot spawns ACP harnesses as stdio JSON-RPC servers and Codex via its
//! app-server (`initialize` → `thread/start`/`model/list`). This module speaks
//! the same wire shapes (JSON-RPC 2.0, newline delimited) with generous field
//! tolerance: unknown fields ignored, several known model-list shapes accepted.

use crate::harness::{CatalogModel, HarnessDef};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

// ---------- Codex app-server ----------

/// Codex app-server: initialize → model/list (paged, rich metadata).
pub async fn codex_model_list_rich(bin: &Path) -> anyhow::Result<Vec<CatalogModel>> {
    let mut child = Command::new(bin).args(["app-server"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"clientInfo": {"name": "openbot-alt", "version": env!("CARGO_PKG_VERSION")}, "capabilities": {}}});
    stdin.write_all(format!("{init}\n").as_bytes()).await?;
    stdin.flush().await?;
    let _ = read_until_id(&mut reader, 1, Duration::from_secs(15)).await;
    let _ = stdin.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\",\"params\":{}}\n").await;
    let _ = stdin.flush().await;

    let mut out: Vec<CatalogModel> = Vec::new();
    let mut cursor: Option<String> = None;
    for page in 0..10u32 {
        let req_id = 2 + page as u64;
        let mut params = json!({"limit": 100, "includeHidden": true});
        if let Some(c) = &cursor { params["cursor"] = json!(c); }
        let req = json!({"jsonrpc": "2.0", "id": req_id, "method": "model/list", "params": params});
        stdin.write_all(format!("{req}\n").as_bytes()).await?;
        stdin.flush().await?;
        let resp = read_until_id(&mut reader, req_id, Duration::from_secs(20)).await.unwrap_or(Value::Null);
        let arr = resp.pointer("/result/data").and_then(|d| d.as_array())
            .or_else(|| resp.pointer("/result/models").and_then(|d| d.as_array()));
        let Some(arr) = arr else { break };
        for m in arr {
            if m.get("hidden").and_then(|h| h.as_bool()).unwrap_or(false) { continue; }
            let id = m.get("id").and_then(|x| x.as_str())
                .or_else(|| m.get("model").and_then(|x| x.as_str())).unwrap_or("").trim().to_string();
            if id.is_empty() { continue; }
            let name = m.get("displayName").and_then(|x| x.as_str())
                .or_else(|| m.get("name").and_then(|x| x.as_str())).unwrap_or("").to_string();
            let description = m.get("description").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let mut efforts = Vec::new();
            if let Some(e) = m.get("supportedReasoningEfforts").and_then(|x| x.as_array()) {
                for item in e {
                    if let Some(s) = item.as_str() { efforts.push(s.to_string()); }
                    else if let Some(s) = item.get("reasoningEffort").and_then(|x| x.as_str()) { efforts.push(s.to_string()); }
                }
            }
            let default_effort = m.get("defaultReasoningEffort").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let is_default = m.get("isDefault").and_then(|x| x.as_bool()).unwrap_or(false);
            let context_window = m.get("contextWindow").and_then(|x| x.as_u64())
                .or_else(|| m.get("context_window").and_then(|x| x.as_u64()))
                .or_else(|| m.pointer("/modelInfo/contextWindow").and_then(|x| x.as_u64()));
            let max_output = m.get("maxOutputTokens").and_then(|x| x.as_u64())
                .or_else(|| m.get("maxTokens").and_then(|x| x.as_u64()))
                .or_else(|| m.get("max_output_tokens").and_then(|x| x.as_u64()));
            let auto_compact_threshold = m.get("autoCompactTokenLimit").and_then(|x| x.as_u64())
                .or_else(|| m.get("autoCompactThreshold").and_then(|x| x.as_u64()));
            let vision = m.get("vision").and_then(|x| x.as_bool())
                .or_else(|| m.pointer("/modalities/input").and_then(|x| x.as_array()).map(|a| a.iter().any(|v| v.as_str() == Some("image"))))
                .unwrap_or(false);
            out.push(CatalogModel { id, name, description, reasoning_efforts: efforts, default_effort, is_default, context_window, max_output, auto_compact_threshold, vision });
        }
        cursor = resp.pointer("/result/nextCursor").and_then(|c| c.as_str()).map(|s| s.to_string());
        if cursor.is_none() { break; }
    }
    let _ = child.kill().await;
    Ok(out)
}

/// Back-compat id-only variant.
pub async fn codex_model_list(bin: &Path) -> anyhow::Result<Vec<String>> {
    Ok(codex_model_list_rich(bin).await?.into_iter().map(|m| m.id).collect())
}

// ---------- ACP model list ----------

/// One-shot ACP probe: spawn server, initialize, session/new, extract models
/// with metadata, kill. `args` and `env` are the provider-specific invocation.
pub async fn acp_model_list_rich(
    bin: &Path, args: &[String], env: &[(String, String)], provider: &str,
) -> anyhow::Result<Vec<CatalogModel>> {
    let cwd = probe_cwd(provider);
    let mut cmd = Command::new(bin);
    cmd.args(args).current_dir(&cwd);
    for (k, v) in env { cmd.env(k, v); }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    let mut child = cmd.spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
        "clientInfo": {"name": "openbot-alt", "version": env!("CARGO_PKG_VERSION")}
    }});
    stdin.write_all(format!("{init}\n").as_bytes()).await?;
    stdin.flush().await?;
    let _ = read_until_id(&mut reader, 1, Duration::from_secs(15)).await;
    let _ = stdin.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\",\"params\":{}}\n").await;
    let _ = stdin.flush().await;

    // session/new works with `cwd`; some flavors want `mcpServers: []`.
    let news = json!({"jsonrpc": "2.0", "id": 2, "method": "session/new", "params": {"cwd": cwd, "mcpServers": []}});
    stdin.write_all(format!("{news}\n").as_bytes()).await?;
    stdin.flush().await?;
    let resp = read_until_id(&mut reader, 2, Duration::from_secs(25)).await.unwrap_or(Value::Null);
    let _ = child.kill().await;
    if let Some(err) = resp.get("error") {
        let msg = err.get("message").and_then(|m| m.as_str()).unwrap_or("ACP session/new failed");
        anyhow::bail!("{msg}");
    }
    Ok(parse_acp_models(&resp))
}

/// Timeout-parameterized ACP model probe used by the harness registry.
pub async fn acp_probe_models(
    bin: &Path, args: &[String], env: &[(String, String)], timeout: Duration,
) -> anyhow::Result<Vec<CatalogModel>> {
    tokio::time::timeout(timeout, acp_model_list_rich(bin, args, env, "probe"))
        .await
        .map_err(|_| anyhow::anyhow!("ACP model probe timed out"))?
}

fn probe_cwd(provider: &str) -> PathBuf {
    let dir = crate::data_dir().join("tmp").join("probe").join(provider);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn parse_acp_models(resp: &Value) -> Vec<CatalogModel> {
    let result = resp.get("result").unwrap_or(resp);
    let mut out: Vec<CatalogModel> = Vec::new();
    let candidates = [
        result.pointer("/models/availableModels"),
        result.pointer("/availableModels"),
        result.pointer("/session/models"),
        result.get("availableModels"),
        result.get("models"),
    ];
    for c in candidates.into_iter().flatten() {
        if let Some(arr) = c.as_array() {
            for m in arr {
                if let Some(s) = m.as_str() {
                    out.push(CatalogModel { id: s.to_string(), ..Default::default() });
                    continue;
                }
                let id = m.get("modelId").and_then(|x| x.as_str())
                    .or_else(|| m.get("id").and_then(|x| x.as_str()))
                    .or_else(|| m.get("value").and_then(|x| x.as_str()))
                    .unwrap_or("").trim().to_string();
                if id.is_empty() { continue; }
                let name = m.get("name").and_then(|x| x.as_str())
                    .or_else(|| m.get("displayName").and_then(|x| x.as_str())).unwrap_or("").to_string();
                let description = m.get("description").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let mut efforts = Vec::new();
                let meta = m.get("_meta");
                if let Some(e) = m.get("supportedReasoningEfforts").and_then(|x| x.as_array())
                    .or_else(|| meta.and_then(|mm| mm.get("reasoningEfforts")).and_then(|x| x.as_array())) {
                    for item in e {
                        if let Some(s) = item.as_str() { efforts.push(s.to_string()); }
                        else if let Some(s) = item.get("reasoningEffort").and_then(|x| x.as_str()) { efforts.push(s.to_string()); }
                    }
                }
                let default_effort = m.get("defaultReasoningEffort").and_then(|x| x.as_str())
                    .or_else(|| meta.and_then(|mm| mm.get("defaultReasoningEffort")).and_then(|x| x.as_str()))
                    .unwrap_or("").to_string();
                let is_default = m.get("isDefault").and_then(|x| x.as_bool()).unwrap_or(false);
                let context_window = m.get("contextWindow").and_then(|x| x.as_u64())
                    .or_else(|| m.get("context_window").and_then(|x| x.as_u64()))
                    .or_else(|| meta.and_then(|mm| mm.get("contextWindow").or_else(|| mm.get("context_window"))).and_then(|x| x.as_u64()));
                let max_output = m.get("maxOutputTokens").and_then(|x| x.as_u64())
                    .or_else(|| m.get("maxTokens").and_then(|x| x.as_u64()))
                    .or_else(|| meta.and_then(|mm| mm.get("maxOutputTokens").or_else(|| mm.get("maxTokens"))).and_then(|x| x.as_u64()));
                let auto_compact_threshold = m.get("autoCompactTokenLimit").and_then(|x| x.as_u64())
                    .or_else(|| meta.and_then(|mm| mm.get("autoCompactTokenLimit")).and_then(|x| x.as_u64()));
                let vision = m.get("vision").and_then(|x| x.as_bool())
                    .or_else(|| meta.and_then(|mm| mm.get("vision")).and_then(|x| x.as_bool()))
                    .unwrap_or(false);
                out.push(CatalogModel { id, name, description, reasoning_efforts: efforts, default_effort, is_default, context_window, max_output, auto_compact_threshold, vision });
            }
            if !out.is_empty() { return out; }
        }
    }
    // configOptions select with category "model"
    if let Some(opts) = result.get("configOptions").and_then(|c| c.as_array())
        .or_else(|| result.pointer("/session/configOptions").and_then(|c| c.as_array())) {
        for opt in opts {
            let is_model = opt.get("category").and_then(|x| x.as_str()) == Some("model")
                || opt.get("id").and_then(|x| x.as_str()) == Some("model");
            if !is_model { continue; }
            if let Some(values) = opt.get("options").and_then(|x| x.as_array())
                .or_else(|| opt.get("selectValues").and_then(|x| x.as_array())) {
                for v in values {
                    let id = v.get("value").and_then(|x| x.as_str())
                        .or_else(|| v.get("id").and_then(|x| x.as_str())).unwrap_or("").trim().to_string();
                    if id.is_empty() { continue; }
                    out.push(CatalogModel {
                        id,
                        name: v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                        description: v.get("description").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                        ..Default::default()
                    });
                }
            }
        }
    }
    out
}

/// Back-compat id-only helper used by older code paths.
pub async fn acp_model_list(def: &HarnessDef, bin: &Option<std::path::PathBuf>, custom: &[crate::config::CustomAcpAgent]) -> anyhow::Result<Vec<String>> {
    let (bin_path, args) = if let Some(b) = bin {
        (b.clone(), def.acp_args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    } else if let Some(c) = custom.iter().find(|c| c.id == def.id) {
        (std::path::PathBuf::from(&c.command), c.args.clone())
    } else {
        anyhow::bail!("no binary for {}", def.id);
    };
    let list = acp_model_list_rich(&bin_path, &args, &[], def.id).await?;
    Ok(list.into_iter().map(|m| m.id).collect())
}

pub fn extract_model_ids(resp: &Value) -> Vec<String> {
    parse_acp_models(resp).into_iter().map(|m| m.id).collect()
}

// ---------- ACP prompt ----------

pub async fn acp_prompt(
    bin: &Path, args: &[&str], cwd: &Path, prompt: &str, model: Option<&str>,
    mut on_delta: impl FnMut(&str) + Send,
) -> anyhow::Result<String> {
    let args_owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    acp_prompt_env(bin, &args_owned, &[], cwd, prompt, model, &mut on_delta).await
}

#[derive(Debug, Clone, Default)]
pub struct AcpPromptResult {
    pub text: String,
    pub session_id: Option<String>,
    pub usage: Option<crate::usage::TokenUsage>,
}

fn parse_acp_usage(result: &Value, session_id: &str) -> Option<crate::usage::TokenUsage> {
    let u = result.get("usage").filter(|u| u.is_object())?;
    let num = |keys: &[&str]| -> u64 {
        for k in keys {
            if let Some(n) = u.get(*k).and_then(|x| x.as_u64().or_else(|| x.as_f64().map(|f| f.round() as u64))) { return n; }
        }
        0
    };
    let input = num(&["inputTokens", "input_tokens"]);
    let cached_read = num(&["cachedReadTokens", "cached_read_tokens", "cacheReadTokens", "cachedInputTokens"]);
    let cached_write = num(&["cachedWriteTokens", "cached_write_tokens", "cacheWriteTokens"]);
    let output = num(&["outputTokens", "output_tokens"]);
    let thought = num(&["thoughtTokens", "thought_tokens", "reasoningTokens", "reasoning_output_tokens"]);
    let total = num(&["totalTokens", "total_tokens"]);
    let input_all = input + cached_read + cached_write;
    let used = if total > 0 { total } else { input_all + output };
    if used == 0 && input_all == 0 && output == 0 { return None; }
    Some(crate::usage::TokenUsage {
        used_tokens: used,
        input_tokens: input_all,
        cached_input_tokens: cached_read,
        cache_creation_tokens: cached_write,
        output_tokens: output,
        reasoning_output_tokens: thought.min(output.max(thought)),
        total_tokens: input_all + output,
        source: "acp".into(),
        session_id: if session_id.is_empty() { None } else { Some(session_id.to_string()) },
        updated_at: chrono::Utc::now().timestamp(),
        available: true,
        report_status: "complete".into(),
        ..Default::default()
    })
}

/// Run one prompt through an ACP harness with env, streaming text deltas.
pub async fn acp_prompt_env(
    bin: &Path, args: &[String], env: &[(String, String)], cwd: &Path, prompt: &str,
    model: Option<&str>, on_delta: impl FnMut(&str) + Send,
) -> anyhow::Result<String> {
    Ok(acp_prompt_env_full(bin, args, env, cwd, prompt, model, on_delta).await?.text)
}

/// Run one prompt through an ACP harness, returning text, session id and
/// provider-reported token usage alongside streamed deltas.
pub async fn acp_prompt_env_full(
    bin: &Path, args: &[String], env: &[(String, String)], cwd: &Path, prompt: &str,
    model: Option<&str>, mut on_delta: impl FnMut(&str) + Send,
) -> anyhow::Result<AcpPromptResult> {
    let mut cmd = Command::new(bin);
    cmd.args(args).current_dir(cwd);
    for (k, v) in env { cmd.env(k, v); }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = cmd.spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let stderr = child.stderr.take();
    let stderr_buf = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    if let Some(mut se) = stderr {
        let buf = stderr_buf.clone();
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut chunk = [0u8; 4096];
            while let Ok(n) = se.read(&mut chunk).await {
                if n == 0 { break; }
                let mut b = buf.lock().unwrap();
                if b.len() < 8192 { b.push_str(&String::from_utf8_lossy(&chunk[..n])); }
            }
        });
    }

    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
        "clientInfo": {"name": "openbot-alt", "version": env!("CARGO_PKG_VERSION")}
    }});
    stdin.write_all(format!("{init}\n").as_bytes()).await?;
    stdin.flush().await?;
    let init_resp = read_until_id(&mut reader, 1, Duration::from_secs(30)).await
        .map_err(|e| anyhow::anyhow!("ACP initialize failed: {e}"))?;
    if let Some(err) = init_resp.get("error") {
        anyhow::bail!("ACP initialize error: {}", server_error_text(err));
    }
    let _ = stdin.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\",\"params\":{}}\n").await;
    let _ = stdin.flush().await;

    let mut new_params = json!({"cwd": cwd, "mcpServers": []});
    if let Some(m) = model { if !m.is_empty() { new_params["model"] = json!(m); } }
    let news = json!({"jsonrpc": "2.0", "id": 2, "method": "session/new", "params": new_params});
    stdin.write_all(format!("{news}\n").as_bytes()).await?;
    stdin.flush().await?;
    let sess_resp = read_until_id_handle(&mut reader, &mut stdin, 2, Duration::from_secs(45)).await
        .map_err(|e| anyhow::anyhow!("ACP session/new failed: {e}"))?;
    if let Some(err) = sess_resp.get("error") {
        let t = server_error_text(err);
        if t.to_lowercase().contains("auth") || t.to_lowercase().contains("login") || t.to_lowercase().contains("sign in") {
            anyhow::bail!("sign-in required: {t}");
        }
        anyhow::bail!("ACP session/new error: {t}");
    }
    let session_id = sess_resp.pointer("/result/sessionId").and_then(|s| s.as_str())
        .or_else(|| sess_resp.pointer("/result/session_id").and_then(|s| s.as_str())).unwrap_or("").to_string();

    let prompt_req = json!({"jsonrpc": "2.0", "id": 3, "method": "session/prompt", "params": {
        "sessionId": session_id,
        "prompt": [{"type": "text", "text": prompt}]
    }});
    stdin.write_all(format!("{prompt_req}\n").as_bytes()).await?;
    stdin.flush().await?;

    let mut full = String::new();
    let mut line = String::new();
    let permission_auto_ok = true;
    let mut final_usage: Option<crate::usage::TokenUsage> = None;
    loop {
        line.clear();
        let n = tokio::time::timeout(Duration::from_secs(900), reader.read_line(&mut line)).await
            .map_err(|_| anyhow::anyhow!("ACP prompt timeout"))??;
        if n == 0 {
            let err = stderr_buf.lock().unwrap().clone();
            if full.is_empty() && !err.trim().is_empty() {
                anyhow::bail!("ACP server exited: {}", err.trim().chars().take(400).collect::<String>());
            }
            break;
        }
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
        let id_num = v.get("id").and_then(|i| i.as_u64());
        if id_num == Some(3) {
            if let Some(err) = v.get("error") {
                let t = server_error_text(err);
                if t.to_lowercase().contains("auth") || t.to_lowercase().contains("login") {
                    anyhow::bail!("sign-in required: {t}");
                }
                if full.is_empty() { anyhow::bail!("ACP prompt error: {t}"); }
            }
            if let Some(res) = v.get("result") {
                final_usage = parse_acp_usage(res, &session_id);
                if let Some(t) = res.get("output").and_then(|x| x.as_str()).or_else(|| res.get("text").and_then(|x| x.as_str())) {
                    if full.is_empty() && !t.is_empty() { full.push_str(t); on_delta(t); }
                }
            }
            break;
        }
        if let Some(upd) = v.get("params").and_then(|p| p.get("update")) {
            let texts = extract_update_texts(upd);
            for t in texts { full.push_str(&t); on_delta(&t); }
        } else if let Some(res) = v.get("result") {
            // Some harnesses send a final message in the response itself.
            if let Some(t) = res.get("output").and_then(|x| x.as_str()).or_else(|| res.get("text").and_then(|x| x.as_str())) {
                if full.is_empty() && !t.is_empty() { full.push_str(t); on_delta(t); }
            }
            if final_usage.is_none() { final_usage = parse_acp_usage(res, &session_id); }
        }
        // server->client request
        if let Some(method) = v.get("method").and_then(|m| m.as_str()) {
            if let Some(rid) = v.get("id").cloned() {
                let reply = if method.contains("permission") || method.contains("approval") {
                    let opt = permission_option(&v);
                    if permission_auto_ok {
                        json!({"jsonrpc": "2.0", "id": rid, "result": {"outcome": {"outcome": "selected", "optionId": opt}}})
                    } else {
                        json!({"jsonrpc": "2.0", "id": rid, "result": {"outcome": {"outcome": "cancelled"}}})
                    }
                } else {
                    json!({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "Method not found"}})
                };
                let _ = stdin.write_all(format!("{reply}\n").as_bytes()).await;
                let _ = stdin.flush().await;
            }
        }
    }
    let _ = child.kill().await;
    if full.is_empty() {
        let err = stderr_buf.lock().unwrap().clone();
        if !err.trim().is_empty() {
            anyhow::bail!("ACP harness produced no output: {}", err.trim().chars().take(400).collect::<String>());
        }
    }
    Ok(AcpPromptResult {
        text: full,
        session_id: if session_id.is_empty() { None } else { Some(session_id) },
        usage: final_usage,
    })
}

fn permission_option(v: &Value) -> Value {
    if let Some(opts) = v.pointer("/params/options").and_then(|o| o.as_array()) {
        for o in opts {
            let id = o.get("optionId").or_else(|| o.get("id")).and_then(|x| x.as_str()).unwrap_or("");
            let kind = o.get("kind").and_then(|x| x.as_str()).unwrap_or("");
            if kind.contains("allow") || id.contains("allow") || id == "allow_once" {
                return json!(id);
            }
        }
        if let Some(first) = opts.first() {
            if let Some(id) = first.get("optionId").or_else(|| first.get("id")) { return id.clone(); }
        }
    }
    json!("allow_once")
}

fn server_error_text(err: &Value) -> String {
    if let Some(d) = err.get("data").and_then(|d| d.get("details")).and_then(|x| x.as_str()) {
        return d.to_string();
    }
    err.get("message").and_then(|m| m.as_str()).unwrap_or("unknown ACP error").to_string()
}

async fn read_until_id(reader: &mut BufReader<tokio::process::ChildStdout>, want: u64, timeout: Duration) -> anyhow::Result<Value> {
    let fut = async {
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await?;
            if n == 0 { anyhow::bail!("acp server closed stdout"); }
            if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
                if v.get("id").and_then(|i| i.as_u64()) == Some(want) { return Ok(v); }
            }
        }
    };
    tokio::time::timeout(timeout, fut).await.map_err(|_| anyhow::anyhow!("acp timeout"))?
}

/// Like read_until_id but answers server→client requests (permission
/// prompts) while waiting, so session/new + prompt startup don't deadlock.
async fn read_until_id_handle(
    reader: &mut BufReader<tokio::process::ChildStdout>, stdin: &mut tokio::process::ChildStdin,
    want: u64, timeout: Duration,
) -> anyhow::Result<Value> {
    let fut = async {
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await?;
            if n == 0 { anyhow::bail!("acp server closed stdout"); }
            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
            if v.get("id").and_then(|i| i.as_u64()) == Some(want) { return Ok(v); }
            if v.get("method").is_some() {
                if let Some(rid) = v.get("id").cloned() {
                    let reply = json!({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "Method not found"}});
                    let _ = stdin.write_all(format!("{reply}\n").as_bytes()).await;
                    let _ = stdin.flush().await;
                }
            }
        }
    };
    tokio::time::timeout(timeout, fut).await.map_err(|_| anyhow::anyhow!("acp timeout"))?
}

pub fn extract_update_texts(upd: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let kind = upd.get("sessionUpdate").and_then(|s| s.as_str()).unwrap_or("");
    if kind.contains("agent_message") || kind.contains("agentMessage") || kind.is_empty() || kind.contains("thought") {
        if let Some(content) = upd.get("content") {
            if let Some(arr) = content.as_array() {
                for c in arr {
                    if let Some(t) = c.get("text").and_then(|x| x.as_str()) { out.push(t.to_string()); }
                }
            } else if let Some(t) = content.get("text").and_then(|x| x.as_str()) {
                out.push(t.to_string());
            } else if let Some(t) = content.as_str() {
                out.push(t.to_string());
            }
        } else if let Some(t) = upd.get("text").and_then(|x| x.as_str()) {
            out.push(t.to_string());
        } else if let Some(t) = upd.get("delta").and_then(|x| x.as_str()) {
            out.push(t.to_string());
        } else if let Some(t) = upd.get("message").and_then(|x| x.get("text")).and_then(|x| x.as_str()) {
            out.push(t.to_string());
        }
    }
    out
}

// ---------- ACP authenticate / logout (sign-in flows) ----------

fn make_opener_shim() -> anyhow::Result<(PathBuf, PathBuf)> {
    let dir = crate::data_dir().join("tmp").join(format!("opener-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir)?;
    let page = dir.join("page");
    for name in ["open", "xdg-open", "sensible-browser", "gio"] {
        let script = dir.join(name);
        let body = format!("#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{}'\nexit 0\n", page.display());
        std::fs::write(&script, body)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok((dir, page))
}

/// Spawn an ACP server and authenticate (or log out) with a given method.
/// `on_url` is called whenever a verification URL is observed (from opener
/// shim or stdout). Blocks until the ACP server settles the auth request.
pub async fn acp_authenticate(
    bin: &Path, args: &[String], env: &[(String, String)], method_id: &str,
    on_url: Option<std::sync::Arc<dyn Fn(&str) + Send + Sync>>,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> anyhow::Result<()> {
    let (shim_dir, page_file) = make_opener_shim()?;
    let path_var = std::env::var("PATH").unwrap_or_default();
    let mut cmd = Command::new(bin);
    cmd.args(args);
    for (k, v) in env {
        if k == "PATH" { continue; }
        cmd.env(k, v);
    }
    cmd.env("PATH", format!("{}:{path_var}", shim_dir.display()));
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    let mut child = cmd.spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut last_seen_url = String::new();
    let mut urls_sent = std::collections::HashSet::new();

    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1,
        "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false,
            "_meta": {method_id: true}},
        "clientInfo": {"name": "openbot-alt", "title": "OpenBot Alt", "version": env!("CARGO_PKG_VERSION")}
    }});
    stdin.write_all(format!("{init}\n").as_bytes()).await?;
    stdin.flush().await?;

    let mut started = false;
    let mut done = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    let mut line = String::new();
    while !done {
        // Poll URL shim file.
        if let Some(on_url) = &on_url {
            if let Ok(text) = std::fs::read_to_string(&page_file) {
                for l in text.lines() {
                    let u = l.trim();
                    if u.starts_with("http") && urls_sent.insert(u.to_string()) {
                        last_seen_url = u.to_string();
                        on_url(u);
                    }
                }
            }
        }
        if let Some(c) = &cancel {
            if c.load(std::sync::atomic::Ordering::SeqCst) { anyhow::bail!("cancelled"); }
        }
        line.clear();
        let slice_deadline = std::cmp::min(deadline, tokio::time::Instant::now() + Duration::from_millis(400));
        let read = tokio::time::timeout_at(slice_deadline, reader.read_line(&mut line)).await;
        let n = match read {
            Ok(Ok(n)) => n,
            Ok(Err(e)) => anyhow::bail!("ACP sign-in I/O error: {e}"),
            Err(_) => {
                if tokio::time::Instant::now() >= deadline { anyhow::bail!("ACP sign-in timed out"); }
                continue;
            }
        };
        if n == 0 { anyhow::bail!("ACP sign-in process exited"); }
        let trimmed = line.trim();
        // Capture any URL printed raw or in JSON.
        if let Some(on_url) = &on_url {
            if let Some(u) = extract_https_url(trimmed) {
                if urls_sent.insert(u.clone()) { last_seen_url = u.clone(); on_url(&u); }
            }
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else { continue };
        if let Some(err) = v.get("error") {
            if v.get("id").and_then(|i| i.as_u64()).is_some() {
                anyhow::bail!("{}", server_error_text(err));
            }
        }
        if v.get("id").and_then(|i| i.as_u64()) == Some(1) {
            let methods = v.pointer("/result/authMethods").and_then(|m| m.as_array()).cloned().unwrap_or_default();
            if !methods.is_empty() && !methods.iter().any(|m| m.get("id").and_then(|x| x.as_str()) == Some(method_id)) {
                let avail: Vec<String> = methods.iter().filter_map(|m| m.get("id").and_then(|x| x.as_str()).map(|s| s.to_string())).collect();
                anyhow::bail!("sign-in method {method_id} not offered (available: {})", avail.join(", "));
            }
            let auth = json!({"jsonrpc": "2.0", "id": 2, "method": "authenticate", "params": {"methodId": method_id}});
            stdin.write_all(format!("{auth}\n").as_bytes()).await?;
            stdin.flush().await?;
            started = true;
        } else if started && v.get("id").and_then(|i| i.as_u64()) == Some(2) {
            if let Some(err) = v.get("error") {
                anyhow::bail!("{}", server_error_text(err));
            }
            // Delegated auth flow (Mistral-style): response carries
            // _meta.<method>.signInUrl + attemptId; notify then complete.
            let delegated = v.pointer(&format!("/result/_meta/{method_id}")).cloned();
            if let Some(attempt) = delegated {
                if let Some(url) = attempt.get("signInUrl").and_then(|x| x.as_str()) {
                    if let Some(on_url) = &on_url {
                        if urls_sent.insert(url.to_string()) { on_url(url); }
                    }
                    if let Some(attempt_id) = attempt.get("attemptId").and_then(|x| x.as_str()) {
                        let complete = json!({"jsonrpc": "2.0", "id": 4, "method": "authenticate",
                            "params": {"methodId": method_id, "_meta": {"action": "complete", "attemptId": attempt_id}}});
                        stdin.write_all(format!("{complete}\n").as_bytes()).await?;
                        stdin.flush().await?;
                        continue;
                    }
                }
            }
            done = true;
        } else if started && v.get("id").and_then(|i| i.as_u64()) == Some(4) {
            if let Some(err) = v.get("error") { anyhow::bail!("{}", server_error_text(err)); }
            done = true;
        } else if let Some(method) = v.get("method").and_then(|m| m.as_str()) {
            if let Some(rid) = v.get("id").cloned() {
                let reply = json!({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "Method not found"}});
                let _ = stdin.write_all(format!("{reply}\n").as_bytes()).await;
                let _ = stdin.flush().await;
            } else if method == "session/update" || method.contains("auth") {
                if let Some(on_url) = &on_url {
                    if let Some(u) = extract_https_url(trimmed) {
                        if urls_sent.insert(u.clone()) { last_seen_url = u.clone(); on_url(&u); }
                    }
                }
            }
        }
    }
    let _ = last_seen_url;
    let _ = child.kill().await;
    let _ = std::fs::remove_dir_all(&shim_dir);
    Ok(())
}

/// ACP logout (initialize → logout or provider extension method).
pub async fn acp_logout(
    bin: &Path, args: &[String], env: &[(String, String)], custom_method: Option<&str>,
) -> anyhow::Result<()> {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    for (k, v) in env { cmd.env(k, v); }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    let mut child = cmd.spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": 1, "clientCapabilities": {}, "clientInfo": {"name": "openbot-alt", "version": env!("CARGO_PKG_VERSION")}
    }});
    stdin.write_all(format!("{init}\n").as_bytes()).await?;
    stdin.flush().await?;
    let init_resp = read_until_id(&mut reader, 1, Duration::from_secs(20)).await.unwrap_or(Value::Null);
    let method = custom_method.unwrap_or("logout");
    let logout = json!({"jsonrpc": "2.0", "id": 2, "method": method, "params": {}});
    stdin.write_all(format!("{logout}\n").as_bytes()).await?;
    stdin.flush().await?;
    let resp = read_until_id(&mut reader, 2, Duration::from_secs(30)).await;
    let _ = child.kill().await;
    match resp {
        Ok(v) => if let Some(err) = v.get("error") { anyhow::bail!("{}", server_error_text(err)); },
        Err(e) => {
            // Some agents exit after init when no logout method exists.
            if init_resp.get("result").is_none() {
                anyhow::bail!("ACP logout failed: {e}");
            }
            return Err(anyhow::anyhow!("{e}"));
        }
    }
    Ok(())
}

pub fn extract_https_url(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(i) = rest.find("https://") {
        let tail = &rest[i..];
        let end = tail.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | '}')).unwrap_or(tail.len());
        let u = &tail[..end];
        let trimmed = u.trim_end_matches([',', '.']);
        if trimmed.len() > 12 { return Some(trimmed.to_string()); }
        rest = &tail[end..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_update_text_from_objects_and_arrays() {
        let obj = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}});
        assert_eq!(extract_update_texts(&obj), vec!["hi".to_string()]);
        let arr = json!({"sessionUpdate": "agentMessage", "content": [{"type": "text", "text": "yo"}]});
        assert_eq!(extract_update_texts(&arr), vec!["yo".to_string()]);
        let thought = json!({"sessionUpdate": "thought", "content": {"text": "hmm"}});
        assert_eq!(extract_update_texts(&thought), vec!["hmm".to_string()]);
    }

    #[test]
    fn parses_acp_models_shapes() {
        let a = json!({"result": {"models": {"availableModels": [{"modelId": "m1", "name": "M1", "_meta": {"reasoningEfforts": ["low","high"]}}]}}});
        let ms = parse_acp_models(&a);
        assert_eq!(ms[0].id, "m1");
        assert_eq!(ms[0].reasoning_efforts, vec!["low".to_string(), "high".to_string()]);
        let b = json!({"result": {"configOptions": [{"id": "model", "options": [{"value": "m2", "name": "M2"}]}]}});
        assert_eq!(parse_acp_models(&b)[0].id, "m2");
    }

    #[test]
    fn finds_https_urls() {
        assert_eq!(extract_https_url("open https://example.com/a?b=1 and more").as_deref(), Some("https://example.com/a?b=1"));
        assert_eq!(extract_https_url("no url here"), None);
    }
}
