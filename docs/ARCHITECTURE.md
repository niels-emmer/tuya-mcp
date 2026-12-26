# Architecture

`tuya-mcp` is a single Rust binary that serves an MCP (Model Context Protocol)
endpoint over Streamable HTTP, talks to Tuya devices on the LAN, and keeps its
configuration and audit trail in one SQLite file.

## Components

```
HTTP (axum)
  ├── GET  /health          → liveness probe (no auth)
  └── POST /mcp             → auth gate → rmcp StreamableHttpService
                                │
                                ▼
                         TuyaServer (rmcp ServerHandler)
                          ├── list_tools / call_tool
                          ├── list_resources / read_resource (tuya://guide)
                          └── dispatch → DeviceService
                                           │
                     ┌─────────────────────┼─────────────────────┐
                     ▼                     ▼                     ▼
              store.rs (SQLite)      tuya.rs: TuyaBackend     dp.rs (pure)
              devices + audit        trait, RealBackend       decoding, scaling
                                           │
                                           ▼
                                   rustuya (tokio driver)
                                   ├── UDP discovery 6666/6667/7000
                                   └── TCP 6668 per device, v3.1–v3.5
```

| Module | Responsibility |
|---|---|
| `main.rs` | CLI, HTTP router, auth gate, rate-limiter wiring, client-IP resolution |
| `config.rs` | Environment-variable configuration, `Host` allow-list default |
| `auth.rs` | Bearer-token check (constant-time over SHA-256), per-IP failure limiter |
| `mcp.rs` | MCP tool schemas, argument parsing, dispatch, audit hooks |
| `service.rs` | Every tool-level operation: scan, add/update/remove, state, set_*, diagnose, guide |
| `tuya.rs` | `TuyaBackend` trait + `RealBackend`: links, discovery, state collection, state cache |
| `dp.rs` | DP ids, value scaling, kind detection, decoding — pure, unit-tested |
| `store.rs` | Device CRUD + validation; `Device::view()` never includes the local key |
| `import.rs` | tinytuya `devices.json` parser |
| `audit.rs` | Append-only audit trail — `record` and `list` |
| `db.rs` | SQLite connection, schema |

## Request flow

1. `mcp_handler` resolves the client IP (`client_ip`), checks the rate limiter, and
   compares the bearer token with `TUYA_MCP_TOKEN` in constant time.
2. On success it inserts `RequestAuth(Auth::Agent)` into the request extensions.
3. `rmcp`'s `StreamableHttpService` dispatches to `TuyaServer`.
4. `TuyaServer::auth_of` reads `RequestAuth` from the request context.
5. `dispatch` routes the tool name to `run_tool` → `DeviceService`. Successful and
   failed calls both append an audit row (action, device, DP ids, outcome — never a
   key or a DP value).
6. Resource reads (`tuya://guide`) and admin CLI commands are audited too.

## Transport boundary

Everything above `tuya.rs` sees only the `TuyaBackend` trait:

- `scan(timeout)` / `find(id, timeout)` — UDP discovery.
- `ensure(dev)` — create (or rebuild, when ip/version/key changed) a device link.
- `get_state(dev, timeout)` — fire a status query, merge reply frames.
- `set_dps(dev, dps, timeout)` — send DPs, then wait for the device to report the
  values back (`confirmed`).
- `link_status(id)` / `cached_state(id)` — link state and the last state seen.

`RealBackend` holds one `rustuya` device actor per configured device (it reconnects
with backoff and keeps the link alive) and one shared `Discovery` (UDP sockets + a
cache of announcements). A watcher task per device keeps the state cache fed by
unsolicited pushes, so `list_devices` shows a recent reading without querying every
device. The device link is addressed by IP when known, resolved through discovery when
not, and rebuilt when the configuration fingerprint (ip, version, key digest) changes.

`DeviceService` never talks to a socket directly, and the test suite swaps in a fake
`TuyaBackend` to exercise the whole tool surface.

## Tuya protocol notes

- **Discovery**: UDP broadcast probes on 6666 and 6667 (plaintext, v3.1/3.3) and on
  7000 (encrypted under the v3.5 UDP key; devices reply with their IP). Announcements
  are unauthenticated — `rustuya` only trusts an announcement whose claimed IP equals
  the datagram source, and the server uses discovery for discovery output and IP
  hints, not for authentication.
- **Control**: TCP 6668. v3.1–3.3 use AES-ECB with the local key; v3.4/3.5 negotiate
  a session key (AES-GCM). Payloads are JSON `{"dps": {...}}`.
- **No request/response token.** The protocol does not correlate replies with calls:
  `get_state` subscribes before firing, returns on the first status frame (+150 ms
  grace), bounded by `STATE_TIMEOUT_MS`; `set_dps` waits for the device to echo the
  values and reports `confirmed: false` when it does not, without claiming failure.
- **State is merged** over the last state seen, because replies may carry partial
  DP maps.
- **DP layouts vary per product.** The typed helpers (`set_power`, `set_light`,
  `set_cover`) assume the common Tuya standard layouts. A status snapshot only shows
  the *active* DPs (a light reports DP 24 once a colour is set), so the helpers do not
  hard-refuse: an unconfirmed write is reported with a note naming the DPs the device
  did not report back. Raw `set_dp(s)` always works. Kind detection is a heuristic over
  the reported DPs (`dp::detect`) and can be pinned with `update_device(kind=…)`.
- **Light bar (DP 61).** `kind: lightbar` (suggested from product key
  `keyj3w8cmutjmwk5`, or pinned) enables `set_lightbar`: the bar switches to `colour`
  mode (DP 61 is ignored otherwise) and then takes one base64 13-byte payload per
  segment (`00 01 00 14 MODE H H S S V V 81 SEG`, 20 segments). The bar does not report
  DP 61 in status and does not echo DP 61 writes — the tool reports `acked` (device
  replies to the writes), not a readback.

## Data model

- `devices` — `id` (primary key), `name`, `local_key`, `ip` (nullable), `version`
  (`auto` | `3.1`..`3.5`), `kind` (`auto` | `light` | `lightbar` | `switch` | `cover` |
  `sensor` | `raw`), `created_at`, `updated_at`.
- `audit_log` — append-only: `ts`, `actor_type` (`agent` | `admin` | `anonymous`),
  `actor`, `action`, `target` (e.g. `device:<id>`), `outcome` (`ok` | `error`),
  `detail` (e.g. `dp=20`, `fields=ip,version`). Not linked by foreign key: rows survive
  device deletion.

The local key is stored in plaintext in the SQLite file (WAL). It is never
serialized (`Device::view()`), never logged, never written to the audit log, and never
returned by a tool. Treat the `/data` volume as a secret.

## Build and size

`[profile.release]` uses `opt-level = "z"`, LTO, one codegen unit and `strip`; the
release binary is ~3.4 MB. SQLite is compiled in (`rusqlite` bundled), so the runtime
image only needs a glibc base — `debian:bookworm-slim`, non-root uid 10001.

## Networking requirement

Discovery needs UDP **broadcast** on the LAN and devices reach outbound on TCP 6668,
so the container runs with `network_mode: host` (a bridge network cannot deliver LAN
broadcast to the container). `BIND_ADDR` keeps the HTTP port on the LAN interface.
