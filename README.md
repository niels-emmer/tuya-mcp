# tuya-mcp

[![CI](https://github.com/niels-emmer/tuya-mcp/actions/workflows/ci.yml/badge.svg)](https://github.com/niels-emmer/tuya-mcp/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

> LAN-only Tuya device discovery and control for AI agents — one small Rust binary speaking MCP over Streamable HTTP. No cloud at runtime. No web UI. Agents are the users.

**Who it is for:** people who run MCP-capable agents (Claude Code, OpenCode, OpenClaw, NanoClaw, …) and want them to find and control their Tuya devices directly on the local network — without the Tuya cloud in the control path and without a smart-home hub in between.

**What it does:** exposes a small set of MCP tools: scan the LAN for Tuya devices, add them by id + local key, read their data points, and control them (power, lights, covers, or raw DPs). Configuration lives in one SQLite file; every call is written to an audit log.

## Features

- **MCP over Streamable HTTP** at `/mcp`, single port (default `8090`).
- **LAN discovery** — UDP probe on 6666/6667/7000, including the encrypted v3.5 probe; returns device id, IP, protocol version and product key.
- **Local control only** — TCP 6668 straight to the devices, protocols v3.1–v3.5. The server makes no Tuya cloud calls; the cloud only ever appears in your one-time key export.
- **14 tools** — `scan_network`, `list_devices`, `add_device`, `update_device`, `remove_device`, `get_state`, `set_dp`, `set_dps`, `set_power`, `set_light`, `set_lightbar`, `set_cover`, `diagnose_device`, `help`.
- **Friendly on top of raw** — typed helpers for the common Tuya light / switch / cover layouts and per-segment painting (DP 61) for the Battletron light bar, `set_dp(s)` for everything else.
- **Agent onboarding** — a `tuya://guide` MCP resource, an installable skill (`skills/tuya-mcp/SKILL.md`), and a stdio bridge (`bridge/tuya-mcp-stdio.mjs`) for stdio-only clients.
- **Secure by default** — bearer token required, binds one address (LAN interface by default), Host-header allow-list, per-IP auth-failure rate limit, 1 MiB request limit, non-root container.
- **Audit log** — every tool call and resource read appends one compact row (action, device, DP ids, outcome). Local keys never appear in it.
- **Small** — one ~3.4 MB Rust binary, one SQLite file, one container.

## Tech stack

| Layer | Technology |
|---|---|
| Protocol | [Tuya LAN protocol](https://github.com/jasonacox/tinytuya) v3.1–v3.5 via [`rustuya`](https://crates.io/crates/rustuya) 0.4 (sans-I/O core + tokio driver) |
| Server | Rust (edition 2024, MSRV 1.89) — `rmcp` 3.17, `axum` 0.8, `tokio` |
| Store | SQLite (bundled via `rusqlite`), WAL mode — one file |
| Deployment | Docker / Docker Compose v2, host networking for UDP discovery |

## Quick start

**Prerequisites:** Docker + Compose v2 (or Rust 1.89+ for a local build); Tuya devices on the same LAN as the host, paired in the Smart Life / Tuya Smart app; their **local keys** (one-time).

### 1. Get the local keys (one time, never at runtime)

Every Tuya device encrypts LAN traffic with a per-device 16-character local key. `tuya-mcp` never talks to the cloud — it only needs the keys. Pick one:

| Tool | How |
|---|---|
| [`tinytuya wizard`](https://github.com/jasonacox/tinytuya#setup-wizard---getting-local-keys) | A free Tuya IoT developer project; writes a `devices.json` with `name`, `id`, `key`, `ip`, `version` |
| [`tuya-local-key`](https://github.com/vineetchoudhary/tuya-local-key) | QR-code login with the Smart Life app — no developer account |
| [`tuyawizard`](https://github.com/3735943886/tuyawizard) | QR-code login with the Smart Life / Tuya Smart app |

`devices.json` contains secrets: keep it out of git and delete it when you are done. Bulk import is optional — an agent can also `add_device` one key at a time.

### 2. Start the server

```sh
git clone https://github.com/niels-emmer/tuya-mcp
cd tuya-mcp
cp .env.example .env        # set LAN_IP and TUYA_MCP_TOKEN (openssl rand -hex 32)
docker compose up -d --build
```

The container runs with **host networking** so UDP discovery broadcasts reach the LAN, and binds the MCP port to `LAN_IP` only.

```sh
docker logs tuya-mcp | grep listening     # tuya-mcp listening on 192.168.x.x:8090
curl -s http://192.168.x.x:8090/health    # {"status":"ok"}
```

### 3. Import your devices (optional)

```sh
docker compose cp devices.json tuya-mcp:/data/devices.json
docker compose exec tuya-mcp /app/tuya-mcp import /data/devices.json
```

The importer prints what it added and never prints keys. Devices whose IP changed are fixed up by the agent (`scan_network`, then `update_device`) or by `update_device(device, ip=…)`.

### 4. Onboard an agent

Give the agent the URL and token and let it explore — the guide is built in:

> There is a Tuya MCP server at `http://<LAN_IP>:8090/mcp`. Use bearer token `<TUYA_MCP_TOKEN>`.
> Read the `tuya://guide` resource, then `scan_network` and `get_state` on a device of mine.

Or wire it into your client directly — see **[docs/AGENT-SETUP.md](docs/AGENT-SETUP.md)** for Claude Code, OpenCode, OpenClaw and NanoClaw. Example (Claude Code):

```sh
claude mcp add --transport http tuya http://<LAN_IP>:8090/mcp \
  --header "Authorization: Bearer <TUYA_MCP_TOKEN>"
```

### Local build (no Docker)

```sh
TUYA_MCP_TOKEN=$(openssl rand -hex 32) BIND_ADDR=127.0.0.1:8090 \
  cargo run --release -- serve
# import and inspect
DB_PATH=./tuya-mcp.db cargo run --release -- import devices.json
DB_PATH=./tuya-mcp.db cargo run --release -- devices
```

## Configuration

All configuration is environment variables (`.env` is read by Docker Compose).

| Variable | Default | Purpose |
|---|---|---|
| `TUYA_MCP_TOKEN` | *(required)* | Bearer token for every `/mcp` request. At least 16 chars; `openssl rand -hex 32` |
| `BIND_ADDR` | `127.0.0.1:8090` | Address to bind. Compose sets `LAN_IP:MCP_PORT` — the only interface exposed |
| `DB_PATH` | `tuya-mcp.db` (container: `/data/tuya.db`) | SQLite file: devices + audit log |
| `ALLOWED_HOSTS` | bind host, `localhost`, `127.0.0.1`, `host.docker.internal` on the bind port | Comma-separated `Host` header allow-list. `*` disables the check — and the DNS-rebinding protection with it (the server warns at startup) |
| `TRUST_PROXY` | `false` | Read the last `X-Forwarded-For` hop as the client IP. Only enable behind a proxy that **overwrites** the header (`proxy_set_header X-Forwarded-For $remote_addr`) |
| `STATE_TIMEOUT_MS` | `2000` | How long a device reply may take |
| `SCAN_TIMEOUT_SECS` | `5` | Default LAN discovery window |
| `AUTH_FAIL_LIMIT` | `20` | Auth failures per IP per minute before `429` |

## Tools

`device` accepts a device **id** or its exact **name** (case-insensitive).

| Tool | What it does |
|---|---|
| `scan_network(timeout_s?)` | UDP broadcast discovery → id, ip, version, product_key, configured? |
| `list_devices()` | Configured devices + connection state + last known decoded reading |
| `add_device(id, local_key, name?, ip?, version?, kind?)` | Store a device and try to reach it (returns `reachable` + first state). `kind`: `auto`, `light`, `lightbar`, `switch`, `cover`, `sensor`, `raw` |
| `update_device(device, name?, ip?, version?, kind?, local_key?)` | Change config; ip/version/key reset the link |
| `remove_device(device)` | Delete the device and drop its link |
| `get_state(device)` | Fresh DP map + decoded reading |
| `set_dp(device, dp, value)` / `set_dps(device, {dp: value})` | Raw DP write (1–32 DPs) |
| `set_power(device, on, channel?)` | Light DP 20 / switch channel DP 1–6 |
| `set_light(device, on?, brightness?, color_temp?, hue?, saturation?)` | White brightness 0–100, colour temp 0–100 (warm→cool), or HSV; handles the white/colour mode switch |
| `set_lightbar(device, segments=[{index, hue?, saturation?, value?, on?}])` | Battletron light bar (kind `lightbar`): paint segments 1–20 via DP 61 — switches to colour mode first, one write per segment; the bar gives no readback |
| `set_cover(device, action, position?)` | `open` / `close` / `stop` / `position` 0–100 |
| `diagnose_device(device)` | Link state, last error, discovery sighting, hints |
| `help()` | The guide (same text as the `tuya://guide` resource) |

**Common DP layouts** (they do vary — `get_state` shows what your device reports):

| Kind | DPs |
|---|---|
| Light | 20 on/off · 21 mode (`white`/`colour`/`scene`) · 22 brightness 10–1000 · 23 colour temp 0–1000 · 24 colour `HHHHSSSSVVVV` (hue in degrees, sat/value 0–1000) |
| Switch / socket | 1–6 = channel on/off |
| Cover | 1 control (`open`/`close`/`stop`) · 2 position 0–100 |
| Light bar (`lightbar`) | Light DPs 20–24 plus **61** = one base64 13-byte payload per segment (`00 01 00 14 MODE H H S S V V 81 SEG`, 20 segments, `MODE` 01 on / 02 off) |

`kind: auto` infers light / switch / cover from the reported DPs; pin it with `update_device(kind=…)` when the guess is wrong. A Battletron light bar looks like a plain light until you pin `kind=lightbar` — `scan_network` reports `suggested_kind: "lightbar"` for its product key.

`set_*` tools report `confirmed`. `true` means the device reported the value back; `false` can still have worked on a device that does not echo — re-check with `get_state`. `set_light` adds a note naming the DPs the device did not report back (a light only lists DP 24 once a colour is set, so there is no hard capability check). `set_lightbar` reports `acked` — the bar does not report segment state at all.

## CLI

```
tuya-mcp serve                      # the MCP HTTP server (default)
tuya-mcp import <devices.json>      # bulk import a tinytuya-style export
tuya-mcp devices                    # list configured devices (no keys)
tuya-mcp remove <device>            # delete a device
tuya-mcp audit-log [--limit N]      # recent audit rows
tuya-mcp health                     # probe /health (container healthcheck)
```

## Repository structure

```
src/
  main.rs      CLI, HTTP router, auth gate, the /mcp handler
  config.rs    environment-variable configuration
  auth.rs      bearer-token check (constant-time), per-IP rate limiter
  mcp.rs       MCP tools, schemas, argument parsing, dispatch, audit hooks
  service.rs   every tool-level operation (scan, add, state, power, light, cover, diagnose)
  tuya.rs      TuyaBackend trait + the rustuya-backed transport (links, discovery, state cache)
  dp.rs        DP conventions, value scaling, kind detection, decoding
  store.rs     device store + validation
  import.rs    tinytuya devices.json parser
  audit.rs     audit trail: record + list
  db.rs        SQLite connection + schema
bridge/        stdio ↔ Streamable HTTP bridge for stdio-only MCP clients
skills/        agent skill (SKILL.md) for this server
docs/          architecture, deployment, development, decisions, glossary, threat model, agent setup
tests/         integration tests (mcp dispatch with a fake transport, store, auth, rate limiter)
```

## Testing

```sh
cargo test                       # unit + integration tests (no hardware, no network)
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The MCP tool surface is tested against a fake `TuyaBackend`; protocol framing and discovery live in
`rustuya` (tested there against a wire oracle). For real-hardware checks, run the server and point an
agent at it — `scan_network` and `get_state` are read-only.

## Deployment

Single container, `docker compose up -d --build`. See **[docs/DEPLOYMENT.md](docs/DEPLOYMENT.md)** for
placement, reverse proxy/TLS notes and backup/restore (the SQLite file holds the devices and audit
log). The server is LAN-only by default: it binds one interface, and it is not hardened for direct
internet exposure.

## Security

LAN-only by design. Bearer token on every `/mcp` request (constant-time compare), Host-header
allow-list, per-IP auth rate limit, request size limit, non-root container, no cloud egress at
runtime. Local keys live in the SQLite file (mode `0600`) — treat `/data` as a secret. Read
**[SECURITY.md](SECURITY.md)** and **[docs/threat-model.md](docs/threat-model.md)**.

## Contributing

Issues and PRs are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md) and
[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md). Agents working in this repo: start with [AGENTS.md](AGENTS.md).

## License

[MIT](LICENSE). Third-party components: [THIRD_PARTY.md](THIRD_PARTY.md).
