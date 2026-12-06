"""A scripted MCP server over stdio for the tests: one JSON-RPC message per line."""
import json
import sys

TOOLS = [
    {"name": "echo", "description": "Echo text back\nSecond line.", "inputSchema": {
        "type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}},
    {"name": "fail", "description": "Always fails", "inputSchema": {"type": "object"}},
]


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


print("this server prints a banner on stdout first", flush=True)
for line in sys.stdin:
    message = json.loads(line)
    method, mid = message.get("method"), message.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                                                      "serverInfo": {"name": "fake", "version": "1"}}})
    elif method == "tools/list":
        # The server asks something of the client first; the client must decline it and keep going.
        send({"jsonrpc": "2.0", "id": "srv-1", "method": "roots/list"})
        cursor = (message.get("params") or {}).get("cursor")
        if cursor is None:
            send({"jsonrpc": "2.0", "id": mid, "result": {"tools": TOOLS[:1], "nextCursor": "page2"}})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {"tools": TOOLS[1:]}})
    elif method == "tools/call":
        params = message.get("params") or {}
        if params.get("name") == "echo":
            text = params.get("arguments", {}).get("text", "")
            send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": text}]}})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "it failed"}],
                                                          "isError": True}})
    elif mid is not None and "method" not in message:
        sys.stderr.write(f"client answered {mid}: {json.dumps(message)}\n")
