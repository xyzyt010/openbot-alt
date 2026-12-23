//! Wire protocol shared by daemon (:4319), Slint GUI and the Kotlin Android
//! client. JSON, versioned. Keep field names identical in
//! `android/.../data/Protocol.kt`.

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
pub const DEFAULT_PORT: u16 = 4319;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Agent {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub instructions: String,
    /// harness id: codex|claude|opencode|pi|muse|grok|deepseek|openrouter|inception|antigravity|cursor|cline|kimi|devin|copilot|mistral|hermes|t3code|custom-acp|openai-compat
    #[serde(default = "default_agent_harness")]
    pub harness: String,
    #[serde(default)]
    pub model: String,
    #[serde(default = "default_agent_effort")]
    pub reasoning_effort: String,
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub avatar_seed: String,
    #[serde(default)]
    pub avatar_hue: Option<i32>,
    #[serde(default)]
    pub avatar_color: Option<String>,
    #[serde(default)]
    pub avatar_shape: String,
    #[serde(default)]
    pub avatar_expression: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub archived: bool,
}

fn default_agent_harness() -> String { "opencode".into() }
fn default_agent_effort() -> String { "medium".into() }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChatMessage {
    pub id: String,
    pub agent_id: String,
    pub role: String, // user|assistant|system|handoff|tool
    pub text: String,
    pub ts: i64,
    /// pending|running|done|failed|cancelled (user messages in FIFO queue)
    pub status: String,
    /// Provider-reported token usage for this assistant turn (when available).
    #[serde(default)]
    pub usage: Option<crate::usage::TokenUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SendMessageRequest {
    pub text: String,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
}

/// One authentication choice offered by a harness (browser OAuth, device
/// code, pasted code, API key, ...).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuthMethod {
    pub id: String,
    pub label: String,
    pub description: String,
    /// browser | device | paste | link | api_key | terminal | external
    pub kind: String,
    #[serde(default)]
    pub interactive: bool,
    #[serde(default)]
    pub requires_key: bool,
    #[serde(default)]
    pub key_env: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    /// true when the flow needs a target provider/integration id (Pi, OpenCode).
    #[serde(default)]
    pub target_required: bool,
    #[serde(default)]
    pub default_target: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HarnessAuthState {
    /// signed_in | signed_out | unknown | not_installed | error
    pub status: String,
    /// chatgpt | claude | api_key | oauth | ... (harness account kind)
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub signed_in: bool,
    #[serde(default)]
    pub api_key_saved: bool,
    #[serde(default)]
    pub api_key_in_use: bool,
    #[serde(default)]
    pub api_key_hint: Option<String>,
    #[serde(default)]
    pub methods: Vec<AuthMethod>,
    #[serde(default)]
    pub sign_in_hint: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub checked_at: i64,
    /// Non-secret provider list for Pi/OpenCode style multi-provider harnesses.
    #[serde(default)]
    pub providers: Vec<String>,
}

impl Default for HarnessAuthState {
    fn default() -> Self {
        Self {
            status: "unknown".into(), kind: String::new(), account: None, email: None,
            signed_in: false, api_key_saved: false, api_key_in_use: false, api_key_hint: None,
            methods: Vec::new(), sign_in_hint: String::new(), message: None, checked_at: 0,
            providers: Vec::new(),
        }
    }
}

/// Live sign-in flow state returned by `/api/harnesses/{id}/auth/*` and
/// pushed on the WebSocket as `kind: "harness.auth"`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AuthFlow {
    pub id: String,
    pub harness_id: String,
    pub method: String,
    /// starting | waiting | awaiting_input | awaiting_key | succeeded | failed | cancelled
    pub phase: String,
    /// code | paste | link | browser | device | api_key | external
    #[serde(default)]
    pub flow: String,
    #[serde(default)]
    pub verification_url: Option<String>,
    #[serde(default)]
    pub verification_url_complete: Option<String>,
    #[serde(default)]
    pub user_code: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub output_tail: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StartAuthRequest {
    #[serde(default)]
    pub method: Option<String>,
    /// target provider/integration for multi-provider harnesses (Pi, OpenCode)
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    /// OpenCode account server override
    #[serde(default)]
    pub server: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AuthRespondRequest {
    #[serde(default)]
    pub flow_id: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub callback_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SetApiKeyRequest {
    #[serde(default)]
    pub provider: Option<String>,
    pub key: String,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PatchAgentRequest {
    #[serde(default)] pub name: Option<String>,
    #[serde(default)] pub instructions: Option<String>,
    #[serde(default)] pub harness: Option<String>,
    #[serde(default)] pub model: Option<String>,
    #[serde(default)] pub reasoning_effort: Option<String>,
    #[serde(default)] pub workspace: Option<String>,
    #[serde(default)] pub archived: Option<bool>,
    #[serde(default)] pub avatar_shape: Option<String>,
    #[serde(default)] pub avatar_expression: Option<String>,
    #[serde(default)] pub avatar_color: Option<String>,
    #[serde(default)] pub avatar_hue: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairStartResponse {
    pub code: String,
    pub server_url: String,
    pub expires_at: i64,
    /// payload for QR: `openbot-alt://pair?url=…&code=…`
    pub qr_payload: String,
    /// Transport used for the pairing URL: opentunnel | cloudflare | tailscale | local
    #[serde(default)]
    pub via: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairRequest {
    pub code: String,
    #[serde(default)]
    pub device_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairResponse {
    pub token: String,
    pub server_url: String,
    pub protocol_version: u32,
}

/// Server→client push events on `/ws`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerEvent {
    pub kind: String, // message.delta|message.done|agent.state|harness.update|notch|dictation.level|tunnel.update|stt.status
    pub agent_id: Option<String>,
    pub payload: serde_json::Value,
}

/// Dynamic-island / notch presentation (mirrors openbot presentation modes).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum NotchMode {
    Idle,
    Working,
    Waiting,
    Failed,
    Responded,
    Connecting,
    Listening,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotchPresentation {
    pub mode: NotchMode,
    pub agent_id: Option<String>,
    pub title: String,
    pub subtitle: String,
    pub priority: i32,
}
