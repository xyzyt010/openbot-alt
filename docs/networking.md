# Networking / reachability model

The daemon (`openbotd`, port 4319 on loopback) is reachable four ways.
Local use always works with no networking at all. OpenTunnel is the default
pairing transport; Cloudflare and Tailscale remain available as fallbacks.

## 1. OpenTunnel — PRIMARY pairing transport (blind TLS)

[OpenTunnel](https://github.com/anomalyco/opentunnel) gives each computer a
public `https://<route>.<id>.opentunnel.xyz` URL through a **blind TLS relay**:
the hosted relay forwards the TLS ClientHello and encrypted bytes, while the
`opentunnel` CLI running next to `openbotd` terminates TLS with a certificate
whose private key never leaves this machine. The relay never sees HTTP
plaintext or the private key. Route names are random 16-character labels by
default, so URLs cannot be guessed; the daemon still requires the Bearer
pairing token on every API call and one-time pairing codes for enrollment.

How it works in code (`crates/ob-core/src/tunnel.rs`, `crates/ob-server/src/main.rs`):

- Config fields: `prefer_opentunnel` (default `true`), `opentunnel_profile`
  (default `"openbot-alt"`), `opentunnel_autostart` (default `false`).
- The daemon drives the official CLI using the shared on-disk profile layout
  (`$XDG_CONFIG_HOME/opentunnel/<profile>.toml`,
  `$XDG_DATA_HOME/opentunnel/<profile>/{tunnel.json,token,private-key.pem,certificate.pem,chain.pem}`).
- `POST /api/tunnels/opentunnel/install` downloads the platform release into
  `<data_dir>/runtimes/opentunnel/bin/opentunnel` and verifies `SHA256SUMS`.
- `POST /api/tunnels/opentunnel/start` runs `opentunnel route add 127.0.0.1:4319`
  (provisioning identity + ACME certificate on first use). If no systemd/launchd
  user service attaches, the daemon hosts `opentunnel serve` as a managed child
  and waits until the bridge reports `connected`.
- `POST /api/tunnels/opentunnel/stop` kills the managed child and runs
  `opentunnel down`.
- `GET /api/tunnels` reports `opentunnel_installed`, `opentunnel_running`,
  `opentunnel_service`, `opentunnel_url`, `opentunnel_hostname`,
  `opentunnel_route`, `opentunnel_profile`, `opentunnel_error`,
  `prefer_opentunnel`.
- `POST /api/pair/start` picks the live pairing URL in this order:
  Tailscale when `prefer_tailscale` is set, otherwise OpenTunnel when it is
  connected and `prefer_opentunnel` is true, then Cloudflare, then OpenTunnel
  (if running), then Tailscale, then local loopback. The response includes
  `via: "opentunnel" | "cloudflare" | "tailscale" | "local"`.

Desktop flow: Pair a device (sidebar, header QR button, rail QR button, or
Settings → Network & pairing) → Connect/Install OpenTunnel if needed → a fresh
6-digit code and QR payload are minted automatically once the tunnel attaches.
The phone scans `openbot-alt://pair?url=…&code=…` or enters URL + code.

## 2. Cloudflare Tunnel — fallback public route

The whole app runs at **https://bot.yellod.dpdns.org** through a Cloudflare
named tunnel (`openbot-alt`). Every user/server install gets its own
subdomain of it:

    https://<user-id>.bot.yellod.dpdns.org

e.g. this install (no user-id configured) is the apex host
`https://bot.yellod.dpdns.org`; another user's server sets
`user_id = "alice"` in Settings → Network and becomes
`https://alice.bot.yellod.dpdns.org` — same tunnel, wildcard ingress.

Security: TLS is terminated at Cloudflare (edge → tunnel is encrypted),
and the daemon still requires the Bearer pairing token on every API call.
A user URL is therefore safe to use from that user's own devices
(phone, laptop, other servers) and useless to anyone else without the token.

How it works in code (`crates/ob-core/src/tunnel.rs`, `config.rs`):

- `Config.tunnel_domain` defaults to `bot.yellod.dpdns.org`;
  `Config.user_id` empty = apex host, set = `https://<user_id>.<domain>`
  (`cloudflare_public_url()`).
- Settings → Network edits both fields (`POST /api/settings`
  `{user_id, tunnel_domain}`), persisted in `~/.config/openbot-alt/config.json`.
- `write_cloudflare_config()` generates cloudflared ingress: exact host
  first, then `*.<domain>` (all user subdomains share the tunnel), then apex.
- Pairing URLs prefer the Cloudflare URL unless `prefer_tailscale` is set.

Provisioning is done with the **`cf` CLI** (Cloudflare's current CLI; it
shares the Wrangler OAuth login — `cf auth login` / `wrangler login`):

```bash
scripts/cloudflare-setup.sh   # idempotent: find-or-create tunnel, write
                              # credentials (0600), route DNS, print status
```

Under the hood that runs:

```bash
cf tunnels create --name openbot-alt --config-source local --tunnel-secret <generated>
cf dns records create -z yellod.dpdns.org --body '{"type":"CNAME","name":"bot.yellod.dpdns.org","content":"<tunnel-id>.cfargotunnel.com","proxied":true}'
cf dns records create -z yellod.dpdns.org --body '{"type":"CNAME","name":"*.bot.yellod.dpdns.org","content":"<tunnel-id>.cfargotunnel.com","proxied":true}'
cf tunnels list        # inspect / control: get, connections list, delete…
```

Credentials land in `~/.config/openbot-alt/cloudflared/openbot-alt.json`
(app-owned canonical location) and `~/.cloudflared/<tunnel-id>.json`.
Then either start it from the app (Settings → Network → "Start named
tunnel") or set `"cloudflare_autostart": true` in
`~/.config/openbot-alt/config.json` so the tunnel comes up with the daemon.
Live on the reference machine: `https://bot.yellod.dpdns.org/health` → 200,
tunnel status `healthy` (4 connector connections) via `cf tunnels get`.

**TLS caveat for per-user hosts:** Cloudflare Universal SSL covers the zone
apex and one wildcard level (`*.yellod.dpdns.org`), which includes
`bot.yellod.dpdns.org`. Per-user hosts (`alice.bot.yellod.dpdns.org`) are
two labels below the zone apex and need an **Advanced Certificate**
(`*.bot.yellod.dpdns.org` via ACM, a paid zone add-on — `cf ssl
certificate-packs create --type advanced …` returns error 1450 without it).
The wildcard DNS + ingress are already provisioned, so per-user URLs start
working over valid TLS the moment ACM is enabled; until then the apex host
(which this server install uses) is fully served.

Fallback: **Quick tunnel** (Settings → Network → "Quick tunnel") runs
`cloudflared tunnel --url http://127.0.0.1:4319` and yields a random
`*.trycloudflare.com` URL — good for a one-off test, not for pairing links
you want to keep. The daemon parses the URL from cloudflared's stderr and
`GET /api/tunnels` reports `cloudflare_running` / `cloudflare_public_url`.

## 3. Tailscale — PRIVATE (per-user tailnet)

Tailscale is the private route: **each user logs into their own tailnet**
and connects this computer to it. Only devices signed into that same
tailnet can reach the app — nothing is public, no ports open on the internet.

Flow (Settings → Network → Tailscale card → "Connect Tailscale…"):

1. The app opens https://login.tailscale.com/ in your browser.
2. You log in / authenticate the machine (`tailscale up` completes in the
   browser; the daemon machine joins YOUR tailnet).
3. The app detects it automatically within ~1s (`tailscale status --json`):
   MagicDNS name + 100.x IP → `http://<machine>.<tailnet>.ts.net:4319`,
   shown in the card, the sidebar COMPUTERS switcher, and pairing QR payloads.

Rules of the road:

- Local use works with Tailscale completely off/uninstalled.
- Cross-device over Tailscale requires this daemon machine to be **up and
  connected on that user's tailnet** (tailscale daemon running, machine online).
- Phones/laptops must be signed into the same tailnet (Tailscale app logged in).
- The switcher row flips label to "Tailscale (your tailnet)" and the status
  chip turns green (`tailscale_connected`) once MagicDNS resolves.

Detection is read-only (`crates/ob-core/src/tunnel.rs::tailscale_status`);
the app never joins a tailnet itself — joining is always the user's own
account action in the browser.

## 4. Pairing (how a device earns its token)

1. Desktop: Settings → Network → Pair a device → **New code** (or the chat
   header "Pair device" button) → daemon mints a 6-digit code, 5-min expiry
   (`POST /api/pair/start`, unauthenticated, rate-trivial by design).
2. Phone/other device scans the QR (`openbot-alt://pair?url=…&code=…`) or
   types URL + code → `POST /api/pair` exchanges code for a Bearer token.
3. Daemon stores only the SHA-256 hash of each token; the raw token lives
   on the client. Every API/WS call checks the hash (`authed()`).

So both routes (public Cloudflare URL, private Tailscale URL) carry the
same token-authenticated API; they differ only in who can reach the socket.

## API surface

- `GET  /api/tunnels` → `{cloudflare_installed, cloudflare_public_url,
  cloudflare_running, cloudflare_domain, user_id, tailscale_installed,
  tailscale_connected, tailscale_magicdns, tailscale_ip, tailscale_url,
  cloudflared_path, opentunnel_installed, opentunnel_running,
  opentunnel_service, opentunnel_url, opentunnel_hostname, opentunnel_route,
  opentunnel_profile, opentunnel_error, prefer_opentunnel}`
- `POST /api/tunnels/opentunnel/start` · `POST /api/tunnels/opentunnel/stop`
- `POST /api/tunnels/opentunnel/install`
- `POST /api/tunnels/cloudflare/start` `{mode: "quick"|"named", tunnel_id?}`
- `POST /api/tunnels/cloudflare/stop`
- `GET/POST /api/settings` includes `user_id`, `tunnel_domain`,
  `prefer_tailscale`, `prefer_opentunnel`, `opentunnel_profile`,
  `opentunnel_autostart`, `cloudflare_autostart`, `cloudflare_public_url`.
