# Changelog

All notable changes to this project are documented here. Format based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/).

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
