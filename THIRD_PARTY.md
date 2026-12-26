# Third-party components

Direct dependencies of `tuya-mcp`, with their licenses. All are OSI-approved and
compatible with this project's MIT license. The full transitive tree is pinned in
`Cargo.lock`; CI runs `cargo audit` on every commit.

| Crate | Version | License | Used for | Maintainer / provenance |
|---|---|---|---|---|
| [`rustuya`](https://crates.io/crates/rustuya) | 0.4.8-rc.1 (pinned) | MIT | Tuya LAN protocol: framing, v3.1–v3.5 crypto, device state machine, UDP discovery, tokio driver | community, single maintainer; pre-1.0; isolated behind the `TuyaBackend` trait |
| [`rmcp`](https://crates.io/crates/rmcp) | 3.17 | Apache-2.0 | MCP server framework + Streamable HTTP transport | official Rust MCP SDK |
| [`axum`](https://crates.io/crates/axum) | 0.8 | MIT | HTTP server | tokio-rs |
| [`tokio`](https://crates.io/crates/tokio) | 1 | MIT | async runtime | tokio-rs |
| [`rusqlite`](https://crates.io/crates/rusqlite) | 0.44 (bundled) | MIT | SQLite bindings; bundles SQLite (public domain) | community |
| [`serde`](https://crates.io/crates/serde) / [`serde_json`](https://crates.io/crates/serde_json) | 1 | MIT OR Apache-2.0 | JSON | dtolnay |
| [`sha2`](https://crates.io/crates/sha2) | 0.11 | MIT OR Apache-2.0 | SHA-256 for constant-time token compare and link fingerprints | RustCrypto |
| [`base64`](https://crates.io/crates/base64) | 0.23 | MIT OR Apache-2.0 | Encodes the light bar's DP 61 segment payload | RustCrypto-adjacent, widely used |
| [`chrono`](https://crates.io/crates/chrono) | 0.4 | MIT OR Apache-2.0 | RFC3339 timestamps | chronotope |
| [`tower`](https://crates.io/crates/tower) / [`tower-http`](https://crates.io/crates/tower-http) | 0.5 / 0.7 | MIT | middleware (body limit) | tokio-rs |
| [`tracing`](https://crates.io/crates/tracing) / [`tracing-subscriber`](https://crates.io/crates/tracing-subscriber) | 0.1 / 0.3 | MIT | structured logging | tokio-rs |
| [`anyhow`](https://crates.io/crates/anyhow) / [`thiserror`](https://crates.io/crates/thiserror) | 1 / 2 | MIT OR Apache-2.0 | error handling | dtolnay |
| [`clap`](https://crates.io/crates/clap) | 4 | MIT OR Apache-2.0 | CLI | clap-rs |

## Optional / external (not linked, not bundled)

| Component | License | Role |
|---|---|---|
| [`tinytuya`](https://github.com/jasonacox/tinytuya) | MIT | Documented one-time local-key export (`devices.json`); the server does not depend on it |
| [`tuya-local-key`](https://github.com/vineetchoudhary/tuya-local-key) | Apache-2.0 | Documented QR-login key extraction (alternative) |
| [`tuyawizard`](https://github.com/3735943886/tuyawizard) | *(not declared upstream)* | Documented QR-login key extraction (alternative); license status noted, not linked |
| [`@modelcontextprotocol/sdk`](https://www.npmjs.com/package/@modelcontextprotocol/sdk) | MIT | Used by `bridge/tuya-mcp-stdio.mjs` at runtime (installed by the client environment) |
| Base images | — | `rust:1.100-slim` (MIT/Apache-2.0 Rust toolchain, debian-slim), `debian:bookworm-slim` (DFSG-free) |

## Tooling

`rustc`, `cargo`, `rustfmt`, `clippy` (MIT/Apache-2.0); `cargo-audit` (MIT) in CI.
