# Security Policy

## Supported versions

Only the latest release is supported with security fixes.

## Reporting a vulnerability

**Please do not open a public GitHub issue for security vulnerabilities.**

Report security issues privately via [GitHub's private vulnerability reporting](https://docs.github.com/en/code-security/security-advisories/guidance-on-reporting-and-writing/privately-reporting-a-security-vulnerability) on this repository.

Include:
- A description of the vulnerability and its potential impact
- Steps to reproduce
- Any suggested mitigations if you have them

You can expect an acknowledgement within 72 hours and a resolution or status update within 14 days.

## Threat model

This project is designed for **LAN use** by one operator and their agents. The security
boundary is your home or office network. It is **not** hardened for direct internet
exposure.

### Assets

- Device local keys — stored in the SQLite file at `DB_PATH` (plaintext).
- The bearer token (`TUYA_MCP_TOKEN`).
- Control over the configured physical devices.
- The audit log.

### Controls

| Layer | Mechanism |
|---|---|
| Auth | Bearer token on every `/mcp` request; `401` without it; server refuses to start without `TUYA_MCP_TOKEN` |
| Token comparison | Constant-time over SHA-256 digests |
| Rate limiting | Per-IP auth-failure counter (bounded to 4096 tracked IPs), `429` after `AUTH_FAIL_LIMIT` (default 20) per minute |
| Proxy header | `X-Forwarded-For` is used only when `TRUST_PROXY=true`, only the last hop, and only if it parses as an IP |
| Exposure | `BIND_ADDR` defaults to loopback; compose binds `LAN_IP` only |
| Host header | `ALLOWED_HOSTS` defaults to the bind host, `localhost`, `127.0.0.1` and `host.docker.internal` on the bind port; `*` opts out (and disables DNS-rebinding protection — a warning is logged) |
| Request size | 1 MiB body limit; DP maps capped at 32 entries / 4096 bytes |
| Device address | `ip` must be a routable LAN/global address — loopback, link-local, multicast, broadcast and unspecified are rejected |
| Headers | `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, `Cache-Control: no-store` |
| Secrets at rest | SQLite file chmod `0600`; local keys never serialized, logged or audited; `Device` redacts its `Debug` |
| Audit | Every MCP tool call, resource read and admin CLI command appends one row (action, device, DP ids, outcome) |
| Cloud | No outbound calls at runtime |
| Container | Non-root uid 10001, single writable volume |

### Accepted risks

- **No built-in TLS.** Plain HTTP on the LAN; terminate TLS at a reverse proxy if you
  expose it beyond the LAN (not recommended).
- **Local keys are stored plaintext** in the SQLite file. Treat `/data` and its backups
  as secrets.
- **One shared bearer token.** No per-agent identity beyond `agent`; rotate by
  changing `TUYA_MCP_TOKEN` and restarting.
- **Unauthenticated UDP discovery.** Announcements are only used for discovery output
  and IP hints; controlling a device still requires its local key.
- **`ALLOWED_HOSTS=*`** turns off the DNS-rebinding Host check — a deliberate choice,
  warned about at startup.
- **`/health`** is unauthenticated liveness (`{"status":"ok"}`) — no data.
- **Device data is untrusted.** DP values (e.g. strings) are returned to agents as
  data; prompt-injection guidance is in `skills/tuya-mcp/SKILL.md`. Error text from the
  protocol layer is clipped and stripped of control characters before it is returned.

See `docs/threat-model.md` for the full analysis.
