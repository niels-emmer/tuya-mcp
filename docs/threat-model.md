# Threat model

Scope: `tuya-mcp` as deployed on a home/office LAN — one host, one container, a
handful of agents. The security boundary is the local network plus the bearer token.

## Assets

| Asset | Where | Why it matters |
|---|---|---|
| Local keys | SQLite `devices.local_key` (plaintext, `/data` volume) | A key allows LAN control of that device (lights, plugs, covers) |
| Bearer token | `TUYA_MCP_TOKEN` env; docker `.env` | Grants control of every configured device |
| Device control | MCP tools | Toggling power, locks, covers — physical effect |
| Audit log | SQLite `audit_log` | Evidence of who did what |
| Device inventory | `devices` table | Reveals which devices exist and their IPs |

## Trust boundaries

```
[ agent client ] --bearer token, LAN--> [ tuya-mcp :8090 ] --local key, LAN--> [ Tuya devices ]
                                                |
                                          SQLite (/data)
[ Tuya cloud ]  --never contacted at runtime--/
```

1. **Agent → server**: HTTP on the LAN, authenticated with one bearer token. Anyone
   on the LAN who has the token is an authorised controller.
2. **Server → devices**: TCP 6668 on the LAN, encrypted with each device's local key
   (AES-ECB for v3.1–3.3, AES-GCM session keys for v3.4/3.5).
3. **Device announcements → server**: UDP discovery is unauthenticated. Announcements
   are only used for discovery output and IP hints; they never authenticate anything
   and `rustuya` drops announcements whose claimed IP differs from the datagram
   source.

## STRIDE, briefly

| Threat | Control |
|---|---|
| **Spoofing** — someone on the LAN calls the MCP endpoint | Bearer token required on every `/mcp` request; `401` otherwise; constant-time comparison; per-IP rate limit on failures |
| **Spoofing** — forged discovery announcements inject devices | Announcement source-IP match (rustuya); a device must still be configured with its local key before it can be controlled; forged entries only appear in scan results |
| **Tampering** — DNS rebinding to reach the port | `Host` header allow-list (bind host, localhost, 127.0.0.1, host.docker.internal; `*` opt-out) |
| **Tampering** — local key altered in transit | Device traffic is encrypted/authenticated with the key; wrong key fails auth |
| **Repudiation** | Audit log records every tool call + resource read with action, device, DP ids, outcome, timestamp |
| **Information disclosure** — token or key in output/logs | `Device::view()` excludes the key; redacting `Debug`; keys never in audit rows or errors; tokens never logged; agent-facing output never contains the key |
| **Information disclosure** — stolen DB/backup | Accepted risk (below) |
| **Denial of service** — huge body / auth flood | 1 MiB request body limit; auth-failure rate limit → `429`; per-device reply timeout bounds a slow device |
| **Elevation of privilege** — container escape | Non-root uid 10001, no shell needed, no write mounts beyond the volume, host networking is required for discovery but exposes only the bound port |
| **Prompt injection via device data** | Device state (DP strings, names) is data returned to an agent. A malicious device could return a crafted name/string; treat all device values as untrusted data. The server never executes device-supplied text; protocol error text is clipped and stripped of control characters (DP values themselves are passed through unchanged as data) |
| **DoS via many client IPs** | Rate-limiter map is capped (4096 IPs); request body 1 MiB; per-device reply timeout |

## Controls in place

- Bearer token required to start (`TUYA_MCP_TOKEN`, ≥16 chars, fail closed);
  constant-time compare over SHA-256.
- `BIND_ADDR` defaults to loopback; compose binds the LAN IP only.
- Host allow-list by default; `TRUST_PROXY=false` by default (XFF ignored). When
  `TRUST_PROXY=true`, only the last XFF hop is used, and only if it parses as an IP;
  the failure map is capped at 4096 IPs.
- Device `ip` must be a routable address — loopback, link-local, multicast, broadcast
  and unspecified are rejected (the device link only ever dials TCP 6668).
- Request body limit 1 MiB; DP maps capped at 32 entries / 4096 bytes; response
  headers include `Cache-Control: no-store`.
- Device/protocol error text is clipped to 300 chars with control characters stripped
  before it is returned to an agent.
- SQLite file chmod `0600`.
- Non-root container; read-only binary path; single writable volume.
- No outbound internet calls at runtime (no DNS lookups, no cloud endpoints).
- Audit trail of every MCP call and CLI admin command.
- `ALLOWED_HOSTS=*` disables the Host check and logs a warning at startup; with the
  default derive and an unspecified bind address (`0.0.0.0`) the server warns that the
  derived allow-list will reject clients using the LAN IP — set `ALLOWED_HOSTS`.

## Accepted risks

1. **Local keys stored plaintext** in the SQLite file. Mitigated by file-system
   permissions and the `/data` volume boundary; at-rest encryption is out of scope for
   v1 (would need a master-key story).
2. **Single shared bearer token**: no per-agent attribution beyond `agent`, and any
   holder can control every configured device. Rotation = change the env + restart.
3. **No TLS**: LAN HTTP. Behind a proxy add TLS there.
4. **LAN trust**: anyone on the LAN who obtains the token can control devices; devices
   themselves have no per-caller ACL beyond the local key.
5. **Unauthenticated discovery**: scan output can be polluted by a LAN attacker; it
   cannot be used to control a device without its key.
6. **`ALLOWED_HOSTS=*` opt-out**: disabling the Host allow-list removes the
   DNS-rebinding control; the server logs a warning. Default deployments do not set it.
7. **`/health` is unauthenticated**: exposes only `{"status":"ok"}`.
8. **Token holder can point a device at any routable address** (TCP 6668 only) — a
   limited port-availability probe; loopback/link-local/multicast/unspecified are rejected.
9. **A compromised agent can read its own MCP client config** (where the bearer token
   is stored, e.g. NanoClaw container env). Use a host-side header-injecting proxy if
   that matters; rotate the token to revoke.
6. **`rustuya` is a pre-1.0, single-maintainer dependency**: pinned to an exact
   version; the transport seam is one trait; CI audits dependencies.
7. **Tuya devices allow few LAN sessions**: a competing client (phone app, another
   hub) can drop the link; control commands may race with the vendor app.
8. **No locking/safety policy on physical devices**: the token holder can toggle
   anything. Agents should follow the skill's "ask before changing several devices"
   rule; the server does not enforce it.

## Out of scope

- Internet exposure (do not port-forward this service).
- Multi-tenant use, per-user accounts.
- Cameras and other P2P devices (not DP-controllable over the LAN protocol).
- Firmware/zigbee/gateway sub-device management beyond what the LAN DP protocol
  exposes directly.
