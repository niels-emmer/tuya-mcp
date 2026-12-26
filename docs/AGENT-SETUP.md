# Agent setup

How to connect an agent to `tuya-mcp`. The server speaks **MCP Streamable HTTP** at
`http://<LAN_IP>:8090/mcp` and requires `Authorization: Bearer <TUYA_MCP_TOKEN>` on
every request.

Once connected, tell the agent to read the `tuya://guide` resource (or call `help`)
— it carries the workflow: `scan_network` → `add_device` → `get_state` → `set_*`.

> Keep the token out of prompts where you can: prefer a client-side environment
> variable placeholder (`${TUYA_MCP_TOKEN}` / `{env:TUYA_MCP_TOKEN}`) over pasting the
> value into chat or a committed file.

## Claude Code

```sh
claude mcp add --transport http tuya http://192.168.x.x:8090/mcp \
  --header "Authorization: Bearer $TUYA_MCP_TOKEN"
```

Or a project-scoped `.mcp.json` (Claude Code expands `${VAR}` from the environment):

```json
{
  "mcpServers": {
    "tuya": {
      "type": "http",
      "url": "http://192.168.x.x:8090/mcp",
      "headers": { "Authorization": "Bearer ${TUYA_MCP_TOKEN}" }
    }
  }
}
```

## OpenCode

Add to your `opencode.json` (or a project `.opencode/opencode.json`):

```json
{
  "mcp": {
    "tuya": {
      "type": "remote",
      "url": "http://192.168.x.x:8090/mcp",
      "headers": { "Authorization": "Bearer {env:TUYA_MCP_TOKEN}" },
      "enabled": true
    }
  }
}
```

`{env:TUYA_MCP_TOKEN}` is substituted by OpenCode at load time.

## OpenClaw

Config (`mcp.servers`, JSON5) — keeps the secret in an environment variable:

```json5
{
  mcp: {
    servers: {
      tuya: {
        url: "http://192.168.x.x:8090/mcp",
        transport: "streamable-http",
        headers: { Authorization: "Bearer ${TUYA_MCP_TOKEN}" },
      },
    },
  },
}
```

Verify with `openclaw mcp doctor tuya --probe`.

## NanoClaw

Newer NanoClaw builds accept a remote MCP server directly — the container config's
`McpServerConfig` has a `{ "type": "http", "url", "headers" }` form (the `ncl` CLI
writes it with `ncl groups config add-mcp-server --id <group-id> --name tuya --type http
--url <url> --headers '{...}'`). Add this to the group's MCP servers:

```json
{
  "type": "http",
  "url": "http://192.168.x.x:8090/mcp",
  "headers": { "Authorization": "Bearer <TUYA_MCP_TOKEN>" }
}
```

Then `ncl groups restart --id <group-id>` — the group's agent gets the
`mcp__tuya__*` tools on its next run. A container reaches a host-networked server on
the host's LAN IP (or `host.docker.internal` when that resolves to the host).

### stdio-only clients (older NanoClaw builds) — the bridge

If your NanoClaw build's `McpServerConfig` has only `command`/`args`/`env`, use the
bundled bridge, which connects to the HTTP server and relays tools and resources over
stdio:

1. Copy `bridge/tuya-mcp-stdio.mjs` into the agent group's scripts folder, e.g.
   `groups/<group>/scripts/tuya-mcp-stdio.mjs` (the group folder is mounted in the
   container at `/workspace/agent`).
2. Add an MCP server entry to the group's container config (`.mcp.json` or
   `ncl groups config add-mcp-server`):

```json
{
  "mcpServers": {
    "tuya": {
      "command": "node",
      "args": ["/workspace/agent/scripts/tuya-mcp-stdio.mjs"],
      "env": {
        "TUYA_MCP_URL": "http://host.docker.internal:8090/mcp",
        "TUYA_MCP_TOKEN": "<TUYA_MCP_TOKEN>"
      }
    }
  }
}
```

The bridge needs `@modelcontextprotocol/sdk`; the NanoClaw agent image already ships
it at `/app/node_modules/@modelcontextprotocol/sdk`, and the bridge falls back to that
path automatically. Anywhere else, `npm install @modelcontextprotocol/sdk` next to the
script (or in the working directory).

`host.docker.internal` is how a container reaches a host-networked service. If your
Docker setup resolves it to a different address, use the host LAN IP instead — the
default `ALLOWED_HOSTS` also accepts `LAN_IP:8090`.

**A note on the token in NanoClaw.** The bearer token sits in the group's MCP server
config (headers/env), readable by the agent process. If you would rather no agent ever
hold the token, run a small host-side reverse proxy that injects `Authorization` and
point the URL at it. The token is one unit of access to LAN Tuya devices; rotate it by
changing `TUYA_MCP_TOKEN` and restarting.

## Any agent / MCPorter

```sh
mcporter call --entry http://192.168.x.x:8090/mcp --header "Authorization=Bearer $TUYA_MCP_TOKEN" \
  scan_network
```

Or simply hand the URL and token to any MCP-capable agent:

> There is a Tuya MCP server at `http://192.168.x.x:8090/mcp` (bearer token in
> `TUYA_MCP_TOKEN`). Read the `tuya://guide` resource, call `scan_network`, then
> `list_devices`.

## The skill

`skills/tuya-mcp/SKILL.md` is an agent skill (same format as the other skills in
this portfolio) describing the server, its tools and the rules for using them. Copy
it into the skills directory of OpenCode, Claude Code, OpenClaw or NanoClaw to have
agents pick it up automatically when a task mentions Tuya devices.
