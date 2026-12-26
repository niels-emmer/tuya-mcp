# Decision log

Architecture and design decisions, newest first. Format: `## YYYY-MM-DD — <decision>`
with **Context / Decision / Consequences**.

## 2026-12-26 — Light bar segments behind `kind: lightbar`; soft capability guard

**Context.** The Battletron light bar's whole-bar light layout (DP 20/21/24) works
through the generic light helpers, but its 20 addressable segments need a
product-specific DP 61 payload. On real hardware, `set_light` also proved that a
hard capability guard based on a status snapshot was wrong: the bar reports DP 24 only
once a colour is set, so the guard refused valid writes.

**Decision.** Add `kind: lightbar` and a `set_lightbar(device, segments=[…])` tool
built on `dp::lightbar_segment_payload` (13-byte payload → base64, hue in degrees,
S/V 0–1000, seg 1–20; an off segment carries zeros). The tool switches DP 21 to
`colour` first, then fires one DP 61 write per segment (`TuyaBackend::fire_dps`,
waiting up to 400 ms for a device reply per write) because DP 61 cannot be batched.
`scan_network` adds `suggested_kind: "lightbar"` for product key
`keyj3w8cmutjmwk5`; otherwise the operator pins it with `update_device`. Remove the
hard capability guard from `set_light`: an unconfirmed write now returns a note naming
the DPs the device did not report back and whether it ever reported them.

**Consequences.** Segment painting is first-class for the bar; the bar gives no
readback, so results report `acked` counts, not state. Other light helpers keep working
on `kind: lightbar` (DP 20/21/24). A wrong guess about a missing feature shows up as
`confirmed: false` + note instead of a false refusal. New dependency: `base64`.

## 2026-12-26 — Rust + rmcp + rustuya; no Python, no cloud

**Context.** The existing Tuya work in this portfolio (`lightbar`,
`tuya-lightbar-control`) is Python + `tinytuya` and proved the protocol (v3.5,
DP maps). The goal now is a small, always-on, agent-first server covering *all* LAN
Tuya devices. Candidates: extend the Python stack, wrap an existing Tuya MCP server
(cloud-based), or a new Rust binary.

**Decision.** A new Rust binary. `rmcp` 3.17 for MCP (the portfolio standard, same as
`mcp-todolist`), `rustuya` 0.4 pinned (`=0.4.8-rc.1`) for the Tuya LAN protocol:
v3.1–v3.5 crypto, UDP discovery including the v3.5 encrypted probe and multi-homed
probes, auto version, reconnect, fleet support. Python/tinytuya stays the documented
tool for the one-time key export (`devices.json`).

**Consequences.** One ~3.4 MB binary, one SQLite file. `rustuya` is pre-1.0 and
single-maintainer: mitigated by pinning, by the `TuyaBackend` trait boundary (the
whole tool surface is tested against a fake), and by `rustuya`'s own wire-oracle
tests. The protocol layer can be swapped without touching the service.

## 2026-12-26 — Raw DPs plus typed helpers, no cloud schema layer

**Context.** Tuya DP maps vary per product. `tuya-interpreter` (0.1.x) offers
semantic properties, but needs cloud-exported DP schemas. The helper set should make
common devices pleasant without depending on cloud exports.

**Decision.** Raw `set_dp` / `set_dps` / `get_state` always work. On top, helpers for
the common standard layouts: light (DP 20–24), switch/socket (DP 1–6), cover (DP 1–2).
Kind `auto` is inferred from the reported DPs (`dp::detect`); `update_device(kind=…)`
pins it. Helpers refuse a feature the device's reported state does not include
(e.g. brightness on a light bar with no DP 22) instead of silently writing an ignored
DP. No `tuya-interpreter` dependency for now.

**Consequences.** Any device is controllable via raw DPs from day one; the typed
surface stays small. Unusual layouts are handled by `set_dp` and an explicit kind.

## 2026-12-26 — Local keys come in by import or tool; the server never calls the cloud

**Context.** Control stays on the LAN, but a device's 16-char local key has to come
from somewhere. Tuya cloud developer projects, QR-login tools and existing exports all
exist and change often.

**Decision.** The server ships no cloud client. Keys enter via `tuya-mcp import
devices.json` (tinytuya shape) or the `add_device` tool. The README points at
`tuya-local-key`, `tuyawizard` and `tinytuya wizard` for the one-time export.

**Consequences.** Zero cloud code and zero cloud egress at runtime. Setup needs a
separate step and file; the importer reports per-entry problems and never prints
keys. Optional per-device add via an agent works without the file.

## 2026-12-26 — One bearer token, not per-agent tokens

**Context.** `mcp-todolist` uses a bootstrap password + per-agent tokens (for per-agent
ownership). Here there is no per-agent data ownership, and setup should be short.

**Decision.** One static `TUYA_MCP_TOKEN` from the environment; constant-time
comparison; per-IP failure rate limit; the server refuses to start without it
(fail closed). Audit rows identify the actor as `agent` (or `admin` for CLI).

**Consequences.** One secret to manage and rotate; per-agent attribution is not
possible. Acceptable for a single-user LAN device controller behind one token.

## 2026-12-26 — SQLite for devices and audit, keys in plaintext on disk

**Context.** The server needs a small mutable store (devices via tools) and an audit
log. It already bundles SQLite through `rusqlite`.

**Decision.** Two tables in one file: `devices` and `audit_log`. The local key is
stored in the file (mode of the volume), never serialized into a view or audit row.
No at-rest encryption in v1.

**Consequences.** Treat `/data` as a secret; backups encrypted. At-rest encryption
would need a key management story (env-passed master key) — deferred and recorded in
the threat model as accepted.

## 2026-12-26 — Streamable HTTP, host networking, single LAN bind

**Context.** Discovery is UDP broadcast; Docker bridge networking cannot deliver it
into the container. Clients reach MCP over Streamable HTTP with headers.

**Decision.** `rmcp` Streamable HTTP at `/mcp` (JSON responses), `/health` open.
Compose uses `network_mode: host` and `BIND_ADDR=LAN_IP:8090`; the default `Host`
allow-list adds `host.docker.internal:<port>` for containerised agents. Stdio-only
clients (NanoClaw) get `bridge/tuya-mcp-stdio.mjs` instead of a stdio transport in the
binary.

**Consequences.** Discovery works like on a LAN host. Exposure is controlled by the
bind address rather than compose port mapping. A stdio transport inside the binary is
possible later; the bridge covers it today with one small Node script.

## 2026-12-26 — State is a merged cache; confirmation is reported, not assumed

**Context.** The Tuya LAN protocol has no request/response correlation and replies may
carry partial DP maps; some devices do not echo a set back.

**Decision.** `get_state` subscribes, sends a query, merges frames for up to
`STATE_TIMEOUT_MS`, overlaying the cached state. A per-device watcher keeps the cache
fed from unsolicited pushes. `set_dps` waits for the device to echo the values; if not
seen, it sends a status query and listens once more, then reports `confirmed: false`
with a note instead of an error.

**Consequences.** Callers see honest `confirmed` flags and the resulting state; no
false failures on quiet devices, no false success claims.
