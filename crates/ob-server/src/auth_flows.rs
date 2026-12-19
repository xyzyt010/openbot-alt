//! Live sign-in flow orchestration for `openbotd`.
//!
//! One `AuthFlow` per active sign-in, shared across GUI/Android clients and
//! pushed over the WebSocket (`kind: "harness.auth"`). Supports:
//! - CLI login processes, optionally wrapped in a PTY (`script`) with
//!   device-code / pasted-code parsing and stdin responses
//! - ACP browser / delegated sign-in with opener-shim URL capture
//! - OpenCode account device-code OAuth + credential import
//! - Muse MSP device-code login
//! - cancellation, timeouts and cache invalidation on completion

use ob_core::auth::{self, AcpLoginSpec, CmdSpec, LoginKind, LoginPlan};
use ob_core::protocol::{AuthFlow, ServerEvent};
use ob_core::secrets::SecretStore;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{broadcast, mpsc, Mutex as TokioMutex};

pub type FlowMap = Arc<TokioMutex<HashMap<String, AuthFlow>>>;

#[derive(Default, Clone)]
pub struct FlowControl {
    pub stdin: Option<mpsc::Sender<String>>,
    pub cancel_flag: Option<Arc<AtomicBool>>,
    pub kill: Option<mpsc::Sender<()>>,
}
pub type ControlMap = Arc<TokioMutex<HashMap<String, FlowControl>>>;

#[derive(Clone)]
pub struct FlowCtx {
    pub flows: FlowMap,
    pub controls: ControlMap,
    pub secrets: Arc<SecretStore>,
    pub tx: broadcast::Sender<ServerEvent>,
    pub on_change: Arc<dyn Fn(String) + Send + Sync>,
    pub installed: Arc<dyn Fn(String) -> bool + Send + Sync>,
}

fn now_ts() -> i64 { chrono::Utc::now().timestamp() }

fn emit(ctx: &FlowCtx, flow: &AuthFlow) {
    let _ = ctx.tx.send(ServerEvent {
        kind: "harness.auth".into(),
        agent_id: None,
        payload: serde_json::to_value(flow).unwrap_or_default(),
    });
}

pub async fn get_flow(flows: &FlowMap, id: &str) -> Option<AuthFlow> {
    flows.lock().await.get(id).cloned()
}

pub async fn list_flows(flows: &FlowMap) -> Vec<AuthFlow> {
    let mut v: Vec<AuthFlow> = flows.lock().await.values().cloned().collect();
    v.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    v.truncate(100);
    v
}

pub async fn active_flow_for(flows: &FlowMap, harness: &str) -> Option<AuthFlow> {
    let map = flows.lock().await;
    map.values().filter(|f| f.harness_id == harness && f.active).max_by_key(|f| f.created_at).cloned()
}

pub async fn latest_flow_for(flows: &FlowMap, harness: &str) -> Option<AuthFlow> {
    let map = flows.lock().await;
    map.values().filter(|f| f.harness_id == harness).max_by_key(|f| f.updated_at).cloned()
}

async fn update_flow<F: FnOnce(&mut AuthFlow)>(ctx: &FlowCtx, id: &str, f: F) -> Option<AuthFlow> {
    let mut map = ctx.flows.lock().await;
    let flow = map.get_mut(id)?;
    let before = flow.clone();
    f(flow);
    flow.updated_at = now_ts();
    let changed = *flow != before;
    let out = flow.clone();
    drop(map);
    if changed { emit(ctx, &out); }
    Some(out)
}

pub async fn start_flow(ctx: &FlowCtx, harness: &str, method: &str, provider: Option<&str>, plan: LoginPlan) -> anyhow::Result<AuthFlow> {
    // Reuse an existing active flow for the same harness (T3 Code semantics:
    // every client observes the same in-flight sign-in).
    if let Some(existing) = active_flow_for(&ctx.flows, harness).await {
        return Ok(existing);
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_ts();
    let flow = AuthFlow {
        id: id.clone(),
        harness_id: harness.to_string(),
        method: method.to_string(),
        phase: "starting".into(),
        flow: plan.flow.clone(),
        provider: provider.map(|s| s.to_string()),
        message: Some("Starting sign-in…".into()),
        created_at: now,
        updated_at: now,
        active: true,
        ..Default::default()
    };
    {
        let mut map = ctx.flows.lock().await;
        map.insert(id.clone(), flow.clone());
        // prune old completed flows
        if map.len() > 120 {
            let mut done: Vec<(String, i64)> = map.values().filter(|f| !f.active).map(|f| (f.id.clone(), f.updated_at)).collect();
            done.sort_by_key(|(_, t)| *t);
            for (fid, _) in done.into_iter().take(map.len().saturating_sub(80)) { map.remove(&fid); }
        }
    }
    emit(ctx, &flow);
    let ctx2 = ctx.clone();
    let id2 = id.clone();
    let harness2 = harness.to_string();
    tokio::spawn(async move {
        dispatch(&ctx2, &id2, &harness2, plan).await;
        ctx2.controls.lock().await.remove(&id2);
    });
    Ok(flow)
}

async fn dispatch(ctx: &FlowCtx, flow_id: &str, harness: &str, plan: LoginPlan) {
    let res: anyhow::Result<FlowOutcome> = match plan.kind {
        LoginKind::Command(cmd) => run_command_flow(ctx, flow_id, harness, cmd).await,
        LoginKind::Acp(spec) => run_acp_flow(ctx, flow_id, harness, spec).await,
        LoginKind::OpenCodeDevice { server } => run_opencode_device_flow(ctx, flow_id, harness, &server).await,
        LoginKind::OpenCodeCli { .. } => Err(anyhow::anyhow!("OpenCode CLI login is not available")),
        LoginKind::MuseDevice => run_muse_device_flow(ctx, flow_id, harness).await,
        LoginKind::External { message } => Ok(FlowOutcome::Failed(message)),
    };
    match res {
        Ok(FlowOutcome::Succeeded(account)) => {
            let installed = (ctx.installed)(harness.to_string());
            let st = auth::detect(harness, &ctx.secrets, installed).await;
            let acc = st.account.or(st.email).or(account);
            let msg = match &acc { Some(a) if !a.is_empty() => format!("Signed in as {a}"), _ => "Signed in".into() };
            let _ = update_flow(ctx, flow_id, |f| {
                if !f.active && f.phase == "cancelled" { return; }
                f.phase = "succeeded".into();
                f.active = false;
                f.message = Some(msg);
                f.error = None;
                f.output_tail = String::new();
                if acc.is_some() { f.account = acc; }
            }).await;
            (ctx.on_change)(harness.to_string());
        }
        Ok(FlowOutcome::Failed(message)) => {
            let _ = update_flow(ctx, flow_id, |f| {
                if !f.active && f.phase == "cancelled" { return; }
                f.phase = "failed".into();
                f.active = false;
                f.error = Some(message.clone());
                f.message = Some(message.clone());
            }).await;
            (ctx.on_change)(harness.to_string());
        }
        Ok(FlowOutcome::Cancelled) => {
            let _ = update_flow(ctx, flow_id, |f| {
                f.phase = "cancelled".into();
                f.active = false;
                f.message = Some("Sign-in cancelled".into());
            }).await;
            (ctx.on_change)(harness.to_string());
        }
        Err(e) => {
            let msg = format!("{e:#}");
            let _ = update_flow(ctx, flow_id, |f| {
                if !f.active && f.phase == "cancelled" { return; }
                f.phase = "failed".into();
                f.active = false;
                f.error = Some(msg.clone());
                f.message = Some(msg.clone());
            }).await;
            (ctx.on_change)(harness.to_string());
        }
    }
}

pub enum FlowOutcome {
    Succeeded(Option<String>),
    Failed(String),
    Cancelled,
}

fn resolve_verify_url(server: &str, raw: &str) -> String {
    if raw.starts_with("http://") || raw.starts_with("https://") { return raw.to_string(); }
    if raw.is_empty() { return raw.to_string(); }
    if let Ok(base) = reqwest::Url::parse(&format!("{}/", server.trim_end_matches('/'))) {
        if let Ok(u) = base.join(raw) { return u.to_string(); }
        if let Ok(origin) = reqwest::Url::parse(server) {
            if let Some(host) = origin.host_str() {
                let scheme = origin.scheme();
                let port = origin.port().map(|p| format!(":{p}")).unwrap_or_default();
                return format!("{scheme}://{host}{port}{}", if raw.starts_with('/') { raw.to_string() } else { format!("/{raw}") });
            }
        }
    }
    raw.to_string()
}

fn shell_quote(s: &str) -> String {
    if s.is_empty() { return "''".into(); }
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn pty_command(cmd: &CmdSpec) -> (String, Vec<String>) {
    let mut line = String::from("stty -echo 2>/dev/null; exec ");
    line.push_str(&shell_quote(&cmd.program.to_string_lossy()));
    for a in &cmd.args { line.push(' '); line.push_str(&shell_quote(a)); }
    if ob_core::harness::which("script").is_some() {
        ("script".into(), vec!["-q".into(), "-e".into(), "-f".into(), "-c".into(), line, "/dev/null".into()])
    } else {
        // Fallback: run directly without a PTY.
        (cmd.program.to_string_lossy().into_owned(), cmd.args.clone())
    }
}

fn tail_of(output: &str, n: usize) -> String {
    let clean = auth::strip_ansi(output);
    let t = clean.trim();
    if t.chars().count() <= n { t.to_string() } else { t.chars().skip(t.chars().count() - n).collect() }
}

async fn run_command_flow(ctx: &FlowCtx, flow_id: &str, harness: &str, cmd: CmdSpec) -> anyhow::Result<FlowOutcome> {
    let (program, args) = if cmd.use_pty { pty_command(&cmd) } else { (cmd.program.to_string_lossy().into_owned(), cmd.args.clone()) };
    let mut command = Command::new(&program);
    command.args(&args).current_dir(auth::home_dir())
        .stdin(if cmd.close_stdin { Stdio::null() } else { Stdio::piped() })
        .stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    for (k, v) in &cmd.env { command.env(k, v); }
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => return Ok(FlowOutcome::Failed(format!("Could not start login command: {e}"))),
    };
    let mut stdin_handle: Option<ChildStdin> = child.stdin.take();
    if let Some(input) = &cmd.stdin {
        if let Some(sin) = stdin_handle.as_mut() {
            let _ = sin.write_all(format!("{input}\n").as_bytes()).await;
            let _ = sin.flush().await;
        }
        stdin_handle = None; // close input after one-shot key
    }
    if cmd.close_stdin { stdin_handle = None; }

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    if let Some(mut so) = child.stdout.take() {
        let tx = out_tx.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                match so.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => { if tx.send(String::from_utf8_lossy(&buf[..n]).into_owned()).is_err() { break; } }
                }
            }
        });
    }
    if let Some(mut se) = child.stderr.take() {
        let tx = out_tx.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                match se.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => { if tx.send(String::from_utf8_lossy(&buf[..n]).into_owned()).is_err() { break; } }
                }
            }
        });
    }
    drop(out_tx);

    let (stdin_tx, mut stdin_rx) = mpsc::channel::<String>(8);
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let (kill_tx, mut kill_rx) = mpsc::channel::<()>(1);
    {
        let mut controls = ctx.controls.lock().await;
        controls.insert(flow_id.to_string(), FlowControl {
            stdin: if stdin_handle.is_some() { Some(stdin_tx.clone()) } else { None },
            cancel_flag: Some(cancel_flag.clone()),
            kill: Some(kill_tx),
        });
    }
    let _ = update_flow(ctx, flow_id, |f| {
        f.phase = "waiting".into();
        f.message = Some("Waiting for sign-in…".into());
    }).await;

    let flow_kind = {
        ctx.flows.lock().await.get(flow_id).map(|f| f.flow.clone()).unwrap_or_default()
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(cmd.timeout_secs.max(30));
    let mut accumulated = String::new();
    let mut submitted_secrets: Vec<String> = Vec::new();
    let redact = |text: &str, secrets: &[String]| -> String {
        let mut out = text.to_string();
        for sec in secrets {
            if sec.len() >= 4 { out = out.replace(sec, "••••"); }
        }
        out
    };
    let mut last_phase = String::new();
    let mut tick = tokio::time::interval(Duration::from_millis(120));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut cancelled = false;
    let mut status: Option<std::process::ExitStatus> = None;

    loop {
        tokio::select! {
            _ = kill_rx.recv() => {
                cancelled = true;
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                break;
            }
            _ = tokio::time::sleep_until(deadline) => {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                return Ok(FlowOutcome::Failed("Sign-in timed out".into()));
            }
            chunk = out_rx.recv() => {
                if let Some(chunk) = chunk {
                    accumulated.push_str(&chunk);
                    if accumulated.len() > 96_000 {
                        let mut cut = accumulated.len() - 48_000;
                        while !accumulated.is_char_boundary(cut) { cut += 1; }
                        accumulated.drain(..cut);
                    }
                    let tail_now = redact(&tail_of(&accumulated, 800), &submitted_secrets);
                    let parsed_prompt = auth::parse_login_prompt(&flow_kind, &accumulated);
                    let lower = auth::strip_ansi(&accumulated).to_lowercase();
                    let wants_input = lower.contains("enter ") && (lower.contains("api key") || lower.contains("token:"))
                        || lower.contains("paste the final redirect") || lower.contains("paste the authorization")
                        || lower.contains("paste the code");
                    if parsed_prompt.is_some() || wants_input || !tail_now.is_empty() {
                        let mut map = ctx.flows.lock().await;
                        if let Some(f) = map.get_mut(flow_id) {
                            let mut changed = false;
                            if f.output_tail != tail_now { f.output_tail = tail_now.clone(); changed = true; }
                            if let Some(p) = &parsed_prompt {
                                let phase_now = if flow_kind == "paste" && p.verification_url.is_some() { "awaiting_input" }
                                    else if p.verification_url.is_some() || p.user_code.is_some() { "waiting" } else { "" };
                                if p.verification_url.is_some() && f.verification_url != p.verification_url { f.verification_url = p.verification_url.clone(); changed = true; }
                                if p.verification_url_complete.is_some() && f.verification_url_complete != p.verification_url_complete { f.verification_url_complete = p.verification_url_complete.clone(); changed = true; }
                                if p.user_code.is_some() && f.user_code != p.user_code { f.user_code = p.user_code.clone(); changed = true; }
                                if p.instructions.is_some() && f.instructions != p.instructions { f.instructions = p.instructions.clone(); changed = true; }
                                if !phase_now.is_empty() && f.phase != phase_now && f.phase != "awaiting_input" { f.phase = phase_now.to_string(); changed = true; }
                            }
                            if wants_input && f.phase == "waiting" {
                                f.phase = "awaiting_input".into();
                                changed = true;
                                if f.instructions.is_none() {
                                    f.instructions = Some(
                                        if lower.contains("api key") { "Enter the API key for this provider.".into() }
                                        else { "Open the link, then paste the authorization code or redirect URL here.".into() }
                                    );
                                }
                            }
                            if changed {
                                f.updated_at = now_ts();
                                f.message = Some(match f.phase.as_str() {
                                    "awaiting_input" => "Waiting for your input.".into(),
                                    _ if f.verification_url.is_some() => "Waiting for you to finish signing in…".into(),
                                    _ => "Waiting for sign-in…".into(),
                                });
                                last_phase = f.phase.clone();
                                let snapshot = f.clone();
                                drop(map);
                                emit(ctx, &snapshot);
                            }
                        }
                    }
                }
            }
            Some(value) = stdin_rx.recv() => {
                if let Some(sin) = stdin_handle.as_mut() {
                    let mut v = value.trim().to_string();
                    if v.is_empty() { continue; }
                    submitted_secrets.push(v.clone());
                    v.push('\n');
                    let _ = sin.write_all(v.as_bytes()).await;
                    let _ = sin.flush().await;
                    let _ = update_flow(ctx, flow_id, |f| {
                        f.phase = "waiting".into();
                        f.message = Some("Code submitted — waiting for verification…".into());
                    }).await;
                }
            }
            _ = tick.tick() => {
                match child.try_wait() {
                    Ok(Some(st)) => {
                        status = Some(st);
                        // Drain pending output briefly.
                        let drain = tokio::time::timeout(Duration::from_millis(250), async {
                            let mut extra = String::new();
                            loop {
                                match tokio::time::timeout(Duration::from_millis(80), out_rx.recv()).await {
                                    Ok(Some(c)) => extra.push_str(&c),
                                    _ => break,
                                }
                            }
                            extra
                        }).await.unwrap_or_default();
                        if !drain.is_empty() {
                            accumulated.push_str(&drain);
                            if let Some(p) = auth::parse_login_prompt(&flow_kind, &accumulated) {
                                let mut map = ctx.flows.lock().await;
                                if let Some(f) = map.get_mut(flow_id) {
                                    if p.verification_url.is_some() { f.verification_url = p.verification_url.clone(); }
                                    if p.verification_url_complete.is_some() { f.verification_url_complete = p.verification_url_complete.clone(); }
                                    if p.user_code.is_some() { f.user_code = p.user_code.clone(); }
                                    if p.instructions.is_some() { f.instructions = p.instructions.clone(); }
                                }
                            }
                        }
                        break;
                    }
                    Ok(None) => {}
                    Err(_) => { break; }
                }
            }
        }
    }
    drop(stdin_handle);
    if cancelled { return Ok(FlowOutcome::Cancelled); }
    match status {
        Some(st) if st.success() => Ok(FlowOutcome::Succeeded(None)),
        Some(st) => {
            let installed = (ctx.installed)(harness.to_string());
            let auth_state = auth::detect(harness, &ctx.secrets, installed).await;
            if auth_state.signed_in && !last_phase.is_empty() {
                Ok(FlowOutcome::Succeeded(auth_state.account.or(auth_state.email)))
            } else {
                let msg = tail_of(&accumulated, 400);
                let detail = if msg.is_empty() { format!("Sign-in command exited with {st}") } else { msg };
                Ok(FlowOutcome::Failed(detail))
            }
        }
        None => Ok(FlowOutcome::Failed("Sign-in command ended unexpectedly".into())),
    }
}

async fn run_acp_flow(ctx: &FlowCtx, flow_id: &str, _harness: &str, spec: AcpLoginSpec) -> anyhow::Result<FlowOutcome> {
    let cancel_flag = Arc::new(AtomicBool::new(false));
    {
        let mut controls = ctx.controls.lock().await;
        controls.insert(flow_id.to_string(), FlowControl { cancel_flag: Some(cancel_flag.clone()), ..Default::default() });
    }
    let _ = update_flow(ctx, flow_id, |f| {
        f.phase = "waiting".into();
        f.message = Some("Waiting for you to finish signing in…".into());
    }).await;

    let on_url: Arc<dyn Fn(&str) + Send + Sync> = {
        let ctx = ctx.clone();
        let flow_id = flow_id.to_string();
        Arc::new(move |url: &str| {
            let ctx = ctx.clone();
            let flow_id = flow_id.clone();
            let url = url.to_string();
            tokio::spawn(async move {
                let _ = update_flow(&ctx, &flow_id, |f| {
                    f.verification_url = Some(url.clone());
                    f.verification_url_complete = Some(url.clone());
                    f.phase = "waiting".into();
                    f.instructions = Some("Open the link in a browser to finish signing in.".into());
                    f.message = Some("Waiting for you to finish signing in…".into());
                }).await;
            });
        })
    };
    let res = ob_core::acp::acp_authenticate(&spec.bin, &spec.args, &spec.env, &spec.method_id, Some(on_url), Some(cancel_flag.clone())).await;
    if cancel_flag.load(Ordering::SeqCst) { return Ok(FlowOutcome::Cancelled); }
    match res {
        Ok(()) => Ok(FlowOutcome::Succeeded(None)),
        Err(e) => Ok(FlowOutcome::Failed(format!("{e:#}"))),
    }
}

async fn run_opencode_device_flow(ctx: &FlowCtx, flow_id: &str, _harness: &str, server: &str) -> anyhow::Result<FlowOutcome> {
    let cancel_flag = Arc::new(AtomicBool::new(false));
    {
        let mut controls = ctx.controls.lock().await;
        controls.insert(flow_id.to_string(), FlowControl { cancel_flag: Some(cancel_flag.clone()), ..Default::default() });
    }
    let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).build()?;
    let base = server.trim_end_matches('/');
    let resp = client.post(format!("{base}/auth/device/code"))
        .json(&serde_json::json!({"client_id": "opencode-cli", "supports_org_scope": true}))
        .send().await;
    let resp = match resp {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            let st = r.status();
            let body = r.text().await.unwrap_or_default();
            return Ok(FlowOutcome::Failed(format!("OpenCode device login failed (HTTP {st}): {}", body.chars().take(200).collect::<String>())));
        }
        Err(e) => return Ok(FlowOutcome::Failed(format!("Could not reach {base}: {e}"))),
    };
    let body: serde_json::Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => return Ok(FlowOutcome::Failed(format!("OpenCode device response was not JSON: {e}"))),
    };
    let device_code = body.get("device_code").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let user_code = body.get("user_code").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let raw_verify = body.get("verification_uri_complete").and_then(|x| x.as_str())
        .or_else(|| body.get("verification_uri").and_then(|x| x.as_str())).unwrap_or("").to_string();
    let verify_url = resolve_verify_url(base, &raw_verify);
    let expires_in = body.get("expires_in").and_then(|x| x.as_u64()).unwrap_or(600);
    let interval_secs = body.get("interval").and_then(|x| x.as_u64()).unwrap_or(5).max(2);
    if device_code.is_empty() || verify_url.is_empty() {
        return Ok(FlowOutcome::Failed("OpenCode did not return a device code".into()));
    }
    let _ = update_flow(ctx, flow_id, |f| {
        f.phase = "waiting".into();
        f.verification_url = Some(verify_url.clone());
        f.verification_url_complete = Some(verify_url.clone());
        f.user_code = if user_code.is_empty() { None } else { Some(user_code.clone()) };
        f.instructions = Some(if user_code.is_empty() { "Open the link to finish signing in.".into() } else { format!("Enter code {user_code} in the browser.") });
        f.message = Some("Waiting for you to finish signing in…".into());
        f.expires_at = Some(now_ts() + expires_in as i64);
    }).await;

    let mut interval = Duration::from_secs(interval_secs);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(expires_in.max(30));
    loop {
        if cancel_flag.load(Ordering::SeqCst) { return Ok(FlowOutcome::Cancelled); }
        if tokio::time::Instant::now() >= deadline { return Ok(FlowOutcome::Failed("Device code expired".into())); }
        // sleep interval, checking cancel every 250ms
        let mut slept = Duration::ZERO;
        while slept < interval {
            if cancel_flag.load(Ordering::SeqCst) { return Ok(FlowOutcome::Cancelled); }
            tokio::time::sleep(Duration::from_millis(250)).await;
            slept += Duration::from_millis(250);
        }
        let token_resp = client.post(format!("{base}/auth/device/token"))
            .json(&serde_json::json!({
                "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
                "device_code": device_code,
                "client_id": "opencode-cli"
            })).send().await;
        let token_resp = match token_resp {
            Ok(r) => r,
            Err(_) => continue,
        };
        let v: serde_json::Value = token_resp.json().await.unwrap_or_default();
        if let Some(err) = v.get("error").and_then(|e| e.as_str()) {
            match err {
                "authorization_pending" => continue,
                "slow_down" => { interval += Duration::from_secs(5); continue; }
                other => {
                    let desc = v.get("error_description").and_then(|d| d.as_str()).unwrap_or("");
                    return Ok(FlowOutcome::Failed(format!("OpenCode sign-in failed: {other} {desc}")));
                }
            }
        }
        let access = v.get("access_token").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if access.is_empty() { continue; }
        let refresh = v.get("refresh_token").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let expires = v.get("expires_in").and_then(|x| x.as_i64()).unwrap_or(3600);
        let mut email = None; let mut account_id = None; let mut org_id = None; let mut org_name = None;
        if let Ok(r) = client.get(format!("{base}/api/user")).bearer_auth(&access).send().await {
            if let Ok(u) = r.json::<serde_json::Value>().await {
                email = u.get("email").and_then(|x| x.as_str()).map(|s| s.to_string());
                account_id = u.get("id").and_then(|x| x.as_str()).map(|s| s.to_string());
            }
        }
        if let Ok(r) = client.get(format!("{base}/api/orgs")).bearer_auth(&access).send().await {
            if let Ok(o) = r.json::<serde_json::Value>().await {
                if let Some(arr) = o.as_array() {
                    if let Some(first) = arr.first() {
                        org_id = first.get("id").and_then(|x| x.as_str()).map(|s| s.to_string());
                        org_name = first.get("name").and_then(|x| x.as_str()).map(|s| s.to_string());
                    }
                }
            }
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let value = serde_json::json!({
            "type": "oauth",
            "methodID": "device",
            "access": access,
            "refresh": refresh,
            "expires": now_ms + expires * 1000,
            "metadata": {
                "server": base,
                "accountID": account_id,
                "email": email,
                "orgID": org_id,
                "orgName": org_name,
            }
        });
        let label = org_name.clone().or_else(|| email.clone()).unwrap_or_else(|| "OpenCode".into());
        if let Err(e) = auth::opencode_import_credential_value("opencode", Some(&label), &value).await {
            return Ok(FlowOutcome::Failed(format!("{e:#}")));
        }
        return Ok(FlowOutcome::Succeeded(email.or(Some(label))));
    }
}

async fn run_muse_device_flow(ctx: &FlowCtx, flow_id: &str, _harness: &str) -> anyhow::Result<FlowOutcome> {
    let Some(bin) = auth::find_bin_for("muse") else { return Ok(FlowOutcome::Failed("Muse CLI is not installed".into())); };
    let (mut client, url, code) = match ob_core::muse::start_device_login(&bin).await {
        Ok(v) => v,
        Err(e) => return Ok(FlowOutcome::Failed(format!("{e:#}"))),
    };
    let _ = update_flow(ctx, flow_id, |f| {
        f.phase = "waiting".into();
        f.verification_url = Some(url.clone());
        f.verification_url_complete = Some(url.clone());
        f.user_code = Some(code.clone());
        f.instructions = Some(format!("Open the link and enter code {code}."));
        f.message = Some("Waiting for you to finish signing in…".into());
        f.expires_at = Some(now_ts() + 600);
    }).await;
    let res = tokio::time::timeout(Duration::from_secs(600), ob_core::muse::wait_login_completed(&mut client, Duration::from_secs(590))).await;
    match res {
        Ok(Ok(())) => { let _ = client.close().await; Ok(FlowOutcome::Succeeded(None)) }
        Ok(Err(e)) => { let _ = client.close().await; Ok(FlowOutcome::Failed(format!("{e:#}"))) }
        Err(_) => { ob_core::muse::cancel_login(&mut client).await; let _ = client.close().await; Ok(FlowOutcome::Failed("Sign-in timed out".into())) }
    }
}

pub async fn respond_flow(ctx: &FlowCtx, flow_id: &str, value: &str) -> anyhow::Result<AuthFlow> {
    let value = value.trim();
    if value.is_empty() { anyhow::bail!("value is required"); }
    if value.len() > 4096 { anyhow::bail!("value is too long"); }
    let stdin_tx = {
        let controls = ctx.controls.lock().await;
        controls.get(flow_id).and_then(|c| c.stdin.clone())
    };
    let Some(tx) = stdin_tx else { anyhow::bail!("this sign-in flow is not waiting for input"); };
    tx.send(value.to_string()).await.map_err(|_| anyhow::anyhow!("sign-in process is no longer running"))?;
    let flow = update_flow(ctx, flow_id, |f| {
        f.message = Some("Code submitted — waiting for verification…".into());
        f.phase = "waiting".into();
    }).await.ok_or_else(|| anyhow::anyhow!("flow not found"))?;
    Ok(flow)
}

pub async fn cancel_flow(ctx: &FlowCtx, flow_id: &str) -> Option<AuthFlow> {
    if let Some(ctrl) = ctx.controls.lock().await.get(flow_id).cloned() {
        if let Some(flag) = ctrl.cancel_flag { flag.store(true, Ordering::SeqCst); }
        if let Some(kill) = ctrl.kill { let _ = kill.try_send(()); }
    }
    let flow = update_flow(ctx, flow_id, |f| {
        if f.active {
            f.phase = "cancelled".into();
            f.active = false;
            f.message = Some("Sign-in cancelled".into());
        }
    }).await;
    flow
}
