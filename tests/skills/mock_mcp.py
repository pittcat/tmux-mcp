#!/usr/bin/env python3
"""Small mock Streamable HTTP MCP server for installer/diagnostic tests.

Modes:
  ok           valid tmux-mcp initialize/notification/tools-list responses
  empty-tools  valid responses with zero advertised tools
  wrong-name   valid JSON-RPC but serverInfo.name is not tmux-mcp-server
  bad-json     200 with non-JSON body
  http-404     404 on every request
  oauth        401 on every request
  timeout      sleep for 30s before responding
"""

from __future__ import annotations

import argparse
import json
import signal
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Handler(BaseHTTPRequestHandler):
    mode = "ok"
    delay = 0.0

    def log_message(self, fmt, *args):  # noqa: A003 - silence test HTTP logs
        return

    def _send(self, status: int, body: bytes = b"", content_type: str = "application/json") -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if body:
            self.wfile.write(body)

    def do_GET(self):  # noqa: N802
        # Legacy probes must not treat GET success as MCP health; return HTML.
        self._send(200, b"<html>not an MCP response</html>", "text/html")

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", "0") or "0")
        body = self.rfile.read(length)
        mode = self.mode
        if mode == "http-404":
            self._send(404, b"not found", "text/plain")
            return
        if mode == "oauth":
            self._send(401, b'{"error":"unauthorized"}')
            return
        if mode == "timeout" or self.delay > 0:
            time.sleep(self.delay or 30)
        if mode == "bad-json":
            self._send(200, b"<html>bad gateway</html>", "text/html")
            return
        if self.path not in {"/mcp", "/mcp/"}:
            self._send(404, b"not found", "text/plain")
            return
        try:
            request = json.loads(body.decode("utf-8"))
        except Exception:
            self._send(200, json.dumps({
                "jsonrpc": "2.0",
                "id": None,
                "error": {"code": -32700, "message": "Invalid JSON"},
            }).encode())
            return
        method = request.get("method")
        request_id = request.get("id")
        if method == "initialize":
            server_name = "wrong-server" if mode == "wrong-name" else "tmux-mcp-server"
            result = {
                "protocolVersion": "2025-03-26",
                "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
                "serverInfo": {"name": server_name, "version": "1.0.0"},
                "instructions": "mock tmux MCP server",
            }
            response = {"jsonrpc": "2.0", "id": request_id, "result": result}
            self._send(200, json.dumps(response).encode())
            return
        if method == "notifications/initialized":
            self._send(202, b"")
            return
        if method == "tools/list":
            tools = [] if mode == "empty-tools" else [
                {"name": "list-sessions", "title": "List sessions", "description": "mock"},
                {"name": "capture-pane", "title": "Capture pane", "description": "mock"},
            ]
            response = {"jsonrpc": "2.0", "id": request_id, "result": {"tools": tools}}
            self._send(200, json.dumps(response).encode())
            return
        if method == "ping":
            self._send(200, json.dumps({"jsonrpc": "2.0", "id": request_id, "result": {"pong": True}}).encode())
            return
        response = {
            "jsonrpc": "2.0",
            "id": request_id,
            "error": {"code": -32601, "message": f"Method not found: {method}"},
        }
        self._send(200, json.dumps(response).encode())


class Server(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--port-file")
    parser.add_argument(
        "--mode",
        default="ok",
        choices=["ok", "empty-tools", "wrong-name", "bad-json", "http-404", "oauth", "timeout"],
    )
    parser.add_argument("--delay", type=float, default=0.0)
    args = parser.parse_args()
    Handler.mode = args.mode
    Handler.delay = args.delay
    server = Server((args.host, args.port), Handler)
    actual_port = server.server_address[1]
    if args.port_file:
        Path(args.port_file).write_text(str(actual_port), encoding="utf-8")
    print(f"http://{args.host}:{actual_port}/mcp", flush=True)

    def stop(_signum, _frame):
        raise SystemExit(0)

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    try:
        server.serve_forever()
    except (KeyboardInterrupt, SystemExit):
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
