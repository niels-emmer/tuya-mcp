# Development

## Toolchain

- Rust 1.89+ (edition 2024). The lockfile is committed; CI runs `--locked`.
- No system dependencies: SQLite is compiled in via `rusqlite`'s bundled feature.

## Commands

```sh
cargo test                              # unit + integration tests (no hardware)
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo build --release                   # target/release/tuya-mcp (~3.4 MB)
```

## Running locally against real devices

```sh
TUYA_MCP_TOKEN=$(openssl rand -hex 32) DB_PATH=./tuya-mcp.db BIND_ADDR=127.0.0.1:8090 \
  cargo run --release -- serve
```

On macOS the binary uses the host's network stack directly, so discovery sees the
LAN. (Docker Desktop's VM does not put `network_mode: host` on the LAN — use the
plain binary or deploy on a Linux host.)

A quick manual probe over MCP is a JSON-RPC `POST /mcp` with `initialize`, then
`tools/list` / `tools/call`; use an MCP client (or `bridge/tuya-mcp-stdio.mjs` with the
SDK) for the session handshake.

## Tests

| File | Covers |
|---|---|
| `tests/mcp.rs` | The whole tool surface through `TuyaServer` + `DeviceService` + real SQLite, against a `FakeBackend` (24 tests): auth gate, scan (+ lightbar product-key suggestion), add (incl. discovery fill, unreachable note, duplicate), key never leaked into output/list/audit, get_state decoding, set_dp(s) validation, oversized DP rejection, ip range rejection, unconfirmed sets, set_power light/switch/channel, set_light white/colour/unconfirmed-note, set_lightbar payload order + validation + kind guard, set_cover + kind guards, update link reset, remove, diagnose, guide resource |
| `tests/store.rs` | Device store: defaults, duplicates, name resolution + ambiguity, update validation, delete |
| `tests/http.rs` | Token comparison, `Authorization` parsing, rate limiter (incl. map bound) |
| `src/**` unit tests | DP encoding/scaling/detection/decoding, lightbar DP 61 payload/parse, `devices.json` import parsing, frame payload parsing, store canonicalization |

No mocks for the store: every test opens a real SQLite file in the temp directory.
The transport is the one seam — `TuyaBackend` has a fake in tests and the `rustuya`
implementation in production.

To add a tool: add the schema in `mcp.rs::list_tools`, parse arguments in
`run_tool`, add an entry to `audit_target_detail`, implement it in `service.rs`, and
test it in `tests/mcp.rs`.

## The transport seam

`tuya.rs` exposes `TuyaBackend` (boxed futures, object-safe). `RealBackend` owns:

- one `rustuya::tokio::Discovery` (UDP sockets + announcement cache),
- a `ConnectLimiter`,
- a map of `id → LinkEntry { handle, fingerprint }` where the fingerprint is
  `ip|version|sha256(key)` — a change closes the old actor and builds a new one,
- a shared state cache fed by a per-device watcher on `watch_status()`.

`get_state` subscribes to the listener **before** sending the query (replies cannot
race the subscription), returns after the first status frame plus a 150 ms grace
window for follow-up frames, and merges over the cached state. `set_dps` waits for the
device to echo the values; if it does not, it sends a status query and listens once
more before reporting `confirmed: false`.

When upgrading `rustuya`, pin the exact version in `Cargo.toml` and re-read its
changelog; the 0.4 line is pre-1.0.

## Conventions

- Argument typing: a wrong JSON type is an error with the field name — never silently
  ignored.
- Every error message should say what to do next (`use update_device`, `try another
  version`, …).
- Never log or return a local key. `Device` has a redacting `Debug` and a `view()`
  that omits the key; keep it that way.
- `dp.rs` is pure; keep protocol and I/O out of it.
- Docs are part of done: a change that alters a fact in `README.md` or `docs/` updates
  it in the same change.

## Docker

```sh
docker build -t tuya-mcp:latest .
```

Multi-stage: `rust:1.100-slim` builds `--release --locked`; `debian:bookworm-slim` runs
the binary as uid 10001. The healthcheck is the binary's own `health` subcommand (no
`curl` in the image).
