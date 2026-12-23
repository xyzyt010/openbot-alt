//! openbotd — headless Rust daemon (OpenBot server alternative).
//!
//! Runs without any GUI (systemd service / background), serves the Slint
//! desktop GUI and the Kotlin Android client over HTTP+WS on
//! 127.0.0.1:4319 (exposed via Cloudflare Tunnel primary / Tailscale
//! secondary), orchestrates harness sessions with persistent FIFO queues,
//! checks harness updates hourly, auto-downloads the Cohere STT model on
//! first run. RAM profile: single static-ish binary, no Electron/Chromium.

use anyhow::Context;
use axum::{
    extract::{Path as AxPath, Query, State, WebSocketUpgrade},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use ob_core::auth;
use ob_core::harness::{self, harness_def, normalize_harness_id, HarnessInfo, HarnessRegistry, ModelInfo};
use ob_core::protocol::*;
use ob_core::secrets::SecretStore;
use ob_core::store::Store;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Mutex as TokioMutex};

mod auth_flows;

#[derive(Clone)]
struct AppState {
    cfg: Arc<TokioMutex<ob_core::Config>>,
    store: Arc<Store>,
    registry: Arc<HarnessRegistry>,
    tx: broadcast::Sender<ServerEvent>,
    pairs: Arc<TokioMutex<HashMap<String, i64>>>, // code -> expiry ts
    pair_failures: Arc<TokioMutex<Vec<i64>>>, // failed /api/pair attempts (ts) — brute-force brake
    workers_paused: Arc<TokioMutex<std::collections::HashSet<String>>>,
    cf_child: Arc<TokioMutex<Option<tokio::process::Child>>>,
    cf_url: Arc<TokioMutex<Option<String>>>,
    ot_child: Arc<TokioMutex<Option<tokio::process::Child>>>,
    model_cache: Arc<TokioMutex<HashMap<String, (std::time::Instant, Vec<ob_core::harness::ModelInfo>)>>>,
    secrets: Arc<SecretStore>,
    flows: auth_flows::FlowMap,
    flow_controls: auth_flows::ControlMap,
    harness_cache: Arc<TokioMutex<Option<(Instant, Vec<HarnessInfo>)>>>,
    notify: Arc<tokio::sync::Notify>,
}

fn bad_request(msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (StatusCode::BAD_REQUEST, Json(json!({"error": msg.into()})))
}

fn err_json(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({"error": msg.into()})))
}

fn flow_ctx(st: &AppState) -> auth_flows::FlowCtx {
    let hc = st.harness_cache.clone();
    let mc = st.model_cache.clone();
    let on_change: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |id: String| {
        let hc = hc.clone();
        let mc = mc.clone();
        tokio::spawn(async move {
            *hc.lock().await = None;
            mc.lock().await.remove(&id);
        });
    });
    let reg = st.registry.clone();
    let installed: Arc<dyn Fn(String) -> bool + Send + Sync> = Arc::new(move |id: String| {
        harness::harness_def(&id).map(|d| reg.resolve(d).0.is_some()).unwrap_or(false)
    });
    auth_flows::FlowCtx {
        flows: st.flows.clone(),
        controls: st.flow_controls.clone(),
        secrets: st.secrets.clone(),
        tx: st.tx.clone(),
        on_change,
        installed,
    }
}

async fn invalidate_harness(st: &AppState, id: &str) {
    *st.harness_cache.lock().await = None;
    let nid = harness::normalize_harness_id(id).to_string();
    st.model_cache.lock().await.remove(&nid);
}

fn publish_auth(st: &AppState, id: &str, state: &HarnessAuthState) {
    let _ = st.tx.send(ServerEvent {
        kind: "harness.auth".into(),
        agent_id: None,
        payload: json!({"harness_id": id, "auth": state}),
    });
}

async fn harness_snapshot(st: &AppState, force: bool) -> Vec<HarnessInfo> {
    if !force {
        let guard = st.harness_cache.lock().await;
        if let Some((at, v)) = guard.as_ref() {
            if at.elapsed() < Duration::from_secs(12) { return v.clone(); }
        }
    }
    let mut infos = st.registry.detect_all().await;
    let auths = futures_util::future::join_all(infos.iter().map(|i| {
        let secrets = st.secrets.clone();
        let id = i.id.clone();
        let installed = i.installed;
        async move {
            let known = harness::harness_def(&id).is_some();
            if known {
                auth::detect(&id, &secrets, installed).await
            } else {
                let mut a = HarnessAuthState::default();
                a.status = if installed { "external".into() } else { "not_installed".into() };
                a.signed_in = false;
                a.methods = auth::methods_for("custom-acp");
                a.sign_in_hint = "Sign in with the agent's own command.".into();
                a
            }
        }
    })).await;
    for (info, a) in infos.iter_mut().zip(auths) { info.auth = a; }
    *st.harness_cache.lock().await = Some((Instant::now(), infos.clone()));
    infos
}

fn now_ts() -> i64 { chrono::Utc::now().timestamp() }
fn bearer(h: &HeaderMap) -> Option<String> {
    h.get("authorization")?.to_str().ok()?.strip_prefix("Bearer ").map(|s| s.to_string())
}

async fn authed(st: &AppState, h: &HeaderMap) -> bool {
    let Some(tok) = bearer(h) else { return false };
    let hash = ob_core::store::sha256_hex(&tok);
    if st.store.token_hashes().contains(&hash) { return true; }
    let cfg = st.cfg.lock().await;
    cfg.pairing_tokens_sha256.contains(&hash)
}

async fn require_auth(st: &AppState, h: &HeaderMap) -> Result<(), StatusCode> {
    if authed(st, h).await { Ok(()) } else { Err(StatusCode::UNAUTHORIZED) }
}

// ---------- handlers ----------

async fn shutdown(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    tokio::spawn(async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        std::process::exit(0);
    });
    Ok(Json(json!({"ok": true, "shutting_down": true})))
}

async fn health() -> Json<Value> {
    Json(json!({"ok": true, "name": "openbot-alt", "protocol_version": PROTOCOL_VERSION, "version": env!("CARGO_PKG_VERSION")}))
}

async fn info(State(st): State<AppState>) -> Json<Value> {
    let cfg = st.cfg.lock().await.clone();
    Json(json!({"protocol_version": PROTOCOL_VERSION, "port": cfg.port,
        "cloudflare_public_url": cfg.cloudflare_public_url(),
        "prefer_tailscale": cfg.prefer_tailscale}))
}

/// Pick the live pairing URL. OpenTunnel is the default transport; Tailscale
/// wins when prefer_tailscale is set; Cloudflare and local loopback are the
/// fallbacks. Returns (url, transport tag).
fn pick_pair_url(cfg: &ob_core::Config, ts: &ob_core::tunnel::TunnelStatus, live_cf: Option<String>) -> (String, String) {
    let ot_live = if ts.opentunnel_running { ts.opentunnel_url.clone() } else { None };
    let cf = live_cf.or_else(|| ts.cloudflare_public_url.clone());
    let tsu = ts.tailscale_url.clone();
    let local = format!("http://127.0.0.1:{}", cfg.port);
    if cfg.prefer_tailscale && tsu.is_some() {
        return (tsu.unwrap(), "tailscale".into());
    }
    if cfg.prefer_opentunnel {
        if let Some(u) = ot_live.clone() { return (u, "opentunnel".into()); }
    }
    if let Some(u) = cf { return (u, "cloudflare".into()); }
    if let Some(u) = ot_live { return (u, "opentunnel".into()); }
    if let Some(u) = tsu { return (u, "tailscale".into()); }
    (local, "local".into())
}

async fn pair_start(State(st): State<AppState>) -> Json<PairStartResponse> {
    // 6-digit code from a CSPRNG (uuid v4 bytes), 5-minute expiry.
    // (Previously derived from the timestamp — guessable within the window.)
    let b = uuid::Uuid::new_v4().into_bytes();
    let code = format!("{:06}", u32::from_le_bytes([b[0], b[1], b[2], b[3]]) % 1_000_000);
    let mut pairs = st.pairs.lock().await;
    let now = now_ts();
    pairs.retain(|_, exp| *exp > now); // prune expired codes
    pairs.insert(code.clone(), now + 300);
    drop(pairs);
    let cfg = st.cfg.lock().await.clone();
    let ts = ob_core::tunnel::status(&cfg).await;
    let live_cf = st.cf_url.lock().await.clone();
    let (url, via) = pick_pair_url(&cfg, &ts, live_cf);
    let qr = format!("openbot-alt://pair?url={url}&code={code}");
    Json(PairStartResponse { code, server_url: url, expires_at: now_ts() + 300, qr_payload: qr, via })
}

async fn pair(State(st): State<AppState>, Json(req): Json<PairRequest>) -> Result<Json<PairResponse>, StatusCode> {
    // Brute-force brake: >10 failed attempts in 60 s -> 429 until the window slides.
    {
        let mut fails = st.pair_failures.lock().await;
        let now = now_ts();
        fails.retain(|t| *t > now - 60);
        if fails.len() >= 10 { return Err(StatusCode::TOO_MANY_REQUESTS); }
    }
    let mut pairs = st.pairs.lock().await;
    let exp = pairs.get(&req.code).cloned();
    match exp {
        Some(e) if e > now_ts() => { pairs.remove(&req.code); }
        _ => {
            drop(pairs);
            st.pair_failures.lock().await.push(now_ts());
            return Err(StatusCode::UNAUTHORIZED);
        }
    }
    drop(pairs);
    let token = uuid::Uuid::new_v4().to_string();
    st.store.add_token_hash(ob_core::store::sha256_hex(&token)).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let cfg = st.cfg.lock().await.clone();
    // Same transport preference as pair_start (OpenTunnel primary).
    let ts = ob_core::tunnel::status(&cfg).await;
    let live_cf = st.cf_url.lock().await.clone();
    let (url, _via) = pick_pair_url(&cfg, &ts, live_cf);
    Ok(Json(PairResponse { token, server_url: url, protocol_version: PROTOCOL_VERSION }))
}

async fn stats(State(st): State<AppState>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Result<Json<ob_core::stats::ResourceStats>, StatusCode> {
    require_auth(&st, &h).await?;
    let mut s = ob_core::stats::collect(&ob_core::data_dir());
    let agent = q.get("agent_id").filter(|id| !id.is_empty()).and_then(|id| st.store.agent(id));
    let mut usage = agent.as_ref().and_then(|a| ob_core::usage::load_latest_usage(&a.id));
    // The GUI passes the selected model's fetched context window; merge it only
    // when the provider turn did not report a window itself. Never invent one.
    let limit = q.get("context_limit").and_then(|v| v.parse::<u64>().ok()).filter(|v| *v > 0);
    if let Some(u) = usage.as_mut() {
        if u.max_tokens.is_none() && limit.is_some() {
            u.max_tokens = limit;
        }
    }
    ob_core::stats::apply_usage(&mut s, usage.as_ref());
    Ok(Json(s))
}

async fn harnesses(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Vec<HarnessInfo>>, StatusCode> {
    require_auth(&st, &h).await?;
    Ok(Json(harness_snapshot(&st, false).await))
}

async fn harness_get(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>) -> Result<Json<HarnessInfo>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    let id = harness::normalize_harness_id(&id).to_string();
    let infos = harness_snapshot(&st, false).await;
    infos.into_iter().find(|i| i.id == id).map(Json).ok_or_else(|| (StatusCode::NOT_FOUND, Json(json!({"error": "unknown harness"}))))
}

async fn harness_models(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>, Query(q): Query<HashMap<String, String>>) -> Result<Json<Vec<ModelInfo>>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    let id = harness::normalize_harness_id(&id).to_string();
    let refresh = q.get("refresh").map(|v| v == "1" || v == "true").unwrap_or(false);
    if !refresh {
        if let Some((at, c)) = st.model_cache.lock().await.get(&id) {
            if at.elapsed() < Duration::from_secs(300) { return Ok(Json(c.clone())); }
        }
    }
    let models = if let Some(def) = harness::harness_def(&id) {
        st.registry.live_models(def.id).await
    } else if let Some(c) = st.registry.custom.iter().find(|c| c.id == id) {
        if let Some(bin) = harness::which(&c.command) {
            match ob_core::acp::acp_probe_models(&bin, &c.args, &[], Duration::from_secs(20)).await {
                Ok(list) => list.into_iter().map(|m| {
                    let mut mi = ModelInfo { harness_id: id.clone(), id: m.id.clone(), name: if m.name.is_empty() { m.id.clone() } else { m.name }, ..Default::default() };
                    mi.source = "live:acp session/new".into();
                    mi.description = m.description;
                    mi.reasoning_efforts = m.reasoning_efforts;
                    mi.default_reasoning_effort = if m.default_effort.is_empty() { "medium".into() } else { m.default_effort };
                    mi.reasoning_effort_configurable = mi.reasoning_efforts.len() > 1;
                    mi.context_window = m.context_window;
                    mi.max_output = m.max_output;
                    mi.auto_compact_threshold = m.auto_compact_threshold;
                    mi.vision = m.vision;
                    mi.fetched_at = now_ts();
                    mi
                }).collect(),
                Err(_) => Vec::new(),
            }
        } else { Vec::new() }
    } else {
        return Err((StatusCode::NOT_FOUND, Json(json!({"error": "unknown harness"}))));
    };
    st.model_cache.lock().await.insert(id, (std::time::Instant::now(), models.clone()));
    Ok(Json(models))
}

async fn harness_check(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>) -> Result<Json<HarnessInfo>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    let id = harness::normalize_harness_id(&id).to_string();
    let mut info = st.registry.check_update(&id).await.map_err(|e| bad_request(format!("{e}")))?;
    info.auth = auth::detect(&id, &st.secrets, info.installed).await;
    Ok(Json(info))
}

async fn harness_download(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    let id = harness::normalize_harness_id(&id).to_string();
    match ob_core::harness::download_managed(&id).await {
        Ok(p) => {
            invalidate_harness(&st, &id).await;
            let _ = st.tx.send(ServerEvent { kind: "harness.update".into(), agent_id: None, payload: json!({"id": id, "binary": p}) });
            Ok(Json(json!({"ok": true, "binary": p})))
        }
        Err(e) => Err(bad_request(format!("{e}"))),
    }
}

async fn harness_auth_get(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    let id = harness::normalize_harness_id(&id).to_string();
    let Some(def) = harness::harness_def(&id) else {
        return Err((StatusCode::NOT_FOUND, Json(json!({"error": "unknown harness"}))));
    };
    let installed = st.registry.resolve(def).0.is_some();
    let state = auth::detect(&id, &st.secrets, installed).await;
    let flow = auth_flows::active_flow_for(&st.flows, &id).await
        .or(auth_flows::latest_flow_for(&st.flows, &id).await);
    Ok(Json(json!({"harness_id": id, "auth": state, "flow": flow})))
}

async fn harness_auth_start(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>, Json(req): Json<StartAuthRequest>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    let id = harness::normalize_harness_id(&id).to_string();
    let Some(def) = harness::harness_def(&id) else {
        return Err((StatusCode::NOT_FOUND, Json(json!({"error": "unknown harness"}))));
    };
    let installed = st.registry.resolve(def).0.is_some();
    if !installed {
        return Err(bad_request(format!("{} CLI is not installed", def.name)));
    }
    let method_raw = req.method.clone().unwrap_or_default();
    let method_lc = method_raw.trim().to_lowercase();
    let method_is_key = matches!(method_lc.as_str(), "api_key" | "api-key" | "apikey" | "key");
    // API key sign-in: either explicit method or a key provided with the request.
    if method_is_key || (req.key.is_some() && method_raw.trim().is_empty()) {
        let Some(key) = req.key.clone().filter(|k| !k.trim().is_empty()) else {
            return Err(bad_request("API key is required for this sign-in method"));
        };
        let state = auth::save_api_key(&id, req.provider.as_deref(), &key, req.label.as_deref(), &st.secrets).await
            .map_err(|e| bad_request(format!("{e:#}")))?;
        invalidate_harness(&st, &id).await;
        publish_auth(&st, &id, &state);
        return Ok(Json(json!({"ok": true, "flow": null, "auth": state})));
    }
    if let Some(active) = auth_flows::active_flow_for(&st.flows, &id).await {
        let state = auth::detect(&id, &st.secrets, installed).await;
        return Ok(Json(json!({"ok": true, "flow": active, "auth": state})));
    }
    let plan = auth::plan_login(&id, &method_raw, req.provider.as_deref(), req.server.as_deref())
        .map_err(|e| bad_request(format!("{e:#}")))?;
    if plan.flow == "api_key" {
        return Err(bad_request("API key is required for this sign-in method"));
    }
    if let auth::LoginKind::External { message } = &plan.kind {
        return Err(bad_request(message.clone()));
    }
    let ctx = flow_ctx(&st);
    let method_name = if method_raw.trim().is_empty() { plan.flow.clone() } else { method_raw };
    let flow = auth_flows::start_flow(&ctx, &id, &method_name, req.provider.as_deref(), plan).await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let state = auth::detect(&id, &st.secrets, installed).await;
    Ok(Json(json!({"ok": true, "flow": flow, "auth": state})))
}

async fn harness_auth_respond(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>, Json(req): Json<AuthRespondRequest>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    let id = harness::normalize_harness_id(&id).to_string();
    let flow = match req.flow_id.as_deref() {
        Some(fid) => auth_flows::get_flow(&st.flows, fid).await,
        None => auth_flows::active_flow_for(&st.flows, &id).await,
    }.ok_or_else(|| (StatusCode::NOT_FOUND, Json(json!({"error": "no active sign-in flow"}))))?;
    if flow.harness_id != id {
        return Err(bad_request("flow belongs to a different harness"));
    }
    if !flow.active {
        return Err((StatusCode::CONFLICT, Json(json!({"error": "sign-in flow is no longer active"}))));
    }
    let value = req.value.or(req.code).or(req.callback_url).unwrap_or_default();
    if value.trim().is_empty() {
        return Err(bad_request("a code or value is required"));
    }
    let ctx = flow_ctx(&st);
    let updated = auth_flows::respond_flow(&ctx, &flow.id, &value).await.map_err(|e| bad_request(format!("{e:#}")))?;
    let state = auth::detect(&id, &st.secrets, harness::harness_def(&id).map(|d| st.registry.resolve(d).0.is_some()).unwrap_or(false)).await;
    Ok(Json(json!({"ok": true, "flow": updated, "auth": state})))
}

async fn harness_auth_cancel(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>, Json(req): Json<AuthRespondRequest>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    let id = harness::normalize_harness_id(&id).to_string();
    let flow = match req.flow_id.as_deref() {
        Some(fid) => auth_flows::get_flow(&st.flows, fid).await,
        None => auth_flows::active_flow_for(&st.flows, &id).await,
    }.ok_or_else(|| (StatusCode::NOT_FOUND, Json(json!({"error": "no active sign-in flow"}))))?;
    let ctx = flow_ctx(&st);
    let updated = auth_flows::cancel_flow(&ctx, &flow.id).await;
    invalidate_harness(&st, &id).await;
    Ok(Json(json!({"ok": true, "flow": updated})))
}

async fn harness_auth_logout(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>, Json(req): Json<Value>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    let id = harness::normalize_harness_id(&id).to_string();
    if harness::harness_def(&id).is_none() {
        return Err((StatusCode::NOT_FOUND, Json(json!({"error": "unknown harness"}))));
    }
    let provider = req.get("provider").and_then(|v| v.as_str());
    // Cancel any active sign-in before logging out.
    if let Some(active) = auth_flows::active_flow_for(&st.flows, &id).await {
        let ctx = flow_ctx(&st);
        let _ = auth_flows::cancel_flow(&ctx, &active.id).await;
    }
    let state = auth::logout(&id, provider, &st.secrets).await.map_err(|e| bad_request(format!("{e:#}")))?;
    invalidate_harness(&st, &id).await;
    publish_auth(&st, &id, &state);
    Ok(Json(json!({"ok": true, "auth": state})))
}

async fn harness_auth_api_key(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>, Json(req): Json<SetApiKeyRequest>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    let id = harness::normalize_harness_id(&id).to_string();
    if harness::harness_def(&id).is_none() {
        return Err((StatusCode::NOT_FOUND, Json(json!({"error": "unknown harness"}))));
    }
    let state = auth::save_api_key(&id, req.provider.as_deref(), &req.key, req.label.as_deref(), &st.secrets).await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    invalidate_harness(&st, &id).await;
    publish_auth(&st, &id, &state);
    Ok(Json(json!({"ok": true, "auth": state})))
}

async fn auth_flows_list(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Vec<AuthFlow>>, StatusCode> {
    require_auth(&st, &h).await?;
    Ok(Json(auth_flows::list_flows(&st.flows).await))
}

async fn local_models(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Vec<ob_core::harness::ModelInfo>>, StatusCode> {
    require_auth(&st, &h).await?;
    Ok(Json(ob_core::harness::probe_local_endpoints().await))
}

async fn get_agent(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>) -> Result<Json<Agent>, StatusCode> {
    require_auth(&st, &h).await?;
    st.store.agent(&id).map(Json).ok_or(StatusCode::NOT_FOUND)
}

/// One-shot catalog for the model/harness switcher: cached harness list with
/// auth state, all cached/fallback model catalogues, and active sign-in flows.
async fn catalog(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    let harnesses = harness_snapshot(&st, false).await;
    let mut models = serde_json::Map::new();
    {
        let cache = st.model_cache.lock().await;
        for (id, (_at, list)) in cache.iter() {
            models.insert(id.clone(), json!(list));
        }
    }
    for info in &harnesses {
        if !models.contains_key(&info.id) {
            let fb = harness::fallback_models(&info.id);
            if !fb.is_empty() { models.insert(info.id.clone(), json!(fb)); }
        }
    }
    let flows = auth_flows::list_flows(&st.flows).await;
    Ok(Json(json!({
        "harnesses": harnesses,
        "models": Value::Object(models),
        "flows": flows,
        "protocol_version": PROTOCOL_VERSION,
    })))
}

async fn list_agents(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Vec<Agent>>, StatusCode> {
    require_auth(&st, &h).await?; Ok(Json(st.store.agents()))
}

fn apply_agent_patch(a: &mut Agent, patch: &Value, cfg: &ob_core::Config, st: &AppState) -> Result<(), ()> {
    if let Some(v) = patch.get("name").and_then(|v| v.as_str()) { if !v.trim().is_empty() { a.name = v.trim().chars().take(120).collect(); } }
    if let Some(v) = patch.get("instructions").and_then(|v| v.as_str()) { a.instructions = v.chars().take(20_000).collect(); }
    let mut harness_changed = false;
    if let Some(v) = patch.get("harness").and_then(|v| v.as_str()) {
        let norm = normalize_harness_id(v.trim()).to_string();
        if harness_def(&norm).is_none() && !st.registry.custom.iter().any(|c| c.id == norm) { return Err(()); }
        if a.harness != norm { a.harness = norm; harness_changed = true; }
    }
    if let Some(v) = patch.get("model").and_then(|v| v.as_str()) {
        a.model = v.trim().chars().take(256).collect();
    }
    if harness_changed && patch.get("model").is_none() {
        let def_default = harness_def(&a.harness).map(|d| d.default_model.to_string()).unwrap_or_default();
        if !def_default.is_empty() {
            a.model = def_default;
        } else if normalize_harness_id(&cfg.default_harness) == a.harness {
            a.model = cfg.default_model.clone();
        } else {
            // Never carry a previous harness's model id into the new harness.
            a.model.clear();
        }
    }
    if let Some(v) = patch.get("reasoning_effort").and_then(|v| v.as_str()) {
        let e = v.trim().to_lowercase();
        if !e.is_empty() && e.len() <= 32 { a.reasoning_effort = e; }
    }
    if let Some(v) = patch.get("workspace").and_then(|v| v.as_str()) {
        let v = v.trim();
        if !v.is_empty() { a.workspace = v.to_string(); let _ = std::fs::create_dir_all(&a.workspace); }
    }
    if let Some(v) = patch.get("archived").and_then(|v| v.as_bool()) { a.archived = v; }
    if let Some(v) = patch.get("avatar_shape").and_then(|v| v.as_str()) { a.avatar_shape = v.into(); }
    if let Some(v) = patch.get("avatar_expression").and_then(|v| v.as_str()) { a.avatar_expression = v.into(); }
    if let Some(v) = patch.get("avatar_color").and_then(|v| v.as_str()) { a.avatar_color = Some(v.into()); }
    if let Some(v) = patch.get("avatar_hue") { a.avatar_hue = v.as_i64().map(|n| n as i32); }
    Ok(())
}

async fn create_agent(State(st): State<AppState>, h: HeaderMap, Json(mut a): Json<Agent>) -> Result<Json<Agent>, StatusCode> {
    require_auth(&st, &h).await?;
    let harness_id = normalize_harness_id(if a.harness.trim().is_empty() { "opencode" } else { a.harness.trim() }).to_string();
    if harness_def(&harness_id).is_none() && !st.registry.custom.iter().any(|c| c.id == harness_id) {
        return Err(StatusCode::BAD_REQUEST);
    }
    a.harness = harness_id;
    if a.id.is_empty() { a.id = uuid::Uuid::new_v4().to_string(); }
    if a.created_at == 0 { a.created_at = now_ts(); }
    if a.workspace.is_empty() {
        a.workspace = ob_core::data_dir().join("workspaces").join(&a.id).to_string_lossy().into_owned();
    }
    let _ = std::fs::create_dir_all(&a.workspace);
    let cfg = st.cfg.lock().await.clone();
    if a.model.trim().is_empty() {
        let def_default = harness_def(&a.harness).map(|d| d.default_model.to_string()).unwrap_or_default();
        if !def_default.is_empty() { a.model = def_default; }
        else if normalize_harness_id(&cfg.default_harness) == a.harness { a.model = cfg.default_model.clone(); }
    }
    if a.reasoning_effort.trim().is_empty() { a.reasoning_effort = cfg.default_reasoning_effort.clone(); }
    if a.avatar_seed.is_empty() { a.avatar_seed = a.id.clone(); }
    let seeded = ob_core::bloub::seeded_profile(&a.avatar_seed, a.avatar_hue, a.avatar_color.as_deref());
    if a.avatar_shape.is_empty() { a.avatar_shape = seeded.shape; }
    if a.avatar_expression.is_empty() { a.avatar_expression = seeded.expression; }
    if a.avatar_color.is_none() { a.avatar_color = Some(seeded.color); }
    st.store.put_agent(a.clone()).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let _ = st.tx.send(ServerEvent { kind: "agent.updated".into(), agent_id: Some(a.id.clone()), payload: json!({"agent": a}) });
    Ok(Json(a))
}

async fn update_agent(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>, Json(patch): Json<Value>) -> Result<Json<Agent>, StatusCode> {
    require_auth(&st, &h).await?;
    let mut a = st.store.agent(&id).ok_or(StatusCode::NOT_FOUND)?;
    let cfg = st.cfg.lock().await.clone();
    apply_agent_patch(&mut a, &patch, &cfg, &st).map_err(|_| StatusCode::BAD_REQUEST)?;
    st.store.put_agent(a.clone()).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let _ = st.tx.send(ServerEvent { kind: "agent.updated".into(), agent_id: Some(a.id.clone()), payload: json!({"agent": a}) });
    Ok(Json(a))
}

async fn agent_messages(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>) -> Result<Json<Vec<ChatMessage>>, StatusCode> {
    require_auth(&st, &h).await?;
    Ok(Json(st.store.messages(&id, 200)))
}

/// List files in the agent's workspace (Files page). Top level only, sorted
/// by name; sizes humanized daemon-side for display.
async fn agent_files(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>) -> Result<Json<Vec<Value>>, StatusCode> {
    require_auth(&st, &h).await?;
    let agent = st.store.agent(&id).ok_or(StatusCode::NOT_FOUND)?;
    let ws = std::path::Path::new(&agent.workspace);
    let mut out: Vec<Value> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(ws) {
        let mut entries: Vec<(String, u64, i64)> = Vec::new();
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() { continue; }
            let Ok(md) = e.metadata() else { continue };
            let modified = md.modified().ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64).unwrap_or(0);
            entries.push((e.file_name().to_string_lossy().into_owned(), md.len(), modified));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, size, modified) in entries.into_iter().take(200) {
            let human = if size < 1024 { format!("{size} B") }
                else if size < 1024 * 1024 { format!("{:.1} KB", size as f64 / 1024.0) }
                else { format!("{:.1} MB", size as f64 / 1024.0 / 1024.0) };
            let when = if modified > 0 {
                chrono::DateTime::from_timestamp(modified, 0)
                    .map(|d| d.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
            } else { String::new() };
            out.push(json!({"name": name, "size": human, "modified": when}));
        }
    }
    Ok(Json(out))
}

fn instructions_file_path(workspace: &str) -> Option<(String, std::path::PathBuf, bool)> {
    let root = std::path::Path::new(workspace);
    for name in ["AGENTS.md", "CLAUDE.md"] {
        let p = root.join(name);
        if p.is_file() { return Some((name.to_string(), p, true)); }
    }
    Some(("AGENTS.md".to_string(), root.join("AGENTS.md"), false))
}

async fn agent_instructions_get(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| err_json(s, "unauthorized"))?;
    let agent = st.store.agent(&id).ok_or_else(|| err_json(StatusCode::NOT_FOUND, "agent not found"))?;
    let (file_name, path, exists) = instructions_file_path(&agent.workspace)
        .ok_or_else(|| err_json(StatusCode::BAD_REQUEST, "agent has no workspace"))?;
    let text = if exists { std::fs::read_to_string(&path).unwrap_or_default() } else { String::new() };
    Ok(Json(json!({"file_name": file_name, "path": path, "exists": exists, "text": text, "limit": 32_000})))
}

async fn agent_instructions_put(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>, Json(body): Json<Value>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| err_json(s, "unauthorized"))?;
    let agent = st.store.agent(&id).ok_or_else(|| err_json(StatusCode::NOT_FOUND, "agent not found"))?;
    let text = body.get("text").and_then(|v| v.as_str()).ok_or_else(|| err_json(StatusCode::BAD_REQUEST, "text is required"))?;
    if text.chars().count() > 32_000 { return Err(err_json(StatusCode::BAD_REQUEST, "instructions file is too large (max 32000 characters)")); }
    let (_file_name, path, exists) = instructions_file_path(&agent.workspace)
        .ok_or_else(|| err_json(StatusCode::BAD_REQUEST, "agent has no workspace"))?;
    if let Some(expected) = body.get("expected").and_then(|v| v.as_str()) {
        let current = if exists { std::fs::read_to_string(&path).unwrap_or_default() } else { String::new() };
        if current != expected { return Err(err_json(StatusCode::CONFLICT, "instructions file changed on disk; reload and try again")); }
    }
    if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
    let tmp = path.with_extension("md.tmp");
    std::fs::write(&tmp, text).map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, format!("write failed: {e}")))?;
    std::fs::rename(&tmp, &path).map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, format!("rename failed: {e}")))?;
    let (file_name, _, _) = instructions_file_path(&agent.workspace).unwrap();
    Ok(Json(json!({"ok": true, "file_name": file_name, "exists": true, "text": text})))
}

async fn delete_agent(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    let removed = st.store.remove_agent(&id).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !removed { return Err(StatusCode::NOT_FOUND); }
    st.workers_paused.lock().await.remove(&id);
    let _ = st.tx.send(ServerEvent { kind: "agent.deleted".into(), agent_id: Some(id.clone()), payload: json!({"id": id}) });
    Ok(Json(json!({"ok": true})))
}

async fn delete_message(State(st): State<AppState>, h: HeaderMap, AxPath((aid, mid)): AxPath<(String, String)>) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    match st.store.message(&mid) {
        Some(m) if m.agent_id == aid => {}
        _ => return Err(StatusCode::NOT_FOUND),
    }
    let removed = st.store.remove_message(&mid).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !removed { return Err(StatusCode::NOT_FOUND); }
    Ok(Json(json!({"ok": true})))
}

/// Re-queue a user message (retry after failure). Marks it pending again and
/// enqueues it at the tail of the agent's FIFO.
async fn retry_message(State(st): State<AppState>, h: HeaderMap, AxPath((aid, mid)): AxPath<(String, String)>) -> Result<Json<ChatMessage>, StatusCode> {
    require_auth(&st, &h).await?;
    let mut m = st.store.message(&mid)
        .filter(|m| m.agent_id == aid && m.role == "user")
        .ok_or(StatusCode::NOT_FOUND)?;
    m.status = "pending".into();
    st.store.put_message(m.clone()).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    st.store.enqueue(&aid, &m.id).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let _ = st.tx.send(ServerEvent { kind: "message.queued".into(), agent_id: Some(aid), payload: json!({"id": m.id}) });
    st.notify.notify_one();
    Ok(Json(m))
}

async fn send_message(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>, Json(req): Json<SendMessageRequest>) -> Result<Json<ChatMessage>, StatusCode> {
    require_auth(&st, &h).await?;
    if req.text.trim().is_empty() { return Err(StatusCode::BAD_REQUEST); }
    let mut agent = st.store.agent(&id).ok_or(StatusCode::NOT_FOUND)?;
    // T3-Code-style model/harness/reasoning switching can ride along with a send.
    if req.harness.is_some() || req.model.is_some() || req.reasoning_effort.is_some() {
        let mut patch = serde_json::Map::new();
        if let Some(v) = &req.harness { patch.insert("harness".into(), json!(v)); }
        if let Some(v) = &req.model { patch.insert("model".into(), json!(v)); }
        if let Some(v) = &req.reasoning_effort { patch.insert("reasoning_effort".into(), json!(v)); }
        let patch = Value::Object(patch);
        let cfg = st.cfg.lock().await.clone();
        apply_agent_patch(&mut agent, &patch, &cfg, &st).map_err(|_| StatusCode::BAD_REQUEST)?;
        st.store.put_agent(agent.clone()).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let _ = st.tx.send(ServerEvent { kind: "agent.updated".into(), agent_id: Some(agent.id.clone()), payload: json!({"agent": agent}) });
    }
    let msg = ChatMessage { id: uuid::Uuid::new_v4().to_string(), agent_id: id.clone(), role: "user".into(),
        text: req.text, ts: now_ts(), status: "pending".into(), usage: None };
    st.store.put_message(msg.clone()).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    st.store.enqueue(&id, &msg.id).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let _ = st.tx.send(ServerEvent { kind: "message.queued".into(), agent_id: Some(id), payload: json!({"id": msg.id}) });
    st.notify.notify_one();
    Ok(Json(msg))
}

async fn agent_stop(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    st.store.cancel_queued(&id).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({"ok": true})))
}

async fn agent_pause(State(st): State<AppState>, h: HeaderMap, AxPath(id): AxPath<String>, Json(body): Json<Value>) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    let paused = body.get("paused").and_then(|v| v.as_bool()).unwrap_or(true);
    let mut set = st.workers_paused.lock().await;
    if paused { set.insert(id.clone()); } else { set.remove(&id); }
    Ok(Json(json!({"ok": true, "paused": paused})))
}

async fn notch(State(st): State<AppState>, h: HeaderMap) -> Result<Json<NotchPresentation>, StatusCode> {
    require_auth(&st, &h).await?;
    // Global priority across ALL agents: failed(30) > working(20) > waiting(10).
    // Failed alerts can be muted from Settings → Notifications.
    let notify_failures = st.cfg.lock().await.notify_failures;
    let agents = st.store.agents();
    let mut best: Option<NotchPresentation> = None;
    for a in &agents {
        let msgs = st.store.messages(&a.id, 20);
        let cand = if notify_failures && msgs.iter().any(|m| m.status == "failed") {
            Some(NotchPresentation { mode: NotchMode::Failed, agent_id: Some(a.id.clone()), title: a.name.clone(), subtitle: "needs attention".into(), priority: 30 })
        } else if msgs.iter().any(|m| m.status == "running") {
            Some(NotchPresentation { mode: NotchMode::Working, agent_id: Some(a.id.clone()), title: a.name.clone(), subtitle: "working…".into(), priority: 20 })
        } else if msgs.iter().any(|m| m.status == "pending") {
            Some(NotchPresentation { mode: NotchMode::Waiting, agent_id: Some(a.id.clone()), title: a.name.clone(), subtitle: "queued".into(), priority: 10 })
        } else { None };
        if let Some(c) = cand {
            if best.as_ref().map(|b| c.priority > b.priority).unwrap_or(true) { best = Some(c); }
        }
    }
    if let Some(b) = best { return Ok(Json(b)); }
    Ok(Json(NotchPresentation { mode: NotchMode::Idle, agent_id: None, title: "OpenBot Alt".into(), subtitle: String::new(), priority: 0 }))
}

/// If the cloudflared child has exited, clear it (and the stale URL) so
/// status never claims "running" for a dead tunnel.
async fn prune_cf_child(st: &AppState) {
    let mut guard = st.cf_child.lock().await;
    let exited = match guard.as_mut() {
        Some(c) => matches!(c.try_wait(), Ok(Some(_))),
        None => false,
    };
    if exited {
        *guard = None;
        drop(guard);
        *st.cf_url.lock().await = None;
        tracing::warn!("cloudflared tunnel process exited; cleared stale tunnel state");
    }
}

async fn prune_ot_child(st: &AppState) {
    let mut guard = st.ot_child.lock().await;
    let exited = match guard.as_mut() {
        Some(c) => matches!(c.try_wait(), Ok(Some(_))),
        None => false,
    };
    if exited {
        *guard = None;
        tracing::warn!("opentunnel serve child exited");
    }
}

async fn tunnels(State(st): State<AppState>, h: HeaderMap) -> Result<Json<ob_core::tunnel::TunnelStatus>, StatusCode> {
    require_auth(&st, &h).await?;
    prune_cf_child(&st).await;
    prune_ot_child(&st).await;
    let cfg = st.cfg.lock().await.clone();
    let mut s = ob_core::tunnel::status(&cfg).await;
    s.cloudflare_running = st.cf_child.lock().await.is_some();
    if s.cloudflare_running {
        if let Some(u) = st.cf_url.lock().await.clone() { s.cloudflare_public_url = Some(u); }
    }
    Ok(Json(s))
}

async fn ot_start(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    let cfg = st.cfg.lock().await.clone();
    match ob_core::tunnel::start_opentunnel(&cfg).await {
        Ok((local, child)) => {
            if let Some(child) = child {
                if let Some(mut old) = st.ot_child.lock().await.take() { let _ = old.kill().await; }
                *st.ot_child.lock().await = Some(child);
            }
            let s = ob_core::tunnel::status(&cfg).await;
            let _ = st.tx.send(ServerEvent { kind: "tunnel.update".into(), agent_id: None, payload: json!({"opentunnel_url": s.opentunnel_url, "service": local.service}) });
            Ok(Json(json!({"ok": true, "url": local.url, "service": local.service, "status": s})))
        }
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({"error": format!("{e}")})))),
    }
}

async fn ot_stop(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    if let Some(mut c) = st.ot_child.lock().await.take() { let _ = c.kill().await; }
    let cfg = st.cfg.lock().await.clone();
    if let Err(e) = ob_core::tunnel::stop_opentunnel(&cfg).await {
        return Err((StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": format!("{e}")}))));
    }
    let s = ob_core::tunnel::status(&cfg).await;
    let _ = st.tx.send(ServerEvent { kind: "tunnel.update".into(), agent_id: None, payload: json!({"opentunnel_url": null, "service": s.opentunnel_service}) });
    Ok(Json(json!({"ok": true, "status": s})))
}

async fn ot_install(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    match ob_core::tunnel::install_opentunnel().await {
        Ok(bin) => {
            let cfg = st.cfg.lock().await.clone();
            let s = ob_core::tunnel::status(&cfg).await;
            Ok(Json(json!({"ok": true, "binary": bin, "status": s})))
        }
        Err(e) => Err((StatusCode::BAD_REQUEST, Json(json!({"error": format!("{e}")})))),
    }
}

async fn cf_start(State(st): State<AppState>, h: HeaderMap, Json(body): Json<Value>) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    let mode = body.get("mode").and_then(|m| m.as_str()).unwrap_or("quick").to_string();
    let tunnel_id = body.get("tunnel_id").and_then(|t| t.as_str()).unwrap_or("").to_string();
    start_cf(&st, &mode, &tunnel_id).await
}

async fn start_cf(st: &AppState, mode: &str, requested_tunnel_id: &str) -> Result<Json<Value>, StatusCode> {
    prune_cf_child(st).await;
    if st.cf_child.lock().await.is_some() {
        return Ok(Json(json!({"ok": true, "already_running": true})));
    }
    let cfg = st.cfg.lock().await.clone();
    let bin = ob_core::tunnel::cloudflared_bin().ok_or(StatusCode::BAD_REQUEST)?;
    let args: Vec<String> = if mode == "named" {
        // Resolve the app-owned credentials file (created by `cf tunnels create`
        // + the setup tooling) and derive the tunnel ID from it. An empty ID
        // previously produced an invalid cloudflared config.
        let (creds, tunnel_id) = ob_core::tunnel::named_tunnel_credentials(&cfg, requested_tunnel_id)
            .ok_or(StatusCode::BAD_REQUEST)?;
        let conf = ob_core::tunnel::write_cloudflare_config(&cfg, &creds, &tunnel_id).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        vec!["tunnel".into(), "--config".into(), conf.to_string_lossy().into_owned(), "run".into(), cfg.cloudflare_tunnel_name.clone()]
    } else {
        vec!["tunnel".into(), "--url".into(), format!("http://127.0.0.1:{}", cfg.port)]
    };
    let mut child = tokio::process::Command::new(&bin).args(&args)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped())
        .kill_on_drop(true).spawn().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    // Drain stdout too (a full pipe buffer would deadlock cloudflared).
    if let Some(stdout) = child.stdout.take() {
        tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, BufReader};
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await { tracing::debug!("cloudflared(out): {line}"); }
        });
    }
    let stderr = child.stderr.take().unwrap();
    let st2 = st.clone();
    tokio::spawn(async move {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            tracing::info!("cloudflared: {line}");
            if line.contains("trycloudflare.com") {
                if let Some(url) = line.split_whitespace().find(|w| w.contains("trycloudflare.com")) {
                    let u = url.trim_end_matches(|c| c == 'h' || c == '"' ).to_string();
                    let u = if u.starts_with("http") { u } else { format!("https://{u}") };
                    *st2.cf_url.lock().await = Some(u.clone());
                    let _ = st2.tx.send(ServerEvent { kind: "tunnel.update".into(), agent_id: None, payload: json!({"cloudflare_public_url": u}) });
                }
            }
        }
    });
    *st.cf_child.lock().await = Some(child);
    Ok(Json(json!({"ok": true, "mode": mode})))
}

async fn cf_stop(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    if let Some(mut c) = st.cf_child.lock().await.take() { let _ = c.kill().await; }
    *st.cf_url.lock().await = None;
    Ok(Json(json!({"ok": true})))
}

async fn stt_status(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    let dir = ob_stt::download::model_dir();
    Ok(Json(json!({"downloaded": ob_stt::download::is_downloaded(&dir), "model_dir": dir,
        "repo": ob_stt::download::HF_REPO, "engine": "cohere-transcribe-2.0-nano-onnx-cpu"})))
}

async fn stt_download(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    let tx = st.tx.clone();
    tokio::spawn(async move {
        let dir = ob_stt::download::model_dir();
        let r = ob_stt::download::download_model(&dir, |f, got, tot| {
            let _ = tx.send(ServerEvent { kind: "stt.download".into(), agent_id: None,
                payload: json!({"file": f, "received": got, "total": tot}) });
        }).await;
        let _ = tx.send(ServerEvent { kind: "stt.status".into(), agent_id: None,
            payload: json!({"downloaded": r.is_ok(), "error": r.err().map(|e| format!("{e}"))}) });
    });
    Ok(Json(json!({"ok": true, "started": true})))
}

async fn stt_transcribe(State(st): State<AppState>, h: HeaderMap, body: axum::body::Bytes) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    // WAV upload -> local Cohere engine (desktop always-on path transcribes in-process in GUI;
    // this endpoint serves headless/mobile-fallback use honestly).
    let (mut samples, rate) = ob_stt::vad::parse_wav(&body)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({"error": format!("{e}")}))))?;
    if rate != 16000 { samples = ob_stt::engine::preprocess::resample_to_16k(&samples, rate); }
    let cfg_snap = st.cfg.lock().await.clone();
    let dir = ob_stt::download::dir_for_model(&cfg_snap.stt_model);
    // Model load + inference on a blocking thread (never stall async workers).
    let result = tokio::task::spawn_blocking(move || {
        use ob_stt::Transcriber;
        let engine = ob_stt::CohereEngine::new(dir);
        engine.transcribe_pcm16_16k(&samples).map(|t| (t.text, t.language, t.words))
    }).await;
    match result {
        Ok(Ok((text, language, words))) => Ok(Json(json!({"text": text, "language": language, "words": words}))),
        Ok(Err(e)) => Err((StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": format!("{e}")})))),
        Err(e) => Err((StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": format!("{e}")})))),
    }
}



async fn stt_models(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    let cfg = st.cfg.lock().await.clone();
    let models: Vec<Value> = ob_stt::download::STT_MODELS.iter().map(|m| {
        let dir = ob_stt::download::dir_for_model(m.id);
        json!({"id": m.id, "name": m.name, "params": m.params, "recommended": m.recommended,
               "notes": m.notes, "repo": m.repo, "downloaded": ob_stt::download::is_downloaded(&dir),
               "selected": cfg.stt_model == m.id, "dir": dir})
    }).collect();
    Ok(Json(json!({"models": models, "selected": cfg.stt_model, "groq_key_set": groq_key(&cfg).is_some()})))
}

fn groq_key(cfg: &ob_core::Config) -> Option<String> {
    std::env::var("GROQ_API_KEY").ok().filter(|s| !s.is_empty()).or_else(|| if cfg.groq_api_key.is_empty() { None } else { Some(cfg.groq_api_key.clone()) })
}

async fn stt_model_download(State(st): State<AppState>, h: HeaderMap, Json(body): Json<Value>) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    let model = body.get("model").and_then(|v| v.as_str()).unwrap_or("cohere-nano-450m").to_string();
    let tx = st.tx.clone();
    let model_resp = model.clone();
    tokio::spawn(async move {
        let r = ob_stt::download::download_model_for_model(&model, |f, got, tot| {
            let _ = tx.send(ServerEvent { kind: "stt.download".into(), agent_id: None,
                payload: json!({"model": model, "file": f, "received": got, "total": tot}) });
        }).await;
        let _ = tx.send(ServerEvent { kind: "stt.status".into(), agent_id: None,
            payload: json!({"model": model, "done": r.is_ok(), "error": r.err().map(|e| format!("{e}"))}) });
    });
    Ok(Json(json!({"ok": true, "started": true, "model": model_resp})))
}

/// Groq Whisper (whisper-large-v3-turbo) cloud fallback. WAV bytes in → transcript JSON out.
async fn stt_groq_transcribe(State(st): State<AppState>, h: HeaderMap, body: axum::body::Bytes) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    let cfg = st.cfg.lock().await.clone();
    let key = groq_key(&cfg).ok_or((StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": "GROQ_API_KEY not set (Settings → Speech-to-text or env)"}))))?;
    let file = reqwest::multipart::Part::bytes(body.to_vec()).file_name("audio.wav").mime_str("audio/wav")
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({"error": format!("{e}")}))))?;
    let form = reqwest::multipart::Form::new()
        .part("file", file)
        .text("model", "whisper-large-v3-turbo")
        .text("response_format", "verbose_json")
        .text("timestamp_granularities[]", "word");
    let client = reqwest::Client::new();
    let resp = client.post("https://api.groq.com/openai/v1/audio/transcriptions")
        .bearer_auth(&key).multipart(form).send().await
        .map_err(|e| (StatusCode::BAD_GATEWAY, Json(json!({"error": format!("groq unreachable: {e}")}))))?;
    let status = resp.status();
    let v: Value = resp.json().await.unwrap_or_else(|_| json!({"error": "bad groq response"}));
    if !status.is_success() {
        return Err((StatusCode::BAD_GATEWAY, Json(json!({"error": format!("groq HTTP {status}"), "detail": v}))));
    }
    Ok(Json(json!({"engine": "groq:whisper-large-v3-turbo", "text": v.get("text").cloned().unwrap_or(json!("")),
                   "language": v.get("language").cloned(), "words": v.get("words").cloned().unwrap_or(json!([]))})))
}

async fn tts_engines(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Vec<ob_tts::TtsEngineInfo>>, StatusCode> {
    require_auth(&st, &h).await?;
    Ok(Json(ob_tts::TTS_ENGINES.iter().map(ob_tts::engine_info).collect()))
}

async fn tts_download(State(st): State<AppState>, h: HeaderMap, Json(body): Json<Value>) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    let engine = body.get("engine").and_then(|v| v.as_str()).unwrap_or("kokoro").to_string();
    let tx = st.tx.clone();
    let engine_resp = engine.clone();
    tokio::spawn(async move {
        let r = ob_tts::download_engine(&engine, |f, got, tot| {
            let _ = tx.send(ServerEvent { kind: "tts.download".into(), agent_id: None,
                payload: json!({"engine": engine, "file": f, "received": got, "total": tot}) });
        }).await;
        let _ = tx.send(ServerEvent { kind: "tts.status".into(), agent_id: None,
            payload: json!({"engine": engine, "done": r.is_ok(), "error": r.err().map(|e| format!("{e}"))}) });
    });
    Ok(Json(json!({"ok": true, "started": true, "engine": engine_resp})))
}

async fn tts_speak(State(st): State<AppState>, h: HeaderMap, Json(body): Json<Value>) -> Result<axum::response::Response, (StatusCode, Json<Value>)> {
    require_auth(&st, &h).await.map_err(|s| (s, Json(json!({"error": "unauthorized"}))))?;
    use axum::response::IntoResponse;
    let cfg = st.cfg.lock().await.clone();
    let engine_id = body.get("engine").and_then(|v| v.as_str()).unwrap_or(cfg.tts_engine.as_str()).to_string();
    let voice = body.get("voice").and_then(|v| v.as_str()).unwrap_or(cfg.tts_voice.as_str()).to_string();
    let text = body.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let speed = body.get("speed").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32;
    if text.is_empty() { return Err((StatusCode::BAD_REQUEST, Json(json!({"error": "empty text"})))); }
    let engine = ob_tts::make_engine(&engine_id).ok_or((StatusCode::NOT_FOUND, Json(json!({"error": format!("unknown TTS engine {engine_id}")}))))?;
    let wav = tokio::task::spawn_blocking(move || engine.speak(&text, &voice, speed)).await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": format!("tts task: {e}")}))))?
        .map_err(|e| (StatusCode::NOT_IMPLEMENTED, Json(json!({"error": format!("{e}")}))))?;
    Ok(([("content-type", "audio/wav")], wav).into_response())
}

async fn settings_get(State(st): State<AppState>, h: HeaderMap) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    let cfg = st.cfg.lock().await.clone();
    let mut out = json!({
        "stt_model": cfg.stt_model, "groq_key_set": groq_key(&cfg).is_some(),
        "tts_engine": cfg.tts_engine, "tts_voice": cfg.tts_voice, "bot_style": cfg.bot_style, "theme": cfg.theme,
        "stt_always_on_clean_mode": cfg.stt_always_on_clean_mode,
        "cloudflare_public_url": cfg.cloudflare_public_url(),
        "user_id": cfg.user_id, "tunnel_domain": cfg.tunnel_domain,
        "prefer_tailscale": cfg.prefer_tailscale, "cloudflare_autostart": cfg.cloudflare_autostart,
        "prefer_opentunnel": cfg.prefer_opentunnel, "opentunnel_profile": cfg.opentunnel_profile,
        "opentunnel_autostart": cfg.opentunnel_autostart,
        "send_shortcut": cfg.send_shortcut, "sort_chats": cfg.sort_chats,
        "compact_actions": cfg.compact_actions, "show_steps": cfg.show_steps,
        "show_resource_stats": cfg.show_resource_stats,
        "context_handoff": cfg.context_handoff,
        "notify_failures": cfg.notify_failures, "notify_task_replies": cfg.notify_task_replies,
        "launch_at_startup": cfg.launch_at_startup, "show_tray": cfg.show_tray,
        "notch_idle": cfg.notch_idle, "notch_greeting": cfg.notch_greeting, "notch_on_top": cfg.notch_on_top,
        "dock_visible": cfg.dock_visible, "dock_tuck": cfg.dock_tuck,
        "tts_speed": cfg.tts_speed, "default_harness": cfg.default_harness, "default_model": cfg.default_model,
        "default_reasoning_effort": cfg.default_reasoning_effort,
        "hour_checks": cfg.hour_checks, "keep_running_in_background": cfg.keep_running_in_background,
    });
    // parity-round fields (settings rebuild)
    let extra: Vec<(&str, Value)> = vec![
        ("notify_questions", json!(cfg.notify_questions)), ("notify_approvals", json!(cfg.notify_approvals)),
        ("notify_signin", json!(cfg.notify_signin)), ("notify_browser_handoffs", json!(cfg.notify_browser_handoffs)),
        ("notify_routine_results", json!(cfg.notify_routine_results)), ("notify_channel_messages", json!(cfg.notify_channel_messages)),
        ("notify_thread_replies", json!(cfg.notify_thread_replies)), ("desktop_notifications", json!(cfg.desktop_notifications)),
        ("notify_preview", json!(cfg.notify_preview)), ("notify_sound", json!(cfg.notify_sound)), ("notify_action_sounds", json!(cfg.notify_action_sounds)),
        ("notch_enabled", json!(cfg.notch_enabled)), ("notch_additional_displays", json!(cfg.notch_additional_displays)),
        ("island_local", json!(cfg.island_local)), ("island_remote", json!(cfg.island_remote)), ("island_new_servers", json!(cfg.island_new_servers)),
        ("notch_width_pct", json!(cfg.notch_width_pct)), ("notch_height_pct", json!(cfg.notch_height_pct)),
        ("dock_position", json!(cfg.dock_position)), ("dock_display", json!(cfg.dock_display)), ("dock_edge", json!(cfg.dock_edge)),
        ("dock_size_pct", json!(cfg.dock_size_pct)), ("dock_strip", json!(cfg.dock_strip)), ("dock_finished", json!(cfg.dock_finished)),
        ("dock_new_msgs", json!(cfg.dock_new_msgs)),
        ("updates_early_access", json!(cfg.updates_early_access)), ("updates_auto_download", json!(cfg.updates_auto_download)),
        ("updates_auto_install", json!(cfg.updates_auto_install)), ("updates_allow_members", json!(cfg.updates_allow_members)),
        ("restore_workspace", json!(cfg.restore_workspace)), ("fast_connection", json!(cfg.fast_connection)),
        ("keep_awake", json!(cfg.keep_awake)), ("keep_awake_battery", json!(cfg.keep_awake_battery)),
        ("load_remote_content", json!(cfg.load_remote_content)), ("quick_ack", json!(cfg.quick_ack)), ("commit_coauthor", json!(cfg.commit_coauthor)),
        ("personality_preset", json!(cfg.personality_preset)), ("personality_instructions", json!(cfg.personality_instructions)),
        ("agent_timezone", json!(cfg.agent_timezone)), ("agent_turn_limit", json!(cfg.agent_turn_limit)),
        ("theme_mode", json!(cfg.theme_mode)), ("logo_color", json!(cfg.logo_color)), ("chat_color_pref", json!(cfg.chat_color_pref)),
        ("bubbles_pref", json!(cfg.bubbles_pref)), ("chat_bg_pref", json!(cfg.chat_bg_pref)), ("backdrop_pref", json!(cfg.backdrop_pref)),
        ("language_pref", json!(cfg.language_pref)), ("iface_size_pref", json!(cfg.iface_size_pref)), ("iface_font_pref", json!(cfg.iface_font_pref)),
        ("code_font_pref", json!(cfg.code_font_pref)), ("motion_blur", json!(cfg.motion_blur)), ("motion_faces", json!(cfg.motion_faces)),
        ("motion_startup", json!(cfg.motion_startup)), ("ext_links", json!(cfg.ext_links)), ("dictation_language", json!(cfg.dictation_language)),
        ("preferred_langs", json!(cfg.preferred_langs)), ("voice_pause_before", json!(cfg.voice_pause_before)), ("server_name", json!(cfg.server_name)),
    ];
    for (k, v) in extra { out[k] = v; }
    Ok(Json(out))
}

async fn settings_post(State(st): State<AppState>, h: HeaderMap, Json(body): Json<Value>) -> Result<Json<Value>, StatusCode> {
    require_auth(&st, &h).await?;
    let mut cfg = st.cfg.lock().await;
    if let Some(v) = body.get("stt_model").and_then(|v| v.as_str()) { cfg.stt_model = v.into(); }
    if let Some(v) = body.get("groq_api_key").and_then(|v| v.as_str()) { cfg.groq_api_key = v.into(); }
    if let Some(v) = body.get("tts_engine").and_then(|v| v.as_str()) { cfg.tts_engine = v.into(); }
    if let Some(v) = body.get("tts_voice").and_then(|v| v.as_str()) { cfg.tts_voice = v.into(); }
    if let Some(v) = body.get("bot_style").and_then(|v| v.as_str()) { cfg.bot_style = v.into(); }
    if let Some(v) = body.get("theme").and_then(|v| v.as_str()) { if v == "dark" || v == "light" { cfg.theme = v.into(); } }
    if let Some(v) = body.get("stt_always_on_clean_mode").and_then(|v| v.as_bool()) { cfg.stt_always_on_clean_mode = v; }
    if let Some(v) = body.get("user_id").and_then(|v| v.as_str()) { cfg.user_id = v.trim().trim_start_matches('@').into(); }
    if let Some(v) = body.get("tunnel_domain").and_then(|v| v.as_str()) { cfg.tunnel_domain = ob_core::config::Config::normalize_host(v); }
    if let Some(v) = body.get("prefer_tailscale").and_then(|v| v.as_bool()) { cfg.prefer_tailscale = v; }
    if let Some(v) = body.get("cloudflare_autostart").and_then(|v| v.as_bool()) { cfg.cloudflare_autostart = v; }
    if let Some(v) = body.get("prefer_opentunnel").and_then(|v| v.as_bool()) { cfg.prefer_opentunnel = v; }
    if let Some(v) = body.get("opentunnel_profile").and_then(|v| v.as_str()) { cfg.opentunnel_profile = ob_core::tunnel::opentunnel_profile(v); }
    if let Some(v) = body.get("opentunnel_autostart").and_then(|v| v.as_bool()) { cfg.opentunnel_autostart = v; }
    if let Some(v) = body.get("send_shortcut").and_then(|v| v.as_str()) { if v == "enter" || v == "ctrl-enter" { cfg.send_shortcut = v.into(); } }
    if let Some(v) = body.get("sort_chats").and_then(|v| v.as_str()) { if ["unread", "recent", "manual"].contains(&v) { cfg.sort_chats = v.into(); } }
    if let Some(v) = body.get("compact_actions").and_then(|v| v.as_bool()) { cfg.compact_actions = v; }
    if let Some(v) = body.get("show_steps").and_then(|v| v.as_bool()) { cfg.show_steps = v; }
    if let Some(v) = body.get("show_resource_stats").and_then(|v| v.as_bool()) { cfg.show_resource_stats = v; }
    if let Some(v) = body.get("context_handoff").and_then(|v| v.as_bool()) { cfg.context_handoff = v; }
    if let Some(v) = body.get("notify_failures").and_then(|v| v.as_bool()) { cfg.notify_failures = v; }
    if let Some(v) = body.get("notify_task_replies").and_then(|v| v.as_bool()) { cfg.notify_task_replies = v; }
    if let Some(v) = body.get("launch_at_startup").and_then(|v| v.as_bool()) { cfg.launch_at_startup = v; }
    if let Some(v) = body.get("show_tray").and_then(|v| v.as_bool()) { cfg.show_tray = v; }
    if let Some(v) = body.get("notch_idle").and_then(|v| v.as_bool()) { cfg.notch_idle = v; }
    if let Some(v) = body.get("notch_greeting").and_then(|v| v.as_bool()) { cfg.notch_greeting = v; }
    if let Some(v) = body.get("notch_on_top").and_then(|v| v.as_bool()) { cfg.notch_on_top = v; }
    if let Some(v) = body.get("dock_visible").and_then(|v| v.as_bool()) { cfg.dock_visible = v; }
    if let Some(v) = body.get("dock_tuck").and_then(|v| v.as_bool()) { cfg.dock_tuck = v; }
    if let Some(v) = body.get("tts_speed").and_then(|v| v.as_f64()) { if v > 0.0 { cfg.tts_speed = v as f32; } }
    if let Some(v) = body.get("default_harness").and_then(|v| v.as_str()) { cfg.default_harness = v.into(); }
    if let Some(v) = body.get("default_model").and_then(|v| v.as_str()) { cfg.default_model = v.into(); }
    if let Some(v) = body.get("default_reasoning_effort").and_then(|v| v.as_str()) { if !v.trim().is_empty() { cfg.default_reasoning_effort = v.trim().to_lowercase(); } }
    if let Some(v) = body.get("hour_checks").and_then(|v| v.as_bool()) { cfg.hour_checks = v; }
    if let Some(v) = body.get("keep_running_in_background").and_then(|v| v.as_bool()) { cfg.keep_running_in_background = v; }
    // parity-round fields
    macro_rules! bfield { ($k:literal, $f:ident) => { if let Some(v) = body.get($k).and_then(|v| v.as_bool()) { cfg.$f = v; } } }
    macro_rules! sfield { ($k:literal, $f:ident) => { if let Some(v) = body.get($k).and_then(|v| v.as_str()) { cfg.$f = v.into(); } } }
    macro_rules! ffield { ($k:literal, $f:ident) => { if let Some(v) = body.get($k).and_then(|v| v.as_f64()) { cfg.$f = v; } } }
    bfield!("notify_questions", notify_questions); bfield!("notify_approvals", notify_approvals);
    bfield!("notify_signin", notify_signin); bfield!("notify_browser_handoffs", notify_browser_handoffs);
    bfield!("notify_routine_results", notify_routine_results); bfield!("notify_channel_messages", notify_channel_messages);
    bfield!("notify_thread_replies", notify_thread_replies); bfield!("desktop_notifications", desktop_notifications);
    bfield!("notify_preview", notify_preview);
    sfield!("notify_sound", notify_sound); sfield!("notify_action_sounds", notify_action_sounds);
    bfield!("notch_enabled", notch_enabled); bfield!("notch_additional_displays", notch_additional_displays);
    bfield!("island_local", island_local); bfield!("island_remote", island_remote); bfield!("island_new_servers", island_new_servers);
    ffield!("notch_width_pct", notch_width_pct); ffield!("notch_height_pct", notch_height_pct);
    sfield!("dock_position", dock_position); sfield!("dock_display", dock_display); sfield!("dock_edge", dock_edge);
    ffield!("dock_size_pct", dock_size_pct); bfield!("dock_strip", dock_strip); bfield!("dock_finished", dock_finished); bfield!("dock_new_msgs", dock_new_msgs);
    bfield!("updates_early_access", updates_early_access); bfield!("updates_auto_download", updates_auto_download);
    bfield!("updates_auto_install", updates_auto_install); bfield!("updates_allow_members", updates_allow_members);
    bfield!("restore_workspace", restore_workspace); bfield!("fast_connection", fast_connection);
    bfield!("keep_awake", keep_awake); bfield!("keep_awake_battery", keep_awake_battery);
    bfield!("load_remote_content", load_remote_content); bfield!("quick_ack", quick_ack); bfield!("commit_coauthor", commit_coauthor);
    sfield!("personality_preset", personality_preset); sfield!("personality_instructions", personality_instructions);
    sfield!("agent_timezone", agent_timezone); sfield!("agent_turn_limit", agent_turn_limit);
    sfield!("theme_mode", theme_mode); sfield!("logo_color", logo_color); sfield!("chat_color_pref", chat_color_pref);
    sfield!("bubbles_pref", bubbles_pref); sfield!("chat_bg_pref", chat_bg_pref); sfield!("backdrop_pref", backdrop_pref);
    sfield!("language_pref", language_pref); sfield!("iface_size_pref", iface_size_pref); sfield!("iface_font_pref", iface_font_pref);
    sfield!("code_font_pref", code_font_pref); bfield!("motion_blur", motion_blur); bfield!("motion_faces", motion_faces); bfield!("motion_startup", motion_startup);
    sfield!("ext_links", ext_links); sfield!("dictation_language", dictation_language); sfield!("preferred_langs", preferred_langs);
    sfield!("voice_pause_before", voice_pause_before); sfield!("server_name", server_name);
    cfg.save().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({"ok": true})))
}

async fn ws_handler(ws: WebSocketUpgrade, State(st): State<AppState>, Query(q): Query<HashMap<String, String>>) -> impl IntoResponse {
    // Same token sources as HTTP authed(): store tokens + config-seeded tokens.
    let tok_ok = match q.get("token") {
        Some(t) => {
            let hash = ob_core::store::sha256_hex(t);
            st.store.token_hashes().contains(&hash)
                || st.cfg.lock().await.pairing_tokens_sha256.contains(&hash)
        }
        None => false,
    };
    if !tok_ok { return (StatusCode::UNAUTHORIZED, "unauthorized").into_response(); }
    ws.on_upgrade(move |socket| ws_task(socket, st))
}

async fn ws_task(socket: axum::extract::ws::WebSocket, st: AppState) {
    let (mut sender, mut receiver) = socket.split();
    let mut rx = st.tx.subscribe();
    loop {
        tokio::select! {
            ev = rx.recv() => {
                match ev {
                    Ok(ev) => { if sender.send(axum::extract::ws::Message::Text(serde_json::to_string(&ev).unwrap().into())).await.is_err() { break; } }
                    Err(_) => break,
                }
            }
            msg = receiver.next() => {
                match msg {
                    Some(Ok(axum::extract::ws::Message::Text(t))) => {
                        // client events: dictation transcript -> queue to agent
                        if let Ok(v) = serde_json::from_str::<Value>(&t) {
                            if v.get("kind").and_then(|k| k.as_str()) == Some("dictation.transcript") {
                                let text = v.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let agent_id = v.get("agent_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                if !text.is_empty() && !agent_id.is_empty() {
                                    let m = ChatMessage { id: uuid::Uuid::new_v4().to_string(), agent_id: agent_id.clone(), role: "user".into(), text, ts: now_ts(), status: "pending".into(), usage: None };
                                    let _ = st.store.put_message(m.clone());
                                    let _ = st.store.enqueue(&agent_id, &m.id);
                                }
                            }
                        }
                    }
                    Some(Ok(axum::extract::ws::Message::Close(_))) | None => break,
                    _ => {}
                }
            }
        }
    }
}

// ---------- orchestration worker ----------

/// Model metadata for a turn (fetched catalogue first, curated fallback next).
/// Only real metadata is used: no guessed context windows.
async fn resolve_model_meta(st: &AppState, harness: &str, model: &str) -> Option<ModelInfo> {
    let hid = harness::normalize_harness_id(harness);
    {
        let cache = st.model_cache.lock().await;
        if let Some((_at, list)) = cache.get(hid) {
            if let Some(m) = list.iter().find(|m| m.id == model || (model.is_empty() && m.is_default)) {
                return Some(m.clone());
            }
        }
    }
    let fb = harness::fallback_models(hid);
    if let Some(m) = fb.iter().find(|m| m.id == model || (model.is_empty() && m.is_default)).cloned() {
        return Some(m);
    }
    // No cached catalogue yet (e.g. a turn submitted from the API or Android
    // before the GUI opened the picker): fetch live metadata once and cache it
    // so provider-reported usage can be paired with the real context window.
    if let Some(def) = harness::harness_def(hid) {
        let list = st.registry.live_models(def.id).await;
        let found = list.iter().find(|m| m.id == model || (model.is_empty() && m.is_default)).cloned();
        st.model_cache.lock().await.insert(hid.to_string(), (Instant::now(), list));
        if found.is_some() { return found; }
    }
    None
}

async fn orchestration_loop(st: AppState) {
    // Per-agent serialization: one in-flight turn per agent (FIFO order within
    // an agent is guaranteed; different agents still run concurrently).
    let in_flight = Arc::new(std::sync::Mutex::new(std::collections::HashSet::<String>::new()));
    loop {
        // Wake immediately when a message is enqueued; keep a safety poll too.
        tokio::select! {
            _ = st.notify.notified() => {},
            _ = tokio::time::sleep(Duration::from_millis(500)) => {},
        }
        for agent in st.store.agents() {
            if st.workers_paused.lock().await.contains(&agent.id) { continue; }
            if in_flight.lock().unwrap().contains(&agent.id) { continue; }
            let Some(msg_id) = st.store.dequeue(&agent.id) else { continue };
            let Some(user_msg) = st.store.messages(&agent.id, 500).into_iter().find(|m| m.id == msg_id) else { continue };
            in_flight.lock().unwrap().insert(agent.id.clone());
            let mut running = user_msg.clone(); running.status = "running".into();
            let _ = st.store.put_message(running);
            let _ = st.tx.send(ServerEvent { kind: "agent.state".into(), agent_id: Some(agent.id.clone()), payload: json!({"state": "working"}) });
            let stc = st.clone(); let ag = agent.clone(); let ut = user_msg.text.clone(); let mid = msg_id.clone();
            let in_flight_c = in_flight.clone();
            tokio::spawn(async move {
                let cfg = stc.cfg.lock().await.clone();
                let history = stc.store.messages(&ag.id, 200);
                let prior_msgs: Vec<&ChatMessage> = history.iter()
                    .filter(|m| m.id != mid && (m.role == "user" || m.role == "assistant") && !m.text.trim().is_empty())
                    .collect();
                let mut prior: Vec<(String, String)> = prior_msgs.iter().map(|m| (m.role.clone(), m.text.clone())).collect();

                let meta = resolve_model_meta(&stc, &ag.harness, &ag.model).await;
                let context_window = meta.as_ref().and_then(|m| m.context_window);
                let auto_compact = meta.as_ref().and_then(|m| m.auto_compact_threshold);
                let reasoning_supported = meta.as_ref().map(|m| {
                    m.reasoning_effort_configurable && m.reasoning_efforts.len() != 1
                }).unwrap_or_else(|| harness::normalize_harness_id(&ag.harness) != "opencode");
                // Resolve the effective effort against the model's real options
                // (T3-style selection transition): never send an unsupported
                // thinking variant to a provider.
                let mut run_agent = ag.clone();
                if let Some(m) = meta.as_ref() {
                    if !m.reasoning_efforts.is_empty() && !m.reasoning_efforts.iter().any(|e| e == &run_agent.reasoning_effort) {
                        run_agent.reasoning_effort = if m.reasoning_efforts.iter().any(|e| e == &m.default_reasoning_effort) {
                            m.default_reasoning_effort.clone()
                        } else if m.reasoning_efforts.iter().any(|e| e == "medium") {
                            "medium".into()
                        } else if m.reasoning_efforts.iter().any(|e| e == "high") {
                            "high".into()
                        } else { m.reasoning_efforts[0].clone() };
                    }
                }

                // T3 Code-style native session continuity + provider-switch context handoff.
                let mut sess = ob_core::usage::load_session(&ag.id);
                let same_selection = sess.harness == ag.harness && sess.model == ag.model;
                let selection_changed = !sess.harness.is_empty() && !same_selection;
                let prev_label = if sess.harness.is_empty() { String::new() } else {
                    ob_core::usage::provider_label(&sess.harness, &sess.model)
                };
                let new_label = ob_core::usage::provider_label(&ag.harness, &ag.model);
                let has_prior = !prior.is_empty();
                let handoff_switch = selection_changed && cfg.context_handoff && has_prior;
                if selection_changed && !cfg.context_handoff {
                    // Explicit fresh start when the user turned context handoff off.
                    prior.clear();
                }
                let session_for_run: Option<String> = if same_selection { sess.session_id.clone() } else { None };
                if handoff_switch {
                    // Real context only: reset the gauge until the new provider reports tokens.
                    ob_core::usage::clear_latest_usage(&ag.id);
                    let hm = ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(), agent_id: ag.id.clone(), role: "handoff".into(),
                        text: format!("{} → {}", if prev_label.is_empty() { "Previous provider".into() } else { prev_label.clone() }, new_label.clone()),
                        ts: now_ts(), status: "done".into(), usage: None,
                    };
                    let _ = stc.store.put_message(hm.clone());
                    let _ = stc.tx.send(ServerEvent { kind: "message.done".into(), agent_id: Some(ag.id.clone()),
                        payload: json!({"state": "handoff", "id": hm.id, "text": hm.text}) });
                }

                // Live assistant placeholder: streaming deltas are folded into the
                // stored message so the polled UI (and Android client) show output
                // as it arrives instead of waiting for the whole turn.
                let am_id = uuid::Uuid::new_v4().to_string();
                let placeholder = ChatMessage {
                    id: am_id.clone(), agent_id: ag.id.clone(), role: "assistant".into(),
                    text: String::new(), ts: now_ts(), status: "running".into(), usage: None,
                };
                let _ = stc.store.put_message(placeholder.clone());
                let tx = stc.tx.clone(); let aid = ag.id.clone(); let midc = mid.clone();
                let store_c = stc.store.clone();
                let placeholder_c = placeholder.clone();
                let stream_state = Arc::new(std::sync::Mutex::new((String::new(), Instant::now())));
                let stream_state_c = stream_state.clone();
                let on_delta: ob_core::runner::DeltaSink = Arc::new(move |t: &str| {
                    {
                        let mut st = stream_state_c.lock().unwrap();
                        st.0.push_str(t);
                        if st.1.elapsed() >= Duration::from_millis(280) {
                            let mut upd = placeholder_c.clone();
                            upd.text = st.0.clone();
                            let _ = store_c.put_message(upd);
                            st.1 = Instant::now();
                        }
                    }
                    let _ = tx.send(ServerEvent { kind: "message.delta".into(), agent_id: Some(aid.clone()),
                        payload: json!({"id": midc, "delta": t}) });
                });
                let req = ob_core::runner::RunRequest {
                    agent: &run_agent, user_text: &ut, prior, cfg: &cfg,
                    registry: stc.registry.as_ref(), secrets: stc.secrets.as_ref(),
                    session_id: session_for_run.as_deref(),
                    handoff: handoff_switch,
                    context_window, auto_compact_threshold: auto_compact,
                    reasoning_supported,
                };
                let result = ob_core::runner::run_prompt(req, on_delta).await;
                match result {
                    Ok(outcome) => {
                        let mut done = user_msg.clone(); done.status = "done".into();
                        let _ = stc.store.put_message(done);
                        let text = ob_core::auth::strip_ansi(&outcome.text).trim().to_string();
                        let usage = outcome.usage.map(|u| u.with_model_meta(context_window, auto_compact));
                        if let Some(u) = &usage {
                            ob_core::usage::save_latest_usage(&ag.id, u);
                        }
                        let mut next_sess = sess.clone();
                        next_sess.harness = ag.harness.clone();
                        next_sess.model = ag.model.clone();
                        next_sess.session_id = outcome.session_id.clone();
                        next_sess.updated_at = now_ts();
                        if handoff_switch {
                            next_sess.handoffs = next_sess.handoffs.saturating_add(1);
                            next_sess.last_handoff_at = now_ts();
                            next_sess.last_handoff_from = prev_label.clone();
                            next_sess.last_handoff_to = new_label.clone();
                        }
                        ob_core::usage::save_session(&ag.id, &next_sess);
                        let am = ChatMessage { id: am_id.clone(), agent_id: ag.id.clone(), role: "assistant".into(),
                            text: if text.is_empty() { "(no output from harness)".into() } else { text }, ts: now_ts(), status: "done".into(),
                            usage: usage.clone() };
                        let _ = stc.store.put_message(am.clone());
                        let _ = stc.tx.send(ServerEvent { kind: "message.done".into(), agent_id: Some(ag.id.clone()),
                            payload: json!({"state": "responded", "id": am.id, "text": am.text, "usage": usage}) });
                    }
                    Err(e) => {
                        let mut failed = user_msg.clone(); failed.status = "failed".into();
                        let _ = stc.store.put_message(failed);
                        // A failed handoff should not resume the previous provider's stale session.
                        if selection_changed || handoff_switch {
                            let mut next_sess = sess.clone();
                            next_sess.harness = ag.harness.clone();
                            next_sess.model = ag.model.clone();
                            next_sess.session_id = None;
                            next_sess.updated_at = now_ts();
                            ob_core::usage::save_session(&ag.id, &next_sess);
                        }
                        // Drop the streaming placeholder so only the failure card remains.
                        let _ = stc.store.remove_message(&am_id);
                        let em = ChatMessage { id: uuid::Uuid::new_v4().to_string(), agent_id: ag.id.clone(), role: "system".into(),
                            text: format!("{e:#}"), ts: now_ts(), status: "done".into(), usage: None };
                        let _ = stc.store.put_message(em);
                        let _ = stc.tx.send(ServerEvent { kind: "message.failed".into(), agent_id: Some(ag.id.clone()), payload: json!({"error": format!("{e:#}")}) });
                    }
                }
                in_flight_c.lock().unwrap().remove(&ag.id);
            });
        }
    }
}

async fn hourly_update_checks(st: AppState) {
    loop {
        // Check at startup, then hourly (previously the first pass waited an hour).
        // Gated live by cfg.hour_checks so the Settings toggle takes effect
        // without a daemon restart.
        let enabled = st.cfg.lock().await.hour_checks;
        if enabled { for def in ob_core::harness::HARNESSES {
            if let Ok(info) = st.registry.check_update(def.id).await {
                if info.update_available {
                    let _ = st.tx.send(ServerEvent { kind: "harness.update".into(), agent_id: None,
                        payload: json!({"id": def.id, "latest": info.latest_version, "current": info.version}) });
                }
            }
        } }
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()
        .add_directive(tracing::Level::INFO.into())).init();
    // Single-instance guard (held for the process lifetime): a second daemon
    // would corrupt shared JSON state via concurrent whole-file writes.
    let _instance_lock = ob_core::instance_lock("daemon")
        .ok_or_else(|| anyhow::anyhow!("another openbotd instance is already running (daemon.lock held)"))?;
    let args: Vec<String> = std::env::args().collect();
    let cfg_path = args.iter().position(|a| a == "--config").and_then(|i| args.get(i + 1));
    let mut cfg = ob_core::Config::load_or_default();
    if let Some(p) = cfg_path {
        cfg = serde_json::from_str(&std::fs::read_to_string(p)?).unwrap_or_default();
    }
    if let Some(i) = args.iter().position(|a| a == "--port") {
        if let Some(v) = args.get(i + 1) { cfg.port = v.parse().unwrap_or(cfg.port); }
    }
    if args.iter().any(|a| a == "--lan") { cfg.bind_addr = "0.0.0.0".into(); }
    let store = Arc::new(Store::open()?);
    // Crash-safe resume: stranded `running` -> `pending`, then re-enqueue every
    // pending message not already queued (set difference, ts order). The old
    // "enqueue only if queue empty" lost all but the first stranded message.
    match store.recover_pending() {
        Ok(n) if n > 0 => tracing::info!("recovered {n} stranded running message(s) -> pending"),
        _ => {}
    }
    for agent in store.agents() {
        let queued: std::collections::HashSet<String> = store.queue_ids(&agent.id).into_iter().collect();
        let mut pend: Vec<_> = store.messages(&agent.id, 100_000).into_iter().filter(|m| m.status == "pending").collect();
        pend.sort_by_key(|m| m.ts);
        for m in pend {
            if !queued.contains(&m.id) { let _ = store.enqueue(&m.agent_id, &m.id); }
        }
    }
    let registry = Arc::new(HarnessRegistry::new(cfg.custom_acp_agents.clone()));
    let secrets = Arc::new(SecretStore::open());
    let (tx, _) = broadcast::channel::<ServerEvent>(512);
    let st = AppState {
        cfg: Arc::new(TokioMutex::new(cfg.clone())),
        store, registry, tx, pairs: Arc::new(TokioMutex::new(HashMap::new())),
        pair_failures: Arc::new(TokioMutex::new(Vec::new())),
        workers_paused: Arc::new(TokioMutex::new(std::collections::HashSet::new())),
        cf_child: Arc::new(TokioMutex::new(None)), cf_url: Arc::new(TokioMutex::new(None)),
        ot_child: Arc::new(TokioMutex::new(None)),
        model_cache: Arc::new(TokioMutex::new(HashMap::new())),
        secrets,
        flows: Arc::new(TokioMutex::new(HashMap::new())),
        flow_controls: Arc::new(TokioMutex::new(HashMap::new())),
        harness_cache: Arc::new(TokioMutex::new(None)),
        notify: Arc::new(tokio::sync::Notify::new()),
    };

    // first-run STT auto-download (config gate)
    if cfg.auto_download_stt_on_first_run && !ob_stt::download::is_downloaded(&ob_stt::download::model_dir()) {
        let tx2 = st.tx.clone();
        tokio::spawn(async move {
            tracing::info!("STT model not present — auto-downloading Cohere Transcribe Nano (ONNX, lowest quant)");
            let r = ob_stt::download::download_model(&ob_stt::download::model_dir(), |f, got, tot| {
                let _ = tx2.send(ServerEvent { kind: "stt.download".into(), agent_id: None, payload: json!({"file": f, "received": got, "total": tot}) });
            }).await;
            tracing::info!("STT download finished: {r:?}");
        });
    }
    let st_loop = st.clone();
    tokio::spawn(orchestration_loop(st_loop));
    { let s2 = st.clone(); tokio::spawn(hourly_update_checks(s2)); }
    if cfg.cloudflare_autostart {
        // Named tunnel comes up with the daemon (credentials provisioned by
        // scripts/cloudflare-setup.sh, controlled via the `cf` CLI).
        let s3 = st.clone();
        tokio::spawn(async move {
            match start_cf(&s3, "named", "").await {
                Ok(v) => tracing::info!("cloudflare named tunnel autostart: {:?}", v.0),
                Err(code) => tracing::warn!("cloudflare named tunnel autostart skipped/failed: {code}"),
            }
        });
    }

    if cfg.opentunnel_autostart {
        let s4 = st.clone();
        tokio::spawn(async move {
            let cfg = s4.cfg.lock().await.clone();
            match ob_core::tunnel::start_opentunnel(&cfg).await {
                Ok((local, child)) => {
                    if let Some(child) = child { *s4.ot_child.lock().await = Some(child); }
                    tracing::info!("opentunnel autostart: {:?} (service {})", local.url, local.service);
                }
                Err(e) => tracing::warn!("opentunnel autostart skipped/failed: {e}"),
            }
        });
    }

    // Seed the CPU sampler before serving so the first /api/stats response has
    // a real utilization reading (T3 Code samples continuously too).
    let _ = ob_core::stats::collect(&ob_core::data_dir());

    let app = Router::new()
        .route("/health", get(health))
        .route("/api/info", get(info))
        .route("/api/stats", get(stats))
        .route("/api/shutdown", post(shutdown))
        .route("/api/pair/start", post(pair_start))
        .route("/api/pair", post(pair))
        .route("/api/harnesses", get(harnesses))
        .route("/api/catalog", get(catalog))
        .route("/api/harnesses/{id}", get(harness_get))
        .route("/api/harnesses/{id}/models", get(harness_models))
        .route("/api/harnesses/{id}/check-update", post(harness_check))
        .route("/api/harnesses/{id}/download", post(harness_download))
        .route("/api/harnesses/{id}/auth", get(harness_auth_get))
        .route("/api/harnesses/{id}/auth/start", post(harness_auth_start))
        .route("/api/harnesses/{id}/auth/respond", post(harness_auth_respond))
        .route("/api/harnesses/{id}/auth/complete", post(harness_auth_respond))
        .route("/api/harnesses/{id}/auth/cancel", post(harness_auth_cancel))
        .route("/api/harnesses/{id}/auth/logout", post(harness_auth_logout))
        .route("/api/harnesses/{id}/auth/api-key", post(harness_auth_api_key))
        .route("/api/auth/flows", get(auth_flows_list))
        .route("/api/local-models", get(local_models))
        .route("/api/agents", get(list_agents).post(create_agent))
        .route("/api/agents/{id}", get(get_agent).put(update_agent).patch(update_agent).delete(delete_agent))
        .route("/api/agents/{id}/switch", post(update_agent))
        .route("/api/agents/{id}/messages", get(agent_messages).post(send_message))
        .route("/api/agents/{id}/files", get(agent_files))
        .route("/api/agents/{id}/instructions-file", get(agent_instructions_get).put(agent_instructions_put))
        .route("/api/agents/{id}/messages/{mid}", axum::routing::delete(delete_message))
        .route("/api/agents/{id}/messages/{mid}/retry", post(retry_message))
        .route("/api/agents/{id}/stop", post(agent_stop))
        .route("/api/agents/{id}/pause", post(agent_pause))
        .route("/api/notch", get(notch))
        .route("/api/tunnels", get(tunnels))
        .route("/api/tunnels/cloudflare/start", post(cf_start))
        .route("/api/tunnels/cloudflare/stop", post(cf_stop))
        .route("/api/tunnels/opentunnel/start", post(ot_start))
        .route("/api/tunnels/opentunnel/stop", post(ot_stop))
        .route("/api/tunnels/opentunnel/install", post(ot_install))
        .route("/api/stt/status", get(stt_status))
        .route("/api/stt/download", post(stt_download))
        .route("/api/stt/transcribe", post(stt_transcribe))
        .route("/api/stt/models", get(stt_models))
        .route("/api/stt/model/download", post(stt_model_download))
        .route("/api/stt/groq/transcribe", post(stt_groq_transcribe))
        .route("/api/tts/engines", get(tts_engines))
        .route("/api/tts/download", post(tts_download))
        .route("/api/tts/speak", post(tts_speak))
        .route("/api/settings", get(settings_get).post(settings_post))
        .route("/ws", get(ws_handler))
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024))
        .layer(tower_http::cors::CorsLayer::permissive())
        .with_state(st);

    let addr = format!("{}:{}", cfg.bind_addr, cfg.port);
    let listener = tokio::net::TcpListener::bind(&addr).await.with_context(|| format!("bind {addr}"))?;
    tracing::info!("openbotd listening on {addr} (tunnel primary: cloudflare, secondary: tailscale)");
    axum::serve(listener, app).await?;
    Ok(())
}
