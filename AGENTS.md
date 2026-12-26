# tuya-mcp — repo playbook

LAN-only Tuya device discovery and control for agents over MCP. Rust + SQLite, one
binary, one container.

## Read first

- `README.md` — what it is, how to run it, client onboarding.
- `docs/ARCHITECTURE.md` — components, request flow, the transport boundary, DP layout notes.
- `docs/DECISIONS.md` — why things are the way they are.
- `docs/threat-model.md` — assets, trust boundaries, accepted risks.
- `docs/AGENT-SETUP.md` — client configs (Claude Code, OpenCode, OpenClaw, NanoClaw bridge).
- `docs/GLOSSARY.md` — DP, local key, protocol version, kind, confirmed.

## Commands

```sh
cargo test                                   # unit + integration tests, no hardware
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo build --release                        # target/release/tuya-mcp
```

## Conventions

- **The transport seam is `TuyaBackend`** (`src/tuya.rs`). All tool logic in
  `service.rs` goes through it; tests use `FakeBackend` in `tests/mcp.rs`.
- **The local key is a secret.** Never log, serialize or audit it. `Device` has a
  redacting `Debug`; `Device::view()` is the only public view. Add tests if you touch
  any output path.
- **Typed arguments**: a wrong JSON type is an error naming the field. Never silently
  ignore or coerce.
- **DP logic is pure** in `src/dp.rs` — keep I/O out of it; add unit tests there.
- **Capability checks are soft**: a light only reports its active DPs (DP 24 appears
  once a colour is set), so `set_light` does not refuse on a snapshot — it reports
  `confirmed: false` with a note naming the DPs the device did not report back and
  whether it has ever reported them. Do not reintroduce a hard snapshot guard.
- **The lightbar (DP 61) lives behind `kind: lightbar`** (`dp::lightbar_segment_payload`,
  `service::set_lightbar`): 13-byte base64 payload per segment, DP 21 must be `colour`
  first, no readback. `scan_network` suggests the kind from the product key.
- **Confirmation is reported, not assumed**: `set_dps` returns `confirmed` from what
  the device echoed; never turn a quiet device into a hard failure.
- **Docs are part of done**: a change that alters a fact in `README.md` or `docs/`
  updates it in the same change.

## Security rules

- Never log tokens (bearer) or local keys.
- `AUTH` compare is constant-time over SHA-256 (`auth::verify_token`); do not replace
  with `==`.
- Take the last `X-Forwarded-For` hop only when `TRUST_PROXY=true`, and only if it
  parses as an IP (`client_ip`); the limiter map is capped at 4096 IPs.
- `ALLOWED_HOSTS` defaults to the bind host plus loopback plus
  `host.docker.internal`; `*` disables the check and logs a warning — do not widen it
  silently.
- Device `ip` values must be routable (`canon_ip` rejects loopback, link-local,
  multicast, broadcast, unspecified). Device links dial TCP 6668 only.
- DP maps are bounded (32 entries, 4096 bytes serialized); device/protocol error text is
  clipped and de-controlled before it is returned.
- Default `BIND_ADDR` is loopback; compose binds `LAN_IP` only.
- No cloud calls at runtime. Do not add a dependency that phones home.
- `rustuya` is pinned to an exact version (`=0.4.8-rc.1`). Bump deliberately and read
  its changelog.

## Where things live

| Path | What |
|---|---|
| `src/main.rs` | CLI, router, auth gate, rate-limiter wiring, `/mcp` handler, client IP |
| `src/config.rs` | env configuration + Host allow-list default |
| `src/auth.rs` | bearer-token check, per-IP rate limiter |
| `src/mcp.rs` | MCP tools, schemas, argument parsing, dispatch, audit hooks, `tuya://guide` |
| `src/service.rs` | tool-level operations: scan, add/update/remove, state, set_dp(s), power, light, cover, diagnose |
| `src/tuya.rs` | `TuyaBackend` trait + `RealBackend` (rustuya links, discovery, state cache) |
| `src/dp.rs` | DP ids, scaling, colour encoding, kind detection, decoding |
| `src/store.rs` | device store + validation |
| `src/import.rs` | tinytuya `devices.json` parser |
| `src/audit.rs` | audit trail: record + list |
| `src/db.rs` | SQLite connection + schema |
| `bridge/tuya-mcp-stdio.mjs` | stdio ↔ Streamable HTTP bridge for stdio-only MCP clients |
| `skills/tuya-mcp/SKILL.md` | agent skill for this server |
| `tests/` | integration tests (mcp dispatch, store, auth/rate limiter) |
| `docs/` | architecture, deployment, development, decisions, glossary, threat model, agent setup |

## Data model

- `devices` — `id`, `name`, `local_key`, `ip`, `version`, `kind`, timestamps.
- `audit_log` — append-only: `ts`, `actor_type` (`agent`|`admin`|`anonymous`), `actor`,
  `action`, `target`, `outcome` (`ok`|`error`), `detail` (identifiers and field names
  only).
