# Glossary

| Term | Meaning |
|---|---|
| **Device id** | Tuya's 20–22 character identifier for a device (e.g. `bf7a189fa1bb1ca5bc8eou`) |
| **Local key** | 16-character per-device secret that encrypts LAN traffic. Changes when the device is re-paired. A secret — never logged or returned |
| **DP / DP id** | Data point: Tuya's numbered field (1–254) for a device property, e.g. `20` = light power, `1` = switch 1 |
| **DPS** | The `{dp: value}` map a device reports and accepts |
| **Protocol version** | Tuya LAN wire dialect: `3.1`, `3.2`, `3.3` (AES-ECB), `3.4`, `3.5` (session keys, AES-GCM). `auto` = take the version from the discovery announcement |
| **Discovery** | UDP broadcast probe on 6666/6667 (plaintext) and 7000 (encrypted v3.5). Devices answer with id, IP, version, product key |
| **Product key** | Tuya identifier for a device model (from discovery) |
| **Kind** | How `tuya-mcp` treats a device for its helpers: `auto` (infer), `light`, `lightbar`, `switch`, `cover`, `sensor`, `raw` |
| **Segment** | One of the light bar's 20 addressable LEDs, addressed by DP 61 (one base64 payload per segment, index 1–20) |
| **White mode / colour mode** | A light's work mode (DP 21): white = brightness (22) + colour temperature (23); colour = `colour_data` (24) |
| **`colour_data`** | 12-hex-char `HHHHSSSSVVVV`: hue in degrees (0–360, *not* scaled), saturation and value 0–1000 |
| **Brightness DP** | Light brightness value 10–1000; the helper maps 0–100 % onto it |
| **Confirmed** | A `set_*` result flag: `true` when the device reported the values back. `false` does not mean failure — re-read state |
| **Merged state** | The cache of DPs built from reply and push frames, overlaid on the last known state |
| **Link** | The one `rustuya` device actor (TCP connection + reconnect) this server holds per configured device |
| **Bridge** | `bridge/tuya-mcp-stdio.mjs` — stdio ↔ Streamable HTTP relay for stdio-only MCP clients (NanoClaw) |
| **Bearer token** | `TUYA_MCP_TOKEN`: the single shared secret guarding `/mcp` |
| **Agent skill** | `skills/tuya-mcp/SKILL.md` — how agents should use this server |
