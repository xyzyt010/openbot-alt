//! OpenBot Alt desktop GUI — native Slint frontend.
//! Starts (or attaches to) the `openbotd` daemon, renders the Bloub bot at
//! 80 fps (30 fps visual-parity notes in docs), polls daemon state each
//! second, drives the dynamic-island notch window and the DotScope
//! dictation animation. Closing the GUI leaves the daemon running in the
//! background (openbot parity: keepRunningInBackground + tray).

slint::include_modules!();

use ob_core::bloub::*;
use ob_core::dotscope::DotScope;
use ob_core::protocol::*;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicI64, Ordering};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

/// Status-line flash deadline (epoch ms): poll only writes the default status
/// when no recent action flash is active — action feedback used to be
/// overwritten by the next poll tick (~0.9 s) and effectively invisible.
static STATUS_UNTIL: AtomicI64 = AtomicI64::new(0);
fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}
fn pretty_model(id: &str) -> String {
    let bare = id.rsplit('/').next().unwrap_or(id);
    bare.split('-').filter(|w| !w.is_empty()).map(|w| {
        let mut cs = w.chars();
        match cs.next() { Some(f) => f.to_uppercase().collect::<String>() + cs.as_str(), None => String::new() }
    }).collect::<Vec<_>>().join(" ")
}
fn brand_color(id: &str) -> slint::Color {
    let hex = match id {
        "opencode" => "#4b5563", "claude-code" | "claude" => "#d97757", "codex" => "#10a37f",
        "grok" | "grok-cli" => "#6b7280", "gemini" | "antigravity" => "#4285f4", "cursor" => "#52525b",
        "cline" => "#7c5cf0", "kimi" => "#4b4b55", "devin" => "#4361ee", "copilot" => "#6e40c9",
        "mistral" => "#ff7000", "hermes" => "#b8860b", "pi" => "#00897b",
        "muse" => "#0866ff", "deepseek" => "#4d6bfe", "openrouter" => "#8b5cf6", "inception" => "#0ea5e9",
        "t3code" => "#f97316", "ollama" => "#64748b", "lmstudio" => "#10b981",
        _ => {
            const PAL: [&str; 8] = ["#7c5cf0", "#2f7bff", "#10a37f", "#d97757", "#e5484d", "#f08a24", "#4285f4", "#0ea5a4"];
            let mut h: u32 = 0;
            for b in id.bytes() { h = h.wrapping_mul(31).wrapping_add(b as u32); }
            PAL[(h % 8) as usize]
        }
    };
    let (r, g, b) = hex_rgb(hex);
    slint::Color::from_rgb_u8(r, g, b)
}
/// Material symbol used as each harness's native logo tile (only Material icons).
fn harness_icon(id: &str) -> &'static str {
    match id {
        "claude" | "claude-code" => "edit_note",
        "codex" => "terminal",
        "opencode" => "code",
        "pi" => "science",
        "grok" | "grok-cli" => "bolt",
        "muse" => "sentiment_satisfied",
        "deepseek" => "psychology",
        "openrouter" => "router",
        "inception" => "flare",
        "antigravity" | "gemini" => "public",
        "cursor" => "edit",
        "cline" => "extension",
        "kimi" => "language",
        "devin" => "person",
        "copilot" => "smart_toy",
        "mistral" => "campaign",
        "hermes" => "hub",
        "t3code" => "widgets",
        "ollama" => "dns",
        "lmstudio" => "desktop_windows",
        _ => "terminal",
    }
}
fn auth_method_icon(kind: &str) -> &'static str {
    match kind {
        "browser" => "public",
        "device" => "devices",
        "paste" => "content_copy",
        "link" => "link",
        "api_key" => "key",
        "terminal" => "terminal",
        "external" => "open_in_new",
        _ => "login",
    }
}
fn fmt_bytes(n: u64) -> String {
    // T3 Code-style adaptive precision: 2 decimals below 10, 1 below 100, 0 above.
    if n < 1024 { return format!("{n} B"); }
    let units = ["KB", "MB", "GB", "TB"];
    let mut value = n as f64 / 1024.0;
    let mut idx = 0usize;
    let (mut rounded, mut digits) = {
        let two = (value * 100.0).round() / 100.0;
        if two < 10.0 { (two, 2) } else {
            let one = (value * 10.0).round() / 10.0;
            if one < 100.0 { (one, 1) } else { ((value).round(), 0) }
        }
    };
    while rounded >= 1024.0 && idx < units.len() - 1 {
        value /= 1024.0;
        idx += 1;
        let two = (value * 100.0).round() / 100.0;
        if two < 10.0 { rounded = two; digits = 2; }
        else {
            let one = (value * 10.0).round() / 10.0;
            if one < 100.0 { rounded = one; digits = 1; } else { rounded = value.round(); digits = 0; }
        }
    }
    format!("{:.*} {}", digits, rounded, units[idx])
}
fn fmt_tokens(n: u64) -> String {
    let v = n as f64;
    let trim = |x: f64| if (x - x.round()).abs() < 0.05 { format!("{}", x.round() as i64) } else { format!("{x:.1}") };
    if v < 1000.0 { format!("{n}") }
    else if v < 10_000.0 { format!("{}k", trim((v / 100.0).round() / 10.0)) }
    else if v < 999_500.0 { format!("{}k", (v / 1000.0).round() as u64) }
    else { format!("{}m", trim((v / 100_000.0).round() / 10.0)) }
}
fn fmt_cores(v: f64) -> String {
    if (v - v.round()).abs() < 0.05 { format!("{}", v.round() as i64) } else { format!("{v:.1}") }
}
fn pct_of(x: f64, y: f64) -> f32 {
    if y > 0.0 { ((x / y) * 100.0).clamp(0.0, 100.0) as f32 } else { 0.0 }
}
fn compact_context(n: u64) -> String {
    if n >= 999_500 {
        let v = (n as f64 / 100_000.0).round() / 10.0;
        if (v - v.round()).abs() < 0.05 { format!("{}M", v.round() as u64) } else { format!("{:.1}M", v) }
    } else if n >= 1_000 {
        format!("{}K", (n + 500) / 1000)
    } else { n.to_string() }
}
fn fmt_cost(c: f64) -> String {
    if !c.is_finite() || c <= 0.0 { return String::new(); }
    if c < 0.001 { format!("${:.6}", c) } else if c < 0.1 { format!("${:.4}", c) } else { format!("${:.2}", c) }
}
fn format_message_usage(m: &Value) -> String {
    let Some(u) = m.get("usage").filter(|u| u.is_object()) else { return String::new() };
    let used = u.get("used_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
    let max = u.get("max_tokens").and_then(|v| v.as_u64()).filter(|v| *v > 0);
    let input = u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
    let output = u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
    let cached = u.get("cached_input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
    let cost = u.get("cost_usd").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let source = u.get("source").and_then(|v| v.as_str()).unwrap_or("");
    if used == 0 && input == 0 && output == 0 { return String::new(); }
    let mut parts: Vec<String> = Vec::new();
    if !source.is_empty() { parts.push(source.to_string()); }
    if let Some(mx) = max { parts.push(format!("{} / {} context", fmt_tokens(used), fmt_tokens(mx))); }
    else if used > 0 { parts.push(format!("{} context", fmt_tokens(used))); }
    if input > 0 || output > 0 {
        let mut io = format!("{} in · {} out", fmt_tokens(input), fmt_tokens(output));
        if cached > 0 { io.push_str(&format!(" · {} cached", fmt_tokens(cached))); }
        parts.push(io);
    }
    let c = fmt_cost(cost);
    if !c.is_empty() { parts.push(c); }
    parts.join(" · ")
}
fn pretty_provider(seg: &str) -> String {
    match seg.trim_start_matches('~').to_lowercase().as_str() {
        "openai" => "OpenAI".into(), "anthropic" => "Anthropic".into(), "google" => "Google".into(),
        "deepseek" => "DeepSeek".into(), "x-ai" | "xai" => "xAI".into(), "meta" | "meta-llama" => "Meta".into(),
        "mistralai" | "mistral" => "Mistral".into(), "qwen" => "Qwen".into(), "nousresearch" | "nous" => "Nous".into(),
        "openrouter" => "OpenRouter".into(), "opencode" => "OpenCode".into(), "tokenrouter" => "TokenRouter".into(),
        "tokenharbor" => "TokenHarbor".into(), "inception" => "Inception".into(), "moonshotai" | "kimi" => "Moonshot".into(),
        "subq" => "SubQ".into(), "minimax" => "MiniMax".into(), "z-ai" => "Z.ai".into(), "nvidia" => "NVIDIA".into(),
        other => other.split(['-', '_', '.']).filter(|w| !w.is_empty()).map(|w| {
            let mut c = w.chars(); match c.next() { Some(f) => f.to_uppercase().collect::<String>() + c.as_str(), None => String::new() }
        }).collect::<Vec<_>>().join(" "),
    }
}
fn model_provider_group(m: &Value) -> String {
    let harness = m.get("harness_id").and_then(|v| v.as_str()).unwrap_or("");
    let id = m.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let provider = m.get("provider").and_then(|v| v.as_str()).unwrap_or("");
    let harness_name = |h: &str| match h {
        "opencode" => "OpenCode", "pi" => "Pi", "openrouter" => "OpenRouter", "deepseek" => "DeepSeek",
        "inception" => "Inception", "claude" => "Anthropic", "codex" => "OpenAI", "antigravity" => "Gemini",
        "muse" => "Meta", "t3code" => "T3 Code", "ollama" => "Ollama", "lmstudio" => "LM Studio", _ => "",
    };
    let mut rest = id;
    if let Some((p, r)) = id.split_once('/') {
        if p == provider || p == harness { rest = r; }
    }
    match provider {
        "openrouter" => {
            let seg = rest.split('/').next().unwrap_or("");
            if rest.contains('/') && !seg.is_empty() { pretty_provider(seg) } else { "OpenRouter".into() }
        }
        "opencode" => {
            if rest != id && rest.contains('/') { pretty_provider(rest.split('/').next().unwrap_or("")) } else { "OpenCode".into() }
        }
        "" => {
            if let Some((p, r)) = id.split_once('/') {
                match p {
                    "openrouter" => {
                        let seg = r.split('/').next().unwrap_or("");
                        if r.contains('/') { pretty_provider(seg) } else { "OpenRouter".into() }
                    }
                    "opencode" => "OpenCode".into(),
                    other => pretty_provider(other),
                }
            } else {
                let hn = harness_name(harness);
                if hn.is_empty() { "Other".into() } else { hn.into() }
            }
        }
        other => pretty_provider(other),
    }
}
fn model_source_line(models: &[Value]) -> String {
    let sources: Vec<&str> = models.iter().filter_map(|m| m.get("source").and_then(|v| v.as_str())).collect();
    if sources.is_empty() { return String::new(); }
    if sources.iter().any(|s| s.starts_with("live:")) {
        let extra = if sources.iter().any(|s| s.contains("models.dev")) { " · models.dev metadata" }
            else if sources.iter().any(|s| s.contains("app-server")) { " · Codex app-server" }
            else if sources.iter().any(|s| s.contains("pi --list-models")) { " · pi --list-models" }
            else if sources.iter().any(|s| s.contains("opencode models")) { " · opencode models" }
            else if sources.iter().any(|s| s.contains("acp")) { " · ACP session/new" }
            else { "" };
        format!("live{extra}")
    } else if sources.iter().all(|s| s.starts_with("curated")) {
        "curated fallback".into()
    } else {
        sources[0].to_string()
    }
}
fn model_meta(m: &serde_json::Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(c) = m.get("context_window").and_then(|v| v.as_u64()).filter(|v| *v > 0) { parts.push(format!("{} ctx", compact_context(c))); }
    if let Some(o) = m.get("max_output").and_then(|v| v.as_u64()).filter(|v| *v > 0) { parts.push(format!("{} out", compact_context(o))); }
    if m.get("reasoning_efforts").and_then(|v| v.as_array()).map(|a| a.len() > 1).unwrap_or(false) {
        parts.push("thinking".into());
    }
    if parts.is_empty() {
        let id = m.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let desc = m.get("description").and_then(|v| v.as_str()).unwrap_or("");
        if !desc.is_empty() { desc.chars().take(70).collect() } else { id.to_string() }
    } else {
        parts.join(" · ")
    }
}
fn harness_auth_parts(h: &Value) -> (bool, String, String, String) {
    let installed = h.get("installed").and_then(|v| v.as_bool()).unwrap_or(false);
    let auth = h.get("auth");
    let signed_in = auth.and_then(|a| a.get("signed_in")).and_then(|v| v.as_bool()).unwrap_or(false);
    let status = auth.and_then(|a| a.get("status")).and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
    let account = auth.and_then(|a| a.get("email")).and_then(|v| v.as_str()).filter(|s| !s.is_empty())
        .or_else(|| auth.and_then(|a| a.get("account")).and_then(|v| v.as_str()))
        .unwrap_or("").to_string();
    let label = if signed_in {
        if account.is_empty() { "Signed in".to_string() } else { format!("Signed in · {account}") }
    } else if installed { "Signed out".to_string() } else { "Not installed".to_string() };
    (signed_in, status, account, label)
}
fn harness_row(h: &serde_json::Value, active: bool, flow_active: bool) -> HarnessRow {
    let id = h.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let name = h.get("name").and_then(|v| v.as_str()).unwrap_or("?");
    let auth = h.get("auth");
    let signed_in = auth.and_then(|a| a.get("signed_in")).and_then(|v| v.as_bool()).unwrap_or(false);
    let email = auth.and_then(|a| a.get("email")).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string());
    let account = email.or_else(|| auth.and_then(|a| a.get("account")).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string())).unwrap_or_default();
    let auth_status = auth.and_then(|a| a.get("status")).and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
    let description = h.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string();
    HarnessRow {
        id: id.into(),
        name: name.into(),
        installed: h.get("installed").and_then(|v| v.as_bool()).unwrap_or(false),
        version: h.get("version").and_then(|v| v.as_str()).unwrap_or("").into(),
        latest: h.get("latest_version").and_then(|v| v.as_str()).unwrap_or("").into(),
        update: h.get("update_available").and_then(|v| v.as_bool()).unwrap_or(false),
        source: h.get("source").and_then(|v| v.as_str()).unwrap_or("").into(),
        active,
        installable: h.get("installable").and_then(|v| v.as_bool()).unwrap_or(false),
        brand: brand_color(id),
        initial: name.chars().find(|c| c.is_alphabetic()).map(|c| c.to_uppercase().collect::<String>()).unwrap_or_else(|| "?".into()).into(),
        icon: harness_icon(id).into(),
        signed_in,
        auth_status: auth_status.into(),
        account: account.into(),
        description: description.into(),
        flow_active,
    }
}
fn model_row(m: &serde_json::Value, favorite: bool) -> ModelRow {
    let id = m.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let name = m.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let label = if name.trim().is_empty() || name == id { pretty_model(id) } else { name.to_string() };
    let effort_count = m.get("reasoning_efforts").and_then(|v| v.as_array()).map(|a| a.len() as i32).unwrap_or(0);
    ModelRow {
        id: id.into(),
        harness: m.get("harness_id").and_then(|v| v.as_str()).unwrap_or("").into(),
        source: m.get("source").and_then(|v| v.as_str()).unwrap_or("").into(),
        is_free: m.get("is_free").and_then(|v| v.as_bool()).unwrap_or(false),
        label: label.into(),
        meta: model_meta(m).into(),
        effort_count,
        vision: m.get("vision").and_then(|v| v.as_bool()).unwrap_or(false),
        is_default: m.get("is_default").and_then(|v| v.as_bool()).unwrap_or(false),
        favorite,
        description: m.get("description").and_then(|v| v.as_str()).unwrap_or("").into(),
        is_header: false,
    }
}
fn auth_method_rows(auth: &serde_json::Value) -> Vec<AuthMethodRow> {
    auth.get("methods").and_then(|v| v.as_array()).cloned().unwrap_or_default().iter().map(|m| {
        let kind = m.get("kind").and_then(|v| v.as_str()).unwrap_or("browser");
        AuthMethodRow {
            id: m.get("id").and_then(|v| v.as_str()).unwrap_or("").into(),
            label: m.get("label").and_then(|v| v.as_str()).unwrap_or("").into(),
            description: m.get("description").and_then(|v| v.as_str()).unwrap_or("").into(),
            kind: kind.into(),
            icon: auth_method_icon(kind).into(),
            requires_key: m.get("requires_key").and_then(|v| v.as_bool()).unwrap_or(false),
            target_required: m.get("target_required").and_then(|v| v.as_bool()).unwrap_or(false),
            default_target: m.get("default_target").and_then(|v| v.as_str()).unwrap_or("").into(),
            key_env: m.get("key_env").and_then(|v| v.as_str()).unwrap_or("").into(),
        }
    }).collect()
}
fn auth_account_label(auth: &serde_json::Value, installed: bool) -> String {
    let signed_in = auth.get("signed_in").and_then(|v| v.as_bool()).unwrap_or(false);
    if signed_in {
        let email = auth.get("email").and_then(|v| v.as_str()).unwrap_or("");
        let account = auth.get("account").and_then(|v| v.as_str()).unwrap_or("");
        let who = if !email.is_empty() { email } else { account };
        if who.is_empty() { "Signed in".into() } else { format!("Signed in · {who}") }
    } else if installed {
        let hint = auth.get("api_key_hint").and_then(|v| v.as_str()).unwrap_or("");
        if !hint.is_empty() { format!("Key saved {hint}") } else { "Signed out".into() }
    } else { "Not installed".into() }
}
/// Shared UI state between Slint callbacks (UI thread) and the background poll thread.
fn fav_key(harness: &str, id: &str) -> String { format!("{harness}::{id}") }
/// Effective effort levels for the selected model (empty = model exposes none).
fn efforts_for_model(model: Option<&Value>) -> (Vec<String>, bool, String) {
    let efforts: Vec<String> = model.and_then(|m| m.get("reasoning_efforts")).and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|s| s.as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
    let cfg = model.and_then(|m| m.get("reasoning_effort_configurable")).and_then(|v| v.as_bool())
        .unwrap_or_else(|| efforts.len() > 1);
    let default_eff = model.and_then(|m| m.get("default_reasoning_effort")).and_then(|v| v.as_str()).unwrap_or("medium").to_string();
    if efforts.is_empty() {
        if model.is_none() || cfg { (vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()], true, default_eff) }
        else { (Vec::new(), false, default_eff) }
    } else {
        let configurable = cfg && model.and_then(|m| m.get("reasoning_efforts")).and_then(|v| v.as_array()).map(|a| a.len() > 1).unwrap_or(true);
        (efforts, configurable, default_eff)
    }
}
#[derive(Default)]
struct UiShared {
    auth_open: bool,
    auth_harness: String,
    agent_panel_open: bool,
    profile_dirty: bool,
    file_dirty: bool,
    last_selected: String,
    ov_harness: String,
    ov_model: String,
    ov_effort: String,
    models_override: Option<(String, Vec<Value>)>,
    models_loading: bool,
    models_loading_harness: String,
}
fn favorites_file() -> std::path::PathBuf { ob_core::data_dir().join("model-favorites.json") }
fn load_favorites() -> HashSet<String> {
    std::fs::read_to_string(favorites_file()).ok()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .map(|v| v.into_iter().collect()).unwrap_or_default()
}
fn save_favorites(set: &HashSet<String>) {
    let _ = std::fs::create_dir_all(ob_core::data_dir());
    let mut v: Vec<String> = set.iter().cloned().collect();
    v.sort();
    if let Some(parent) = favorites_file().parent() {
        let tmp = parent.join("model-favorites.json.tmp");
        if std::fs::write(&tmp, serde_json::to_vec_pretty(&v).unwrap_or_default()).is_ok() { let _ = std::fs::rename(&tmp, favorites_file()); }
    }
}
async fn resolve_selected_agent(client: &Client) -> String {
    let sel = std::fs::read_to_string(ob_core::data_dir().join("selected-agent.txt"))
        .map(|s| s.trim().to_string()).unwrap_or_default();
    if !sel.is_empty() { return sel; }
    let agents = client.get("/api/agents").await.and_then(|v| v.as_array().cloned()).unwrap_or_default();
    agents.first().and_then(|a| a.get("id")).and_then(|i| i.as_str()).unwrap_or("").to_string()
}
fn spawn_client<F, Fut>(f: F)
where
    F: FnOnce(Client) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
            let client = current_client();
            rt.block_on(f(client));
        }
    });
}
fn truncate_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n).collect::<String>()) }
}
fn flash_status(ui_w: &slint::Weak<MainWindow>, msg: String) {
    STATUS_UNTIL.store(now_ms() + 4500, Ordering::SeqCst);
    let ui_c = ui_w.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(u) = ui_c.upgrade() { u.set_status_line(msg.into()); }
    });
}
fn show_auth_error(ui_w: &slint::Weak<MainWindow>, msg: String) {
    let ui_c = ui_w.clone(); let m = msg.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(u) = ui_c.upgrade() { u.set_auth_local_error(m.into()); }
    });
    flash_status(ui_w, msg);
}

const CS: f64 = 40.0; // bot radius px in 120px box (body ≈67% like bloub viewBox)
const CX: f64 = 60.0;
const CY: f64 = 60.0;

fn hex_rgb(hex: &str) -> (u8, u8, u8) {
    let h = hex.trim_start_matches('#');
    let v = u64::from_str_radix(if h.len() >= 6 { &h[..6] } else { "0a0a0c" }, 16).unwrap_or(0x0a0a0c);
    (((v >> 16) & 255) as u8, ((v >> 8) & 255) as u8, (v & 255) as u8)
}
fn mix(hex: &str, other: (u8, u8, u8), t: f64) -> slint::Color {
    let (r, g, b) = hex_rgb(hex);
    let m = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * t).round() as u8;
    slint::Color::from_rgb_u8(m(r, other.0), m(g, other.1), m(b, other.2))
}
fn luminance(hex: &str) -> f64 {
    let (r, g, b) = hex_rgb(hex);
    (0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64) / 255.0
}

fn stadium_points(w: f64, h: f64, tilt_deg: f64) -> Vec<(f64, f64)> {
    // vertical capsule outline, unit space, 24 samples
    let hw = (w / 2.0).max(0.005); let hh = (h / 2.0).max(0.005);
    let r = hw.min(hh);
    let tilt = tilt_deg.to_radians();
    let (ct, st) = (tilt.cos(), tilt.sin());
    let mut pts = Vec::new();
    let arc = |pts: &mut Vec<(f64, f64)>, cx: f64, cy: f64, a0: f64, a1: f64, n: usize| {
        for i in 0..n {
            let a = a0 + (a1 - a0) * i as f64 / n as f64;
            let (x, y) = (cx + a.cos() * r, cy + a.sin() * r);
            pts.push((x * ct - y * st, x * st + y * ct));
        }
    };
    arc(&mut pts, 0.0, -hh + r, std::f64::consts::PI, 2.0 * std::f64::consts::PI, 7); // top semicircle (y-down, bulges up)
    arc(&mut pts, 0.0, hh - r, 0.0, std::f64::consts::PI, 7);
    let _ = hw;
    // add side midpoints for smoother Catmull-Rom
    pts
}

fn eye_path(pose: &Pose, idx: usize, gaze: Gaze, live: &Liveliness, wander_t: f64) -> String { eye_path_scaled(pose, idx, gaze, live, wander_t, 1.0) }
fn eye_path_scaled(pose: &Pose, idx: usize, gaze: Gaze, live: &Liveliness, wander_t: f64, scale_mul: f64) -> String {
    let eyes = eye_poses(gaze, pose.split);
    let ep = eyes[idx];
    let cfg = pose.eyes[idx];
    // PlushBot felt eyes are larger/rounder than the SVG capsules (orig. screenshot): scale up.
    let local = stadium_points(cfg.w * 1.35 * scale_mul, cfg.h * 1.35 * scale_mul, cfg.tilt);
    let lid = blink_scale(live.lid) * lerp(0.25, 1.0, cfg.open);
    let pts: Vec<(f64, f64)> = local.iter().map(|&(x, y)| {
        // tangent frame projection
        let tx = ep.a * x + ep.c * y;
        let mut ty = ep.b * x + ep.d * y;
        ty *= lid; // vertical crush in screen space (blink/open)
        // PlushBot felt anchors eyes at 35.6%/64.4% x, 48.1% y of the body:
        // blend spherical-gaze position toward the felt anchor (keeps wander life).
        let anchor_x = if idx == 0 { -0.288 } else { 0.288 };
        let anchor_y = -0.038;
        let ex = ep.x + (anchor_x - ep.x) * 0.7;
        let ey = ep.y + (anchor_y - ep.y) * 0.7;
        let sx = CX + (ex + tx + pose.off_x + live.drift_x) * CS;
        let sy = CY + (ey + ty + pose.off_y + live.drift_y) * CS * live.breath;
        (sx, sy)
    }).collect();
    let _ = wander_t;
    closed_path(&pts)
}

fn circle_path(cx: f64, cy: f64, r: f64) -> String {
    let pts: Vec<(f64, f64)> = (0..12).map(|i| {
        let a = i as f64 / 12.0 * TAU;
        (cx + a.cos() * r, cy + a.sin() * r)
    }).collect();
    closed_path(&pts)
}

struct BotState {
    shape: String,
    expr_id: String,
    color: String,
    mood: Mood,
    hover_idx: usize,
    hover_until: f64,
    started: Instant,
    // smooth pose interpolation
    cur_sil: Option<Silhouette>,
    cur_gaze: Gaze,
    cur_split: f64,
    cur_eyes: [EyeCfg; 2],
    cur_eye_alpha: f64,
    dots: Vec<(f64, f64, f64, f64)>,
    notif: Option<(f64, f64, f64, f64)>,
    rings_extra: bool,
    style: String, // "classic" | "felt" (exact OpenBot plush approximation)
    // dictation DotScope lives here so the 80fps render timer can step it
    // (previously stepped at poll rate ~0.9s = visibly steppy animation)
    scope: DotScope,
    sim_phase: f64,
}

impl BotState {
    fn new() -> Self {
        Self { shape: "cercle".into(), expr_id: "neutre".into(), color: "#3b93f0".into(), mood: Mood::Idle,
            hover_idx: 0, hover_until: 0.0, started: Instant::now(), cur_sil: None, cur_gaze: REST_GAZE,
            cur_split: EYE_SPLIT, cur_eyes: pair0(), cur_eye_alpha: 1.0, dots: vec![], notif: None, rings_extra: false, style: "classic".into(),
            scope: DotScope::new(), sim_phase: 0.0 }
    }
    fn t(&self) -> f64 { self.started.elapsed().as_secs_f64() }

    fn render(&mut self, ui: &MainWindow) {
        let t = self.t();
        let hover_faces = ["贈", "surpris", "excite", "attentif", "curieux"];
        let _ = hover_faces;
        let (state, expr_override, rings, breathe) = self.mood.presentation();
        // plush mapping (AgentAvatar PLUSH_MOODS): working/connecting -> thinking dots
        let (state, expr_id): (&str, String) = if t < self.hover_until {
            let faces = ["wink", "surpris", "excite", "attentif", "curieux"];
            let f = faces[self.hover_idx % faces.len()];
            if f == "wink" { ("wink", self.expr_id.clone()) } else { ("idle", f.to_string()) }
        } else {
            match self.mood {
                Mood::Working | Mood::Connecting => ("thinking", "attentif".into()),
                Mood::Waiting => ("notify", "curieux".into()),
                Mood::Failed => ("idle", "triste".into()),
                Mood::Responded => ("idle", "heureux".into()),
                Mood::Asleep => ("idle", "somnolent".into()),
                Mood::Listening => ("listening", "attentif".into()),
                Mood::Idle => ("idle", self.expr_id.clone()),
            }
        };
        let expr = expression(&expr_id);
        let target = state_pose(state, t, &self.shape, &expr);
        let live = liveliness(t, 1.0, true, true);
        let gaze_t = Gaze { yaw: target.gaze.yaw + live.d_yaw, pitch: target.gaze.pitch + live.d_pitch, roll: target.gaze.roll + live.d_roll };

        // ease current -> target (morph smoothing, ~bloub morph durations)
        let k = 1.0 - (-0.016 * 7.0f64).exp();
        match &self.cur_sil {
            None => { self.cur_sil = Some(target.sil.clone()); self.cur_gaze = gaze_t; self.cur_split = target.split; self.cur_eyes = target.eyes; self.cur_eye_alpha = target.eye_alpha; }
            Some(cur) => {
                self.cur_sil = Some(blend_sil(cur, &target.sil, k));
                self.cur_gaze = Gaze { yaw: lerp(self.cur_gaze.yaw, gaze_t.yaw, k), pitch: lerp(self.cur_gaze.pitch, gaze_t.pitch, k), roll: lerp(self.cur_gaze.roll, gaze_t.roll, k) };
                self.cur_split = lerp(self.cur_split, target.split, k);
                for i in 0..2 {
                    self.cur_eyes[i].w = lerp(self.cur_eyes[i].w, target.eyes[i].w, k);
                    self.cur_eyes[i].h = lerp(self.cur_eyes[i].h, target.eyes[i].h, k);
                    self.cur_eyes[i].tilt = lerp(self.cur_eyes[i].tilt, target.eyes[i].tilt, k);
                    self.cur_eyes[i].open = lerp(self.cur_eyes[i].open, target.eyes[i].open, k);
                }
                self.cur_eye_alpha = lerp(self.cur_eye_alpha, target.eye_alpha, k * 1.6);
            }
        }
        self.dots = target.dots.clone();
        self.notif = target.notif;
        self.rings_extra = rings;

        let sil = self.cur_sil.clone().unwrap();
        let breathing = 1.0 + breathe * (t * TAU / 3.2).sin() * 0.5;
        let mut scaled = sil.clone();
        scaled.sx *= breathing; scaled.sy *= breathing * (0.995 + 0.005 * (t / 3.4 * TAU).sin());
        let body_pts = to_points(&scaled, CS).iter().map(|&(x, y)| (x + CX, y + CY)).collect::<Vec<_>>();
        ui.set_bot_body_path(closed_path(&body_pts).into());
        // fuzzy halo: two slightly larger copies (felt rim) as one subpath pair
        {
            let mut halo = String::new();
            let halo_scales: [f64; 2] = if self.style == "felt" { [1.05, 1.10] } else { [1.03, 1.07] };
            for s in halo_scales {
                let pts = to_points(&scaled, CS * s).iter().map(|&(x, y)| (x + CX, y + CY)).collect::<Vec<_>>();
                halo.push_str(&closed_path(&pts)); halo.push(' ');
            }
            ui.set_bot_halo_path(halo.into());
        }
        // bottom shade: smaller copy toward down-right (soft depth, no hard crescent)
        let mut shade = sil.clone(); shade.sx *= 0.9; shade.sy *= 0.9; shade.cx += 0.08; shade.cy += 0.12;
        let shade_pts = to_points(&shade, CS).iter().map(|&(x, y)| (x + CX, y + CY)).collect::<Vec<_>>();
        ui.set_bot_shade_path(closed_path(&shade_pts).into());
        // felt fibers: short strokes inside the silhouette (deterministic per shape+color)
        {
            let mut seed: u32 = 0x5eed;
            for b in self.shape.bytes().chain(self.color.bytes()) { seed = seed.wrapping_mul(31).wrapping_add(b as u32); }
            let mut rng = Rng(seed);
            let (mut fl, mut fd) = (String::new(), String::new());
            let fiber_n = if self.style == "felt" { 420 } else { 240 };
            for _ in 0..fiber_n {
                let ai = (rng.next() * 64.0) as usize % 64;
                let ang = ai as f64 / 64.0 * TAU;
                let rr = sil.radii[ai] * (rng.next().sqrt() * 0.88);
                let (px, py) = (CX + ang.cos() * rr * CS, CY + ang.sin() * rr * CS);
                let dir = rng.next() * TAU;
                let len = (0.04 + rng.next() * 0.06) * CS;
                let seg = format!("M{:.1} {:.1}L{:.1} {:.1} ", px, py, px + dir.cos() * len, py + dir.sin() * len);
                if rng.next() < 0.5 { fl.push_str(&seg); } else { fd.push_str(&seg); }
            }
            ui.set_bot_fibers_light_path(fl.into());
            ui.set_bot_fibers_dark_path(fd.into());
        }
        // light layer: same silhouette scaled .9 toward light (-x,-y), soft alpha in .slint
        let mut hi = sil.clone(); hi.sx *= 0.9; hi.sy *= 0.9; hi.cx -= 0.08; hi.cy -= 0.10;
        let hi_pts = to_points(&hi, CS).iter().map(|&(x, y)| (x + CX, y + CY)).collect::<Vec<_>>();
        ui.set_bot_hi_path(closed_path(&hi_pts).into());
        // specular ellipse up-left
        let spec_pts: Vec<(f64, f64)> = (0..16).map(|i| {
            let a = i as f64 / 16.0 * TAU - 0.5;
            (CX - 0.42 * CS + a.cos() * 0.20 * CS, CY - 0.52 * CS + a.sin() * 0.11 * CS)
        }).collect();
        ui.set_bot_spec_path(closed_path(&spec_pts).into());
        // eyes from smoothed pose
        let mut pose_now = target.clone();
        pose_now.split = self.cur_split; pose_now.eyes = self.cur_eyes;
        let eye_mul = if self.style == "felt" { 1.15 } else { 1.0 };
        ui.set_bot_eye1_path(eye_path_scaled(&pose_now, 0, self.cur_gaze, &live, t, eye_mul).into());
        ui.set_bot_eye2_path(eye_path_scaled(&pose_now, 1, self.cur_gaze, &live, t, eye_mul).into());
        {
            let h1 = eye_path_scaled(&pose_now, 0, self.cur_gaze, &live, t, if self.style == "felt" { 1.30 } else { 1.18 });
            let h2 = eye_path_scaled(&pose_now, 1, self.cur_gaze, &live, t, if self.style == "felt" { 1.30 } else { 1.18 });
            ui.set_bot_eye_halo_path(format!("{h1} {h2}").into());
        }
        if std::env::var("BOT_DEBUG").is_ok() && (t * 60.0) as u64 % 60 == 0 {
            eprintln!("BOTDBG body={:.80} eye1={:.80} eye2={:.80} color={} expr={} mood={:?}", ui.get_bot_body_path(), ui.get_bot_eye1_path(), ui.get_bot_eye2_path(), ui.get_bot_color(), self.expr_id, self.mood);
        }
        ui.set_bot_eye_alpha(self.cur_eye_alpha as f32);
        // dots (thinking/sleep)
        let mut dot_path = String::new();
        for &(x, y, r, _o) in &self.dots {
            dot_path.push_str(&circle_path(CX + x * CS, CY + y * CS, r * CS));
            dot_path.push(' ');
        }
        ui.set_bot_dot_path(dot_path.into());
        // notif badge
        let notif_path = match self.notif {
            Some((x, y, r, _)) => circle_path(CX + x * CS, CY + y * CS, r * CS),
            None => String::new(),
        };
        ui.set_bot_notif_path(notif_path.into());
        ui.set_bot_rings(rings || self.rings_extra);
        // colours (felt style: pastel-shifted like the plush tint ramp)
        let felt = self.style == "felt";
        let eff_color: String = if felt {
            let (r, g, b) = hex_rgb(&self.color);
            let m = |v: u8| (v as f64 + (255.0 - v as f64) * 0.15).round() as u8;
            format!("#{:02x}{:02x}{:02x}", m(r), m(g), m(b))
        } else { self.color.clone() };
        ui.set_bot_color(slint::Color::from_rgb_u8(hex_rgb(&eff_color).0, hex_rgb(&eff_color).1, hex_rgb(&eff_color).2));
        ui.set_bot_light(mix(&eff_color, (255, 255, 255), 0.45));
        ui.set_bot_dark(mix(&eff_color, (0, 0, 0), 0.55));
        ui.set_bot_halo_alpha(if felt { 0.30 } else { 0.16 });
        ui.set_bot_fibers_alpha(if felt { 0.22 } else { 0.10 });
        // Felt (exact-OpenBot plush): cream eye inserts on any body colour,
        // matching the original felt bot. Classic Bloub: contrast by luminance.
        let eye_col = if felt || luminance(&eff_color) <= 0.55 { slint::Color::from_rgb_u8(0xf1, 0xef, 0xe9) } else { slint::Color::from_rgb_u8(0x10, 0x10, 0x14) };
        ui.set_bot_eye_color(eye_col);
    }
}

/// Shared always-on mic state (feature `stt-live`): poll loop reads level/partial.
#[derive(Default)]
pub struct MicState {
    pub listening: bool,
    pub level: f32,
    pub partial: String,
    pub thread_started: bool,
}
pub type SharedMic = Arc<std::sync::Mutex<MicState>>;

#[cfg(feature = "stt-live")]
fn spawn_mic_thread(mic: SharedMic) -> bool {
    use ob_stt::Transcriber;
    let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
    if ob_stt::download::mic::spawn_mic(tx, Default::default()).is_err() {
        tracing::warn!("desktop mic capture failed to start (no input device?)");
        return false;
    }
    // Honour the Settings-selected STT model instead of hardcoding Nano.
    let model_id = ob_core::Config::load_or_default().stt_model;
    let engine_dir = ob_stt::download::dir_for_model(&model_id);
    std::thread::spawn(move || {
        let mut seg = ob_stt::SpeechSegmenter::new(Default::default());
        let mut engine = ob_stt::CohereEngine::new(engine_dir);
        let mut acc = String::new();
        while let Ok(chunk) = rx.recv() {
            let listening = mic.lock().map(|m| m.listening).unwrap_or(false);
            if !listening { continue; }
            for ev in seg.push(&chunk) {
                match ev {
                    ob_stt::VadEvent::Level(lv, _) => {
                        if let Ok(mut m) = mic.lock() { m.level = lv; }
                    }
                    ob_stt::VadEvent::Segment(samples) => {
                        if let Ok(tr) = engine.transcribe_pcm16_16k(&samples) {
                            if !tr.text.is_empty() {
                                if !acc.is_empty() { acc.push(' '); }
                                acc.push_str(&tr.text);
                                if let Ok(mut m) = mic.lock() { m.partial = acc.clone(); }
                            }
                        }
                    }
                    ob_stt::VadEvent::Started => {}
                }
            }
        }
    });
    true
}


/// Notch / dynamic-island state machine (replicates upstream behaviour
/// observed live on OpenBot 0.88.0 + research-animations §A.5):
/// idle compact 268x32 with greeting emoji; hover +32/+8; badge modes expand
/// after 300ms hover (or click) to 420px; springs open k224/close k195 ζ1.
pub struct NotchState {
    pub mode: String,
    pub title: String,
    pub subtitle: String,
    pub ear_mood: String,
    pub greeting_on: bool, // Settings → Dynamic Island → Greeting
    pub w: f64, pub h: f64,
    pub vw: f64, pub vh: f64,
    pub hovered: bool,
    pub hover_since: Option<Instant>,
    pub leave_since: Option<Instant>,
    pub click_expanded: bool,
    pub center_x: i32,
    pub top_y: i32,
    pub positioned: bool,
    pub started: Instant,
    pub last_step: Instant,
}
impl Default for NotchState {
    fn default() -> Self {
        let now = Instant::now();
        Self { mode: "idle".into(), title: "OpenBot Alt".into(), subtitle: String::new(), ear_mood: String::new(), greeting_on: true,
            w: 268.0, h: 32.0, vw: 0.0, vh: 0.0, hovered: false, hover_since: None, leave_since: None,
            click_expanded: false, center_x: 0, top_y: 0, positioned: false, started: now, last_step: now }
    }
}

/// Pill silhouette with concave shoulder fillets (upstream dynamic-island.css):
/// body inset by `s`, square-ish top scoops, bottom radius `r`.
pub fn pill_path(w: f64, h: f64, s: f64, r: f64) -> String {
    let n = |v: f64| format!("{:.1}", v);
    let mut d = String::new();
    d.push_str(&format!("M0 0 Q{} 0 {} {} ", n(s), n(s), n(s)));
    d.push_str(&format!("L{} {} ", n(s), n(h - r)));
    d.push_str(&format!("Q{} {} {} {} ", n(s), n(h), n(s + r), n(h)));
    d.push_str(&format!("H{} ", n(w - s - r)));
    d.push_str(&format!("Q{} {} {} {} ", n(w - s), n(h), n(w - s), n(h - r)));
    d.push_str(&format!("L{} {} ", n(w - s), n(s)));
    d.push_str(&format!("Q{} 0 {} 0 Z", n(w - s), n(w)));
    d
}

/// Greeting emoji cycle (8s): wave in first ~3.5s, 3D flip (scaleY squash) at boundary.
pub fn greeting_at(t: f64) -> (String, f64, f64) {
    const EMOJIS: [&str; 4] = ["\u{270b}", "\u{263a}", "\u{2605}", "\u{2726}"]; // ✋ ☺ ★ ✦ (color emoji unsupported in Slint text here)
    let cycle = 8.0;
    let idx = ((t / cycle) as usize) % 4;
    let phase = t % cycle;
    let rot = if phase < 3.5 {
        18.0 * (2.0 * std::f64::consts::PI * 2.2 * phase).sin() * (-1.8 * phase).exp()
    } else { 0.0 };
    let (emoji, scale_y) = if phase > cycle - 0.45 {
        let p = (phase - (cycle - 0.45)) / 0.45;
        let e = if p < 0.5 { EMOJIS[idx] } else { EMOJIS[(idx + 1) % 4] };
        (e.to_string(), (p * std::f64::consts::PI).cos().abs().max(0.05))
    } else {
        (EMOJIS[idx].to_string(), 1.0)
    };
    (emoji, rot, scale_y)
}

impl NotchState {
    fn expanded(&self) -> bool {
        if self.click_expanded { return true; }
        if self.mode == "idle" || !self.hovered { return false; }
        self.hover_since.map(|t| t.elapsed() > std::time::Duration::from_millis(300)).unwrap_or(false)
    }
    fn target(&self) -> (f64, f64) {
        if self.expanded() { (420.0, 112.0) }
        else if self.hovered { (300.0, 40.0) }
        else { (268.0, 32.0) }
    }
    fn step(&mut self, notch: &NotchWindow) {
        let now = Instant::now();
        let mut dt = now.duration_since(self.last_step).as_secs_f64();
        self.last_step = now;
        if !(0.0..0.1).contains(&dt) { dt = 0.012; }
        let (tw, th) = self.target();
        // leave-collapse grace 100ms: if just left, hold expanded briefly
        let hold = self.leave_since.map(|t| t.elapsed() < std::time::Duration::from_millis(100)).unwrap_or(false);
        let (tw, th) = if hold && self.expanded() { (420.0, 112.0) } else { (tw, th) };
        for _ in 0..2 {
            let d = dt / 2.0;
            for (x, v, tgt) in [(&mut self.w, &mut self.vw, tw), (&mut self.h, &mut self.vh, th)] {
                let k = if tgt > *x { 224.0f64 } else { 195.0 };
                let a = k * (tgt - *x) - 2.0 * k.sqrt() * *v;
                *v += a * d;
                *x += *v * d;
            }
        }
        let prog = ((self.w - 268.0) / (420.0 - 268.0)).clamp(0.0, 1.0);
        let shoulder = 6.0 + (19.0 - 6.0) * prog;
        let radius = 14.0 + (24.0 - 14.0) * prog;
        notch.set_pill_path(pill_path(self.w, self.h, shoulder, radius).into());
        notch.set_notch_w(self.w as f32);
        notch.set_notch_h(self.h as f32);
        notch.set_expanded(self.expanded() || hold);
        notch.set_notch_title(self.title.clone().into());
        notch.set_subtitle(self.subtitle.clone().into());
        notch.set_ear_bot_mood(self.ear_mood.clone().into());
        // greeting (idle only) / badge (other modes)
        let t = self.started.elapsed().as_secs_f64();
        let idle = self.mode == "idle";
        notch.set_greeting_visible(idle && self.greeting_on);
        if idle {
            let (emoji, rot, sy) = greeting_at(t);
            notch.set_greeting(emoji.into());
            notch.set_greeting_rot(rot as f32);
            notch.set_greeting_scale_y(sy as f32);
        }
        let (badge_text, badge_col): (&str, slint::Color) = match self.mode.as_str() {
            "working" => ("working", slint::Color::from_rgb_u8(0x1e, 0x7a, 0x46)),
            "connecting" => ("connecting", slint::Color::from_rgb_u8(0x5b, 0x4b, 0xc7)),
            "failed" => ("!", slint::Color::from_rgb_u8(0xc0, 0x2b, 0x1e)),
            "waiting" => ("queued", slint::Color::from_rgb_u8(0x6b, 0x6b, 0x78)),
            "responded" => ("done", slint::Color::from_rgb_u8(0x1f, 0x5f, 0xb8)),
            "listening" => ("listening", slint::Color::from_rgb_u8(0xa8, 0x32, 0x63)),
            "asleep" => ("zzz", slint::Color::from_rgb_u8(0x4a, 0x4a, 0x55)),
            _ => ("", slint::Color::from_rgb_u8(0, 0, 0)),
        };
        notch.set_show_badge(!idle);
        notch.set_badge_text(badge_text.into());
        notch.set_badge_color(badge_col);
        notch.set_show_title(self.expanded() || hold || self.mode == "working");
        // window follows pill size, recentered on its centre x
        let sf = notch.window().scale_factor() as f64;
        notch.window().set_size(slint::PhysicalSize::new((self.w.max(1.0) * sf) as u32, (self.h.max(1.0) * sf) as u32));
        if !self.positioned {
            match screen_size() {
                Some((sw, _)) => { self.center_x = sw / 2; self.top_y = 0; }
                None => {
                    let pos = notch.window().position();
                    self.center_x = pos.x + (self.w * sf / 2.0) as i32;
                    self.top_y = pos.y;
                }
            }
            self.positioned = true;
        }
        notch.window().set_position(slint::PhysicalPosition::new(self.center_x - (self.w * sf / 2.0) as i32, self.top_y));
    }
}


/// Stateless bot paths for dock seats (same pose/mood mapping as the main bot).
fn seat_bot_paths(shape: &str, expr_id: &str, color_hex: &str, mood: Mood, t: f64) -> (String, String, String, slint::Color) {
    let (state, expr_forced): (&str, String) = match mood {
        Mood::Working | Mood::Connecting => ("thinking", "attentif".into()),
        Mood::Waiting => ("notify", "curieux".into()),
        Mood::Failed => ("idle", "triste".into()),
        Mood::Responded => ("idle", "heureux".into()),
        Mood::Asleep => ("idle", "somnolent".into()),
        Mood::Listening => ("listening", "attentif".into()),
        Mood::Idle => ("idle", expr_id.to_string()),
    };
    let expr = expression(&expr_forced);
    let pose = state_pose(state, t, shape, &expr);
    let live = liveliness(t, 1.0, true, true);
    let gaze = Gaze { yaw: pose.gaze.yaw + live.d_yaw, pitch: pose.gaze.pitch + live.d_pitch, roll: pose.gaze.roll + live.d_roll };
    let body_pts = to_points(&pose.sil, CS).iter().map(|&(x, y)| (x + CX, y + CY)).collect::<Vec<_>>();
    let body = closed_path(&body_pts);
    let e1 = eye_path(&pose, 0, gaze, &live, t);
    let e2 = eye_path(&pose, 1, gaze, &live, t);
    let eye_color = if luminance(color_hex) > 0.55 { slint::Color::from_rgb_u8(0x10, 0x10, 0x14) } else { slint::Color::from_rgb_u8(0xf1, 0xef, 0xe9) };
    (body, e1, e2, eye_color)
}

/// AgentDock state: seats column (all bots) + slide-out panel with neck.
#[derive(Default)]
pub struct DockState {
    pub open_id: Option<String>,
    pub open_index: usize,
    pub seat_count: usize,
    pub hovered: bool,
    pub tuck_enabled: bool, // Settings → Agent dock → Hide when not in use
    pub w: f64,
    pub h: f64,
}
impl DockState {
    fn step(&mut self, dock: &DockWindow) {
        let n = self.seat_count.max(1);
        let seats_h = ((n.min(8) + 1) as f64) * 54.0 + 20.0;
        let collapsed = self.tuck_enabled && self.open_id.is_none() && !self.hovered;
        let (tw, th) = if self.open_id.is_some() { (502.0, 640.0) } else { (64.0, seats_h) };
        dock.set_dock_shift(if collapsed { 46.0 } else { 0.0 });
        if self.w == 0.0 { self.w = tw; self.h = th; }
        let k = 1.0 - (-0.012 * 10.0f64).exp();
        self.w += (tw - self.w) * k;
        self.h += (th - self.h) * k;
        let sf = dock.window().scale_factor() as f64;
        dock.window().set_size(slint::PhysicalSize::new((self.w.max(1.0) * sf) as u32, (self.h.max(1.0) * sf) as u32));
        if let Some((sw, sh)) = screen_size() {
            dock.window().set_position(slint::PhysicalPosition::new(sw - (self.w * sf) as i32, ((sh as f64 - self.h * sf) / 2.0).max(0.0) as i32));
        }
        if self.open_id.is_some() {
            // neck: panel (380 wide, left-aligned in 502 window with 40px slack/2)
            // seats column starts x=398; selected seat centre y:
            let total = (n.min(8) + 1) as f64 * 54.0;
            let cy = 320.0 - total / 2.0 + 27.0 + self.open_index as f64 * 54.0;
            let neck = format!(
                "M380 {0} Q418 {1} 438 {2} L438 {3} Q418 {4} 380 {5} Z",
                (cy - 15.0), (cy - 13.0), (cy - 9.0), (cy + 9.0), (cy + 13.0), (cy + 15.0)
            );
            dock.set_neck_path(neck.into());
        }
    }
}


/// Primary display size in physical px (Linux: xdotool; cached).
fn screen_size() -> Option<(i32, i32)> {
    static CACHE: std::sync::OnceLock<Option<(i32, i32)>> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        let out = std::process::Command::new("xdotool").arg("getdisplaygeometry").output().ok()?;
        let s = String::from_utf8_lossy(&out.stdout);
        let mut it = s.split_whitespace();
        let w: i32 = it.next()?.parse().ok()?;
        let h: i32 = it.next()?.parse().ok()?;
        Some((w, h))
    })
}

fn pair0() -> [EyeCfg; 2] { [EyeCfg::new(EYE_W, EYE_H), EyeCfg::new(EYE_W, EYE_H)] }

// ---------- daemon client (polling; WS push for deltas is a follow-up) ----------

struct Client { base: String, token: String, http: reqwest::Client }
impl Client {
    fn token_file() -> std::path::PathBuf { ob_core::data_dir().join("gui-token.txt") }
    fn load_token() -> String { std::fs::read_to_string(Self::token_file()).unwrap_or_default().trim().to_string() }
    fn save_token(t: &str) { let _ = std::fs::create_dir_all(ob_core::data_dir()); let _ = std::fs::write(Self::token_file(), t); }
    async fn get(&self, path: &str) -> Option<Value> {
        self.http.get(format!("{}{path}", self.base)).bearer_auth(&self.token).send().await.ok()?.json().await.ok()
    }
    async fn post(&self, path: &str, body: Value) -> Option<Value> {
        self.http.post(format!("{}{path}", self.base)).bearer_auth(&self.token).json(&body).send().await.ok()?.json().await.ok()
    }
    async fn put(&self, path: &str, body: Value) -> Option<Value> {
        self.http.put(format!("{}{path}", self.base)).bearer_auth(&self.token).json(&body).send().await.ok()?.json().await.ok()
    }
    async fn post_raw_auth(&self, path: &str, body: Value) -> Option<Vec<u8>> {
        let resp = self.http.post(format!("{}{path}", self.base)).bearer_auth(&self.token).json(&body).send().await.ok()?;
        if !resp.status().is_success() { return None; }
        resp.bytes().await.ok().map(|b| b.to_vec())
    }
    async fn post_raw(&self, path: &str, body: Value) -> Option<Value> {
        self.http.post(format!("{}{path}", self.base)).json(&body).send().await.ok()?.json().await.ok()
    }
    async fn delete(&self, path: &str) -> bool {
        self.http.delete(format!("{}{path}", self.base)).bearer_auth(&self.token).send().await.map(|r| r.status().is_success()).unwrap_or(false)
    }
}

/// Client for the currently selected server (localhost, or the Cloudflare/
/// Tailscale URL chosen in the sidebar). Every write path must go through
/// this — previously all writes hardcoded 127.0.0.1, so switching servers
/// changed only what you saw, not where actions went.
fn current_client() -> Client {
    let base = std::fs::read_to_string(ob_core::data_dir().join("selected-base.txt"))
        .map(|s| s.trim().to_string()).ok().filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("http://127.0.0.1:{}", DEFAULT_PORT));
    Client { base, token: Client::load_token(), http: reqwest::Client::new() }
}

/// Write WAV bytes to a temp file and play via paplay/aplay if available.
/// Returns a human status line for the UI.
fn play_wav(bytes: &[u8], name: &str) -> String {
    let path = std::env::temp_dir().join(name);
    if std::fs::write(&path, bytes).is_err() { return "TTS failed to write audio file".into(); }
    let played = std::process::Command::new("paplay").arg(&path).status().map(|s| s.success()).unwrap_or(false)
        || std::process::Command::new("aplay").arg(&path).status().map(|s| s.success()).unwrap_or(false);
    if played { "Playing ✓".to_string() } else { format!("Audio saved to {} (no player found: paplay/aplay)", path.display()) }
}

/// Copy text to the system clipboard via wl-copy / xclip / xsel (first found).
fn copy_to_clipboard(text: &str) -> bool {
    use std::io::Write as _;
    for (bin, args) in [("wl-copy", vec![] as Vec<&str>), ("xclip", vec!["-selection", "clipboard"]), ("xsel", vec!["--clipboard", "--input"])] {
        let mut cmd = std::process::Command::new(bin);
        cmd.args(&args).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        if let Ok(mut child) = cmd.spawn() {
            let mut stdin = child.stdin.take().unwrap();
            if stdin.write_all(text.as_bytes()).is_ok() && child.wait().map(|s| s.success()).unwrap_or(false) { return true; }
        }
    }
    false
}

/// Render a pairing payload as a Slint Path (QR modules as 1x1 rects).
/// Returns (commands, viewbox_w, viewbox_h); zeros when QR encode fails.
fn qr_render(payload: &str) -> (String, i32, i32) {
    let Ok(qr) = qrcode::QrCode::new(payload.as_bytes()) else { return (String::new(), 0, 0) };
    let img = qr.render::<qrcode::render::unicode::Dense1x2>().quiet_zone(true).build();
    let rows: Vec<&str> = img.lines().collect();
    let w = rows.first().map(|r| r.chars().count()).unwrap_or(0) as i32;
    let h = (rows.len() * 2) as i32;
    let mut cmds = String::new();
    for (y, row) in rows.iter().enumerate() {
        for (x, ch) in row.chars().enumerate() {
            let (top, bottom) = match ch { '█' => (true, true), '▀' => (true, false), '▄' => (false, true), _ => (false, false) };
            if top { cmds.push_str(&format!("M{x},{}h1v1h-1Z", y * 2)); }
            if bottom { cmds.push_str(&format!("M{x},{}h1v1h-1Z", y * 2 + 1)); }
        }
    }
    (cmds, w, h)
}

async fn ensure_daemon() -> String {
    let base = format!("http://127.0.0.1:{}", DEFAULT_PORT);
    let http = reqwest::Client::new();
    if http.get(format!("{base}/health")).send().await.map(|r| r.status().is_success()).unwrap_or(false) {
        return base;
    }
    // spawn sibling openbotd (release layout) or PATH
    let exe = std::env::current_exe().unwrap_or_default();
    let sibling = exe.parent().map(|p| p.join("openbotd"));
    let bin = sibling.filter(|p| p.exists());
    let spawned = match bin {
        Some(p) => std::process::Command::new(p).spawn(),
        None => std::process::Command::new("openbotd").spawn(),
    };
    if spawned.is_ok() {
        for _ in 0..20 {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            if http.get(format!("{base}/health")).send().await.map(|r| r.status().is_success()).unwrap_or(false) { break; }
        }
    }
    base
}

fn main() {
    let _ = tracing_subscriber::fmt().with_env_filter("info").try_init().map_err(|_| ());
    // Skia renderer (same class of rasteriser as the original OpenBot's Skia
    // compositing): best text and vector antialiasing. Falls back to the
    // default renderer if Skia isn't available.
    let renderer = std::env::var("OPENBOT_RENDERER").unwrap_or_else(|_| "skia".into());
    let _ = slint::BackendSelector::new().renderer_name(renderer).select();
    // Single-instance guard (held for process lifetime).
    let _gui_lock = match ob_core::instance_lock("gui") {
        Some(f) => f,
        None => { eprintln!("openbot-gui: another instance is already running"); return; }
    };
    // NOTE: GUI uses slint + tokio runtime on a worker thread for HTTP.
    let ui = MainWindow::new().expect("main window");
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    if let Ok(sec) = std::env::var("OPENBOT_GUI_SECTION") {
        ui.set_page("settings".into());
        ui.set_settings_section(if sec == "stt" || sec == "tts" { "voice".into() } else { sec.into() });
    }
    let boot_cfg = ob_core::Config::load_or_default();
    let keep_bg = boot_cfg.keep_running_in_background;
    let show_tray = boot_cfg.show_tray;
    let notch = NotchWindow::new().expect("notch window");
    notch.show().expect("notch show");
    let notch_state = Arc::new(std::sync::Mutex::new(NotchState::default()));
    notch.window().set_size(slint::PhysicalSize::new(268, 32));
    {
        let ui_w = ui.as_weak();
        notch.on_notch_open_chat(move || {
            if let Some(u) = ui_w.upgrade() { let _ = u.show(); u.set_page("chat".into()); }
        });
    }
    {
        let ns = notch_state.clone();
        notch.on_notch_hover(move |h| {
            let mut s = ns.lock().unwrap();
            s.hovered = h;
            if h { s.hover_since = Some(Instant::now()); s.leave_since = None; }
            else { s.leave_since = Some(Instant::now()); }
        });
    }
    {
        let ns = notch_state.clone();
        notch.on_clicked(move || {
            let mut s = ns.lock().unwrap();
            s.click_expanded = !s.click_expanded;
        });
    }
    // AgentDock side window: all agent bots as seats (tucked by default).
    let dock = DockWindow::new().expect("dock window");
    dock.show().expect("dock show");
    let dock_state = Arc::new(std::sync::Mutex::new(DockState::default()));
    dock.window().set_size(slint::PhysicalSize::new(20, 240));
    {
        let ds = dock_state.clone();
        dock.on_seat_clicked(move |id| {
            let mut s = ds.lock().unwrap();
            if s.open_id.as_deref() == Some(id.as_str()) { s.open_id = None; } else { s.open_id = Some(id.to_string()); }
        });
    }
    {
        let ds = dock_state.clone();
        dock.on_dock_hover(move |h| { ds.lock().unwrap().hovered = h; });
    }
    {
        let ds = dock_state.clone();
        dock.on_panel_close(move || { ds.lock().unwrap().open_id = None; });
    }
    {
        let ui_w = ui.as_weak();
        dock.on_add_clicked(move || {
            if let Some(u) = ui_w.upgrade() { let _ = u.show(); u.set_new_agent_open(true); }
        });
    }
    {
        let ui_w = ui.as_weak();
        let ds = dock_state.clone();
        dock.on_open_chat(move |_| {
            if let Some(id) = ds.lock().unwrap().open_id.clone() {
                let _ = std::fs::create_dir_all(ob_core::data_dir());
                let _ = std::fs::write(ob_core::data_dir().join("selected-agent.txt"), &id);
            }
            if let Some(u) = ui_w.upgrade() { let _ = u.show(); }
        });
    }

    // System tray: visible while GUI runs; closing the main window hides to
    // tray (daemon keeps running in background — openbot parity). If the
    // tray backend is unavailable we degrade: close quits the GUI instead of
    // stranding the user with hidden windows and no way back (previously
    // AppTray::new().expect() panicked in exactly that situation).
    let tray_opt = if show_tray {
        match AppTray::new() {
            Ok(t) => Some(t),
            Err(e) => { tracing::warn!("system tray unavailable ({e}); close will quit the GUI"); None }
        }
    } else { None };
    let tray_ok = tray_opt.is_some();
    if let Some(tray) = &tray_opt {
        let ui_w = ui.as_weak();
        let notch_w = notch.as_weak();
        let dock_w = dock.as_weak();
        tray.on_show_window(move || {
            if let Some(ui) = ui_w.upgrade() { let _ = ui.show(); }
            if let Some(n) = notch_w.upgrade() { let _ = n.show(); }
            if let Some(d) = dock_w.upgrade() { let _ = d.show(); }
        });
        tray.on_quit_app(|| std::process::exit(0));
        tray.on_quit_all(|| {
            // Quit GUI + local daemon (tray menu "Quit OpenBot Alt").
            std::thread::spawn(|| {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    rt.block_on(async {
                        let c = Client {
                            base: format!("http://127.0.0.1:{}", DEFAULT_PORT),
                            token: Client::load_token(),
                            http: reqwest::Client::new(),
                        };
                        let _ = c.post("/api/shutdown", json!({})).await;
                    });
                }
            });
            std::thread::sleep(std::time::Duration::from_millis(220));
            std::process::exit(0);
        });
    }
    {
        let ui_w = ui.as_weak();
        let notch_w = notch.as_weak();
        let dock_w = dock.as_weak();
        ui.window().on_close_requested(move || {
            if tray_ok && keep_bg {
                // Hide ALL windows — leaving notch/dock floating with the main
                // window gone was the old behaviour.
                if let Some(ui) = ui_w.upgrade() { let _ = ui.hide(); }
                if let Some(n) = notch_w.upgrade() { let _ = n.hide(); }
                if let Some(d) = dock_w.upgrade() { let _ = d.hide(); }
                slint::CloseRequestResponse::HideWindow
            } else {
                std::process::exit(0)
            }
        });
    }

    let bot = Arc::new(std::sync::Mutex::new(BotState::new()));
    let mic: SharedMic = Arc::new(std::sync::Mutex::new(MicState::default()));
    let started = Instant::now();
    let _ = started;

    // bot animation timer: 80 fps interactive (openbot AVATAR_FPS), 30 when idle-ish handled by smoothing anyway
    {
        let ui_w = ui.as_weak();
        let notch_wt = notch.as_weak();
        let dock_wt = dock.as_weak();
        let bot_c = bot.clone();
        let mic_c = mic.clone();
        let ns_c = notch_state.clone();
        let ds_c = dock_state.clone();
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(12), move || {
            #[cfg(not(feature = "stt-live"))]
            let _ = &mic_c;
            if let Some(ui) = ui_w.upgrade() {
                let mut b = bot_c.lock().unwrap();
                b.render(&ui);
                // Dictation DotScope stepped at render rate (was poll rate).
                let listening = ui.get_dict_listening();
                let raw = if listening {
                    #[cfg(feature = "stt-live")]
                    { mic_c.lock().map(|m| m.level.max(0.02)).unwrap_or(0.0) }
                    #[cfg(not(feature = "stt-live"))]
                    { b.sim_phase += 0.01; 0.45 + 0.3 * (b.sim_phase * 0.7).sin().abs() as f32 }
                } else { 0.0 };
                let _ = b.scope.step(raw, 0.9);
                if listening {
                    let (u, a) = (b.scope.trace_path(460.0, 40.0, 6.0, 0.0), b.scope.trace_path(460.0, 40.0, 6.0, 1.0));
                    drop(b);
                    ui.set_scope_user_path(u.into());
                    ui.set_scope_agent_path(a.into());
                    ui.set_scope_grid_path(DotScope::grid_path(460.0, 40.0, 6.0).into());
                } else {
                    drop(b);
                }
            }
            if let Some(notch) = notch_wt.upgrade() {
                ns_c.lock().unwrap().step(&notch);
            }
            if let Some(dock) = dock_wt.upgrade() {
                ds_c.lock().unwrap().step(&dock);
            }
        });
        std::mem::forget(timer);
    }

    // runtime + polling on background tokio thread, results via slint invoke_from_event_loop
    let shared = Arc::new(std::sync::Mutex::new(UiShared::default()));
    let favorites = Arc::new(std::sync::Mutex::new(load_favorites()));
    let wake = Arc::new(tokio::sync::Notify::new());
    let ui_w = ui.as_weak();
    let notch_w = notch.as_weak();
    let bot_poll = bot.clone();
    let mic_poll = mic.clone();
    let notch_state_poll = notch_state.clone();
    let dock_state_poll = dock_state.clone();
    let dock_w = dock.as_weak();
    let shared_poll = shared.clone();
    let favorites_poll = favorites.clone();
    let wake_poll = wake.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio rt");
        rt.block_on(async move {
            if std::env::var("POLL_DEBUG").is_ok() { eprintln!("POLLDBG thread entered, calling ensure_daemon"); }
            let base = ensure_daemon().await;
            if std::env::var("POLL_DEBUG").is_ok() { eprintln!("POLLDBG daemon base={base}"); }
            let mut client = Client { base: base.clone(), token: Client::load_token(), http: reqwest::Client::new() };
            if client.token.is_empty() {
                // self-pair on loopback (dev convenience; phone pairing uses same endpoint with displayed code)
                if let Some(start) = client.post_raw("/api/pair/start", json!({})).await {
                    if let Some(code) = start.get("code").and_then(|c| c.as_str()) {
                        if let Some(pr) = client.post_raw("/api/pair", json!({"code": code})).await {
                            if let Some(tok) = pr.get("token").and_then(|t| t.as_str()) {
                                client.token = tok.to_string(); Client::save_token(tok);
                            }
                        }
                    }
                }
            }
            let mut selected: Option<String> = None;
            let mut listening = false;
            let mut tick = 0u64;
            let mut last_msg_key = String::new();
            let mut scroll_seq: i32 = 0;
            let mut last_spoken_id: Option<String> = None;
            let mut last_auth_qr_url = String::new();
            let mut auth_qr_cached: (String, i32, i32) = (String::new(), 0, 0);
            if std::env::var("POLL_DEBUG").is_ok() { eprintln!("POLLDBG start base={} toklen={}", client.base, client.token.len()); }
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_millis(900)) => {},
                    _ = wake_poll.notified() => {},
                }
                tick += 1;
                if let Ok(sel_url) = std::fs::read_to_string(ob_core::data_dir().join("selected-base.txt")) {
                    let sel_url = sel_url.trim().to_string();
                    if !sel_url.is_empty() && sel_url != client.base {
                        tracing::info!("GUI switching daemon base to {sel_url}");
                        client.base = sel_url;
                    }
                }
                // agents (auto-create a default OpenCode agent on first run)
                let agents_resp = client.get("/api/agents").await;
                let daemon_ok = agents_resp.is_some();
                let mut agents_v = agents_resp.and_then(|v| v.as_array().cloned()).unwrap_or_default();
                if std::env::var("POLL_DEBUG").is_ok() { eprintln!("POLLDBG tick={tick} agents={}", agents_v.len()); }
                if agents_v.is_empty() {
                    let seeded = seeded_profile("agent-default", None, None);
                    let a = json!({"id": "", "name": "Buddy", "instructions": "You are a helpful teammate.", "harness": "opencode",
                        "model": "", "reasoning_effort": "medium", "workspace": "", "avatar_seed": "agent-default",
                        "avatar_hue": null, "avatar_color": seeded.color, "avatar_shape": seeded.shape,
                        "avatar_expression": seeded.expression, "created_at": 0, "archived": false});
                    if let Some(created) = client.post("/api/agents", a).await { agents_v = vec![created]; }
                }
                if selected.is_none() {
                    selected = agents_v.first().and_then(|a| a.get("id")).and_then(|i| i.as_str()).map(|s| s.to_string());
                }
                // Honor UI/dock selection (selected-agent.txt) EVERY tick —
                // previously `selected` was set once, so clicking another agent
                // changed where sends went but not what was displayed.
                let sel_file = std::fs::read_to_string(ob_core::data_dir().join("selected-agent.txt"))
                    .map(|s| s.trim().to_string()).unwrap_or_default();
                if !sel_file.is_empty() && agents_v.iter().any(|a| a.get("id").and_then(|i| i.as_str()) == Some(sel_file.as_str())) {
                    selected = Some(sel_file);
                } else if let Some(cur) = &selected.clone() {
                    if !agents_v.iter().any(|a| a.get("id").and_then(|i| i.as_str()) == Some(cur.as_str())) {
                        selected = agents_v.first().and_then(|a| a.get("id")).and_then(|i| i.as_str()).map(|s| s.to_string());
                    }
                }
                let sel = selected.clone().unwrap_or_default();
                let sel_agent = agents_v.iter().find(|a| a.get("id").and_then(|i| i.as_str()) == Some(sel.as_str())).cloned();
                if !sel.is_empty() {
                    let f = ob_core::data_dir().join("selected-agent.txt");
                    let cur = std::fs::read_to_string(&f).map(|s| s.trim().to_string()).unwrap_or_default();
                    if cur != sel { let _ = std::fs::create_dir_all(ob_core::data_dir()); let _ = std::fs::write(&f, &sel); }
                }
                {
                    let mut sh = shared_poll.lock().unwrap();
                    if sh.last_selected != sel {
                        sh.last_selected = sel.clone();
                        sh.profile_dirty = false;
                        sh.file_dirty = false;
                        sh.ov_harness.clear(); sh.ov_model.clear(); sh.ov_effort.clear();
                    }
                }

                let harnesses_v = client.get("/api/harnesses").await.and_then(|v| v.as_array().cloned()).unwrap_or_default();
                let harness_of = sel_agent.as_ref().and_then(|a| a.get("harness")).and_then(|h| h.as_str()).unwrap_or("opencode").to_string();
                let fetched_models = client.get(&format!("/api/harnesses/{harness_of}/models")).await.and_then(|v| v.as_array().cloned()).unwrap_or_default();
                let (models_override_now, models_loading_now) = {
                    let mut sh = shared_poll.lock().unwrap();
                    let ov = match sh.models_override.take() {
                        Some((h, list)) => {
                            if h == harness_of { sh.models_loading = false; Some(list) }
                            else { sh.models_override = Some((h, list)); None }
                        }
                        None => None,
                    };
                    let loading = sh.models_loading && sh.models_loading_harness == harness_of;
                    (ov, loading)
                };
                let models_v = models_override_now.unwrap_or(fetched_models);
                let messages_v = if sel.is_empty() { vec![] } else { client.get(&format!("/api/agents/{sel}/messages")).await.and_then(|v| v.as_array().cloned()).unwrap_or_default() };
                let notch_v = client.get("/api/notch").await.unwrap_or(json!({}));
                let tunnel_v = client.get("/api/tunnels").await.unwrap_or(json!({}));
                let stt_v = client.get("/api/stt/status").await.unwrap_or(json!({}));
                let stt_models_v = client.get("/api/stt/models").await.unwrap_or(json!({}));
                let tts_engines_v = client.get("/api/tts/engines").await.and_then(|v| v.as_array().cloned()).unwrap_or_default();
                let settings_v = client.get("/api/settings").await.unwrap_or(json!({}));
                let flows_v = client.get("/api/auth/flows").await.and_then(|v| v.as_array().cloned()).unwrap_or_default();
                let flows_active: HashSet<String> = flows_v.iter()
                    .filter(|f| f.get("active").and_then(|v| v.as_bool()).unwrap_or(false))
                    .filter_map(|f| f.get("harness_id").and_then(|v| v.as_str()).map(|s| s.to_string()))
                    .collect();
                let (auth_open, auth_harness_now, panel_open_now, profile_dirty_now, file_dirty_now) = {
                    let sh = shared_poll.lock().unwrap();
                    (sh.auth_open, sh.auth_harness.clone(), sh.agent_panel_open, sh.profile_dirty, sh.file_dirty)
                };
                let auth_detail_v: Option<Value> = if auth_open && !auth_harness_now.is_empty() {
                    client.get(&format!("/api/harnesses/{auth_harness_now}/auth")).await
                } else { None };
                let flow_url_now = auth_detail_v.as_ref().and_then(|d| d.get("flow")).and_then(|f| {
                    f.get("verification_url_complete").and_then(|v| v.as_str()).filter(|s| !s.is_empty())
                        .or_else(|| f.get("verification_url").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
                });
                if let Some(url) = flow_url_now {
                    if last_auth_qr_url != url { last_auth_qr_url = url.to_string(); auth_qr_cached = qr_render(url); }
                } else if !last_auth_qr_url.is_empty() { last_auth_qr_url.clear(); auth_qr_cached = (String::new(), 0, 0); }
                let auth_qr_c = auth_qr_cached.clone();
                let instr_file_v: Option<Value> = if panel_open_now && !sel.is_empty() && !file_dirty_now {
                    client.get(&format!("/api/agents/{sel}/instructions-file")).await
                } else { None };
                let fav_set = favorites_poll.lock().unwrap().clone();

                // Selected model metadata for the unified model+effort trigger / picker.
                let sel_model_early = sel_agent.as_ref().and_then(|a| a.get("model")).and_then(|m| m.as_str()).unwrap_or("").to_string();
                let sel_effort_early = sel_agent.as_ref().and_then(|a| a.get("reasoning_effort")).and_then(|m| m.as_str()).filter(|s| !s.is_empty()).unwrap_or("medium").to_string();
                let chosen_model: Option<&Value> = models_v.iter().find(|m| !sel_model_early.is_empty() && m.get("id").and_then(|v| v.as_str()) == Some(sel_model_early.as_str()))
                    .or_else(|| models_v.iter().find(|m| m.get("is_default").and_then(|v| v.as_bool()).unwrap_or(false)))
                    .or_else(|| models_v.first());
                let (model_efforts_v, efforts_configurable, model_default_effort) = efforts_for_model(chosen_model);
                let selected_effort_display = if model_efforts_v.is_empty() && chosen_model.is_some() {
                    String::new()
                } else if !model_efforts_v.is_empty() && !model_efforts_v.iter().any(|e| e == &sel_effort_early) {
                    if model_efforts_v.iter().any(|e| e == &model_default_effort) { model_default_effort.clone() }
                    else if model_efforts_v.iter().any(|e| e == "medium") { "medium".into() }
                    else if model_efforts_v.iter().any(|e| e == "high") { "high".into() }
                    else { model_efforts_v[0].clone() }
                } else { sel_effort_early.clone() };
                let sel_model_meta = chosen_model.map(model_meta).unwrap_or_default();
                let chosen_model_is_default = chosen_model.and_then(|m| m.get("is_default").and_then(|v| v.as_bool())).unwrap_or(false);
                let selected_model_display_name: Option<String> = chosen_model.and_then(|m| m.get("name")).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string());
                // Optional T3-style resource stats: PSS memory, storage, context window and CPU.
                let ctx_limit_q = chosen_model.and_then(|m| m.get("context_window")).and_then(|v| v.as_u64()).unwrap_or(0);
                let stats_v = client.get(&format!("/api/stats?agent_id={sel}&context_limit={ctx_limit_q}")).await.unwrap_or(json!({}));

                let mood_name = derive_mood(&messages_v);
                // Settings → Notifications → Task replies gates the "responded" flash.
                let mood_name = if !settings_v.get("notify_task_replies").and_then(|v| v.as_bool()).unwrap_or(true) && mood_name == "responded" { "idle" } else { mood_name };
                let (shape, expr_id, color) = sel_agent.as_ref().map(|a| (
                    a.get("avatar_shape").and_then(|s| s.as_str()).unwrap_or("cercle").to_string(),
                    a.get("avatar_expression").and_then(|s| s.as_str()).unwrap_or("neutre").to_string(),
                    a.get("avatar_color").and_then(|s| s.as_str()).unwrap_or("#3b93f0").to_string(),
                )).unwrap_or(("cercle".into(), "neutre".into(), "#3b93f0".into()));
                let sel_name = sel_agent.as_ref().and_then(|a| a.get("name")).and_then(|n| n.as_str()).unwrap_or("").to_string();
                let cf_url_c = tunnel_v.get("cloudflare_public_url").and_then(|u| u.as_str()).unwrap_or("").to_string();
                let ts_url_c = tunnel_v.get("tailscale_url").and_then(|u| u.as_str()).unwrap_or("").to_string();
                let ts_connected_c = tunnel_v.get("tailscale_connected").and_then(|v| v.as_bool()).unwrap_or(false);
                let cf_running_c = tunnel_v.get("cloudflare_running").and_then(|v| v.as_bool()).unwrap_or(false);
                let ot_url_c = tunnel_v.get("opentunnel_url").and_then(|u| u.as_str()).unwrap_or("").to_string();
                let ot_running_c = tunnel_v.get("opentunnel_running").and_then(|v| v.as_bool()).unwrap_or(false);
                let ot_installed_c = tunnel_v.get("opentunnel_installed").and_then(|v| v.as_bool()).unwrap_or(false);
                let ot_service_c = tunnel_v.get("opentunnel_service").and_then(|v| v.as_str()).unwrap_or("unavailable").to_string();
                let ot_error_c = tunnel_v.get("opentunnel_error").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let ot_profile_c = settings_v.get("opentunnel_profile").and_then(|v| v.as_str()).unwrap_or("openbot-alt").to_string();
                let prefer_ot_c = settings_v.get("prefer_opentunnel").and_then(|v| v.as_bool()).unwrap_or(true);
                let ot_autostart_c = settings_v.get("opentunnel_autostart").and_then(|v| v.as_bool()).unwrap_or(false);
                // Pairing URL preference mirrors the daemon: OpenTunnel (live) -> Cloudflare -> Tailscale -> local.
                let tunnel_url = if prefer_ot_c && ot_running_c && !ot_url_c.is_empty() {
                    ot_url_c.clone()
                } else if !cf_url_c.is_empty() { cf_url_c.clone() }
                else if ot_running_c && !ot_url_c.is_empty() { ot_url_c.clone() }
                else if !ts_url_c.is_empty() { ts_url_c.clone() }
                else { base.clone() };
                let user_id_c = settings_v.get("user_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let domain_c = settings_v.get("tunnel_domain").and_then(|v| v.as_str()).unwrap_or("bot.yellod.dpdns.org").to_string();

                // Dictation scope paths are produced by the 80fps render timer
                // (BotState.scope); the poll only supplies the live partial text.
                // Without stt-live the level is a gentle simulated wave in the
                // timer so the visual is exercisable (transcript text is never faked).
                #[cfg(feature = "stt-live")]
                let mic_partial = mic_poll.lock().map(|m| m.partial.clone()).unwrap_or_default();
                #[cfg(not(feature = "stt-live"))]
                let mic_partial = String::new();
                let _ = tick;

                let base_c = base.clone();
                // dock seats: one bot per agent (all bots, upstream AgentDock)
                let mut seat_data: Vec<(String, String, String, String, String, String, String, slint::Color, String, i64)> = Vec::new();
                let mut seat_msgs_counts: Vec<(String, String, i32, i32)> = Vec::new();
                for a in agents_v.iter().take(8) {
                    let aid = a.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let aname = a.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let acolor = a.get("avatar_color").and_then(|v| v.as_str()).unwrap_or("#3b93f0").to_string();
                    let ashape = a.get("avatar_shape").and_then(|v| v.as_str()).unwrap_or("cercle").to_string();
                    let aexpr = a.get("avatar_expression").and_then(|v| v.as_str()).unwrap_or("neutre").to_string();
                    let amsgs = client.get(&format!("/api/agents/{aid}/messages")).await.and_then(|v| v.as_array().cloned()).unwrap_or_default();
                    let amood = derive_mood(&amsgs);
                    let last_text = amsgs.last().map(|m| m.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string()).unwrap_or_default();
                    seat_msgs_counts.push((aid.clone(), aname.clone(),
                        amsgs.iter().filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("user")).count() as i32,
                        amsgs.iter().filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("assistant")).count() as i32));
                    let (b, e1, e2, ec) = seat_bot_paths(&ashape, &aexpr, &acolor, Mood::from_str(amood), tick as f64 * 0.9);
                    let last_ts = amsgs.last().and_then(|m| m.get("ts")).and_then(|v| v.as_i64()).unwrap_or(0);
                    seat_data.push((aid, aname, acolor, amood.to_string(), b, e1, e2, ec, last_text, last_ts));
                }
                // Panel shows the OPEN seat's own latest message (previously only
                // the selected agent's, leaving other seats' panels blank).
                let (panel_title, panel_text, panel_open_flag, panel_oid) = {
                    let ds = dock_state_poll.lock().unwrap();
                    match &ds.open_id {
                        Some(oid) => {
                            match seat_data.iter().find(|r| &r.0 == oid) {
                                Some(r) => (r.1.clone(), r.8.clone(), true, oid.clone()),
                                None => (String::new(), String::new(), true, oid.clone()),
                            }
                        }
                        None => (String::new(), String::new(), false, String::new()),
                    }
                };
                {
                    let mut ds = dock_state_poll.lock().unwrap();
                    ds.tuck_enabled = settings_v.get("dock_tuck").and_then(|v| v.as_bool()).unwrap_or(true);
                    ds.seat_count = seat_data.len();
                    if let Some(oid) = ds.open_id.clone() {
                        ds.open_index = agents_v.iter().position(|a| a.get("id").and_then(|v| v.as_str()) == Some(oid.as_str())).unwrap_or(0);
                    }
                }
                let mut servers_data: Vec<(String, String, bool, String)> = vec![("This computer".to_string(), format!("http://127.0.0.1:{}", DEFAULT_PORT), client.base == format!("http://127.0.0.1:{}", DEFAULT_PORT), "computer".to_string())];
                if ot_running_c && !ot_url_c.is_empty() {
                    let host = tunnel_v.get("opentunnel_hostname").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("opentunnel.xyz");
                    servers_data.push((format!("OpenTunnel · {host}"), ot_url_c.clone(), client.base == ot_url_c, "lan".to_string()));
                }
                if let Some(u) = tunnel_v.get("cloudflare_public_url").and_then(|v| v.as_str()) {
                    servers_data.push(("Cloudflare · bot.yellod.dpdns.org".to_string(), u.to_string(), client.base == u, "cloud".to_string()));
                }
                if let Some(u) = tunnel_v.get("tailscale_url").and_then(|v| v.as_str()) {
                    let lbl = if tunnel_v.get("tailscale_connected").and_then(|v| v.as_bool()).unwrap_or(false) { "Tailscale (your tailnet)" } else { "Tailscale" };
                    servers_data.push((lbl.to_string(), u.to_string(), client.base == u, "vpn_lock".to_string()));
                }
                let harnesses_rc = harnesses_v.clone(); let models_rc = models_v.clone();
                let messages_rc = messages_v.clone(); let notch_rc = notch_v.clone(); let stt_rc = stt_v.clone(); let stt_models_rc = stt_models_v.clone(); let tts_engines_rc = tts_engines_v.clone(); let settings_rc = settings_v.clone();
                let models_loading_c = models_loading_now;
                let mood_by_id: std::collections::HashMap<String, String> = seat_data.iter().map(|r| (r.0.clone(), r.3.clone())).collect();
                let preview_by_id: std::collections::HashMap<String, String> = seat_data.iter().map(|r| (r.0.clone(), r.8.clone())).collect();
                let ts_by_id: std::collections::HashMap<String, i64> = seat_data.iter().map(|r| (r.0.clone(), r.9)).collect();
                // Sort chats per Settings → General (unread groups first / recent / manual).
                let sort_mode = settings_v.get("sort_chats").and_then(|v| v.as_str()).unwrap_or("unread").to_string();
                let mut agents_sorted = agents_v.clone();
                {
                    let mood_rank = |m: &str| match m { "failed" => 0, "waiting" => 1, "working" => 2, "responded" => 3, _ => 4 };
                    let previews = preview_by_id.clone();
                    if sort_mode == "unread" {
                        agents_sorted.sort_by_key(|a| {
                            let aid = a.get("id").and_then(|v| v.as_str()).unwrap_or("");
                            mood_rank(mood_by_id.get(aid).map(|s| s.as_str()).unwrap_or("idle"))
                        });
                    } else if sort_mode == "recent" {
                        agents_sorted.sort_by_key(|a| {
                            let aid = a.get("id").and_then(|v| v.as_str()).unwrap_or("");
                            if previews.get(aid).map(|s| !s.trim().is_empty()).unwrap_or(false) { 0 } else { 1 }
                        });
                    }
                }
                let agents_rc = agents_sorted;
                let usage_data: Vec<(String, String, i32, i32)> = seat_msgs_counts.iter().map(|(id, name, u, a)| (id.clone(), name.clone(), *u, *a)).collect();
                let files_v = if sel.is_empty() { vec![] } else { client.get(&format!("/api/agents/{sel}/files")).await.and_then(|v| v.as_array().cloned()).unwrap_or_default() };
                let voice_on = std::fs::read_to_string(ob_core::data_dir().join("voice-replies.txt")).map(|s| s.trim() == "on").unwrap_or(false);
                // voice-replies: speak newly-arrived assistant messages
                {
                    let last_asst = messages_v.iter().rev().find(|m| m.get("role").and_then(|r| r.as_str()) == Some("assistant"));
                    if let Some(lm) = last_asst {
                        let lid = lm.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        if !lid.is_empty() {
                            if last_spoken_id.is_none() { last_spoken_id = Some(lid); }
                            else if last_spoken_id.as_deref() != Some(lid.as_str()) {
                                last_spoken_id = Some(lid);
                                if voice_on {
                                    let text_speak = truncate_chars(lm.get("text").and_then(|v| v.as_str()).unwrap_or(""), 600);
                                    let engine_s = settings_v.get("tts_engine").and_then(|v| v.as_str()).unwrap_or("kokoro").to_string();
                                    let voice_s = settings_v.get("tts_voice").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                    let client_s = Client { base: client.base.clone(), token: client.token.clone(), http: reqwest::Client::new() };
                                    tokio::spawn(async move {
                                        let speed_s = settings_v.get("tts_speed").and_then(|v| v.as_f64()).unwrap_or(1.0);
                                        if let Some(bytes) = client_s.post_raw_auth("/api/tts/speak", json!({"engine": engine_s, "voice": voice_s, "speed": speed_s, "text": text_speak})).await {
                                            let _ = tokio::task::spawn_blocking(move || { let _ = play_wav(&bytes, "openbot-voice-reply.wav"); }).await;
                                        }
                                    });
                                }
                            }
                        }
                    }
                }
                let sel_harness_c = harness_of.clone();
                let sel_model_c = sel_agent.as_ref().and_then(|a| a.get("model")).and_then(|m| m.as_str()).unwrap_or("").to_string();
                let selected_effort_c = selected_effort_display.clone();
                let status_fresh = now_ms() < STATUS_UNTIL.load(Ordering::SeqCst);
                let msg_key = format!("{sel}:{}", messages_v.len());
                let should_scroll = msg_key != last_msg_key;
                if should_scroll { last_msg_key = msg_key; scroll_seq += 1; }
                let scroll_seq_c = scroll_seq;
                let ui_c = ui_w.clone(); let notch_c = notch_w.clone(); let bot_c = bot_poll.clone(); let notch_state_c = notch_state_poll.clone(); let dock_c = dock_w.clone();
                let shared_ui = shared_poll.clone();
                if std::env::var("POLL_DEBUG").is_ok() { eprintln!("POLLDBG tick={tick} invoking ui"); }
                let _ = slint::invoke_from_event_loop(move || {
                    if std::env::var("POLL_DEBUG").is_ok() { eprintln!("POLLDBG invoke entered ui={} notch={}", ui_c.upgrade().is_some(), notch_c.upgrade().is_some()); }
                    if let (Some(ui), Some(notch)) = (ui_c.upgrade(), notch_c.upgrade()) {
                        // Sidebar filter (search query + All/Unread tab) applied here
                        let agent_q = ui.get_agent_query().to_string().to_lowercase();
                        let agents_tab = ui.get_agents_tab().to_string();
                        ui.set_agents(slint::ModelRc::new(slint::VecModel::from(agents_rc.iter().filter(|a| {
                            let aid = a.get("id").and_then(|v| v.as_str()).unwrap_or("");
                            let name_l = a.get("name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                            let mood = mood_by_id.get(aid).map(|s| s.as_str()).unwrap_or("idle");
                            (agent_q.is_empty() || name_l.contains(&agent_q))
                                && (agents_tab != "unread" || matches!(mood, "waiting" | "failed" | "working"))
                        }).map(|a| AgentRow {
                            id: a.get("id").and_then(|v| v.as_str()).unwrap_or("").into(),
                            name: a.get("name").and_then(|v| v.as_str()).unwrap_or("").into(),
                            harness: a.get("harness").and_then(|v| v.as_str()).unwrap_or("").into(),
                            model: a.get("model").and_then(|v| v.as_str()).unwrap_or("").into(),
                            color: { let c = a.get("avatar_color").and_then(|v| v.as_str()).unwrap_or("#3b93f0"); let (r, g, b) = hex_rgb(c); slint::Color::from_rgb_u8(r, g, b) },
                            // per-agent mood (was: selected agent's mood on every row)
                            mood: mood_by_id.get(a.get("id").and_then(|v| v.as_str()).unwrap_or("")).map(|s| s.as_str()).unwrap_or("idle").into(),
                            preview: preview_by_id.get(a.get("id").and_then(|v| v.as_str()).unwrap_or("")).map(|s| { let l = s.lines().find(|l| !l.trim().is_empty()).unwrap_or(""); if l.is_empty() { "No messages yet".to_string() } else { truncate_chars(l, 44) } }).unwrap_or_default().into(),
                            when: ts_by_id.get(a.get("id").and_then(|v| v.as_str()).unwrap_or("")).and_then(|ts| if *ts > 0 { Some(*ts) } else { None }).map(|ts| { match chrono::DateTime::from_timestamp(ts, 0) { Some(dt) => { let d = dt.with_timezone(&chrono::Local); if d.format("%Y-%m-%d").to_string() == chrono::Local::now().format("%Y-%m-%d").to_string() { d.format("%H:%M").to_string() } else { d.format("%d %b").to_string() } }, None => String::new() } }).unwrap_or_default().into(),
                        }).collect::<Vec<_>>())));
                        ui.set_usage_rows(slint::ModelRc::new(slint::VecModel::from(usage_data.iter().map(|(id, name, u, a)| UsageRow {
                            id: id.clone().into(), name: name.clone().into(),
                            user_msgs: *u, assistant_msgs: *a, total_msgs: *u + *a,
                        }).collect::<Vec<_>>())));
                        ui.set_usage_user(usage_data.iter().map(|r| r.2).sum());
                        ui.set_usage_assistant(usage_data.iter().map(|r| r.3).sum());
                        ui.set_usage_total(usage_data.iter().map(|r| r.2 + r.3).sum());
                        ui.set_usage_agents(agents_rc.len() as i32);
                        ui.set_threads_needs(mood_by_id.values().filter(|m| m.as_str() == "failed").count() as i32);
                        ui.set_threads_working(mood_by_id.values().filter(|m| m.as_str() == "working").count() as i32);
                        ui.set_threads_waiting(mood_by_id.values().filter(|m| m.as_str() == "waiting").count() as i32);
                        let fq = ui.get_files_query().to_string().to_lowercase();
                        let mut files_sorted: Vec<Value> = files_v.iter().filter(|f| {
                            fq.is_empty() || f.get("name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase().contains(&fq)
                        }).cloned().collect();
                        if ui.get_files_tab().as_str() == "recent" {
                            files_sorted.sort_by(|a, b| b.get("modified").and_then(|v| v.as_str()).unwrap_or("").cmp(a.get("modified").and_then(|v| v.as_str()).unwrap_or("")));
                        }
                        ui.set_files(slint::ModelRc::new(slint::VecModel::from(files_sorted.iter().map(|f| FileRow {
                            name: f.get("name").and_then(|v| v.as_str()).unwrap_or("").into(),
                            size: f.get("size").and_then(|v| v.as_str()).unwrap_or("").into(),
                            modified: f.get("modified").and_then(|v| v.as_str()).unwrap_or("").into(),
                        }).collect::<Vec<_>>())));
                        ui.set_voice_replies(voice_on);
                        let flow_of = |h: &Value| -> bool {
                            let id = h.get("id").and_then(|v| v.as_str()).unwrap_or("");
                            flows_active.contains(id)
                        };
                        ui.set_harnesses(slint::ModelRc::new(slint::VecModel::from(harnesses_rc.iter().map(|h| {
                            let active = h.get("id").and_then(|v| v.as_str()) == Some(sel_harness_c.as_str());
                            harness_row(h, active, flow_of(h))
                        }).collect::<Vec<_>>())));
                        ui.set_harness_ids(slint::ModelRc::new(slint::VecModel::from(harnesses_rc.iter()
                            .map(|h| slint::SharedString::from(h.get("id").and_then(|v| v.as_str()).unwrap_or(""))).collect::<Vec<_>>())));
                        ui.set_harness_names(slint::ModelRc::new(slint::VecModel::from(harnesses_rc.iter()
                            .map(|h| slint::SharedString::from(h.get("name").and_then(|v| v.as_str()).unwrap_or(""))).collect::<Vec<_>>())));
                        {
                            let na_idx = ui.get_na_harness_index().max(0) as usize;
                            if let Some(h) = harnesses_rc.get(na_idx) {
                                ui.set_na_harness_name(h.get("name").and_then(|v| v.as_str()).unwrap_or("").into());
                                let na_model = ui.get_na_model_text().to_string();
                                if !na_model.trim().is_empty() {
                                    ui.set_na_model_display(pretty_model(&na_model).into());
                                } else if let Some(m) = models_rc.first() {
                                    ui.set_na_model_display(pretty_model(m.get("id").and_then(|v| v.as_str()).unwrap_or("")).into());
                                } else {
                                    ui.set_na_model_display("default model".into());
                                }
                            }
                        }
                        let pq = ui.get_providers_query().to_lowercase();
                        let provider_match = |h: &Value| -> bool {
                            if pq.is_empty() { return true; }
                            let id = h.get("id").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                            let name = h.get("name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                            let desc = h.get("description").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                            name.contains(&pq) || id.contains(&pq) || desc.contains(&pq)
                        };
                        let provider_rows = |installed: bool| -> Vec<HarnessRow> {
                            harnesses_rc.iter().filter(|h| h.get("installed").and_then(|v| v.as_bool()).unwrap_or(false) == installed && provider_match(h)).map(|h| {
                                let active = h.get("id").and_then(|v| v.as_str()) == Some(sel_harness_c.as_str());
                                harness_row(h, active, flow_of(h))
                            }).collect()
                        };
                        ui.set_providers_connected(slint::ModelRc::new(slint::VecModel::from(provider_rows(true))));
                        ui.set_providers_other(slint::ModelRc::new(slint::VecModel::from(provider_rows(false))));
                        ui.set_providers_signed_in(harnesses_rc.iter().filter(|h| h.get("auth").and_then(|a| a.get("signed_in")).and_then(|v| v.as_bool()).unwrap_or(false)).count() as i32);
                        ui.set_providers_updates(harnesses_rc.iter().filter(|h| h.get("update_available").and_then(|v| v.as_bool()).unwrap_or(false)).count() as i32);
                        let model_q = ui.get_model_query().to_lowercase();
                        let fav_only = ui.get_favorites_only();
                        let mut shown: Vec<(&Value, bool, String)> = models_rc.iter().filter_map(|m| {
                            let id = m.get("id").and_then(|v| v.as_str()).unwrap_or("");
                            let harness = m.get("harness_id").and_then(|v| v.as_str()).unwrap_or("");
                            let fav = fav_set.contains(&fav_key(harness, id));
                            if fav_only && !fav { return None; }
                            let group = model_provider_group(m);
                            let hit = model_q.is_empty()
                                || id.to_lowercase().contains(&model_q)
                                || m.get("name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase().contains(&model_q)
                                || pretty_model(id).to_lowercase().contains(&model_q)
                                || group.to_lowercase().contains(&model_q)
                                || m.get("provider").and_then(|v| v.as_str()).unwrap_or("").to_lowercase().contains(&model_q);
                            if hit { Some((m, fav, group)) } else { None }
                        }).collect();
                        shown.sort_by_key(|(m, _fav, group)| {
                            let label = m.get("name").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty())
                                .map(|s| s.to_string()).unwrap_or_else(|| pretty_model(m.get("id").and_then(|v| v.as_str()).unwrap_or("")));
                            (group.to_lowercase(), label.to_lowercase())
                        });
                        let shown_count = shown.len() as i32;
                        let mut model_rows: Vec<ModelRow> = Vec::new();
                        let mut last_group = String::new();
                        for (m, fav, group) in &shown {
                            if *group != last_group {
                                last_group = group.clone();
                                model_rows.push(ModelRow {
                                    id: format!("hdr::{group}").into(), harness: "".into(), source: "".into(), is_free: false,
                                    label: group.to_uppercase().into(), meta: "".into(), effort_count: 0, vision: false,
                                    is_default: false, favorite: false, description: "".into(), is_header: true,
                                });
                            }
                            model_rows.push(model_row(m, *fav));
                        }
                        ui.set_model_count(shown_count);
                        ui.set_models_source_line(model_source_line(&models_rc).into());
                        ui.set_models_loading(models_loading_c);
                        ui.set_models(slint::ModelRc::new(slint::VecModel::from(model_rows)));
                        // Selected provider + model metadata for the unified composer trigger / picker
                        let sel_harness_json = harnesses_rc.iter().find(|h| h.get("id").and_then(|v| v.as_str()) == Some(sel_harness_c.as_str()));
                        let sel_harness_name_s = sel_harness_json.and_then(|h| h.get("name")).and_then(|v| v.as_str()).unwrap_or("").to_string();
                        ui.set_selected_harness_name(sel_harness_name_s.clone().into());
                        if let Some(h) = sel_harness_json {
                            let hver = h.get("version").and_then(|v| v.as_str()).unwrap_or("");
                            let hsrc = h.get("source").and_then(|v| v.as_str()).unwrap_or("");
                            ui.set_harness_ver_line((if hver.is_empty() { hsrc.to_string() } else if hsrc.is_empty() { hver.to_string() } else if hsrc == "system" { format!("{} ({} CLI)", hver, h.get("name").and_then(|v| v.as_str()).unwrap_or("")) } else { format!("{hver} · {hsrc}") }).into());
                        }
                        ui.set_selected_harness_icon(harness_icon(&sel_harness_c).into());
                        ui.set_selected_harness_brand(brand_color(&sel_harness_c));
                        let (sel_signed_in, _sel_status, sel_auth_account, sel_auth_label) = sel_harness_json.map(harness_auth_parts).unwrap_or((false, "unknown".into(), String::new(), "Not installed".into()));
                        ui.set_selected_harness_signed_in(sel_signed_in);
                        ui.set_selected_harness_auth_label(sel_auth_label.into());
                        ui.set_selected_harness_auth_detail(sel_auth_account.into());
                        ui.set_selected_effort(selected_effort_c.clone().into());
                        ui.set_selected_model_meta(sel_model_meta.clone().into());
                        ui.set_model_efforts(slint::ModelRc::new(slint::VecModel::from(model_efforts_v.iter().map(|e| slint::SharedString::from(e.clone())).collect::<Vec<_>>())));
                        ui.set_model_efforts_configurable(efforts_configurable);
                        let _ = model_default_effort;
                        {
                            let sg = |k: &str| stats_v.get(k).and_then(|v| v.as_u64());
                            let sf = |k: &str| stats_v.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
                            let sb = |k: &str| stats_v.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
                            let ss = |k: &str| stats_v.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                            let level_label = |l: &str| -> &'static str {
                                match l { "severe" => "under strain", "elevated" => "busy", _ => "healthy" }
                            };
                            // ---- CPU (T3 Machine load: utilization %) ----
                            let cpu_util = stats_v.get("cpu_utilization").and_then(|v| v.as_f64());
                            let cpu_level = { let l = ss("cpu_pressure"); if l.is_empty() { "none".into() } else { l } };
                            if let Some(u) = cpu_util {
                                ui.set_stat_cpu_label(format!("{:.0}%", u).into());
                                ui.set_stat_cpu_pct(u.clamp(0.0, 100.0) as f32);
                            } else {
                                ui.set_stat_cpu_label("Unavailable".into());
                                ui.set_stat_cpu_pct(0.0);
                            }
                            ui.set_stat_cpu_level(cpu_level.clone().into());
                            ui.set_stat_cpu_detail(format!(
                                "{} logical CPUs · host {:.0}% · OpenBot {:.1}% · {:.1} / {} cores ({})",
                                sg("cpu_count").unwrap_or(0), sf("cpu_host_percent"), sf("process_cpu_percent"),
                                sf("cpu_used_cores"), fmt_cores(sf("cpu_limit_cores")), level_label(&cpu_level)
                            ).into());

                            // ---- Memory (used / total) ----
                            let mtotal = sg("total_memory_bytes").unwrap_or(0);
                            let mused = sg("used_memory_bytes").unwrap_or(0);
                            let mavail = sg("available_memory_bytes").unwrap_or(0);
                            let mlim = sg("memory_limit_bytes").unwrap_or(0);
                            let mem_level = { let l = ss("memory_pressure"); if l.is_empty() { "none".into() } else { l } };
                            if mtotal > 0 {
                                ui.set_stat_mem_label(format!("{} / {}", fmt_bytes(mused), fmt_bytes(mtotal)).into());
                                ui.set_stat_mem_pct(pct_of(mused as f64, mtotal as f64));
                            } else {
                                ui.set_stat_mem_label("—".into());
                                ui.set_stat_mem_pct(0.0);
                            }
                            ui.set_stat_mem_level(mem_level.clone().into());
                            ui.set_stat_mem_detail(format!(
                                "{} available · cgroup/host limit {} ({}) · {}",
                                fmt_bytes(mavail), fmt_bytes(mlim), if ss("memory_limit_source") == "cgroup" { "cgroup" } else { "host RAM" }, level_label(&mem_level)
                            ).into());

                            // ---- Disk (used / total) ----
                            let sused = sg("storage_used_bytes").unwrap_or(0);
                            let stotal = sg("storage_total_bytes").unwrap_or(0);
                            let savail = sg("storage_available_bytes").unwrap_or(0);
                            let disk_level = { let l = ss("disk_pressure"); if l.is_empty() { "none".into() } else { l } };
                            if stotal > 0 {
                                ui.set_stat_disk_label(format!("{} / {}", fmt_bytes(sused), fmt_bytes(stotal)).into());
                                ui.set_stat_disk_pct(pct_of(sused as f64, stotal as f64));
                            } else {
                                ui.set_stat_disk_label("—".into());
                                ui.set_stat_disk_pct(0.0);
                            }
                            ui.set_stat_disk_level(disk_level.clone().into());
                            ui.set_stat_disk_detail(format!(
                                "{} free · {} · {}",
                                fmt_bytes(savail), if ss("storage_path").is_empty() { "data directory".into() } else { ss("storage_path") }, level_label(&disk_level)
                            ).into());

                            // ---- Context window (provider-reported only, never estimated) ----
                            let cavail = sb("context_available");
                            let cused = sg("context_used_tokens");
                            let climit = sg("context_limit_tokens").filter(|v| *v > 0);
                            let cthresh = sg("context_auto_compact_threshold").filter(|v| *v > 0);
                            let mut ctx_level = "none".to_string();
                            let mut ctx_pct = 0.0f32;
                            let mut ctx_tick = -1.0f32;
                            if cavail {
                                let used = cused.unwrap_or(0);
                                if let Some(max) = climit {
                                    ctx_pct = pct_of(used as f64, max as f64);
                                    ui.set_stat_ctx_label(format!("{} / {}", fmt_tokens(used), fmt_tokens(max)).into());
                                    if let Some(th) = cthresh {
                                        if th > 0 && th < max { ctx_tick = pct_of(th as f64, max as f64); }
                                    }
                                } else {
                                    ui.set_stat_ctx_label(fmt_tokens(used).into());
                                }
                                ctx_level = if ctx_pct >= 90.0 { "severe".into() } else if ctx_pct >= 80.0 { "elevated".into() } else { "none".into() };
                            } else {
                                ui.set_stat_ctx_label("—".into());
                            }
                            ui.set_stat_ctx_available(cavail);
                            ui.set_stat_ctx_pct(ctx_pct);
                            ui.set_stat_ctx_tick(ctx_tick);
                            ui.set_stat_ctx_level(ctx_level.into());
                            let ctx_detail = if cavail {
                                let mut lines: Vec<String> = Vec::new();
                                let src = ss("context_source");
                                let mdl = ss("context_model");
                                let upd = sg("context_updated_at").and_then(|t| chrono::DateTime::from_timestamp(t as i64, 0))
                                    .map(|d| d.with_timezone(&chrono::Local).format("%H:%M:%S").to_string()).unwrap_or_default();
                                let mut head = format!("Reported by {}", if src.is_empty() { "provider" } else { &src });
                                if !mdl.is_empty() { head.push_str(&format!(" · {}", pretty_model(&mdl))); }
                                if !upd.is_empty() { head.push_str(&format!(" · {}", upd)); }
                                let status = ss("context_report_status");
                                if status == "partial" { head.push_str(" · partial report"); }
                                lines.push(head);
                                let input = sg("context_input_tokens").unwrap_or(0);
                                let cached = sg("context_cached_input_tokens").unwrap_or(0);
                                let cache_w = sg("context_cache_creation_tokens").unwrap_or(0);
                                let output = sg("context_output_tokens").unwrap_or(0);
                                let reasoning = sg("context_reasoning_tokens").unwrap_or(0);
                                if input > 0 || output > 0 || cached > 0 {
                                    let mut io = format!("Input {} ({} cached", fmt_tokens(input), fmt_tokens(cached));
                                    if cache_w > 0 { io.push_str(&format!(", {} cache write", fmt_tokens(cache_w))); }
                                    io.push_str(&format!(") · Output {}", fmt_tokens(output)));
                                    if reasoning > 0 { io.push_str(&format!(" · Reasoning {}", fmt_tokens(reasoning))); }
                                    lines.push(io);
                                }
                                if let Some(th) = cthresh { lines.push(format!("Auto-compaction threshold {}", fmt_tokens(th))); }
                                if let Some(c) = stats_v.get("context_cost_usd").and_then(|v| v.as_f64()) {
                                    if c > 0.0 { lines.push(format!("Turn cost {}", fmt_cost(c))); }
                                }
                                lines.join("\n")
                            } else {
                                "No provider-reported token usage yet. Send a message with Pi, OpenCode, Claude Code, Codex, an ACP harness or T3 Code; the gauge only shows real provider counters.".into()
                            };
                            ui.set_stat_ctx_detail(ctx_detail.into());
                            ui.set_stat_machine_detail(format!(
                                "PSS {} · RSS {} · {} OpenBot processes · process CPU {:.1}% (100% = one core) · memory limit via {}",
                                fmt_bytes(sg("pss_bytes").unwrap_or(0)), fmt_bytes(sg("rss_bytes").unwrap_or(0)),
                                sg("process_count").unwrap_or(0), sf("process_cpu_percent"), if ss("memory_limit_source") == "cgroup" { "cgroup" } else { "host" }
                            ).into());
                            ui.set_stat_sampled_detail(format!("Sampled by openbotd · {} · live host readings", chrono::Local::now().format("%H:%M:%S")).into());
                        }

                        // Agent profile drawer (description, instructions, workspace file)
                        if let Some(a) = sel_agent.as_ref() {
                            let (pd, fd) = { let sh = shared_ui.lock().unwrap(); (sh.profile_dirty, sh.file_dirty) };
                            if !pd {
                                ui.set_agent_edit_name(a.get("name").and_then(|v| v.as_str()).unwrap_or("").into());
                                ui.set_agent_edit_instructions(a.get("instructions").and_then(|v| v.as_str()).unwrap_or("").into());
                                ui.set_agent_edit_dirty(false);
                            }
                            ui.set_agent_edit_harness_name(sel_harness_name_s.clone().into());
                            ui.set_agent_edit_model(sel_model_c.clone().into());
                            ui.set_agent_edit_effort(selected_effort_c.clone().into());
                            ui.set_agent_edit_workspace(a.get("workspace").and_then(|v| v.as_str()).unwrap_or("").into());
                            if !fd {
                                if let Some(f) = instr_file_v.as_ref() {
                                    let exists = f.get("exists").and_then(|v| v.as_bool()).unwrap_or(false);
                                    let text = f.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                    ui.set_instructions_file_name(f.get("file_name").and_then(|v| v.as_str()).unwrap_or("AGENTS.md").into());
                                    ui.set_instructions_file_exists(exists);
                                    ui.set_instructions_file_limit(f.get("limit").and_then(|v| v.as_i64()).unwrap_or(32000) as i32);
                                    ui.set_instructions_file_text(text.clone().into());
                                    ui.set_instructions_file_original(text.into());
                                    ui.set_instructions_file_dirty(false);
                                    ui.set_instructions_file_error("".into());
                                }
                            }
                        }

                        // Auth dialog state
                        if let Some(detail) = auth_detail_v.as_ref() {
                            let (guard_open, guard_harness) = { let sh = shared_ui.lock().unwrap(); (sh.auth_open, sh.auth_harness.clone()) };
                            if guard_open && auth_harness_now == guard_harness {
                                let auth = detail.get("auth").cloned().unwrap_or_else(|| json!({}));
                                let hid = auth_harness_now.as_str();
                                let hjson = harnesses_rc.iter().find(|h| h.get("id").and_then(|v| v.as_str()) == Some(hid));
                                ui.set_auth_harness_name(hjson.and_then(|h| h.get("name")).and_then(|v| v.as_str()).unwrap_or(hid).into());
                                ui.set_auth_harness_icon(harness_icon(hid).into());
                                ui.set_auth_harness_brand(brand_color(hid));
                                ui.set_auth_installed(hjson.and_then(|h| h.get("installed")).and_then(|v| v.as_bool()).unwrap_or(false));
                                let (h_signed, h_status, h_account, _) = hjson.map(harness_auth_parts).unwrap_or((false, "unknown".into(), String::new(), "Not installed".into()));
                                ui.set_auth_signed_in(auth.get("signed_in").and_then(|v| v.as_bool()).unwrap_or(h_signed));
                                ui.set_auth_status(auth.get("status").and_then(|v| v.as_str()).unwrap_or(&h_status).into());
                                let acc = auth.get("email").and_then(|v| v.as_str()).filter(|s| !s.is_empty())
                                    .or_else(|| auth.get("account").and_then(|v| v.as_str()))
                                    .unwrap_or(&h_account);
                                ui.set_auth_account(acc.into());
                                ui.set_auth_kind(auth.get("kind").and_then(|v| v.as_str()).unwrap_or("").into());
                                ui.set_auth_hint(auth.get("sign_in_hint").and_then(|v| v.as_str()).unwrap_or("").into());
                                ui.set_auth_key_hint(auth.get("api_key_hint").and_then(|v| v.as_str()).unwrap_or("").into());
                                ui.set_auth_key_saved(auth.get("api_key_saved").and_then(|v| v.as_bool()).unwrap_or(false));
                                let provs: Vec<&str> = auth.get("providers").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|s| s.as_str()).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
                                ui.set_auth_providers(provs.join(", ").into());
                                let methods = auth_method_rows(&auth);
                                let method_ids: Vec<String> = methods.iter().map(|m| m.id.to_string()).collect();
                                let cur_sel = ui.get_auth_method_selected().to_string();
                                if cur_sel.is_empty() || !method_ids.contains(&cur_sel) {
                                    let default_id = methods.iter().find(|m| m.kind.as_str() != "api_key" && m.kind.as_str() != "external")
                                        .or_else(|| methods.first()).map(|m| m.id.to_string()).unwrap_or_default();
                                    ui.set_auth_method_selected(default_id.clone().into());
                                    if ui.get_auth_provider_text().is_empty() {
                                        let dt = methods.iter().find(|m| m.id.as_str() == default_id.as_str()).map(|m| m.default_target.to_string()).unwrap_or_default();
                                        ui.set_auth_provider_text(dt.into());
                                    }
                                }
                                ui.set_auth_methods(slint::ModelRc::new(slint::VecModel::from(methods)));
                                let flow = detail.get("flow").cloned().unwrap_or(Value::Null);
                                let phase = flow.get("phase").and_then(|v| v.as_str()).unwrap_or("");
                                let active = flow.get("active").and_then(|v| v.as_bool()).unwrap_or(false);
                                let kind = flow.get("flow").and_then(|v| v.as_str()).unwrap_or("");
                                let show = flow.is_object() && phase != "cancelled" && (active || phase == "failed");
                                let url = flow.get("verification_url_complete").and_then(|v| v.as_str()).filter(|s| !s.is_empty())
                                    .or_else(|| flow.get("verification_url").and_then(|v| v.as_str())).unwrap_or("");
                                let needs_input = active && (phase == "awaiting_input" || phase == "awaiting_key" || kind == "paste" || kind == "code");
                                ui.set_auth_flow_active(active);
                                ui.set_auth_flow_show(show);
                                ui.set_auth_flow_id(flow.get("id").and_then(|v| v.as_str()).unwrap_or("").into());
                                ui.set_auth_flow_phase(phase.into());
                                ui.set_auth_flow_kind(kind.into());
                                ui.set_auth_flow_url(url.into());
                                ui.set_auth_flow_code(flow.get("user_code").and_then(|v| v.as_str()).unwrap_or("").into());
                                ui.set_auth_flow_instructions(flow.get("instructions").and_then(|v| v.as_str()).unwrap_or("").into());
                                ui.set_auth_flow_message(flow.get("message").and_then(|v| v.as_str()).unwrap_or("").into());
                                ui.set_auth_flow_error(flow.get("error").and_then(|v| v.as_str()).unwrap_or("").into());
                                ui.set_auth_flow_tail(flow.get("output_tail").and_then(|v| v.as_str()).unwrap_or("").into());
                                ui.set_auth_flow_needs_input(needs_input);
                                let qr = if !url.is_empty() { &auth_qr_c } else { &(String::new(), 0, 0) };
                                ui.set_auth_qr_path(qr.0.clone().into());
                                ui.set_auth_qr_w(qr.1);
                                ui.set_auth_qr_h(qr.2);
                                ui.set_auth_busy(active);
                            }
                        }
                        let chat_dark = luminance(&color) > 0.55;
                        let mut seps: Vec<String> = Vec::with_capacity(messages_rc.len());
                        {
                            let mut last_day = String::new();
                            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
                            for m in &messages_rc {
                                let ts = m.get("ts").and_then(|v| v.as_i64()).unwrap_or(0);
                                let mut sep = String::new();
                                if ts > 0 {
                                    if let Some(dt) = chrono::DateTime::from_timestamp(ts, 0) {
                                        let d = dt.with_timezone(&chrono::Local);
                                        let day = d.format("%Y-%m-%d").to_string();
                                        if day != last_day {
                                            sep = if day == today { format!("Today {}", d.format("%-H:%M")) } else { d.format("%a %d %b %H:%M").to_string() };
                                            last_day = day;
                                        }
                                    }
                                }
                                seps.push(sep);
                            }
                        }
                        ui.set_messages(slint::ModelRc::new(slint::VecModel::from(messages_rc.iter().enumerate().map(|(mi, m)| ChatRow {
                            id: m.get("id").and_then(|v| v.as_str()).unwrap_or("").into(),
                            role: m.get("role").and_then(|v| v.as_str()).unwrap_or("").into(),
                            text: m.get("text").and_then(|v| v.as_str()).unwrap_or("").into(),
                            status: m.get("status").and_then(|v| v.as_str()).unwrap_or("").into(),
                            sep: seps.get(mi).cloned().unwrap_or_default().into(),
                            dark_text: chat_dark,
                            usage: format_message_usage(m).into(),
                        }).collect::<Vec<_>>())));
                        ui.set_selected_agent_id(sel.clone().into());
                        ui.set_daemon_ok(daemon_ok);
                        ui.set_selected_harness(sel_harness_c.clone().into());
                        ui.set_selected_model(sel_model_c.clone().into());
                        ui.set_selected_model_label((if sel_model_c.is_empty() {
                            selected_model_display_name.clone().unwrap_or_else(|| format!("{} default", sel_harness_name_s))
                        } else if let Some(n) = selected_model_display_name.clone() { n } else { pretty_model(&sel_model_c) }).into());
                        if should_scroll { ui.set_scroll_signal(scroll_seq_c); }
                        if std::env::var("POLL_DEBUG").is_ok() { eprintln!("POLLDBG invoke setting agents={} sel={} selname={}", agents_rc.len(), sel, sel_name); }
                        ui.set_selected_agent_name(sel_name.clone().into());
                        ui.set_bot_mood(if listening { "listening".into() } else { mood_name.to_string().into() });
                        ui.set_tunnel_url(tunnel_url.clone().into());
                        ui.set_cf_url(cf_url_c.clone().into());
                        ui.set_ts_url(ts_url_c.clone().into());
                        ui.set_ts_connected(ts_connected_c);
                        ui.set_cf_running(cf_running_c);
                        ui.set_opentunnel_installed(ot_installed_c);
                        ui.set_opentunnel_running(ot_running_c);
                        ui.set_opentunnel_service(ot_service_c.clone().into());
                        ui.set_opentunnel_url(ot_url_c.clone().into());
                        ui.set_opentunnel_profile(ot_profile_c.clone().into());
                        ui.set_opentunnel_error(ot_error_c.clone().into());
                        ui.set_prefer_opentunnel(prefer_ot_c);
                        ui.set_opentunnel_autostart(ot_autostart_c);
                        if !ui.get_opentunnel_profile_dirty() { ui.set_opentunnel_profile_text(ot_profile_c.clone().into()); }
                        ui.set_user_id(user_id_c.clone().into());
                        ui.set_tunnel_domain(domain_c.clone().into());
                        // Prefill network fields from daemon settings, but never
                        // clobber what the user is typing (dirty flags).
                        if !ui.get_network_user_dirty() { ui.set_network_user_text(user_id_c.clone().into()); }
                        if !ui.get_network_domain_dirty() { ui.set_network_domain_text(domain_c.clone().into()); }
                        let _stt_dl = stt_rc.get("downloaded").and_then(|v| v.as_bool()).unwrap_or(false);
                        if !status_fresh {
                            ui.set_status_line(format!("{} {} · OpenTunnel {}", agents_rc.len(), if agents_rc.len() == 1 { "agent" } else { "agents" }, if ot_running_c { "on" } else { "off" }).into());
                        }
                        if std::env::var("POLL_DEBUG").is_ok() { eprintln!("POLLDBG invoke done sets"); }
                        ui.set_dict_listening(listening);
                        ui.set_dictation_partial(mic_partial.clone().into());
                        // notch: feed the spring state machine (timer owns geometry)
                        let ntitle = notch_rc.get("title").and_then(|v| v.as_str()).unwrap_or("OpenBot Alt").to_string();
                        let nsub = notch_rc.get("subtitle").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let nmode_raw = notch_rc.get("mode").and_then(|v| v.as_str()).unwrap_or("idle").to_string();
                        let nmode = nmode_raw.to_lowercase();
                        {
                            let mut ns = notch_state_c.lock().unwrap();
                            ns.mode = nmode.clone(); ns.title = ntitle.clone(); ns.subtitle = nsub.clone();
                            ns.ear_mood = mood_name.to_string();
                            ns.greeting_on = settings_rc.get("notch_greeting").and_then(|v| v.as_bool()).unwrap_or(true);
                        }
                        // Settings → Dynamic Island: idle visibility + always-on-top
                        notch.set_notch_on_top(settings_rc.get("notch_on_top").and_then(|v| v.as_bool()).unwrap_or(true));
                        if !settings_rc.get("notch_enabled").and_then(|v| v.as_bool()).unwrap_or(true) || (nmode == "idle" && !settings_rc.get("notch_idle").and_then(|v| v.as_bool()).unwrap_or(true)) {
                            let _ = notch.hide();
                        } else {
                            let _ = notch.show();
                        }
                        notch.set_bot_color(ui.get_bot_color());
                        notch.set_eye_color(ui.get_bot_eye_color());
                        notch.set_body_path(ui.get_bot_body_path().clone());
                        notch.set_eye1_path(ui.get_bot_eye1_path().clone());
                        notch.set_eye2_path(ui.get_bot_eye2_path().clone());
                        // bot identity
                        ui.set_selected_shape(shape.clone().into());
                        ui.set_selected_expr(expr_id.clone().into());
                        let mut b = bot_c.lock().unwrap();
                        b.shape = shape.clone(); b.expr_id = expr_id.clone(); b.color = color.clone();
                        b.mood = if listening { Mood::Listening } else { Mood::from_str(mood_name) };
                        {
                            let bot_style_s = settings_rc.get("bot_style").and_then(|v| v.as_str()).unwrap_or("classic").to_string();
                            ui.set_bot_style(bot_style_s.clone().into());
                            // behaviour settings (Settings page) — daemon is source of truth
                            ui.set_send_shortcut(settings_rc.get("send_shortcut").and_then(|v| v.as_str()).unwrap_or("enter").into());
                            ui.set_sort_chats(settings_rc.get("sort_chats").and_then(|v| v.as_str()).unwrap_or("unread").into());
                            ui.set_compact_actions(settings_rc.get("compact_actions").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_show_steps(settings_rc.get("show_steps").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_show_resource_stats(settings_rc.get("show_resource_stats").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_context_handoff(settings_rc.get("context_handoff").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_notify_failures(settings_rc.get("notify_failures").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_notify_task_replies(settings_rc.get("notify_task_replies").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_startup_on(settings_rc.get("launch_at_startup").and_then(|v| v.as_bool()).unwrap_or(false));
                            ui.set_show_tray_setting(settings_rc.get("show_tray").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_notch_idle(settings_rc.get("notch_idle").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_notch_greeting(settings_rc.get("notch_greeting").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_notch_on_top(settings_rc.get("notch_on_top").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_dock_visible(settings_rc.get("dock_visible").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_dock_tuck(settings_rc.get("dock_tuck").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_hour_checks(settings_rc.get("hour_checks").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_keep_bg_setting(settings_rc.get("keep_running_in_background").and_then(|v| v.as_bool()).unwrap_or(true));
                            ui.set_tts_speed(settings_rc.get("tts_speed").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32);
                            // parity-round settings (daemon config is source of truth)
                            let gb = |k: &str, d: bool| settings_rc.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
                            let gs = |k: &str, d: &str| settings_rc.get(k).and_then(|v| v.as_str()).unwrap_or(d).to_string();
                            ui.set_notify_questions(gb("notify_questions", true));
                            ui.set_notify_approvals(gb("notify_approvals", true));
                            ui.set_notify_signin(gb("notify_signin", true));
                            ui.set_notify_browser_handoffs(gb("notify_browser_handoffs", true));
                            ui.set_notify_routine_results(gb("notify_routine_results", true));
                            ui.set_notify_channel_messages(gb("notify_channel_messages", true));
                            ui.set_notify_thread_replies(gb("notify_thread_replies", true));
                            ui.set_desktop_notifications(gb("desktop_notifications", true));
                            ui.set_notify_preview(gb("notify_preview", true));
                            ui.set_notify_sound(gs("notify_sound", "").into());
                            ui.set_notify_action_sounds(gs("notify_action_sounds", "").into());
                            ui.set_notch_enabled(gb("notch_enabled", true));
                            ui.set_notch_additional_displays(gb("notch_additional_displays", true));
                            ui.set_island_local(gb("island_local", true));
                            ui.set_island_remote(gb("island_remote", true));
                            ui.set_island_new_servers(gb("island_new_servers", true));
                            let nw_pct = settings_rc.get("notch_width_pct").and_then(|v| v.as_f64()).unwrap_or(75.0);
                            let nh_pct = settings_rc.get("notch_height_pct").and_then(|v| v.as_f64()).unwrap_or(95.0);
                            ui.set_notch_width_pct(nw_pct as f32);
                            ui.set_notch_height_pct(nh_pct as f32);
                            ui.set_notch_width_label(format!("{}%", nw_pct.round() as i64).into());
                            ui.set_notch_height_label(format!("{}%", nh_pct.round() as i64).into());
                            ui.set_dock_position(gs("dock_position", "Above other apps").into());
                            ui.set_dock_display(gs("dock_display", "With the OpenBot window").into());
                            ui.set_dock_edge(gs("dock_edge", "Right").into());
                            let ds_pct = settings_rc.get("dock_size_pct").and_then(|v| v.as_f64()).unwrap_or(100.0);
                            ui.set_dock_size_pct(ds_pct as f32);
                            ui.set_dock_size_label(format!("{}%", ds_pct.round() as i64).into());
                            ui.set_dock_strip(gb("dock_strip", false));
                            ui.set_dock_finished(gb("dock_finished", true));
                            ui.set_dock_new_msgs(gb("dock_new_msgs", false));
                            ui.set_updates_early(gb("updates_early_access", false));
                            ui.set_updates_autodl(gb("updates_auto_download", true));
                            ui.set_updates_autoinstall(gb("updates_auto_install", false));
                            ui.set_updates_allow_members(gb("updates_allow_members", true));
                            ui.set_restore_workspace(gb("restore_workspace", true));
                            ui.set_fast_connection(gb("fast_connection", true));
                            ui.set_keep_awake(gb("keep_awake", false));
                            ui.set_keep_awake_battery(gb("keep_awake_battery", false));
                            ui.set_load_remote_content(gb("load_remote_content", true));
                            ui.set_quick_ack(gb("quick_ack", true));
                            ui.set_commit_coauthor(gb("commit_coauthor", false));
                            ui.set_personality_preset(gs("personality_preset", "Friendly").into());
                            if !ui.get_personality_dirty() { ui.set_personality_text(gs("personality_instructions", "").into()); }
                            ui.set_agent_timezone(gs("agent_timezone", "System").into());
                            if !ui.get_agent_turn_limit_dirty() { ui.set_agent_turn_limit_text(gs("agent_turn_limit", "").into()); }
                            ui.set_theme_mode(gs("theme_mode", "dark").into());
                            { let (lr, lg, lb) = hex_rgb(&gs("logo_color", "#d6adf2")); ui.set_logo_color(slint::Color::from_rgb_u8(lr, lg, lb)); }
                            ui.set_chat_color_pref(gs("chat_color_pref", "None").into());
                            ui.set_bubbles_pref(gs("bubbles_pref", "Solid").into());
                            ui.set_chat_bg_pref(gs("chat_bg_pref", "Default").into());
                            ui.set_backdrop_pref(gs("backdrop_pref", "None").into());
                            ui.set_language_pref(gs("language_pref", "System default").into());
                            ui.set_iface_size_pref(gs("iface_size_pref", "100%").into());
                            ui.set_iface_font_pref(gs("iface_font_pref", "Default (Inter)").into());
                            ui.set_code_font_pref(gs("code_font_pref", "Default").into());
                            ui.set_motion_blur(gb("motion_blur", true));
                            ui.set_motion_faces(gb("motion_faces", true));
                            ui.set_motion_startup(gb("motion_startup", true));
                            ui.set_ext_links(gs("ext_links", "Default browser").into());
                            ui.set_dictation_language(gs("dictation_language", "Automatic").into());
                            ui.set_preferred_langs(gs("preferred_langs", "English").into());
                            ui.set_voice_pause_before(gs("voice_pause_before", "1 s").into());
                            if !ui.get_server_name_dirty() { ui.set_server_name_text(gs("server_name", "").into()); }
                            if !ui.get_default_model_dirty() {
                                ui.set_default_model_text(settings_rc.get("default_model").and_then(|v| v.as_str()).unwrap_or("").into());
                            }
                            ui.set_default_reasoning_effort(settings_rc.get("default_reasoning_effort").and_then(|v| v.as_str()).unwrap_or("medium").into());
                            let def_h = settings_rc.get("default_harness").and_then(|v| v.as_str()).unwrap_or("opencode");
                            ui.set_default_harness_index(harnesses_rc.iter().position(|h| h.get("id").and_then(|v| v.as_str()) == Some(def_h)).map(|i| i as i32).unwrap_or(0));
                            ui.set_data_dir(ob_core::data_dir().display().to_string().into());
                            ui.set_workspace_path(sel_agent.as_ref().and_then(|a| a.get("workspace")).and_then(|v| v.as_str()).unwrap_or("").into());
                            // colour theme: daemon setting is the source of truth
                            ui.set_theme_dark(settings_rc.get("theme").and_then(|v| v.as_str()).unwrap_or("dark") != "light");
                            ui.set_groq_key_set(settings_rc.get("groq_key_set").and_then(|v| v.as_bool()).unwrap_or(false));
                            let tts_eng = settings_rc.get("tts_engine").and_then(|v| v.as_str()).unwrap_or("kokoro").to_string();
                            let tts_voice = settings_rc.get("tts_voice").and_then(|v| v.as_str()).unwrap_or("").to_string();
                            ui.set_tts_engine_selected(tts_eng.clone().into());
                            ui.set_tts_voice_selected(tts_voice.clone().into());
                            ui.set_tts_engine_downloaded(tts_engines_rc.iter()
                                .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(tts_eng.as_str()))
                                .and_then(|e| e.get("downloaded")).and_then(|v| v.as_bool()).unwrap_or(false));
                            if let Some(models) = stt_models_rc.get("models").and_then(|v| v.as_array()) {
                                ui.set_stt_models(slint::ModelRc::new(slint::VecModel::from(models.iter().map(|m| SttModelRow {
                                    id: m.get("id").and_then(|v| v.as_str()).unwrap_or("").into(),
                                    name: m.get("name").and_then(|v| v.as_str()).unwrap_or("").into(),
                                    params: m.get("params").and_then(|v| v.as_str()).unwrap_or("").into(),
                                    recommended: m.get("recommended").and_then(|v| v.as_str()).unwrap_or("").into(),
                                    downloaded: m.get("downloaded").and_then(|v| v.as_bool()).unwrap_or(false),
                                    selected: m.get("selected").and_then(|v| v.as_bool()).unwrap_or(false),
                                    notes: m.get("notes").and_then(|v| v.as_str()).unwrap_or("").into(),
                                }).collect::<Vec<_>>())));
                            }
                            ui.set_tts_engines(slint::ModelRc::new(slint::VecModel::from(tts_engines_rc.iter().map(|e| TtsRow {
                                id: e.get("id").and_then(|v| v.as_str()).unwrap_or("").into(),
                                name: e.get("name").and_then(|v| v.as_str()).unwrap_or("").into(),
                                downloaded: e.get("downloaded").and_then(|v| v.as_bool()).unwrap_or(false),
                                notes: e.get("notes").and_then(|v| v.as_str()).unwrap_or("").into(),
                                voices_count: e.get("voices").and_then(|v| v.as_array()).map(|a| a.len() as i32).unwrap_or(0),
                            }).collect::<Vec<_>>())));
                            let voices: Vec<VoiceRow> = tts_engines_rc.iter()
                                .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(tts_eng.as_str()))
                                .and_then(|e| e.get("voices")).and_then(|v| v.as_array())
                                .map(|arr| arr.iter().map(|v| VoiceRow {
                                    id: v.get("id").and_then(|x| x.as_str()).unwrap_or("").into(),
                                    name: v.get("name").and_then(|x| x.as_str()).unwrap_or("").into(),
                                    lang_gender: format!("{} {}",
                                        v.get("language").and_then(|x| x.as_str()).unwrap_or(""),
                                        v.get("gender").and_then(|x| x.as_str()).unwrap_or("")).trim().to_string().into(),
                                }).collect()).unwrap_or_default();
                            ui.set_tts_voices(slint::ModelRc::new(slint::VecModel::from(voices.clone())));
                            // Voice summary cards: selected STT + TTS from daemon lists
                            if let Some(arr) = stt_models_rc.get("models").and_then(|v| v.as_array()) {
                                if let Some(m) = arr.iter().find(|m| m.get("selected").and_then(|v| v.as_bool()).unwrap_or(false)).or_else(|| arr.first()) {
                                    let dl = m.get("downloaded").and_then(|v| v.as_bool()).unwrap_or(false);
                                    let params = m.get("params").and_then(|v| v.as_str()).unwrap_or("");
                                    ui.set_voice_stt_name(m.get("name").and_then(|v| v.as_str()).unwrap_or("").into());
                                    ui.set_voice_stt_id(m.get("id").and_then(|v| v.as_str()).unwrap_or("").into());
                                    ui.set_voice_stt_downloaded(dl);
                                    ui.set_voice_stt_size(String::new().into());
                                    ui.set_voice_stt_sub((if dl { if params.is_empty() { "On this computer".to_string() } else { format!("On this computer · {params}") } } else { "Not downloaded".to_string() }).into());
                                }
                            }
                            if let Some(e) = tts_engines_rc.iter().find(|e| e.get("id").and_then(|v| v.as_str()) == Some(tts_eng.as_str())) {
                                let dl = e.get("downloaded").and_then(|v| v.as_bool()).unwrap_or(false);
                                let n_voices = e.get("voices").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
                                ui.set_voice_tts_name(e.get("name").and_then(|v| v.as_str()).unwrap_or("").into());
                                ui.set_voice_tts_id(e.get("id").and_then(|v| v.as_str()).unwrap_or("").into());
                                ui.set_voice_tts_downloaded(dl);
                                ui.set_voice_tts_size(String::new().into());
                                ui.set_voice_tts_sub((if dl { format!("On this computer · {n_voices} voices") } else { "Not downloaded".to_string() }).into());
                                ui.set_voice_tts_recommended(tts_eng.to_lowercase().contains("supertonic"));
                            }
                            ui.set_tts_voice_names(slint::ModelRc::new(slint::VecModel::from(voices.iter().map(|v| v.name.clone()).collect::<Vec<_>>())));
                            ui.set_tts_voice_ids(slint::ModelRc::new(slint::VecModel::from(voices.iter().map(|v| v.id.clone()).collect::<Vec<_>>())));
                            ui.set_tts_voice_index(voices.iter().position(|v| v.id.to_string() == tts_voice).map(|i| i as i32).unwrap_or(0));
                            b.style = bot_style_s.clone();
                        }
                        ui.set_servers(slint::ModelRc::new(slint::VecModel::from(servers_data.iter().map(|(label, url, active, kind)| ServerRow {
                            label: label.clone().into(), url: url.clone().into(), active: *active, kind: kind.clone().into(),
                        }).collect::<Vec<_>>())));
                        if let Some(dock) = dock_c.upgrade() {
                            if settings_rc.get("dock_visible").and_then(|v| v.as_bool()).unwrap_or(true) { let _ = dock.show(); } else { let _ = dock.hide(); }
                            dock.set_seats(slint::ModelRc::new(slint::VecModel::from(seat_data.iter().map(|(id, name, color, mood_s, b1, e1, e2, ec, _last, _ts)| SeatRow {
                                id: id.clone().into(), name: name.clone().into(),
                                color: { let (r, g, bb) = hex_rgb(color); slint::Color::from_rgb_u8(r, g, bb) },
                                mood: mood_s.clone().into(),
                                body_path: b1.clone().into(), eye1_path: e1.clone().into(), eye2_path: e2.clone().into(),
                                eye_color: *ec,
                            }).collect::<Vec<_>>())));
                            dock.set_panel_open(panel_open_flag);
                            dock.set_panel_title(panel_title.clone().into());
                            dock.set_panel_text(panel_text.clone().into());
                            if let Some(row) = seat_data.iter().find(|r| r.0 == panel_oid) {
                                dock.set_panel_color({ let (r, g, bb) = hex_rgb(&row.2); slint::Color::from_rgb_u8(r, g, bb) });
                                dock.set_panel_body_path(row.4.clone().into());
                                dock.set_panel_eye1_path(row.5.clone().into());
                                dock.set_panel_eye2_path(row.6.clone().into());
                                dock.set_panel_eye_color(row.7);
                            }
                        }
                    }
                });
                // handle dictation toggle requests queued via globals file (simple IPC-less v1)
                if let Some(cmd) = take_dictation_cmd() {
                    listening = cmd;
                    if listening {
                        let mut b = bot_poll.lock().unwrap(); b.mood = Mood::Listening;
                    }
                    #[cfg(feature = "stt-live")]
                    {
                        let mut m = mic_poll.lock().unwrap();
                        m.listening = cmd;
                        if cmd && !m.thread_started {
                            drop(m);
                            // Only mark started on success — previously thread_started
                            // was set before spawn, so one mic failure wedged
                            // dictation for the whole session.
                            let ok = spawn_mic_thread(mic_poll.clone());
                            let mut m = mic_poll.lock().unwrap();
                            m.thread_started = ok;
                            if !ok {
                                m.listening = false;
                                drop(m);
                                listening = false;
                                STATUS_UNTIL.store(now_ms() + 6000, Ordering::SeqCst);
                                let ui_e = ui_w.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(u) = ui_e.upgrade() { u.set_status_line("Microphone unavailable — check your audio input device".into()); }
                                });
                            }
                        }
                        else if !cmd { m.partial.clear(); }
                    }
                }
            }
        });
    });

    // callbacks (UI thread) — they enqueue work through a tiny file-free channel:
    // send_message etc. spawn their own short tokio-free HTTP via ureq-like blocking reqwest? Use blocking thread + slint weak.
    {
        let ui_w = ui.as_weak();
        let shared_c = shared.clone();
        let wake_c = wake.clone();
        ui.on_agent_selected(move |id| {
            let _ = std::fs::create_dir_all(ob_core::data_dir());
            let _ = std::fs::write(ob_core::data_dir().join("selected-agent.txt"), id.as_str());
            {
                let mut sh = shared_c.lock().unwrap();
                sh.profile_dirty = false;
                sh.file_dirty = false;
                sh.ov_harness.clear(); sh.ov_model.clear(); sh.ov_effort.clear();
            }
            wake_c.notify_one();
            let _ = ui_w.upgrade();
        });
    }
    {
        let ui_w = ui.as_weak();
        let shared_c = shared.clone();
        let wake_c = wake.clone();
        ui.on_send_message(move |text| {
            let text = text.to_string();
            let ui_c = ui_w.clone();
            let shared_s = shared_c.clone();
            let wake_s = wake_c.clone();
            let (ov_harness, ov_model, ov_effort) = {
                let sh = shared_s.lock().unwrap();
                (sh.ov_harness.clone(), sh.ov_model.clone(), sh.ov_effort.clone())
            };
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
                if let Ok(rt) = rt {
                    rt.block_on(async move {
                        let client = current_client();
                        let target = resolve_selected_agent(&client).await;
                        if !target.is_empty() && !text.is_empty() {
                            let mut body = json!({"text": text});
                            if !ov_harness.is_empty() { body["harness"] = json!(ov_harness); }
                            if !ov_model.is_empty() { body["model"] = json!(ov_model); }
                            if !ov_effort.is_empty() { body["reasoning_effort"] = json!(ov_effort); }
                            let _ = client.post(&format!("/api/agents/{target}/messages"), body).await;
                        }
                        { let mut sh = shared_s.lock().unwrap(); sh.ov_harness.clear(); sh.ov_model.clear(); sh.ov_effort.clear(); }
                        wake_s.notify_one();
                        let _ = ui_c.upgrade();
                    });
                }
            });
        });
    }
    ui.on_bot_clicked({
        let bot_c = bot.clone();
        move || {
            let mut b = bot_c.lock().unwrap();
            b.hover_idx += 1;
            b.hover_until = b.t() + 1.2;
        }
    });
    ui.on_start_dictation(|| { set_dictation_cmd(true); });
    ui.on_stop_dictation({
        let mic_c = mic.clone();
        move |send| {
            set_dictation_cmd(false);
            #[cfg(feature = "stt-live")]
            if send {
                let text = mic_c.lock().map(|m| m.partial.clone()).unwrap_or_default();
                if !text.is_empty() {
                    std::thread::spawn(move || {
                        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
                        if let Ok(rt) = rt {
                            rt.block_on(async move {
                                let client = current_client();
                                let sel = std::fs::read_to_string(ob_core::data_dir().join("selected-agent.txt")).unwrap_or_default();
                                let agents = client.get("/api/agents").await.and_then(|v| v.as_array().cloned()).unwrap_or_default();
                                let target = agents.iter().find(|a| a.get("id").and_then(|i| i.as_str()) == Some(sel.trim()))
                                    .or_else(|| agents.first()).and_then(|a| a.get("id")).and_then(|i| i.as_str()).unwrap_or("").to_string();
                                if !target.is_empty() { let _ = client.post(&format!("/api/agents/{target}/messages"), json!({"text": text})).await; }
                            });
                        }
                    });
                }
            }
            #[cfg(not(feature = "stt-live"))]
            let _ = send;
        }
    });
    {
        let ui_w = ui.as_weak();
        ui.on_pair_code_requested(move |force| {
            // Header button toggles the strip in Slint first; when toggling
            // closed we must NOT mint a code (old bug: close also reopened).
            let open_now = ui_w.upgrade().map(|u| u.get_pair_open()).unwrap_or(false);
            if !force && !open_now { return; }
            let ui_c = ui_w.clone();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
                if let Ok(rt) = rt {
                    rt.block_on(async {
                        let client = current_client();
                        match client.post_raw("/api/pair/start", json!({})).await {
                            Some(start) => {
                                let code = start.get("code").and_then(|c| c.as_str()).unwrap_or("").to_string();
                                let payload = start.get("qr_payload").and_then(|c| c.as_str()).unwrap_or("").to_string();
                                let pair_url = start.get("server_url").and_then(|c| c.as_str()).unwrap_or("").to_string();
                                let pair_via = start.get("via").and_then(|c| c.as_str()).unwrap_or("local").to_string();
                                let (path, w, h) = qr_render(&payload);
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(u) = ui_c.upgrade() {
                                        u.set_pair_code(code.into());
                                        u.set_pair_url(pair_url.into());
                                        u.set_pair_via(pair_via.into());
                                        u.set_pair_qr_path(path.into());
                                        u.set_pair_qr_w(w);
                                        u.set_pair_qr_h(h);
                                        u.set_pair_open(true);
                                    }
                                });
                            }
                            None => flash_status(&ui_c, "Pairing request failed — daemon unreachable".into()),
                        }
                    });
                }
            });
        });
    }

    // ----- settings page callbacks -----
    {
        let ui_w = ui.as_weak();
        ui.on_open_settings(move || { if let Some(u) = ui_w.upgrade() { u.set_page("settings".into()); } });
    }
    {
        let ui_w = ui.as_weak();
        ui.on_close_settings(move || { if let Some(u) = ui_w.upgrade() { u.set_page("chat".into()); } });
    }
    {
        let ui_w = ui.as_weak();
        ui.on_open_network(move || {
            if let Some(u) = ui_w.upgrade() { u.set_page("settings".into()); u.set_settings_section("network".into()); }
        });
    }
    {
        let ui_w = ui.as_weak();
        ui.on_network_save(move |user, domain| {
            // Fields now prefilled from settings; after save, clear dirty flags
            // so the poll refreshes them with the persisted values.
            if let Some(u) = ui_w.upgrade() { u.set_network_user_dirty(false); u.set_network_domain_dirty(false); }
            spawn_action(&ui_w, "/api/settings", Some(json!({"user_id": user.to_string(), "tunnel_domain": domain.to_string()})), "Network settings");
        });
    }
    ui.on_tailscale_setup(|| {
        // Guided per-user setup: open Tailscale login in the browser; the
        // daemon picks up the connection automatically on the next poll
        // (`tailscale status --json`). Also drop a hint file the poll reads.
        std::thread::spawn(|| {
            let opened = std::process::Command::new("xdg-open").arg("https://login.tailscale.com/").status().map(|s| s.success()).unwrap_or(false)
                || std::process::Command::new("open").arg("https://login.tailscale.com/").status().map(|s| s.success()).unwrap_or(false);
            let _ = opened;
            // if the CLI exists but machine isn't connected, kick interactive `tailscale up` in a terminal-less way is unsafe; browser flow is the documented path.
        });
    });
    {
        let ui_w = ui.as_weak();
        ui.on_settings_section_set(move |s| { if let Some(u) = ui_w.upgrade() { u.set_settings_section(s); } });
    }
    {
        let w1 = ui.as_weak(); ui.on_stt_download(move |id| { spawn_action(&w1, "/api/stt/model/download", Some(json!({"model": id.to_string()})), "STT model download"); });
        let w2 = ui.as_weak(); ui.on_stt_select(move |id| { spawn_action(&w2, "/api/settings", Some(json!({"stt_model": id.to_string()})), "STT model selection"); });
        let w3 = ui.as_weak(); ui.on_groq_save(move |key| {
            let label = if key.trim().is_empty() { "Groq key cleared" } else { "Groq key saved" };
            spawn_action(&w3, "/api/settings", Some(json!({"groq_api_key": key.to_string()})), label);
        });
        let w4 = ui.as_weak(); ui.on_tts_download(move |e| { spawn_action(&w4, "/api/tts/download", Some(json!({"engine": e.to_string()})), "TTS engine download"); });
        let w5 = ui.as_weak(); ui.on_tts_select_engine(move |e| { spawn_action(&w5, "/api/settings", Some(json!({"tts_engine": e.to_string(), "tts_voice": ""})), "TTS engine selection"); });
        let w6 = ui.as_weak(); ui.on_tts_select_voice(move |v| { spawn_action(&w6, "/api/settings", Some(json!({"tts_voice": v.to_string()})), "TTS voice selection"); });
        let w7 = ui.as_weak(); ui.on_theme_set(move |t| {
            if let Some(u) = w7.upgrade() { u.set_theme_dark(t.as_str() != "light"); }
            spawn_action(&w7, "/api/settings", Some(json!({"theme": t.to_string()})), "Theme");
        });
    }
    {
        let ui_w = ui.as_weak();
        ui.on_bot_style_set(move |s| {
            if let Some(u) = ui_w.upgrade() { u.set_bot_style(s.clone()); }
            spawn_action(&ui_w, "/api/settings", Some(json!({"bot_style": s.to_string()})), "Bot style");
        });
    }
    // appearance pickers / T3-style switching → PUT selected agent (+ wake poll)
    let spawn_put = {
        let wake_outer = wake.clone();
        move |field: &'static str, value: String| {
            let wake_c = wake_outer.clone();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
                if let Ok(rt) = rt {
                    rt.block_on(async move {
                        let client = current_client();
                        let target = resolve_selected_agent(&client).await;
                        if !target.is_empty() {
                            let _ = client.put(&format!("/api/agents/{target}"), json!({field: value})).await;
                        }
                        wake_c.notify_one();
                    });
                }
            });
        }
    };
    let sp_shape = spawn_put.clone();
    ui.on_shape_set(move |s| { sp_shape("avatar_shape", s.to_string()); });
    let sp_color = spawn_put.clone();
    ui.on_color_set(move |c| {
        let hex = format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue());
        sp_color("avatar_color", hex);
    });
    let sp_expr = spawn_put.clone();
    ui.on_expr_set(move |e| { sp_expr("avatar_expression", e.to_string()); });
    let sp_model = spawn_put.clone();
    let shared_model = shared.clone();
    ui.on_set_agent_model(move |m| {
        { shared_model.lock().unwrap().ov_model = m.to_string(); }
        sp_model("model", m.to_string());
    });
    let sp_harness = spawn_put.clone();
    let shared_harness = shared.clone();
    ui.on_set_agent_harness(move |h| {
        { let mut sh = shared_harness.lock().unwrap(); sh.ov_harness = h.to_string(); sh.ov_model.clear(); }
        sp_harness("harness", h.to_string());
    });
    let sp_effort = spawn_put.clone();
    let shared_effort = shared.clone();
    ui.on_set_agent_effort(move |e| {
        { shared_effort.lock().unwrap().ov_effort = e.to_string(); }
        sp_effort("reasoning_effort", e.to_string());
    });
    // TTS test / per-message speak: voice passed directly (the old flow fired
    // an async settings POST raced by a re-GET, so it usually spoke the
    // PREVIOUS voice). Engine/voice fall back to the poll-synced UI props.
    {
        let ui_w = ui.as_weak();
        let speak = |ui_w: slint::Weak<MainWindow>, voice_arg: String, text: String| {
            let (engine, voice, speed) = ui_w.upgrade().map(|u| {
                let v = if voice_arg.is_empty() { u.get_tts_voice_selected().to_string() } else { voice_arg.clone() };
                (u.get_tts_engine_selected().to_string(), v, u.get_tts_speed())
            }).unwrap_or_else(|| ("kokoro".into(), String::new(), 1.0));
            let ui_c = ui_w.clone();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
                if let Ok(rt) = rt {
                    rt.block_on(async move {
                        let client = current_client();
                        let resp = client.post_raw_auth("/api/tts/speak", json!({
                            "engine": engine, "voice": voice, "speed": speed, "text": text
                        })).await;
                        let msg = match resp {
                            Some(bytes) if bytes.len() > 44 => play_wav(&bytes, "openbot-speak.wav"),
                            _ => "TTS failed — engine/model not ready (see Settings → Text-to-speech)".to_string(),
                        };
                        flash_status(&ui_c, msg);
                    });
                }
            });
        };
        let speak_test = speak.clone();
        ui.on_tts_test(move |voice| {
            speak_test(ui_w.clone(), voice.to_string(), "Hello, this is a voice test from OpenBot Alt.".to_string());
        });
        let speak_msg = speak;
        let ui_w2 = ui.as_weak();
        ui.on_speak_message(move |text| {
            speak_msg(ui_w2.clone(), String::new(), text.to_string());
        });
    }
    // ----- message actions: copy / delete / retry -----
    {
        let ui_w = ui.as_weak();
        ui.on_copy_message(move |text| {
            let ui_c = ui_w.clone();
            std::thread::spawn(move || {
                let ok = copy_to_clipboard(&text);
                flash_status(&ui_c, if ok { "Copied to clipboard".into() } else { "No clipboard tool found (install wl-clipboard or xclip)".into() });
            });
        });
        let ui_w = ui.as_weak();
        ui.on_delete_message(move |id| {
            let ui_c = ui_w.clone();
            let id = id.to_string();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
                if let Ok(rt) = rt {
                    rt.block_on(async move {
                        let client = current_client();
                        let sel = std::fs::read_to_string(ob_core::data_dir().join("selected-agent.txt")).map(|s| s.trim().to_string()).unwrap_or_default();
                        let ok = client.delete(&format!("/api/agents/{sel}/messages/{id}")).await;
                        flash_status(&ui_c, if ok { "Message deleted".into() } else { "Delete failed — daemon unreachable".into() });
                    });
                }
            });
        });
        let ui_w = ui.as_weak();
        ui.on_retry_message(move |id| {
            let ui_c = ui_w.clone();
            let id = id.to_string();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
                if let Ok(rt) = rt {
                    rt.block_on(async move {
                        let client = current_client();
                        let sel = std::fs::read_to_string(ob_core::data_dir().join("selected-agent.txt")).map(|s| s.trim().to_string()).unwrap_or_default();
                        let ok = client.post(&format!("/api/agents/{sel}/messages/{id}/retry"), json!({})).await.is_some();
                        flash_status(&ui_c, if ok { "Message re-queued".into() } else { "Retry failed — daemon unreachable".into() });
                    });
                }
            });
        });
        // ----- agent delete -----
        let ui_w = ui.as_weak();
        ui.on_delete_agent(move |id| {
            let ui_c = ui_w.clone();
            let id = id.to_string();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
                if let Ok(rt) = rt {
                    rt.block_on(async move {
                        let client = current_client();
                        let ok = client.delete(&format!("/api/agents/{id}")).await;
                        flash_status(&ui_c, if ok { "Agent deleted".into() } else { "Delete failed — daemon unreachable".into() });
                    });
                }
            });
        });
    }
    {
        let shared_rm = shared.clone(); let wake_rm = wake.clone();
        ui.on_refresh_models(move |id| {
            let hid = id.to_string();
            {
                let mut sh = shared_rm.lock().unwrap();
                sh.models_loading = true;
                sh.models_loading_harness = hid.clone();
            }
            wake_rm.notify_one();
            let shared_c = shared_rm.clone(); let wake_c = wake_rm.clone();
            spawn_client(move |client| async move {
                let fetched = client.get(&format!("/api/harnesses/{}/models?refresh=1", hid)).await
                    .and_then(|v| v.as_array().cloned());
                {
                    let mut sh = shared_c.lock().unwrap();
                    sh.models_loading = false;
                    sh.models_loading_harness.clear();
                    if let Some(models) = fetched { sh.models_override = Some((hid.clone(), models)); }
                }
                wake_c.notify_one();
            });
        });
        let w2 = ui.as_weak(); ui.on_download_harness(move |id| { spawn_action(&w2, &format!("/api/harnesses/{id}/download"), Some(json!({})), "Harness download"); });
        let w3 = ui.as_weak(); ui.on_check_harness(move |id| { spawn_action(&w3, &format!("/api/harnesses/{id}/check-update"), Some(json!({})), "Update check"); });
        let w4 = ui.as_weak(); ui.on_start_tunnel(move |mode| { spawn_action(&w4, "/api/tunnels/cloudflare/start", Some(json!({"mode": mode.to_string()})), "Cloudflare tunnel"); });
        let w5 = ui.as_weak(); ui.on_stop_tunnel(move || { spawn_action(&w5, "/api/tunnels/cloudflare/stop", Some(json!({})), "Cloudflare tunnel stop"); });
    }
    {
        let ui_w = ui.as_weak(); let wake_c = wake.clone();
        ui.on_opentunnel_action(move |action| {
            let act = action.to_string();
            let ui_c = ui_w.clone(); let wake_o = wake_c.clone();
            let (path, label) = match act.as_str() {
                "start" => ("/api/tunnels/opentunnel/start", "OpenTunnel connected"),
                "stop" => ("/api/tunnels/opentunnel/stop", "OpenTunnel disconnected"),
                "install" => ("/api/tunnels/opentunnel/install", "OpenTunnel installed"),
                _ => return,
            };
            flash_status(&ui_w, if act == "start" { "Connecting OpenTunnel…".into() } else if act == "install" { "Installing OpenTunnel…".into() } else { "Disconnecting OpenTunnel…".into() });
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
                if let Ok(rt) = rt {
                    rt.block_on(async move {
                        let client = current_client();
                        match client.post(path, json!({})).await {
                            Some(v) if v.get("error").is_none() => { flash_status(&ui_c, format!("{label} ✓")); }
                            Some(v) => {
                                let msg = v.get("error").and_then(|e| e.as_str()).unwrap_or("OpenTunnel request failed").to_string();
                                flash_status(&ui_c, msg.clone());
                                let ui_e = ui_c.clone(); let m = msg.clone();
                                let _ = slint::invoke_from_event_loop(move || { if let Some(u) = ui_e.upgrade() { u.set_opentunnel_error(m.into()); } });
                            }
                            None => flash_status(&ui_c, "OpenTunnel request failed — daemon unreachable".into()),
                        }
                        wake_o.notify_one();
                    });
                }
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        ui.on_switch_server(move |url| {
            let _ = std::fs::create_dir_all(ob_core::data_dir());
            let _ = std::fs::write(ob_core::data_dir().join("selected-base.txt"), url.as_str());
            flash_status(&ui_w, format!("Switching to {url} …"));
        });
    }
    {
        let ui_w = ui.as_weak();
        ui.on_create_agent(move |name, harness, model, instructions, color, shape, effort| {
            let ui_c = ui_w.clone();
            let name_s = if name.trim().is_empty() { "New agent".to_string() } else { name.to_string() };
            let harness_s = if harness.is_empty() { "opencode".to_string() } else { harness.to_string() };
            let model_s = model.to_string();
            let instr_s = instructions.to_string();
            let effort_s = if effort.trim().is_empty() { "medium".to_string() } else { effort.to_string() };
            let color_hex = format!("#{:02x}{:02x}{:02x}", color.red(), color.green(), color.blue());
            let shape_s = shape.to_string();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
                if let Ok(rt) = rt {
                    rt.block_on(async move {
                        let client = current_client();
                        let seed = format!("agent-{}-{}", name_s.to_lowercase().replace(' ', "-"), now_ms() / 1000);
                        let seeded = seeded_profile(&seed, None, Some(&color_hex));
                        let shape_final = if shape_s.is_empty() { seeded.shape.clone() } else { shape_s.clone() };
                        let a = json!({"id": "", "name": name_s, "instructions": instr_s, "harness": harness_s,
                            "model": model_s, "reasoning_effort": effort_s, "workspace": "", "avatar_seed": seed,
                            "avatar_hue": null, "avatar_color": color_hex, "avatar_shape": shape_final,
                            "avatar_expression": seeded.expression, "created_at": 0, "archived": false});
                        match client.post("/api/agents", a).await {
                            Some(created) => {
                                if let Some(id) = created.get("id").and_then(|v| v.as_str()) {
                                    let _ = std::fs::create_dir_all(ob_core::data_dir());
                                    let _ = std::fs::write(ob_core::data_dir().join("selected-agent.txt"), id);
                                }
                                let _ = slint::invoke_from_event_loop({
                                    let ui_d = ui_c.clone();
                                    move || { if let Some(u) = ui_d.upgrade() { u.set_new_agent_open(false); u.set_page("chat".into()); } }
                                });
                                flash_status(&ui_c, format!("Agent '{name_s}' created"));
                            }
                            None => flash_status(&ui_c, "Could not create agent — daemon unreachable".into()),
                        }
                    });
                }
            });
        });
    }

    // ----- settings page callbacks (generic field setter + search + startup + updates) -----
    {
        let w1 = ui.as_weak();
        ui.on_settings_set(move |key, value| {
            let v = value.to_string();
            let json_v = if v == "true" { json!(true) } else if v == "false" { json!(false) }
                else if let Ok(f) = v.parse::<f64>() { json!(f) } else { json!(v) };
            spawn_action(&w1, "/api/settings", Some(json!({key.to_string(): json_v})), "Setting saved");
        });
        let w2 = ui.as_weak();
        ui.on_settings_search(move |q| {
            let ql = q.to_string().to_lowercase();
            let known: &[(&str, &str)] = &[
                ("general", "general"), ("appearance", "appearance"), ("notification", "notifications"),
                ("voice", "voice"), ("speech", "voice"), ("tts", "voice"), ("stt", "voice"), ("keyboard", "keyboard"),
                ("app behavior", "appbehavior"), ("startup", "appbehavior"), ("tray", "appbehavior"),
                ("dynamic island", "island"), ("notch", "island"), ("agent dock", "dock"), ("dock", "dock"),
                ("update", "updates"), ("provider", "providers"), ("network", "network"), ("tunnel", "network"),
                ("cloudflare", "network"), ("tailscale", "network"), ("pair", "network"), ("about", "about"),
                ("personality", "personality"), ("default", "agentdefaults"), ("storage", "storage"), ("server", "local-general"),
                ("memory", "memory"), ("vault", "vault"), ("browser", "browser"), ("routines", "routines"), ("sites", "sites"),
                ("members", "members"), ("remote desktop", "remotedesktop"), ("import", "import"), ("transfer", "transfer"),
                ("experimental", "experimental"), ("island", "island"), ("size", "island"),
            ];
            if let Some((_, sec)) = known.iter().find(|(pat, _)| ql.contains(pat)) {
                if let Some(u) = w2.upgrade() {
                    // local-mode sections keep the local nav; everything else goes back to user nav
                    let local_secs = ["providers", "network", "about", "personality", "agentdefaults", "storage", "local-general", "memory", "vault", "browser", "routines", "sites", "members", "remotedesktop", "import", "transfer", "experimental"];
                    u.set_settings_mode(if local_secs.contains(sec) { "local".into() } else { "user".into() });
                    u.set_settings_section(sec.to_string().into());
                }
            } else {
                flash_status(&w2, format!("No setting matching '{q}'"));
            }
        });
        let w3 = ui.as_weak();
        ui.on_startup_toggle(move |on| {
            let ui_c = w3.clone();
            std::thread::spawn(move || {
                let exe = std::env::current_exe().unwrap_or_default();
                let dir = ob_core::config_dir().join("autostart");
                let file = dir.join("openbot-gui.desktop");
                let ok = if on {
                    std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&file,
                        format!("[Desktop Entry]\nType=Application\nName=OpenBot Alt\nComment=OpenBot Alt desktop GUI\nExec={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n", exe.display())).is_ok()
                } else {
                    let _ = std::fs::remove_file(&file);
                    !file.exists()
                };
                flash_status(&ui_c, if ok {
                    if on { "Launch at startup enabled".into() } else { "Launch at startup disabled".into() }
                } else { "Startup toggle failed (cannot write autostart file)".into() });
            });
            spawn_action(&w3, "/api/settings", Some(json!({"launch_at_startup": on})), "Startup setting");
        });
        let w4 = ui.as_weak();
        ui.on_check_all_updates(move || {
            let ui_c = w4.clone();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
                if let Ok(rt) = rt {
                    rt.block_on(async move {
                        let client = current_client();
                        let harnesses = client.get("/api/harnesses").await.and_then(|v| v.as_array().cloned()).unwrap_or_default();
                        let mut checked = 0;
                        let mut available: Vec<String> = Vec::new();
                        for h in &harnesses {
                            if h.get("installed").and_then(|v| v.as_bool()).unwrap_or(false) {
                                if let Some(id) = h.get("id").and_then(|v| v.as_str()) {
                                    checked += 1;
                                    if let Some(info) = client.post(&format!("/api/harnesses/{id}/check-update"), json!({})).await {
                                        if info.get("update_available").and_then(|v| v.as_bool()).unwrap_or(false) {
                                            available.push(id.to_string());
                                        }
                                    }
                                }
                            }
                        }
                        let msg = if available.is_empty() {
                            format!("All {checked} installed harness(es) up to date")
                        } else {
                            format!("Updates available: {} (download from Providers)", available.join(", "))
                        };
                        flash_status(&ui_c, msg);
                    });
                }
            });
        });
    }

    // ----- misc window/system callbacks (header pin, attach, voice replies, links) -----
    {
        let ui_w = ui.as_weak();
        ui.on_window_pin(move |on| {
            // always-on-top is bound in Slint (root.pinned); this only flashes feedback.
            flash_status(&ui_w, if on { "Window pinned on top".into() } else { "Window unpinned".into() });
        });
        let ui_w2 = ui.as_weak();
        ui.on_open_url(move |url| {
            let url = url.to_string();
            std::thread::spawn(move || {
                let _ = std::process::Command::new("xdg-open").arg(&url).spawn()
                    .or_else(|_| std::process::Command::new("open").arg(&url).spawn());
            });
            let _ = &ui_w2;
        });
        let ui_w3 = ui.as_weak();
        ui.on_attach_file(move || {
            let ui_c = ui_w3.clone();
            std::thread::spawn(move || {
                let picker = if std::process::Command::new("zenity").arg("--version").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false) {
                    Some(("zenity", vec!["--file-selection", "--title=Attach file"]))
                } else if std::process::Command::new("kdialog").arg("--version").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false) {
                    Some(("kdialog", vec!["--getopenfilename", "."]))
                } else { None };
                match picker {
                    Some((bin, args)) => {
                        match std::process::Command::new(bin).args(&args).output() {
                            Ok(out) if out.status.success() => {
                                let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
                                if !path.is_empty() {
                                    let _ = slint::invoke_from_event_loop(move || {
                                        if let Some(u) = ui_c.upgrade() {
                                            let cur = u.get_composer_text().to_string();
                                            u.set_composer_text(if cur.is_empty() { path.into() } else { format!("{cur} {path}").into() });
                                        }
                                    });
                                }
                            }
                            _ => flash_status(&ui_c, "File picker cancelled".into()),
                        }
                    }
                    None => flash_status(&ui_c, "No file picker found (install zenity or kdialog)".into()),
                }
            });
        });
        let ui_w4 = ui.as_weak();
        ui.on_voice_replies_toggled(move || {
            let f = ob_core::data_dir().join("voice-replies.txt");
            let on = std::fs::read_to_string(&f).map(|s| s.trim() == "on").unwrap_or(false);
            let _ = std::fs::write(&f, if on { "off" } else { "on" });
            if let Some(u) = ui_w4.upgrade() { u.set_voice_replies(!on); }
            flash_status(&ui_w4, if on { "Voice replies off".into() } else { "Voice replies on — new answers will be read aloud".into() });
        });
        let ui_w5 = ui.as_weak();
        ui.on_open_file(move |name| {
            let ui_c = ui_w5.clone();
            let name = name.to_string();
            std::thread::spawn(move || {
                if name.contains('/') || name.contains('\\') || name.contains("..") {
                    flash_status(&ui_c, "Invalid file name".into());
                    return;
                }
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
                if let Ok(rt) = rt {
                    rt.block_on(async move {
                        let client = current_client();
                        let sel = std::fs::read_to_string(ob_core::data_dir().join("selected-agent.txt")).map(|s| s.trim().to_string()).unwrap_or_default();
                        let agents = client.get("/api/agents").await.and_then(|v| v.as_array().cloned()).unwrap_or_default();
                        let ws = agents.iter().find(|a| a.get("id").and_then(|v| v.as_str()) == Some(sel.as_str()))
                            .and_then(|a| a.get("workspace")).and_then(|v| v.as_str()).unwrap_or("").to_string();
                        if ws.is_empty() {
                            flash_status(&ui_c, "No workspace for selected agent".into());
                        } else {
                            let path = format!("{ws}/{name}");
                            let _ = std::process::Command::new("xdg-open").arg(&path).spawn()
                                .or_else(|_| std::process::Command::new("open").arg(&path).spawn());
                        }
                    });
                }
            });
        });
    }

    // ----- auth flow / agent profile / favorites callbacks -----
    {
        let ui_w = ui.as_weak(); let shared = shared.clone(); let wake = wake.clone();
        ui.on_auth_open(move |harness| {
            let hid = harness.to_string();
            { let mut s = shared.lock().unwrap(); s.auth_open = true; s.auth_harness = hid.clone(); }
            if let Some(u) = ui_w.upgrade() {
                u.set_auth_dialog_open(true);
                u.set_auth_method_selected("".into());
                u.set_auth_provider_text("".into());
                u.set_auth_key_text("".into());
                u.set_auth_input_text("".into());
                u.set_auth_local_error("".into());
                u.set_auth_flow_show(false);
            }
            wake.notify_one();
        });
    }
    {
        let shared = shared.clone();
        ui.on_auth_close(move || {
            let mut s = shared.lock().unwrap();
            s.auth_open = false; s.auth_harness.clear();
        });
    }
    {
        let ui_w = ui.as_weak(); let shared = shared.clone(); let wake = wake.clone();
        ui.on_auth_start(move |harness, method, provider, key| {
            let ui_c = ui_w.clone(); let shared_c = shared.clone(); let wake_c = wake.clone();
            let harness_s = harness.to_string(); let method_s = method.to_string();
            let provider_s = provider.to_string(); let key_s = key.to_string();
            { let mut s = shared_c.lock().unwrap(); s.auth_open = true; s.auth_harness = harness_s.clone(); }
            spawn_client(move |client| async move {
                let _ = &shared_c;
                let mut body = json!({"method": method_s.trim()});
                if !provider_s.trim().is_empty() { body["provider"] = json!(provider_s.trim()); }
                if !key_s.trim().is_empty() { body["key"] = json!(key_s.trim()); }
                let resp = client.post(&format!("/api/harnesses/{}/auth/start", harness_s), body).await;
                let err = match &resp {
                    Some(v) => v.get("error").and_then(|e| e.as_str()).map(|s| s.to_string()),
                    None => Some("Sign-in request failed — daemon unreachable".into()),
                };
                let ui_e = ui_c.clone();
                if let Some(e) = err {
                    let _ = slint::invoke_from_event_loop(move || { if let Some(u) = ui_e.upgrade() { u.set_auth_local_error(e.into()); } });
                    flash_status(&ui_c, "Sign-in failed".into());
                } else {
                    let _ = slint::invoke_from_event_loop(move || { if let Some(u) = ui_e.upgrade() { u.set_auth_local_error("".into()); u.set_auth_key_text("".into()); u.set_auth_input_text("".into()); } });
                }
                wake_c.notify_one();
            });
        });
    }
    {
        let ui_w = ui.as_weak(); let wake = wake.clone();
        ui.on_auth_respond(move |harness, value| {
            let value = value.to_string();
            if value.trim().is_empty() { return; }
            let ui_c = ui_w.clone(); let wake_c = wake.clone();
            let harness_s = harness.to_string();
            spawn_client(move |client| async move {
                let resp = client.post(&format!("/api/harnesses/{}/auth/respond", harness_s), json!({"value": value.trim()})).await;
                let err = match &resp {
                    Some(v) => v.get("error").and_then(|e| e.as_str()).map(|s| s.to_string()),
                    None => Some("Daemon unreachable".into()),
                };
                let ui_e = ui_c.clone();
                if let Some(e) = err {
                    let _ = slint::invoke_from_event_loop(move || { if let Some(u) = ui_e.upgrade() { u.set_auth_local_error(e.into()); } });
                } else {
                    let _ = slint::invoke_from_event_loop(move || { if let Some(u) = ui_e.upgrade() { u.set_auth_local_error("".into()); u.set_auth_input_text("".into()); } });
                }
                wake_c.notify_one();
            });
        });
    }
    {
        let ui_w = ui.as_weak(); let wake = wake.clone();
        ui.on_auth_cancel(move |harness| {
            let ui_c = ui_w.clone(); let wake_c = wake.clone();
            let harness_s = harness.to_string();
            spawn_client(move |client| async move {
                let resp = client.post(&format!("/api/harnesses/{}/auth/cancel", harness_s), json!({})).await;
                if let Some(v) = resp {
                    if let Some(err) = v.get("error").and_then(|e| e.as_str()) {
                        let m = err.to_string(); let ui_e = ui_c.clone();
                        let _ = slint::invoke_from_event_loop(move || { if let Some(u) = ui_e.upgrade() { u.set_auth_local_error(m.into()); } });
                    }
                }
                wake_c.notify_one();
            });
        });
    }
    {
        let ui_w = ui.as_weak(); let wake = wake.clone();
        ui.on_auth_logout(move |harness, provider| {
            let ui_c = ui_w.clone(); let wake_c = wake.clone();
            let harness_s = harness.to_string(); let provider_s = provider.to_string();
            spawn_client(move |client| async move {
                let mut body = json!({});
                if !provider_s.trim().is_empty() { body["provider"] = json!(provider_s.trim()); }
                let resp = client.post(&format!("/api/harnesses/{}/auth/logout", harness_s), body).await;
                let err = match &resp {
                    Some(v) => v.get("error").and_then(|e| e.as_str()).map(|s| s.to_string()),
                    None => Some("Daemon unreachable".into()),
                };
                let ui_e = ui_c.clone();
                if let Some(e) = err {
                    let _ = slint::invoke_from_event_loop(move || { if let Some(u) = ui_e.upgrade() { u.set_auth_local_error(e.into()); } });
                    flash_status(&ui_c, "Sign-out failed".into());
                } else {
                    let _ = slint::invoke_from_event_loop(move || { if let Some(u) = ui_e.upgrade() { u.set_auth_local_error("".into()); u.set_auth_input_text("".into()); } });
                    flash_status(&ui_c, "Signed out".into());
                }
                wake_c.notify_one();
            });
        });
    }
    {
        let wake = wake.clone();
        ui.on_auth_refresh(move |_harness| { wake.notify_one(); });
    }
    {
        let shared = shared.clone(); let wake = wake.clone();
        ui.on_agent_panel_toggle(move |open| {
            let mut s = shared.lock().unwrap();
            s.agent_panel_open = open;
            s.profile_dirty = false;
            s.file_dirty = false;
            drop(s);
            wake.notify_one();
        });
    }
    {
        let shared = shared.clone();
        ui.on_agent_edit_touched(move |field| {
            let mut s = shared.lock().unwrap();
            match field.as_str() {
                "profile" => s.profile_dirty = true,
                "file" => s.file_dirty = true,
                _ => {}
            }
        });
    }
    {
        let ui_w = ui.as_weak(); let shared = shared.clone(); let wake = wake.clone();
        ui.on_save_agent_profile(move |name, instructions| {
            let ui_c = ui_w.clone(); let shared_c = shared.clone(); let wake_c = wake.clone();
            let name_s = name.to_string(); let instr_s = instructions.to_string();
            spawn_client(move |client| async move {
                let id = resolve_selected_agent(&client).await;
                if id.is_empty() { flash_status(&ui_c, "No agent selected".into()); return; }
                let resp = client.put(&format!("/api/agents/{id}"), json!({"name": name_s, "instructions": instr_s})).await;
                let ok = resp.as_ref().map(|v| v.get("id").is_some() && v.get("error").is_none()).unwrap_or(false);
                if ok {
                    shared_c.lock().unwrap().profile_dirty = false;
                    flash_status(&ui_c, "Agent profile saved".into());
                } else {
                    flash_status(&ui_c, "Could not save agent profile".into());
                }
                wake_c.notify_one();
            });
        });
    }
    {
        let ui_w = ui.as_weak(); let shared = shared.clone(); let wake = wake.clone();
        ui.on_save_instructions_file(move |text, expected| {
            let ui_c = ui_w.clone(); let shared_c = shared.clone(); let wake_c = wake.clone();
            let text_s = text.to_string(); let expected_s = expected.to_string();
            spawn_client(move |client| async move {
                let id = resolve_selected_agent(&client).await;
                if id.is_empty() { flash_status(&ui_c, "No agent selected".into()); return; }
                let resp = client.put(&format!("/api/agents/{id}/instructions-file"), json!({"text": text_s, "expected": expected_s})).await;
                if resp.as_ref().and_then(|v| v.get("ok")).and_then(|v| v.as_bool()).unwrap_or(false) {
                    shared_c.lock().unwrap().file_dirty = false;
                    let ui_e = ui_c.clone(); let t = text_s.clone();
                    let _ = slint::invoke_from_event_loop(move || { if let Some(u) = ui_e.upgrade() { u.set_instructions_file_original(t.into()); u.set_instructions_file_error("".into()); u.set_instructions_file_exists(true); } });
                    flash_status(&ui_c, "Instructions file saved".into());
                } else {
                    let msg = resp.as_ref().and_then(|v| v.get("error")).and_then(|e| e.as_str()).unwrap_or("Could not save instructions file").to_string();
                    shared_c.lock().unwrap().file_dirty = true;
                    let ui_e = ui_c.clone(); let m = msg.clone();
                    let _ = slint::invoke_from_event_loop(move || { if let Some(u) = ui_e.upgrade() { u.set_instructions_file_error(m.into()); } });
                    flash_status(&ui_c, msg);
                }
                wake_c.notify_one();
            });
        });
    }
    {
        let shared = shared.clone(); let wake = wake.clone();
        ui.on_reload_instructions_file(move || {
            shared.lock().unwrap().file_dirty = false;
            wake.notify_one();
        });
    }
    {
        let favorites = favorites.clone(); let wake = wake.clone();
        ui.on_toggle_favorite(move |harness, id| {
            let key = fav_key(&harness, &id);
            {
                let mut set = favorites.lock().unwrap();
                if !set.remove(&key) { set.insert(key); }
                save_favorites(&set);
            }
            wake.notify_one();
        });
    }

    ui.run().expect("slint run");
}

fn derive_mood(messages: &[Value]) -> &'static str {
    let mut latest_failed = false;
    let mut any_running = false; let mut any_pending = false;
    let mut last_done_ts = 0i64;
    for m in messages {
        match m.get("status").and_then(|s| s.as_str()) {
            Some("failed") => latest_failed = true,
            Some("running") => any_running = true,
            Some("pending") => any_pending = true,
            Some("done") => {
                if m.get("role").and_then(|r| r.as_str()) == Some("assistant") {
                    last_done_ts = last_done_ts.max(m.get("ts").and_then(|v| v.as_i64()).unwrap_or(0));
                }
            }
            _ => {}
        }
    }
    let now = chrono::Utc::now().timestamp();
    if latest_failed { "failed" } else if any_running { "working" } else if any_pending { "waiting" }
    else if last_done_ts > 0 && now - last_done_ts < 4 { "responded" } else { "idle" }
}

fn dictation_cmd_file() -> std::path::PathBuf { ob_core::data_dir().join("dictation-cmd.txt") }
fn set_dictation_cmd(on: bool) {
    let _ = std::fs::create_dir_all(ob_core::data_dir());
    let _ = std::fs::write(dictation_cmd_file(), if on { "on" } else { "off" });
}
fn take_dictation_cmd() -> Option<bool> {
    let p = dictation_cmd_file();
    let s = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::remove_file(&p);
    Some(s.trim() == "on")
}

/// Fire-and-report daemon action: runs on a worker thread against the
/// SELECTED server and flashes the outcome to the status line (previously
/// results/errors were silently discarded, so buttons looked dead).
fn spawn_action(ui_w: &slint::Weak<MainWindow>, path: &str, body: Option<Value>, label: &str) {
    let path = path.to_string();
    let label = label.to_string();
    let ui_c = ui_w.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
        if let Ok(rt) = rt {
            rt.block_on(async move {
                let client = current_client();
                let ok = if path.contains("/models") { client.get(&path).await.is_some() }
                    else if let Some(b) = body { client.post(&path, b).await.is_some() }
                    else { true };
                let msg = if ok { format!("{label} ✓") } else { format!("{label} failed — daemon unreachable? ({})", client.base) };
                flash_status(&ui_c, msg);
            });
        }
    });
}
