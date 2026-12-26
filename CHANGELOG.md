# Changelog

All notable changes to this project are documented here. Format based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/).

## [0.2.0] — 2026-12-26

### Added

- **`set_lightbar(device, segments=[…])`** — per-segment control for the Battletron Gaming Light Bar: paints 1–20 segments via DP 61 (base64 13-byte payload built server-side, HSV in, an `off` segment carries zeros), switching the bar to `colour` mode first. Returns `sent` and `acked` (the bar gives no segment readback).
- **`kind: lightbar`** — applies to the light helpers too (DP 20/21/24); `scan_network` reports `suggested_kind: "lightbar"` for product key `keyj3w8cmutjmwk5`.
- `get_state` decodes a reported DP 61 into `segment: {index, on, hue, saturation_pct, value_pct}`.
- `TuyaBackend::fire_dps` — a paced write that waits for a device reply without expecting a value echo.
- Dependency: `base64`.

### Changed

- `set_light` no longer hard-refuses a feature missing from a status snapshot (a light reports DP 24 only once a colour is set, so the guard rejected valid writes on the light bar). An unconfirmed write is reported with a note naming the DPs the device did not report back.

## [0.1.0] — 2026-12-26

First release.

### Added

- MCP server over Streamable HTTP (`/mcp`) with bearer-token auth and an unauthenticated `/health` probe.
- LAN discovery of Tuya devices over UDP 6666/6667/7000, including the encrypted v3.5 probe.
- Local (non-cloud) control over TCP 6668 for Tuya protocols v3.1–v3.5.
- 13 MCP tools: `scan_network`, `list_devices`, `add_device`, `update_device`, `remove_device`, `get_state`, `set_dp`, `set_dps`, `set_power`, `set_light`, `set_cover`, `diagnose_device`, `help`, plus the `tuya://guide` resource.
- Typed light / switch / cover helpers on top of raw DPs, with kind inference and capability guards.
- SQLite store for devices + append-only audit log.
- CLI: `serve`, `import` (tinytuya `devices.json`), `devices`, `remove`, `audit-log`, `health`.
- Docker image (non-root), compose with host networking and LAN-only bind, CI workflow.
- Agent skill (`skills/tuya-mcp/SKILL.md`) and stdio bridge (`bridge/tuya-mcp-stdio.mjs`) for stdio-only MCP clients.
- Documentation set: README, ARCHITECTURE, DEPLOYMENT, DEVELOPMENT, DECISIONS, GLOSSARY, threat model, agent setup, SECURITY, CONTRIBUTING, THIRD_PARTY.
