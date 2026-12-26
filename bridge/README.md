# stdio bridge

`tuya-mcp-stdio.mjs` lets a **stdio-only** MCP client use the remote `tuya-mcp`
server. It connects to the server over MCP Streamable HTTP and relays tools and
resources over stdio.

If your client supports remote HTTP MCP servers directly (recent NanoClaw builds,
Claude Code, OpenCode, OpenClaw), you do not need this bridge — point the client at
the URL with the bearer header. See `docs/AGENT-SETUP.md`.

```text
[ stdio-only MCP client ] --stdio--> [ tuya-mcp-stdio.mjs ] --HTTP + bearer--> [ tuya-mcp ]
```

## Environment

| Variable | Required | Value |
|---|---|---|
| `TUYA_MCP_URL` | yes | `http://host.docker.internal:8090/mcp` (or the host's LAN IP) |
| `TUYA_MCP_TOKEN` | yes | The server's bearer token |

## Requirements

The official MCP SDK: `@modelcontextprotocol/sdk`. The bridge resolves it from, in
order:

1. a normal `node_modules` next to the script / working directory,
2. `/app/node_modules/@modelcontextprotocol/sdk` (NanoClaw's agent image ships it).

Anywhere else: `npm install @modelcontextprotocol/sdk`.

## Usage

Point the client's MCP server config at it (see `docs/AGENT-SETUP.md`):

```json
{
  "mcpServers": {
    "tuya": {
      "command": "node",
      "args": ["/workspace/agent/scripts/tuya-mcp-stdio.mjs"],
      "env": {
        "TUYA_MCP_URL": "http://host.docker.internal:8090/mcp",
        "TUYA_MCP_TOKEN": "<token>"
      }
    }
  }
}
```

The bridge writes one informational line to stderr on connect; stdout carries only
MCP protocol messages.
