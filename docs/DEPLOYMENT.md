# Deployment

One container, host networking, one SQLite volume. Designed for a LAN host (a home
server or a small always-on box) next to the Tuya devices.

## Prerequisites

- A Linux host with Docker + Compose v2, on the **same L2 network** as the Tuya
  devices (no VLAN isolation; broadcast must reach them).
- The host's LAN IPv4 address, a bearer token (`openssl rand -hex 32`), and device
  local keys (one-time export — see the README).
- Outbound TCP 6668 to the devices; inbound UDP 6666/6667/7000 from them (discovery
  replies). No internet egress is needed.

## Steps

```sh
git clone https://github.com/niels-emmer/tuya-mcp
cd tuya-mcp
cp .env.example .env          # set LAN_IP, MCP_PORT (default 8090), TUYA_MCP_TOKEN
docker compose up -d --build
```

```sh
docker compose ps                      # healthy
docker logs tuya-mcp | head -5         # "tuya-mcp listening on 192.168.x.x:8090"
curl -s http://<LAN_IP>:8090/health    # {"status":"ok"}
```

Optional bulk import of a tinytuya `devices.json`:

```sh
docker compose cp devices.json tuya-mcp:/data/devices.json
docker compose exec tuya-mcp /app/tuya-mcp import /data/devices.json
docker compose exec tuya-mcp /app/tuya-mcp devices
```

Then point your agents at `http://<LAN_IP>:8090/mcp` — see
[AGENT-SETUP.md](AGENT-SETUP.md). Agents in containers on the same host reach it at
`http://host.docker.internal:8090/mcp` (already in the default `Host` allow-list).

## Why host networking

Tuya discovery is UDP broadcast on 6666/6667/7000. Docker's bridge network NATs
broadcast inside the bridge, so a bridged container sees no devices. `network_mode:
host` puts the server on the host's interfaces, the same position a LAN client has.
`BIND_ADDR` is set to `LAN_IP:8090` so the HTTP port is still exposed on **one**
interface only.

Trade-off: the port mapping feature of compose is not used (host networking ignores
`ports`). The bind address is the exposure control.

If you cannot use host networking, run the server on the host directly (see below) or
give the container a macvlan address. Devices can still be added by explicit IP and
version when discovery is unavailable.

## Updating

```sh
git pull && docker compose up -d --build
```

The SQLite file lives in the `tuya-data` volume and survives rebuilds.

## Backup and restore

Everything the server knows is in `/data/tuya.db` (devices + audit log), WAL mode.

```sh
# stop the server so WAL is checkpointed, archive the volume, start again
docker compose stop
docker run --rm -v tuya-mcp_tuya-data:/data -v "$PWD":/backup alpine \
  tar czf /backup/tuya-data-$(date +%Y%m%d).tgz -C /data .
docker compose start
```

To restore, unpack the archive into the volume with the server stopped. The file
contains local keys — store backups encrypted.

## Reverse proxy / TLS

Not required on a trusted LAN, and **not recommended for internet exposure**.
If you front it with a TLS reverse proxy:

- keep `ALLOWED_HOSTS` explicit (the public hostname), set `TRUST_PROXY=true` and make
  the proxy **overwrite** `X-Forwarded-For` (`proxy_set_header X-Forwarded-For $remote_addr;`
  in nginx) — an appending proxy lets clients spoof the rate-limiter key,
- keep `BIND_ADDR` on loopback or the internal interface for the proxy to reach,
- add a separate network policy for who may reach the proxy.

The server never redirects, sets no cookies and serves no HTML.

## Running without Docker

```sh
cargo build --release
TUYA_MCP_TOKEN=… BIND_ADDR=0.0.0.0:8090 DB_PATH=/var/lib/tuya-mcp/tuya.db \
  ./target/release/tuya-mcp serve
```

A systemd unit works well: `Restart=on-failure`, `EnvironmentFile=/etc/tuya-mcp.env`,
`DynamicUser=yes` with `StateDirectory=tuya-mcp`. Discovery needs `CAP_NET_BIND_SERVICE`
only if you bind a low port (you will not).

## Troubleshooting

| Symptom | Cause / fix |
|---|---|
| `scan_network` returns 0 devices | Container not on host networking, or not on the devices' L2 network; check UDP 6666/6667/7000 and that the firewall/router does not block broadcast |
| `add_device` → `reachable: false`, note says auth/CRC failure | Wrong `local_key` or protocol version. Try the version `scan_network` reported; re-fetch a key that changed after re-pairing |
| `device not located` | No address known and discovery cannot see it. Give it an `ip` with `update_device`, or fix discovery |
| link drops when the phone app is open | Tuya devices allow only a few LAN connections; close the app or another LAN client (Home Assistant localtuya, …). The link reconnects automatically |
| `401` from an agent | Missing or wrong bearer token, or the client is being rate-limited after failures (`429`) |
| `400 invalid Host` | The client sends a `Host` not in `ALLOWED_HOSTS`. Add it, or set `ALLOWED_HOSTS=*` on a trusted LAN |
| Port in use | Pick a free `MCP_PORT`; update `ALLOWED_HOSTS` if you set it explicitly |
