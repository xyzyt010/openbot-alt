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
| Reachability | WebRTC/Signal (Cloudflare tunnel retired upstream) | **Cloudflare Tunnel** primary: whole app at `https://bot.yellod.dpdns.org`, each user/server at `https://<user-id>.bot.yellod.dpdns.org` (same tunnel, wildcard ingress; quick-tunnel fallback). **Tailscale** private secondary: per-user tailnet login in-app, MagicDNS direct, devices only on your tailnet. See `docs/networking.md` |

## Status (verified on the dev machine, 2026-12-19)

- ✅ **v0.2 backend + UI haul**: 20 harnesses with auth methods and live in-app sign-in/out flows (CLI PTY, ACP, OpenCode account device flow with QR/code, Pi OAuth/paste, API keys in 0600 local storage), metadata-rich live model catalogs (context/output/vision/reasoning efforts/default), unified runner with profile/instructions/history composition, agent switching + per-send overrides, and Slint/Android UIs for T3-style model+effort picker, harness auth dialogs, and OpenBot agent profile/`AGENTS.md` editor. Live-verified on virtual X display: picker model+effort persisted, OpenCode device flow + cancel, profile save, workspace file save, and chat round-trip through the runner (`Reply with exactly OK` → `OK`).
- ✅ `cargo test --workspace` green (Bloub math, SHA-256, VAD/segmenter, DotScope, q4f16 file selection, mel frontend, auth parsers, runner/ACP/secrets).
- ✅ Daemon E2E: pair → create agent → queue message → real OpenCode run (`opencode/big-pickle`, free model pulled **live** via `opencode models`) → assistant replied through the FIFO queue.
- ✅ Harness detection: env override → managed → system precedence; found OpenCode 2.5.1 + Antigravity on this machine.
- ✅ STT model auto-download (q4f16 encoder+decoder, 373 MB) and **real local transcription on CPU**:
  `POST /api/stt/transcribe` on the JFK test wav → *"Ask not what your country can do for you. Ask what you can do for your country."* (~4 s incl. load).
- ✅ GUI builds (Slint/Skia, 2026-12-17; the LVGL port of 2026-12-15 is superseded) with animated Bloub bot (**Classic** + **Felt** styles, polygon canvas layers at 30 fps vs the old Slint 80 fps paths), **dark/light themes**, Dynamic Island notch pill (spring sizes, ASCII greeting cycle, hover-expand, Open-chat action) and AgentDock (all bots as seats + slide-out panel) as in-window overlays, quickstt-style recording pill + DotScope dictation traces, new-agent dialog, message hover actions (speak/copy/retry/delete), real QR pairing (LVGL qrcode widget), icon rail + bottom computer switcher (writes follow the selected server), and a full Settings page (General / Appearance / Notifications / Voice / Keyboard / App behavior / Dynamic Island / Agent dock / Updates / Local: General / Providers / Personality / Agent defaults / Storage / Network / About) mirroring upstream's menu organisation (see `docs/research-openbot-menus.md`). Verified on virtual displays (`scripts/gui-verify.sh` scenarios + `OPENBOT_GUI_SNAPSHOT` captures, interactive xdotool tests: send/Enter-send, settings toggle round-trip to the daemon, create-agent through the dialog, pair QR, dictation pill, dock panel).
- ✅ Android: `./gradlew :app:assembleDebug` **builds** (103 MB debug APK, ONNX Runtime native libs included; CameraX QR pairing, local Cohere STT service with FLOAT16-correct decoder tensors, KeyStore-encrypted token). JVM unit tests pass; on-device run still pending (no emulator/device on the dev box).
- ✅ TTS: Supertonic 3 direct-ONNX, Kokoro-82M (54 voices) and Pocket TTS all verified live via the provisioned sherpa-onnx runtime. All downloadable/selectable from Settings.
- ⏳ Desktop always-on mic dictation (`--features stt-live`) needs ALSA headers on Linux (`sudo apt install libasound2-dev`).

See **BLOCKERS.md** for the honest remaining-work list, and `docs/` for the
research reports (openbot backend, animations, Cohere STT, Rust stack).

## Build & run (Linux x86_64 / Windows x86_64)

```bash
# build deps for the LVGL GUI: libclang (bindgen) + SDL2 headers/lib + pkg-config
#   Debian/Ubuntu: sudo apt install libclang-dev clang pkg-config libsdl2-dev
#   (this dev box has no sudo: libclang was apt-downloaded to /tmp/opencode/libclang-deb;
#    `source scripts/lvgl-env.sh` points bindgen at it)
source scripts/lvgl-env.sh   # no-op when system libclang is installed

# daemon + GUI (ob-server defaults now include ONNX STT/TTS decode)
cargo build --workspace
cargo build -p ob-server   # /api/stt/transcribe + Supertonic decode work out of the box
./target/debug/openbotd &                          # listens on 127.0.0.1:4319
./target/debug/openbot-gui                         # attaches to daemon (spawns it if absent)

# desktop always-on mic dictation (Linux needs: sudo apt install libasound2-dev)
cargo build -p ob-gui --features stt-live

# release (small, low-RAM)
cargo build --release --workspace
```

`openbotd` runs headless (systemd user service in `scripts/`), keeps working
with the GUI closed, checks harness updates hourly, and auto-downloads
the Cohere Nano STT model on first run (config: `~/.config/openbot-alt/config.json`).

### Networking / pairing

1. Desktop GUI shows a 6-digit pairing code (or use `/api/pair/start`).
2. Phone app: enter server URL + code, or scan `openbot-alt://pair?url=…&code=…`.
3. Reachability (Settings → Network): **Cloudflare (primary)** — the app
   runs at `https://bot.yellod.dpdns.org`; set a user-id and your install
   becomes `https://<user-id>.bot.yellod.dpdns.org` on the same named
   tunnel (token-authenticated API behind TLS). **Tailscale (private)** —
   "Connect Tailscale…" opens your own tailnet login; once connected the
   app is reachable only by your tailnet devices at
   `http://<device>.<tailnet>.ts.net:4319` (auto-detected). Local use needs
   neither. Full model + one-time DNS steps: `docs/networking.md`.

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
