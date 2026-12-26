#!/usr/bin/env node
// stdio <-> Streamable HTTP bridge for tuya-mcp.
//
// A stdio-only MCP client (for example a NanoClaw agent container) runs this
// script as its MCP server command. The bridge connects to the remote
// tuya-mcp server over Streamable HTTP and relays tools and resources over
// stdio, so the client sees the full tool set.
//
// Environment:
//   TUYA_MCP_URL    required — e.g. http://host.docker.internal:8090/mcp
//   TUYA_MCP_TOKEN  required — the server's bearer token
//
// The MCP SDK is resolved from the script's own node_modules, or from the
// path NanoClaw's agent container ships it at (/app/node_modules).

import { dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const URL_STR = process.env.TUYA_MCP_URL;
const TOKEN = process.env.TUYA_MCP_TOKEN || '';

if (!URL_STR) {
  console.error('[tuya-mcp-bridge] TUYA_MCP_URL is required (e.g. http://host.docker.internal:8090/mcp)');
  process.exit(1);
}
if (!TOKEN) {
  console.error('[tuya-mcp-bridge] TUYA_MCP_TOKEN is required');
  process.exit(1);
}

const HERE = dirname(fileURLToPath(import.meta.url));
// Resolution order: the script's own node_modules first, then the NanoClaw
// agent image path, then the working directory (kept last so a writable cwd
// cannot shadow a trusted install).
const SDK_BASES = [
  '@modelcontextprotocol/sdk',
  `${HERE}/node_modules/@modelcontextprotocol/sdk/dist/esm`,
  '/app/node_modules/@modelcontextprotocol/sdk/dist/esm', // NanoClaw agent container
  `${process.cwd()}/node_modules/@modelcontextprotocol/sdk/dist/esm`,
];

async function loadSdk() {
  for (const base of SDK_BASES) {
    try {
      const [client, streamable, server, stdio, types] = await Promise.all([
        import(`${base}/client/index.js`),
        import(`${base}/client/streamableHttp.js`),
        import(`${base}/server/index.js`),
        import(`${base}/server/stdio.js`),
        import(`${base}/types.js`),
      ]);
      return {
        Client: client.Client,
        StreamableHTTPClientTransport: streamable.StreamableHTTPClientTransport,
        Server: server.Server,
        StdioServerTransport: stdio.StdioServerTransport,
        types,
      };
    } catch {
      // try the next base
    }
  }
  throw new Error(
    '[tuya-mcp-bridge] @modelcontextprotocol/sdk not found. Install it next to this script ' +
      '(npm install @modelcontextprotocol/sdk) or run inside a NanoClaw agent container.',
  );
}

const sdk = await loadSdk();

const client = new sdk.Client(
  { name: 'tuya-mcp-bridge', version: '1.0.0' },
  { capabilities: {} },
);
const transport = new sdk.StreamableHTTPClientTransport(new URL(URL_STR), {
  requestInit: { headers: { Authorization: `Bearer ${TOKEN}` } },
});
await client.connect(transport);

const server = new sdk.Server(
  { name: 'tuya-mcp', version: '1.0.0' },
  { capabilities: { tools: {}, resources: {} } },
);

server.setRequestHandler(sdk.types.ListToolsRequestSchema, async () => {
  const res = await client.listTools();
  return { tools: res.tools };
});

server.setRequestHandler(sdk.types.CallToolRequestSchema, async (req) => {
  return client.callTool({ name: req.params.name, arguments: req.params.arguments ?? {} });
});

server.setRequestHandler(sdk.types.ListResourcesRequestSchema, async () => {
  const res = await client.listResources();
  return { resources: res.resources };
});

server.setRequestHandler(sdk.types.ReadResourceRequestSchema, async (req) => {
  return client.readResource({ uri: req.params.uri });
});

const stdio = new sdk.StdioServerTransport();
await server.connect(stdio);
console.error(`[tuya-mcp-bridge] connected to ${URL_STR}`);
