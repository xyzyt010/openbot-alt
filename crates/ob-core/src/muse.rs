//! Meta Muse Code client (MSP protocol over stdio, newline-delimited JSON-RPC
//! 2.0). Mirrors OpenBot's `muse-client.ts` / `muse-login.ts` for device-code
//! sign-in, account status, live model listing and prompts.

use crate::harness::CatalogModel;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

pub struct MspClient {
    child: Child,
    stdin: ChildStdin,
    reader: BufReader<ChildStdout>,
    next_id: u64,
    pending: Vec<Value>, // notifications seen while waiting for a response
}

impl MspClient {
    pub async fn spawn(bin: &Path, args: &[&str], api_key: Option<&str>) -> anyhow::Result<Self> {
        let mut cmd = Command::new(bin);
        cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        cmd.env("MUSE_NO_AUTO_UPDATE", "1");
        cmd.env_remove("META_API_KEY");
        if let Some(k) = api_key { if !k.is_empty() { cmd.env("META_API_KEY", k); } }
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap());
        let mut c = Self { child, stdin, reader, next_id: 0, pending: Vec::new() };
        // initialize handshake
        let res = c.request("initialize", json!({
            "clientInfo": {"name": "openbot-alt", "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"experimentalApi": true, "requestedCapabilities": ["sessionMcp"]}
        }), Duration::from_secs(30)).await?;
        // Some hosts reply with schema.version; tolerate either shape.
        let _ = res;
        c.notify("initialized", json!({})).await?;
        Ok(c)
    }

    async fn send(&mut self, v: &Value) -> anyhow::Result<()> {
        self.stdin.write_all(format!("{v}\n").as_bytes()).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    async fn notify(&mut self, method: &str, params: Value) -> anyhow::Result<()> {
        let v = json!({"jsonrpc": "2.0", "method": method, "params": params});
        self.send(&v).await
    }

    async fn request(&mut self, method: &str, params: Value, timeout: Duration) -> anyhow::Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send(&req).await?;
        let fut = async {
            let mut line = String::new();
            loop {
                line.clear();
                let n = self.reader.read_line(&mut line).await?;
                if n == 0 { anyhow::bail!("muse host closed stdout"); }
                let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
                if v.get("id").and_then(|i| i.as_u64()) == Some(id) {
                    if let Some(err) = v.get("error") {
                        let msg = err.get("message").and_then(|m| m.as_str()).unwrap_or("muse error");
                        anyhow::bail!("{msg}");
                    }
                    return Ok(v.get("result").cloned().unwrap_or(Value::Null));
                }
                if v.get("method").is_some() {
                    if v.get("id").is_some() {
                        // server->client request: minimal ack
                        let rid = v.get("id").cloned().unwrap_or(Value::Null);
                        let reply = json!({"jsonrpc": "2.0", "id": rid, "result": {}});
                        let _ = self.stdin.write_all(format!("{reply}\n").as_bytes()).await;
                        let _ = self.stdin.flush().await;
                    } else {
                        self.pending.push(v);
                    }
                }
            }
        };
        tokio::time::timeout(timeout, fut).await.map_err(|_| anyhow::anyhow!("muse request {method} timed out"))?
    }

    /// Wait for a notification with the given method (checking buffered ones
    /// first). Returns its params.
    async fn wait_notification(&mut self, method: &str, timeout: Duration) -> anyhow::Result<Value> {
        if let Some(pos) = self.pending.iter().position(|v| v.get("method").and_then(|m| m.as_str()) == Some(method)) {
            let v = self.pending.remove(pos);
            return Ok(v.get("params").cloned().unwrap_or(Value::Null));
        }
        let fut = async {
            let mut line = String::new();
            loop {
                line.clear();
                let n = self.reader.read_line(&mut line).await?;
                if n == 0 { anyhow::bail!("muse host closed stdout"); }
                let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
                if v.get("method").and_then(|m| m.as_str()) == Some(method) {
                    return Ok(v.get("params").cloned().unwrap_or(Value::Null));
                }
                if v.get("method").is_some() {
                    if let Some(rid) = v.get("id") {
                        let rid = rid.clone();
                        let reply = json!({"jsonrpc": "2.0", "id": rid, "result": {}});
                        let _ = self.stdin.write_all(format!("{reply}\n").as_bytes()).await;
                        let _ = self.stdin.flush().await;
                    } else {
                        self.pending.push(v);
                    }
                }
            }
        };
        tokio::time::timeout(timeout, fut).await.map_err(|_| anyhow::anyhow!("muse notification {method} timed out"))?
    }

    pub async fn close(mut self) {
        let _ = self.child.kill().await;
    }
}

fn api_key(secrets: &crate::secrets::SecretStore) -> Option<String> {
    secrets.get("muse").or_else(|| std::env::var("META_API_KEY").ok().filter(|s| !s.is_empty()))
}

/// Live model list via MSP `model/list`.
pub async fn probe_models(bin: &Path) -> anyhow::Result<Vec<CatalogModel>> {
    let secrets = crate::secrets::SecretStore::open();
    let key = api_key(&secrets);
    let mut c = MspClient::spawn(bin, &["serve", "--trust-workspace", "--disable-sandbox"], key.as_deref()).await?;
    let res = c.request("model/list", json!({}), Duration::from_secs(20)).await;
    c.close().await;
    let res = res?;
    let arr = res.get("models").and_then(|m| m.as_array()).cloned().unwrap_or_default();
    let mut out = Vec::new();
    for m in arr {
        if m.get("providerId").and_then(|p| p.as_str()).unwrap_or("meta") != "meta" { continue; }
        let id = m.get("modelId").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if id.is_empty() { continue; }
        let name = m.get("displayLabel").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let efforts: Vec<String> = match m.get("variants") {
            Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect(),
            _ => vec!["low".into(), "medium".into(), "high".into(), "xhigh".into(), "max".into()],
        };
        let default_effort = m.get("defaultReasoningEffort").and_then(|x| x.as_str()).unwrap_or("high").to_string();
        let context_window = m.get("contextWindow").and_then(|x| x.as_u64())
            .or_else(|| m.pointer("/limits/contextWindow").and_then(|x| x.as_u64()));
        let max_output = m.get("maxOutputTokens").and_then(|x| x.as_u64())
            .or_else(|| m.pointer("/limits/maxOutputTokens").and_then(|x| x.as_u64()));
        let vision = m.get("vision").and_then(|x| x.as_bool()).unwrap_or(false)
            || m.pointer("/modalities/input").and_then(|x| x.as_array()).map(|a| a.iter().any(|v| v.as_str() == Some("image"))).unwrap_or(false);
        out.push(CatalogModel {
            id, name, description: String::new(), reasoning_efforts: efforts, default_effort, is_default: false,
            context_window, max_output, auto_compact_threshold: None, vision,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, Default)]
pub struct MuseAccount {
    pub authenticated: bool,
    pub state: String,
    pub label: Option<String>,
}

/// `account/read` on the MSP host.
pub async fn read_account(bin: &Path) -> anyhow::Result<MuseAccount> {
    let secrets = crate::secrets::SecretStore::open();
    let key = api_key(&secrets);
    let mut c = MspClient::spawn(bin, &["serve", "--disable-shell", "--disable-write"], key.as_deref()).await?;
    let res = c.request("account/read", json!({}), Duration::from_secs(8)).await;
    c.close().await;
    let v = res?;
    let state = v.get("state").and_then(|s| s.as_str()).unwrap_or("unknown").to_string();
    let credential_required = v.get("credentialRequired").and_then(|b| b.as_bool()).unwrap_or(false);
    let label = v.get("label").and_then(|s| s.as_str()).map(|s| s.to_string());
    Ok(MuseAccount {
        authenticated: state != "loggedOut" || !credential_required,
        state,
        label,
    })
}

/// Start a device-code login; returns (verification_url, user_code, msp
/// client for awaiting completion). The caller drives `wait_login_completed`.
pub async fn start_device_login(bin: &Path) -> anyhow::Result<(MspClient, String, String)> {
    let mut c = MspClient::spawn(bin, &["serve", "--disable-shell", "--disable-write"], None).await?;
    let res = c.request("account/loginStart", json!({"type": "deviceCode"}), Duration::from_secs(30)).await?;
    let url = res.get("verificationUrl").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let code = res.get("userCode").and_then(|x| x.as_str()).unwrap_or("").to_string();
    if url.is_empty() || code.is_empty() {
        c.close().await;
        anyhow::bail!("muse did not return a device code");
    }
    Ok((c, url, code))
}

/// Wait for `account/loginCompleted`; cancels on timeout/error.
pub async fn wait_login_completed(c: &mut MspClient, timeout: Duration) -> anyhow::Result<()> {
    let res = c.wait_notification("account/loginCompleted", timeout).await;
    let outcome = res.as_ref().ok().and_then(|p| p.get("outcome").and_then(|o| o.as_str())).unwrap_or("failed").to_string();
    if outcome != "granted" {
        let _ = c.request("account/loginCancel", json!({}), Duration::from_secs(5)).await;
    }
    if outcome == "granted" { Ok(()) } else {
        let msg = res.as_ref().ok().and_then(|p| p.get("message").and_then(|m| m.as_str())).map(|s| s.to_string())
            .unwrap_or_else(|| format!("muse sign-in {outcome}"));
        anyhow::bail!("{msg}")
    }
}

/// Cancellable variant of `wait_login_completed` used by the daemon's live
/// sign-in flow manager.
pub async fn wait_login_completed_cancellable(
    c: &mut MspClient, timeout: Duration, cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> anyhow::Result<()> {
    use std::sync::atomic::Ordering;
    let deadline = tokio::time::Instant::now() + timeout;
    let mut line = String::new();
    loop {
        if cancel.load(Ordering::SeqCst) {
            cancel_login(c).await;
            anyhow::bail!("cancelled");
        }
        if tokio::time::Instant::now() >= deadline {
            cancel_login(c).await;
            anyhow::bail!("muse sign-in timed out");
        }
        if let Some(pos) = c.pending.iter().position(|v| v.get("method").and_then(|m| m.as_str()) == Some("account/loginCompleted")) {
            let v = c.pending.remove(pos);
            return finish_login_outcome(v.get("params").cloned().unwrap_or(Value::Null), c).await;
        }
        line.clear();
        let slice = tokio::time::Instant::now() + Duration::from_millis(400);
        match tokio::time::timeout_at(slice, c.reader.read_line(&mut line)).await {
            Ok(Ok(0)) => anyhow::bail!("muse host closed stdout"),
            Ok(Ok(_)) => {
                let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
                if v.get("method").and_then(|m| m.as_str()) == Some("account/loginCompleted") {
                    return finish_login_outcome(v.get("params").cloned().unwrap_or(Value::Null), c).await;
                }
                if let Some(rid) = v.get("id") {
                    if v.get("method").is_some() {
                        let reply = json!({"jsonrpc": "2.0", "id": rid, "result": {}});
                        let _ = c.stdin.write_all(format!("{reply}\n").as_bytes()).await;
                        let _ = c.stdin.flush().await;
                    }
                } else if v.get("method").is_some() {
                    c.pending.push(v);
                }
            }
            Ok(Err(e)) => anyhow::bail!("muse I/O: {e}"),
            Err(_) => continue,
        }
    }
}

async fn finish_login_outcome(params: Value, c: &mut MspClient) -> anyhow::Result<()> {
    let outcome = params.get("outcome").and_then(|o| o.as_str()).unwrap_or("failed");
    if outcome == "granted" { Ok(()) } else {
        let _ = c.request("account/loginCancel", json!({}), Duration::from_secs(5)).await;
        let msg = params.get("message").and_then(|m| m.as_str()).map(|s| s.to_string())
            .unwrap_or_else(|| format!("muse sign-in {outcome}"));
        anyhow::bail!("{msg}")
    }
}

pub async fn cancel_login(c: &mut MspClient) {
    let _ = c.request("account/loginCancel", json!({}), Duration::from_secs(5)).await;
}

#[derive(Debug, Clone, Default)]
pub struct MuseRunOutcome {
    pub text: String,
    pub usage: Option<crate::usage::TokenUsage>,
}

/// Run one prompt through Muse over MSP.
pub async fn run_prompt(
    bin: &Path, cwd: &Path, prompt: &str, model: Option<&str>, effort: Option<&str>,
    on_delta: impl FnMut(&str) + Send,
) -> anyhow::Result<String> {
    Ok(run_prompt_full(bin, cwd, prompt, model, effort, on_delta).await?.text)
}

/// Run one prompt through Muse, also capturing provider-reported usage if the
/// MSP host includes it in its turn completion payload.
pub async fn run_prompt_full(
    bin: &Path, cwd: &Path, prompt: &str, model: Option<&str>, effort: Option<&str>,
    mut on_delta: impl FnMut(&str) + Send,
) -> anyhow::Result<MuseRunOutcome> {
    let secrets = crate::secrets::SecretStore::open();
    let key = api_key(&secrets);
    let mut c = MspClient::spawn(bin, &["serve", "--trust-workspace", "--disable-sandbox"], key.as_deref()).await?;
    let session_id = uuid::Uuid::new_v4().to_string();
    let mut start = json!({
        "sessionId": session_id,
        "config": {"mcpServers": []},
        "workspaceRoot": cwd,
        "providerId": "meta",
        "approvalMode": "promptUnmatched",
        "commandId": uuid::Uuid::new_v4().to_string(),
    });
    if let Some(m) = model { if !m.is_empty() && m != "default" { start["modelId"] = json!(m); } }
    let start_res = c.request("session/start", start, Duration::from_secs(45)).await;
    if let Err(e) = start_res { c.close().await; return Err(e); }
    let turn_id = uuid::Uuid::new_v4().to_string();
    let mut turn = json!({
        "sessionId": session_id,
        "input": [{"type": "text", "text": prompt}],
        "workspaceRoots": [cwd.to_string_lossy()],
        "ifBusy": "queue",
        "commandId": turn_id,
    });
    if let Some(e) = effort { if !e.is_empty() { turn["reasoningEffort"] = json!(e); } }
    let turn_res = c.request("turn/start", turn, Duration::from_secs(30)).await;
    if let Err(e) = turn_res { c.close().await; return Err(e); }

    let mut items: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let mut done = false;
    let mut usage: Option<crate::usage::TokenUsage> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(900);
    let mut line = String::new();
    while !done {
        line.clear();
        let read = tokio::time::timeout_at(deadline, c.reader.read_line(&mut line)).await;
        match read {
            Ok(Ok(0)) | Err(_) => anyhow::bail!("muse turn timed out or closed"),
            Ok(Err(e)) => anyhow::bail!("muse I/O: {e}"),
            Ok(Ok(_)) => {}
        }
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
        if let Some(rid) = v.get("id") {
            if v.get("method").is_some() {
                let reply = json!({"jsonrpc": "2.0", "id": rid, "result": {}});
                let _ = c.stdin.write_all(format!("{reply}\n").as_bytes()).await;
                let _ = c.stdin.flush().await;
            }
        }
        let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let params = v.get("params").cloned().unwrap_or(Value::Null);
        if method.starts_with("item/") {
            let item = params.get("item").unwrap_or(&params);
            if item.get("kind").and_then(|k| k.as_str()) == Some("agentMessage") {
                let id = item.get("itemId").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let text = item.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string();
                if !id.is_empty() {
                    let prev = items.get(&id).cloned().unwrap_or_default();
                    if text.starts_with(&prev) {
                        let delta = &text[prev.len()..];
                        if !delta.is_empty() { on_delta(delta); }
                    } else if prev.is_empty() && !text.is_empty() {
                        on_delta(&text);
                    }
                    items.insert(id, text);
                }
            }
        } else if method == "turn/completed" {
            if let Some(err) = params.get("error") {
                let msg = err.get("message").and_then(|m| m.as_str()).unwrap_or("muse turn failed");
                c.close().await;
                anyhow::bail!("{msg}");
            }
            if let Some(u) = crate::usage::parse_generic_usage(&params, "muse", model.unwrap_or("")) {
                usage = Some(u);
            } else if let Some(res) = params.get("result") {
                usage = crate::usage::parse_generic_usage(res, "muse", model.unwrap_or(""));
            }
            done = true;
        } else if method == "usage/updated" || method == "turn/usage" {
            if let Some(u) = crate::usage::parse_generic_usage(&params, "muse", model.unwrap_or("")) {
                usage = Some(u);
            }
        }
    }
    c.close().await;
    Ok(MuseRunOutcome { text: items.into_values().collect::<Vec<_>>().join(""), usage })
}

pub fn muse_bin_hint() -> PathBuf { PathBuf::from("muse") }
