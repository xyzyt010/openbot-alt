use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub bind_addr: String,     // default 127.0.0.1 (tunnel exposes it); "0.0.0.0" for LAN
    pub port: u16,
    pub user_id: String,       // for cloudflare sub-url: https://<user_id>.<domain>
    pub tunnel_domain: String, // e.g. openbot.run-style own domain; empty = quick tunnel
    pub cloudflare_tunnel_name: String,
    #[serde(default)]
    pub cloudflare_autostart: bool, // start the named tunnel with the daemon (needs credentials provisioned)
    pub prefer_tailscale: bool,
    /// OpenTunnel (blind TLS tunnel) is the default pairing transport.
    #[serde(default = "default_true")]
    pub prefer_opentunnel: bool,
    #[serde(default = "default_opentunnel_profile")]
    pub opentunnel_profile: String,
    #[serde(default)]
    pub opentunnel_autostart: bool,
    pub auto_download_harnesses: bool,
    pub auto_download_stt_on_first_run: bool,
    pub stt_always_on_clean_mode: bool,
    pub keep_running_in_background: bool, // tray visibility when GUI closes
    pub hour_checks: bool,                // hourly harness update checks (openbot parity)
    #[serde(default = "default_stt_model")]
    pub stt_model: String, // cohere-nano-450m (cpu) | cohere-2b (gpu)
    #[serde(default)]
    pub groq_api_key: String, //cloud Whisper fallback; env GROQ_API_KEY overrides
    #[serde(default = "default_tts_engine")]
    pub tts_engine: String, // kokoro | pocket | supertonic
    #[serde(default)]
    pub tts_voice: String,
    #[serde(default = "default_bot_style")]
    pub bot_style: String, // classic | felt (exact OpenBot felt look)
    #[serde(default = "default_theme")]
    pub theme: String, // dark | light (GUI colour theme)
    #[serde(default)]
    pub pairing_tokens_sha256: Vec<String>,
    #[serde(default)]
    pub custom_acp_agents: Vec<CustomAcpAgent>,
    // --- GUI behaviour settings (Settings page; persisted, honored by GUI/daemon) ---
    #[serde(default = "default_send_shortcut")]
    pub send_shortcut: String, // enter | ctrl-enter
    #[serde(default = "default_sort_chats")]
    pub sort_chats: String, // unread | recent | manual
    #[serde(default = "default_true")]
    pub compact_actions: bool,
    #[serde(default = "default_true")]
    pub show_steps: bool,
    /// Optional T3-style machine load + context strip in chat (CPU, memory,
    /// storage and provider-reported context window).
    #[serde(default = "default_true")]
    pub show_resource_stats: bool,
    /// Carry the conversation across provider/model switches (T3 Code-style
    /// context handoff) instead of starting the new provider cold.
    #[serde(default = "default_true")]
    pub context_handoff: bool,
    #[serde(default = "default_true")]
    pub notify_failures: bool,
    #[serde(default = "default_true")]
    pub notify_task_replies: bool,
    #[serde(default)]
    pub launch_at_startup: bool,
    #[serde(default = "default_true")]
    pub show_tray: bool,
    #[serde(default = "default_true")]
    pub notch_idle: bool,
    #[serde(default = "default_true")]
    pub notch_greeting: bool,
    #[serde(default = "default_true")]
    pub notch_on_top: bool,
    #[serde(default = "default_true")]
    pub dock_visible: bool,
    #[serde(default = "default_true")]
    pub dock_tuck: bool,
    #[serde(default = "default_tts_speed")]
    pub tts_speed: f32,
    #[serde(default = "default_harness")]
    pub default_harness: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default = "default_reasoning_effort")]
    pub default_reasoning_effort: String,
    // --- notification kinds (persisted; Failures/Task replies gate the notch) ---
    #[serde(default = "default_true")]
    pub notify_questions: bool,
    #[serde(default = "default_true")]
    pub notify_approvals: bool,
    #[serde(default = "default_true")]
    pub notify_signin: bool,
    #[serde(default = "default_true")]
    pub notify_browser_handoffs: bool,
    #[serde(default = "default_true")]
    pub notify_routine_results: bool,
    #[serde(default = "default_true")]
    pub notify_channel_messages: bool,
    #[serde(default = "default_true")]
    pub notify_thread_replies: bool,
    #[serde(default = "default_true")]
    pub desktop_notifications: bool,
    #[serde(default = "default_true")]
    pub notify_preview: bool,
    #[serde(default)]
    pub notify_sound: String,
    #[serde(default)]
    pub notify_action_sounds: String,
    // --- dynamic island ---
    #[serde(default = "default_true")]
    pub notch_enabled: bool,
    #[serde(default = "default_true")]
    pub notch_additional_displays: bool,
    #[serde(default = "default_true")]
    pub island_local: bool,
    #[serde(default = "default_true")]
    pub island_remote: bool,
    #[serde(default = "default_true")]
    pub island_new_servers: bool,
    #[serde(default = "default_notch_width_pct")]
    pub notch_width_pct: f64,
    #[serde(default = "default_notch_height_pct")]
    pub notch_height_pct: f64,
    // --- agent dock ---
    #[serde(default = "default_dock_position")]
    pub dock_position: String,
    #[serde(default = "default_dock_display")]
    pub dock_display: String,
    #[serde(default = "default_dock_edge")]
    pub dock_edge: String,
    #[serde(default = "default_dock_size_pct")]
    pub dock_size_pct: f64,
    #[serde(default)]
    pub dock_strip: bool,
    #[serde(default = "default_true")]
    pub dock_finished: bool,
    #[serde(default)]
    pub dock_new_msgs: bool,
    // --- updates (stored; harness checks are the functional path) ---
    #[serde(default)]
    pub updates_early_access: bool,
    #[serde(default = "default_true")]
    pub updates_auto_download: bool,
    #[serde(default)]
    pub updates_auto_install: bool,
    #[serde(default = "default_true")]
    pub updates_allow_members: bool,
    // --- app behavior / local ---
    #[serde(default = "default_true")]
    pub restore_workspace: bool,
    #[serde(default = "default_true")]
    pub fast_connection: bool,
    #[serde(default)]
    pub keep_awake: bool,
    #[serde(default)]
    pub keep_awake_battery: bool,
    #[serde(default = "default_true")]
    pub load_remote_content: bool,
    #[serde(default = "default_true")]
    pub quick_ack: bool,
    #[serde(default)]
    pub commit_coauthor: bool,
    #[serde(default = "default_personality_preset")]
    pub personality_preset: String,
    #[serde(default)]
    pub personality_instructions: String,
    #[serde(default = "default_agent_timezone")]
    pub agent_timezone: String,
    #[serde(default)]
    pub agent_turn_limit: String,
    // --- appearance / misc prefs (stored config; GUI applies what it can) ---
    #[serde(default = "default_theme_mode")]
    pub theme_mode: String, // dark | system | light
    #[serde(default = "default_logo_color")]
    pub logo_color: String,
    #[serde(default = "default_chat_color_pref")]
    pub chat_color_pref: String,
    #[serde(default = "default_bubbles_pref")]
    pub bubbles_pref: String,
    #[serde(default = "default_chat_bg_pref")]
    pub chat_bg_pref: String,
    #[serde(default = "default_backdrop_pref")]
    pub backdrop_pref: String,
    #[serde(default = "default_language_pref")]
    pub language_pref: String,
    #[serde(default = "default_iface_size_pref")]
    pub iface_size_pref: String,
    #[serde(default = "default_iface_font_pref")]
    pub iface_font_pref: String,
    #[serde(default = "default_code_font_pref")]
    pub code_font_pref: String,
    #[serde(default = "default_true")]
    pub motion_blur: bool,
    #[serde(default = "default_true")]
    pub motion_faces: bool,
    #[serde(default = "default_true")]
    pub motion_startup: bool,
    #[serde(default = "default_ext_links")]
    pub ext_links: String,
    #[serde(default = "default_dictation_language")]
    pub dictation_language: String,
    #[serde(default = "default_preferred_langs")]
    pub preferred_langs: String,
    #[serde(default = "default_voice_pause_before")]
    pub voice_pause_before: String,
    #[serde(default)]
    pub server_name: String,
}

fn default_true() -> bool { true }
fn default_opentunnel_profile() -> String { "openbot-alt".into() }
fn default_send_shortcut() -> String { "enter".into() }
fn default_sort_chats() -> String { "unread".into() }
fn default_tts_speed() -> f32 { 1.0 }
fn default_harness() -> String { "opencode".into() }
fn default_reasoning_effort() -> String { "medium".into() }
fn default_notch_width_pct() -> f64 { 75.0 }
fn default_notch_height_pct() -> f64 { 95.0 }
fn default_dock_position() -> String { "Above other apps".into() }
fn default_dock_display() -> String { "With the OpenBot window".into() }
fn default_dock_edge() -> String { "Right".into() }
fn default_dock_size_pct() -> f64 { 100.0 }
fn default_personality_preset() -> String { "Friendly".into() }
fn default_agent_timezone() -> String { "System".into() }
fn default_theme_mode() -> String { "dark".into() }
fn default_logo_color() -> String { "#d6adf2".into() }
fn default_chat_color_pref() -> String { "None".into() }
fn default_bubbles_pref() -> String { "Solid".into() }
fn default_chat_bg_pref() -> String { "Default".into() }
fn default_backdrop_pref() -> String { "None".into() }
fn default_language_pref() -> String { "System default".into() }
fn default_iface_size_pref() -> String { "100%".into() }
fn default_iface_font_pref() -> String { "Default (Inter)".into() }
fn default_code_font_pref() -> String { "Default".into() }
fn default_ext_links() -> String { "Default browser".into() }
fn default_dictation_language() -> String { "Automatic".into() }
fn default_preferred_langs() -> String { "English".into() }
fn default_voice_pause_before() -> String { "1 s".into() }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomAcpAgent {
    pub id: String,
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
}

fn default_stt_model() -> String { "cohere-nano-450m".into() }
fn default_tts_engine() -> String { "kokoro".into() }
fn default_bot_style() -> String { "classic".into() }
fn default_theme() -> String { "dark".into() }

impl Default for Config {
    fn default() -> Self {
        Self {
            bind_addr: "127.0.0.1".into(),
            port: crate::protocol::DEFAULT_PORT,
            user_id: String::new(),
            // Primary public host (Cloudflare named tunnel ingress):
            // https://bot.yellod.dpdns.org — per-user installs add their
            // user_id as a further subdomain: https://<user_id>.bot.yellod.dpdns.org
            tunnel_domain: "bot.yellod.dpdns.org".into(),
            cloudflare_tunnel_name: "openbot-alt".into(),
            cloudflare_autostart: false,
            prefer_tailscale: false,
            prefer_opentunnel: true,
            opentunnel_profile: default_opentunnel_profile(),
            opentunnel_autostart: false,
            auto_download_harnesses: false,
            auto_download_stt_on_first_run: true,
            stt_always_on_clean_mode: true,
            keep_running_in_background: true,
            hour_checks: true,
            stt_model: default_stt_model(),
            groq_api_key: String::new(),
            tts_engine: default_tts_engine(),
            tts_voice: String::new(),
            bot_style: default_bot_style(),
            theme: default_theme(),
            pairing_tokens_sha256: Vec::new(),
            custom_acp_agents: Vec::new(),
            send_shortcut: default_send_shortcut(),
            sort_chats: default_sort_chats(),
            compact_actions: true,
            show_steps: true,
            show_resource_stats: true,
            context_handoff: true,
            notify_failures: true,
            notify_task_replies: true,
            launch_at_startup: false,
            show_tray: true,
            notch_idle: true,
            notch_greeting: true,
            notch_on_top: true,
            dock_visible: true,
            dock_tuck: true,
            tts_speed: 1.0,
            default_harness: default_harness(),
            default_model: String::new(),
            default_reasoning_effort: default_reasoning_effort(),
            notify_questions: true,
            notify_approvals: true,
            notify_signin: true,
            notify_browser_handoffs: true,
            notify_routine_results: true,
            notify_channel_messages: true,
            notify_thread_replies: true,
            desktop_notifications: true,
            notify_preview: true,
            notify_sound: String::new(),
            notify_action_sounds: String::new(),
            notch_enabled: true,
            notch_additional_displays: true,
            island_local: true,
            island_remote: true,
            island_new_servers: true,
            notch_width_pct: default_notch_width_pct(),
            notch_height_pct: default_notch_height_pct(),
            dock_position: default_dock_position(),
            dock_display: default_dock_display(),
            dock_edge: default_dock_edge(),
            dock_size_pct: default_dock_size_pct(),
            dock_strip: false,
            dock_finished: true,
            dock_new_msgs: false,
            updates_early_access: false,
            updates_auto_download: true,
            updates_auto_install: false,
            updates_allow_members: true,
            restore_workspace: true,
            fast_connection: true,
            keep_awake: false,
            keep_awake_battery: false,
            load_remote_content: true,
            quick_ack: true,
            commit_coauthor: false,
            personality_preset: default_personality_preset(),
            personality_instructions: String::new(),
            agent_timezone: default_agent_timezone(),
            agent_turn_limit: String::new(),
            theme_mode: default_theme_mode(),
            logo_color: default_logo_color(),
            chat_color_pref: default_chat_color_pref(),
            bubbles_pref: default_bubbles_pref(),
            chat_bg_pref: default_chat_bg_pref(),
            backdrop_pref: default_backdrop_pref(),
            language_pref: default_language_pref(),
            iface_size_pref: default_iface_size_pref(),
            iface_font_pref: default_iface_font_pref(),
            code_font_pref: default_code_font_pref(),
            motion_blur: true,
            motion_faces: true,
            motion_startup: true,
            ext_links: default_ext_links(),
            dictation_language: default_dictation_language(),
            preferred_langs: default_preferred_langs(),
            voice_pause_before: default_voice_pause_before(),
            server_name: String::new(),
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        crate::config_dir().join("config.json")
    }
    pub fn load_or_default() -> Self {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(s) => match serde_json::from_str(&s) {
                Ok(v) => v,
                Err(e) => {
                    let q = path.with_extension(format!("json.corrupt-{}", chrono::Utc::now().timestamp()));
                    let _ = std::fs::rename(&path, &q);
                    eprintln!("openbot-alt: config.json is corrupt ({e}); quarantined to {} — using defaults", q.display());
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }
    pub fn save(&self) -> anyhow::Result<()> {
        let p = Self::path();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        if let Ok(f) = std::fs::File::open(&tmp) { let _ = f.sync_all(); }
        std::fs::rename(&tmp, &p)?;
        Ok(())
    }
    /// Normalize a user-entered domain/host: strip scheme, path and trailing dots.
    pub fn normalize_host(s: &str) -> String {
        let s = s.trim().trim_start_matches("https://").trim_start_matches("http://");
        let s = s.split('/').next().unwrap_or("");
        s.trim_end_matches('.').trim().to_string()
    }

    /// Cloudflare public URL. Primary install (no user_id) is the apex
    /// tunnel host itself, e.g. `https://bot.yellod.dpdns.org`; each user
    /// gets a further subdomain `https://<user_id>.<tunnel_domain>`.
    pub fn cloudflare_public_url(&self) -> Option<String> {
        let domain = Self::normalize_host(&self.tunnel_domain);
        if domain.is_empty() {
            return None;
        }
        let user = self.user_id.trim();
        if user.is_empty() {
            Some(format!("https://{domain}"))
        } else {
            Some(format!("https://{user}.{domain}"))
        }
    }
}
