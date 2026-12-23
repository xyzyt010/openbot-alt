# OpenBot Alt

A Rust-native, low-RAM alternative to [nightly-labs/openbot](https://github.com/nightly-labs/openbot):
same local-first idea — persistent AI teammates (Codex, Claude, Grok, OpenCode,
Gemini, Cursor, Cline, Kimi, Devin, Copilot, Mistral, Hermes…), per-agent
workspaces + FIFO queues, live model catalogues pulled from each harness,
managed CLI downloads with hourly update checks, phone control — rebuilt as:

| Piece | Upstream openbot | This project |
|---|---|---|
| Daemon / host | Electron main + TS backend + SQLite | **`openbotd`**: single Rust binary (axum/tokio), loopback HTTP+WS, headless/systemd |
| Desktop GUI | Electron + SolidJS (Chromium) | **`openbot-gui`**: native **Slint** (Skia renderer, embedded Inter, native Material icons, neutral-black theme) fusing OpenBot + T3 Code + OpenCode: harness rail with auth status/update pills, T3-style provider/model + docked reasoning-effort picker, in-app sign-in/out flows (device/QR, browser/paste, API keys, OpenCode/Pi multi-provider), OpenBot-style agent profile/instructions drawer + workspace `AGENTS.md` editor, separate always-on-top notch + AgentDock windows |
| Mobile app | Expo/React Native | **Kotlin + Jetpack Compose** (`android/`), QR pairing, on-device STT |
| Bot avatar | Bloub SVG (`@norbert_bodziony/bloub`, MIT) | Same Bloub shapes/poses/expressions ported to Rust (Slint Path layers) and Kotlin (Compose Canvas), layered gradients/specular for the 3D plush look |
| Dictation animation | — | opencode-android **DotScope** LED oscilloscope + hold-to-talk circle (ported specs) |
| STT | cloud APIs | **Fully local**: Cohere Transcribe 2 Nano 450M (q4f16, CPU, verified) + Cohere Transcribe 2 2B (q4f16, verified on CPU; GPU via opt-in CUDA/DirectML builds) downloadable models, auto-downloaded, always-on clean-mode VAD; optional Groq Whisper-large-v3-turbo by API key |
| TTS | cloud APIs | **Fully local, downloadable voices**: Kokoro-82M (54 voices, sherpa-onnx), Pocket TTS (Kyutai), Supertonic 3 (direct ONNX, verified live) |
| Reachability / pairing | WebRTC/Signal (Cloudflare tunnel retired upstream) | **OpenTunnel** primary pairing transport: blind TLS tunnel (`anomalyco/opentunnel`), TLS terminates locally, deploy-once `https://<route>.<id>.opentunnel.xyz` URL installable/connectable in-app, QR + one-time code. **Cloudflare Tunnel** fallback (whole app at `https://bot.yellod.dpdns.org`, per-user subdomains, quick tunnel). **Tailscale** private secondary (per-user tailnet, MagicDNS direct). Local loopback needs neither. See `docs/networking.md` |

## Status (verified on the dev machine, 2026-12-23)

- ✅ **v0.5.0 T3 Code parity: real token/context telemetry, exact model wiring, context handoff, new picker + machine gauges (2026-12-23)**:
  - **Real context window, never estimated**: every harness now captures provider-reported token counters (`crates/ob-core/src/usage.rs`, `runner.rs`): Pi JSON stream (`--mode json`, `--session-id`), OpenCode JSON stream (`step_finish` tokens, `--session`), Claude Code JSON (`usage` + `modelUsage.contextWindow`, `--resume`), Codex JSON events (`turn.completed` usage + `thread_id`), ACP `PromptResponse.usage`, T3 Code JSON, Muse and OpenAI-compatible `usage`. Per-turn CLI output streams into the chat via stored placeholders (live deltas) instead of waiting for completion. Context gauge shows real `used / window` with input/cached/cache-write/output/reasoning/cost details, warning ≥80%, error ≥90% and an auto-compaction tick when the provider reports a threshold; unavailable providers show `—` (no estimate, no 128k fallback). Media/tool usage snapshots are persisted per agent and attached to assistant messages.
  - **T3 Code Machine load gauges**: CPU % (host + cgroup quota aware, primed at daemon start), Memory used/total (host `MemAvailable`), Disk used/total, with Linux PSI-based pressure levels (none/elevated/severe) and disk thresholds matching T3 Code. The details popover shows CPU count/host/process %, available memory, cgroup limit, free storage/path, PSS/RSS/process CPU breakdown, and a full context breakdown.
  - **Exact provider/model wiring for the dropdowns**: OpenCode model catalogue is enriched from models.dev with real context windows, max output, vision modalities, display names and **exact per-model thinking variants** (`reasoning_options` → low/high/max, etc.; models with no variant expose no thinking options). Pi/OpenRouter live catalogue (379 models on this box) gets accurate metadata and decimal windows; systems are grouped by sub-provider in the picker. Claude fetches Anthropic `/v1/models` when an API key is configured; Codex reads app-server `model/list`; ACP/Custom ACP parse context/output/reasoning metadata; the picker opens with live refresh, shows provider status and source line, search, favorites, grouped headers and a separate composer **Thinking** dropdown with friendly level names/descriptions and model-default fallback.
  - **Context handoff + native sessions**: same-provider turns resume the provider's native session (OpenCode `--session`, Pi `--session-id`, Claude `--resume`, Codex `exec resume`, T3 thread send); switching provider/model inserts a *Context handoff* timeline divider and carries a bounded (~16k tokens / 64KB) T3-style transcript into the new provider, clearing the context gauge until the new provider reports real tokens. Toggle in Settings → General → **Context handoff** (`context_handoff`, default on); failed handoffs never resume the old provider session.
  - **GUI polish**: provider selector + nested harness dropdown + grouped models + thinking column/effort dropdown, concise provider metadata (context/output/tags), handoff divider and per-message usage footers, failed turn cards with friendly provider messages (including truncated OpenRouter/Pi JSON), and system tray menu with **Show GUI**, **Quit GUI (daemon keeps running)** and **Quit OpenBot Alt (GUI and daemon)** (`POST /api/shutdown`).
  - Verified live against real OpenCode free models and Pi (OpenRouter free model): provider-reported context (`6.2k–6.4k / 200k` OpenCode, `1.9k / 1M` Pi), native session resume (assistant remembered prior turns), OpenCode model-switch context handoff (DeepSeek V4.1 Flash → Big Pickle answered from handed-off history), exact thinking variants (`low/high/max`, `none/high`, no-variant models), grouped live catalogues (OpenCode live + models.dev, 379 Pi/OpenRouter models), clean provider errors (HTTP 402/429), settings handoff off → fresh context, Android 0.5.0 APK/AAB build, `cargo test -p ob-core --lib` (40 passed), and Xvfb Skia dark/light screenshots.
- ✅ **v0.4.0 optional resource stats + polish (2026-12-20)**: T3 Code-style optional stats strip above the chat showing **PSS memory used / limit** (sum of `/proc/<pid>/smaps_rollup` PSS across `openbotd`, `openbot-gui` and managed children; cgroup `memory.max` or host RAM), **storage used / total**, **context tokens / model window** (estimated from instructions + last 12 messages) and **CPU used / available cores**, each with a mini gauge and warning/danger colours. Click any chip or **Details** for a Resource usage popover (system RAM used/available, filesystem path/free space, context estimate notes and host vs OpenBot CPU). Controlled by Settings → General → **Show resource stats** (`show_resource_stats`, default on) and backed by the new authenticated `GET /api/stats?agent_id=…&context_limit=…` endpoint (`crates/ob-core/src/stats.rs`). Tiny-feature pass: provider JSON failures now collapse to the human message + HTTP status (e.g. OpenCode `Free usage limit reached … (HTTP 429)` instead of raw streamed JSON), failed turns render as wrapped `Turn failed` system cards with copy/delete actions and no horizontal overflow, sidebar status line simplified, Bloub 256/512 app icon + `.desktop` launcher, and `scripts/install-release.sh` for downloading/verifying/installing published releases into `~/.local`. Verified on Xvfb + Skia in dark/light themes (toggle off hides the strip and persists), with context updating after a real turn.
- ✅ **v0.3.0 native UI frontend (2026-12-19)**: redesigned Slint + Skia desktop UI with a crisp neutral-black/light theme system (`theme.slint`), native Material Symbols vectors (168 icons from Google's set), official provider brand marks (LobeHub/Simple Icons/T3 Code → `brands.slint`), left rail + agent/harness sidebar, OpenBot chat with Bloub hero and clean bubbles, unified composer with T3-style model + reasoning-effort picker, full pages for Providers, Threads, Usage, Files, Workflows and New agent, in-app auth dialog with QR/device code, agent profile drawer + `AGENTS.md` editor, and a complete 16-section Settings area (General, Appearance, Notifications, Voice & dictation, Keyboard, App behavior, Dynamic Island, Agent dock, Updates, Local overview, Providers, Personality, Agent defaults, Storage, Network & pairing, About). **OpenTunnel pairing** is integrated end-to-end: backend install (SHA-256 verified)/start/stop, managed `serve` child, status + URL in `/api/tunnels`, pairing preference with Cloudflare/Tailscale fallbacks, and a polished Pair modal; verified live on Xvfb + Skia: in-app install, connect/provision, fresh QR/code, public `https://<route>.<id>.opentunnel.xyz/health`, and pairing through the public URL. Live-verified also: model+effort switch persisted, new-agent creation (Bloub/colour/instructions), profile save, workspace `AGENTS.md` save, provider catalog page, settings pages, light theme, and chat round-trip (`Reply with exactly OK` → `OK`).
- ✅ **v0.2 backend + UI haul**: 20 harnesses with auth methods and live in-app sign-in/out flows (CLI PTY, ACP, OpenCode account device flow with QR/code, Pi OAuth/paste, API keys in 0600 local storage), metadata-rich live model catalogs (context/output/vision/reasoning efforts/default), unified runner with profile/instructions/history composition, agent switching + per-send overrides, and Slint/Android UIs for T3-style model+effort picker, harness auth dialogs, and OpenBot agent profile/`AGENTS.md` editor. Live-verified on virtual X display: picker model+effort persisted, OpenCode device flow + cancel, profile save, workspace file save, and chat round-trip through the runner (`Reply with exactly OK` → `OK`).
- ✅ `cargo test --workspace` green (Bloub math, SHA-256, VAD/segmenter, DotScope, q4f16 file selection, mel frontend, auth parsers, runner/ACP/secrets).
- ✅ Daemon E2E: pair → create agent → queue message → real OpenCode run (`opencode/big-pickle`, free model pulled **live** via `opencode models`) → assistant replied through the FIFO queue.
- ✅ Harness detection: env override → managed → system precedence; found OpenCode 2.5.1 + Antigravity on this machine.
- ✅ STT model auto-download (q4f16 encoder+decoder, 373 MB) and **real local transcription on CPU**:
  `POST /api/stt/transcribe` on the JFK test wav → *"Ask not what your country can do for you. Ask what you can do for your country."* (~4 s incl. load).
- ✅ GUI builds (Slint/Skia, verified under Xvfb with Skia and femtovg) with animated Bloub bot (**Classic** + **Felt** styles), **dark/light themes**, Dynamic Island notch pill (spring sizes, greeting cycle, hover-expand, open-chat action), AgentDock (all bots as seats + slide-out panel), DotScope dictation pill, QR pairing modal (OpenTunnel-first), T3-style model/effort picker, provider brand marks, and the full 16-section Settings area. Verified on virtual displays with interactive xdotool scenarios plus screenshots read back (screenshots kept in `/tmp/opencode/ui-shots-v030` on the dev box).
- ✅ Android: `./gradlew :app:assembleDebug` **builds** (103 MB debug APK, ONNX Runtime native libs included; CameraX QR pairing, local Cohere STT service with FLOAT16-correct decoder tensors, KeyStore-encrypted token). JVM unit tests pass; on-device run still pending (no emulator/device on the dev box).
- ✅ TTS: Supertonic 3 direct-ONNX, Kokoro-82M (54 voices) and Pocket TTS all verified live via the provisioned sherpa-onnx runtime. All downloadable/selectable from Settings.
- ⏳ Desktop always-on mic dictation (`--features stt-live`) needs ALSA headers on Linux (`sudo apt install libasound2-dev`).

See **BLOCKERS.md** for the honest remaining-work list, and `docs/` for the
research reports (openbot backend, animations, Cohere STT, Rust stack).

## Build & run (Linux x86_64 / Windows x86_64)

```bash
# Linux build deps for the Slint/Skia GUI: clang/libclang (Skia bindings) + pkg-config
#   Debian/Ubuntu: sudo apt install clang libclang-dev pkg-config libxkbcommon-dev \
#                  libfontconfig1-dev libgl1-mesa-dev libvulkan-dev
#   (this dev box has no sudo; the build works with the system toolchain + Cargo cache)

# daemon + GUI
cargo build --release -p ob-server -p ob-gui
./target/release/openbotd &                        # listens on 127.0.0.1:4319
./target/release/openbot-gui                       # attaches to daemon (spawns it if absent)

# desktop always-on mic dictation (Linux needs: sudo apt install libasound2-dev)
cargo build -p ob-gui --features stt-live

# release (small, low-RAM)
cargo build --release --workspace
```

Install a published release (downloads the Linux binaries, verifies `SHA256SUMS`,
installs to `~/.local/bin` plus menu entry + Bloub icon):

```bash
scripts/install-release.sh 0.5.0     # or omit version for the latest release
```

`openbotd` runs headless (systemd user service in `scripts/`), keeps working
with the GUI closed, checks harness updates hourly, and auto-downloads
the Cohere Nano STT model on first run (config: `~/.config/openbot-alt/config.json`).

### Networking / pairing

1. Desktop GUI shows a 6-digit pairing code (or use `/api/pair/start`).
2. Phone app: enter server URL + code, or scan `openbot-alt://pair?url=…&code=…`.
3. Reachability (Settings → Network & pairing): **OpenTunnel (primary)** —
   a blind TLS tunnel (`anomalyco/opentunnel`) gives this computer a
   `https://<route>.<id>.opentunnel.xyz` URL; TLS terminates locally so the
   relay never sees plaintext or the private key. Install/connect it from
   the Pair modal or Settings; pairing QR codes and links use it whenever it
   is connected. **Cloudflare** (`https://bot.yellod.dpdns.org`, optional
   per-user subdomain) and **Tailscale** (private tailnet, auto-detected)
   remain fallbacks; local loopback needs neither. Full steps + API surface:
   `docs/networking.md`.

### Android

```bash
cd android
./gradlew :app:assembleDebug   # needs JDK 17 + Android SDK 35; or open in Android Studio
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

The Android app is a client (agents/chat/harnesses) with the Bloub bot and
DotScope dictation, plus fully-local STT: the Cohere Nano model downloads via
WorkManager after first launch and an always-on foreground service
(microphone type) transcribes on-device in clean mode.

## Layout

```
crates/ob-core    harness registry/detection/live-models/updates, ACP+Codex clients,
                  orchestration store, tunnels, Bloub math, DotScope sim, protocol
crates/ob-stt     Cohere Nano download (q4f16), mel frontend, ONNX engine (ort),
                  energy VAD + always-on clean-mode segmenter, mic capture (cpal)
crates/ob-server  openbotd: HTTP+WS API, pairing, FIFO orchestration worker, tunnels
crates/ob-gui     LVGL GUI (rs_lvgl_ui): Bloub bot (Classic + Felt) as canvas polygon
                   layers, notch + AgentDock overlays, DotScope composer traces;
                   design tokens in src/theme.rs, icons = LVGL symbol glyphs +
                   hand-drawn canvas glyphs (src/bot.rs)
android/          Kotlin Compose client + local STT (ONNX Runtime Android)
docs/             research reports + protocol/state docs + networking.md
scripts/          systemd units + install helpers + gui-verify.sh (virtual-display
                   screenshot/input verification loop on Xvfb :99)
```

## Credits / licence

New code: MIT (see `NOTICE`). The bot avatar geometry/poses/expressions are
ported from `@norbert_bodziony/bloub` 0.7.0 (MIT, Jérémy Perret) with
attribution. Desktop icons are LVGL's built-in symbol glyphs (Font Awesome subset) plus
hand-drawn canvas glyphs. (The earlier Slint GUI used generated Material
Symbols vector paths; that frontend was replaced by LVGL.)
Architecture/behaviour facts were studied from the open-source
nightly-labs/openbot repository (Polyform Noncommercial — no code copied;
see NOTICE). “OpenBot” is a trademark of its respective owner; this is an
independent alternative implementation.
