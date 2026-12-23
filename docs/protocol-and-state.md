# Protocol & state

## Daemon API (openbotd, default 127.0.0.1:4319)

Auth: `Authorization: Bearer <token>` (except `/health`, `/api/info`,
`/api/pair/start`, `/api/pair`). Pairing: desktop `POST /api/pair/start`
→ 6-digit code (5 min) + QR payload `openbot-alt://pair?url=…&code=…`;
client `POST /api/pair {code}` → token (stored SHA-256-hashed daemon-side).

| Route | Purpose |
|---|---|
| `GET /health` | liveness + protocol version |
| `GET /api/info` | version, port, cloudflare url |
| `POST /api/pair/start`, `POST /api/pair` | pairing |
| `GET /api/harnesses` | detection (env-override → managed → system), versions |
| `GET /api/harnesses/{id}/models` | **live** model catalogue (cached per-process) |
| `POST /api/harnesses/{id}/check-update` | latest upstream version check |
| `POST /api/harnesses/{id}/download` | managed download into runtimes dir |
| `GET /api/local-models` | Ollama `:11434` + LM Studio `:1234` probes |
| `GET/POST /api/agents`, `GET /api/agents/{id}/messages`, `POST …/messages|stop|pause` | agents + FIFO chat |
| `GET /api/notch` | dynamic-island presentation (failed>working>waiting>idle) |
| `GET /api/tunnels`, `POST /api/tunnels/cloudflare/start|stop` | Cloudflare/Tailscale status + quick/named tunnel |
| `POST /api/tunnels/opentunnel/start|stop|install` | OpenTunnel blind-TLS pairing transport (managed CLI, status/URL in `/api/tunnels`) |
| `GET /api/stats?agent_id=…&context_limit=…` | T3 Code-style machine load (CPU %, memory used/total, disk used/total, PSI pressure levels), OpenBot PSS/RSS/process CPU breakdown, and provider-reported context snapshot (`context_available`, used/limit/remaining/pct, input/cached/cache-write/output/reasoning, cost, auto-compact threshold, source/model). `context_limit` only merges fetched model metadata when the provider did not report a window; never estimates. |
| `POST /api/shutdown` | authenticated graceful daemon shutdown (tray "Quit OpenBot Alt") |
| `GET /api/stt/status`, `POST /api/stt/download`, `POST /api/stt/transcribe` | local Cohere STT (WAV upload → transcript) |
| `WS /ws?token=…` | push events: `message.delta/done/failed/queued`, `agent.state`, `harness.update`, `tunnel.update`, `stt.download/status`; client may send `{"kind":"dictation.transcript","agent_id":…,"text":…}` |

Message lifecycle: `pending` (queued, persisted) → `running` → `done|failed`.
Assistant turns create a persisted `running` placeholder that receives
streamed deltas (~280 ms flush), then final text + provider `usage` or is
replaced by a `system` failure card. `role: "handoff"` messages mark provider
context handoffs. `usage` snapshots are provider-reported only (no estimates).
The orchestration worker drains each agent's FIFO queue in order; a restart
re-enqueues persisted `pending` messages (crash-safe).

## On-disk state

- Config: `$XDG_CONFIG_HOME/openbot-alt/config.json` (directories crate) —
  bind/port, user-id subdomain, tunnel mode, STT auto-download, background/tray.
- Data: `$XDG_DATA_HOME/openbot-alt/` — `state.json` (agents, messages with
  per-message `usage`, queues, token hashes; atomic-rename writes),
  `usage/<agent-id>.json` (latest real provider token snapshot),
  `sessions/<agent-id>.json` (native provider session + handoff history),
  `cache/models-dev.json` (daily models.dev metadata cache),
  `workspaces/<agent-id>/`, `runtimes/<harness>/bin/…` (managed CLIs),
  `models/cohere-transcribe-2.0-nano/` (q4f16 ONNX + tokenizer),
  `gui-token.txt`, `cloudflared/config.yml`.
- Windows equivalents resolve via `directories::ProjectDirs`
  (`%APPDATA%`/`%LOCALAPPDATA%` under `run.openbot-alt`).

## STT model files (auto-downloaded)

From `onnx-community/cohere-transcribe-2.0-nano-ONNX`, lowest usable quant
set (q4f16): `onnx/encoder_model_q4f16.onnx{,_data}`,
`onnx/decoder_model_merged_q4f16.onnx{,_data}`, `tokenizer.json`,
`tokenizer_config.json`, configs (~373 MB total). Selection is by repo-tree
listing at download time (tier preference implemented in
`crates/ob-stt/src/download.rs`), size-verified, `.part` → atomic rename.

## Verified encoder/decoder contract (live, 2026-12-13)

- Encoder inputs: `input_features` float32 `[1, T, 128]` (time-major mel).
- Encoder outputs: `last_hidden_state` (f16), `word_timestamp_logits`,
  `word_boundary_logits`.
- Decoder inputs: `input_ids` i64, `encoder_hidden_states` f16,
  `past_key_values.{0..3}.decoder.{key,value}` `[1,4,S,128]`,
  `past_key_values.{0..3}.encoder.{key,value}` `[1,8,S,128]`.
- Decoder outputs: `logits`, `present.*` (thread `present.X` → `past_key_values.X`).
- Prompt `[13764, 7, 4, 5, 221, 21]`, EOS `3`, vocab `14965`, greedy argmax.
