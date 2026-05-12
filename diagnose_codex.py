#!/usr/bin/env python3
"""
CodeX ↔ tmux-mcp HTTP observability harness.

Runs an HTTP proxy on 127.0.0.1:8091 that forwards to 127.0.0.1:8090,
logging every request and response with full headers and body.
Then adds a test MCP server to CodeX pointing at the proxy,
triggers a startup, and captures the output.

Usage:
    python3 diagnose_codex.py
"""

import http.server
import socketserver
import urllib.request
import urllib.error
import subprocess
import json
import sys
import os
import signal
import threading
import time
import io

PROXY_PORT = 18091
TARGET_HOST = "127.0.0.1"
TARGET_PORT = 8090
LOG_FILE = "/tmp/codex_tmux_mcp_traffic.log"


class ProxyHandler(http.server.BaseHTTPRequestHandler):
    """Forward all requests to target, log full request/response."""

    def log_message(self, format, *args):
        pass  # Suppress default stderr logging

    def do_ALL(self):
        seq = getattr(self.server, "request_seq", 0) + 1
        self.server.request_seq = seq

        target_url = f"http://{TARGET_HOST}:{TARGET_PORT}{self.path}"
        body = None
        content_length = int(self.headers.get("Content-Length", 0))
        if content_length > 0:
            body = self.rfile.read(content_length)

        req_headers = {k: v for k, v in self.headers.items()}

        log_lines = []
        log_lines.append(f"{'='*80}")
        log_lines.append(f"REQUEST #{seq}: {self.command} {self.path}")
        log_lines.append(f"Headers:")
        for k, v in req_headers.items():
            if k.lower() in ("authorization", "cookie", "x-api-key"):
                log_lines.append(f"  {k}: ***REDACTED***")
            else:
                log_lines.append(f"  {k}: {v}")
        if body:
            body_str = body.decode("utf-8", errors="replace")
            log_lines.append(f"Body ({len(body)} bytes):")
            try:
                body_json = json.loads(body_str)
                log_lines.append(json.dumps(body_json, indent=2, ensure_ascii=False))
            except (json.JSONDecodeError, ValueError):
                log_lines.append(body_str[:2000])
        log_lines.append("")

        try:
            req = urllib.request.Request(target_url, data=body, method=self.command)
            for k, v in req_headers.items():
                if k.lower() not in ("host", "content-length"):
                    req.add_header(k, v)

            try:
                with urllib.request.urlopen(req, timeout=10) as resp:
                    resp_body = resp.read()
                    resp_headers = dict(resp.headers)
                    resp_status = resp.status

                    log_lines.append(f"RESPONSE #{seq}: {resp_status}")
                    log_lines.append(f"Headers:")
                    for k, v in resp_headers.items():
                        log_lines.append(f"  {k}: {v}")
                    if resp_body:
                        log_lines.append(f"Body ({len(resp_body)} bytes):")
                        try:
                            body_json = json.loads(
                                resp_body.decode("utf-8", errors="replace")
                            )
                            log_lines.append(
                                json.dumps(body_json, indent=2, ensure_ascii=False)
                            )
                        except (json.JSONDecodeError, ValueError):
                            log_lines.append(
                                resp_body.decode("utf-8", errors="replace")[:2000]
                            )
                    else:
                        log_lines.append("Body: (empty)")
                    log_lines.append("")

                    self.send_response(resp_status)
                    for k, v in resp_headers.items():
                        if k.lower() not in ("transfer-encoding", "connection"):
                            self.send_header(k, v)
                    self.end_headers()
                    self.wfile.write(resp_body)

            except urllib.error.HTTPError as e:
                resp_body = e.read() if e.fp else b""
                resp_headers = dict(e.headers) if e.headers else {}

                log_lines.append(f"RESPONSE #{seq}: {e.code} (HTTPError)")
                log_lines.append(f"Headers:")
                for k, v in resp_headers.items():
                    log_lines.append(f"  {k}: {v}")
                log_lines.append(
                    f"Body: {resp_body.decode('utf-8', errors='replace')[:2000]}"
                )
                log_lines.append("")

                self.send_response(e.code)
                for k, v in resp_headers.items():
                    if k.lower() not in ("transfer-encoding", "connection"):
                        self.send_header(k, v)
                self.end_headers()
                self.wfile.write(resp_body)

        except Exception as e:
            log_lines.append(f"RESPONSE #{seq}: ERROR - {e}")
            log_lines.append("")

            self.send_response(502)
            self.send_header("Content-Type", "text/plain")
            self.end_headers()
            self.wfile.write(f"Proxy error: {e}".encode())

        # Write log atomically
        with open(LOG_FILE, "a") as f:
            f.write("\n".join(log_lines))


class ThreadedProxyServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    allow_reuse_address = True
    daemon_threads = True


def start_proxy():
    """Start the proxy server in a background thread."""
    server = ThreadedProxyServer(("127.0.0.1", PROXY_PORT), ProxyHandler)
    server.request_seq = 0
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    print(f"Proxy started on http://127.0.0.1:{PROXY_PORT} → http://{TARGET_HOST}:{TARGET_PORT}")
    return server


def check_target():
    """Verify target server is reachable."""
    try:
        req = urllib.request.Request(
            f"http://{TARGET_HOST}:{TARGET_PORT}/mcp",
            method="POST",
            data=json.dumps({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": {"name": "probe", "version": "0.1.0"},
                },
            }).encode(),
            headers={"Content-Type": "application/json"},
        )
        with urllib.request.urlopen(req, timeout=5) as resp:
            body = json.loads(resp.read())
            print(f"Target health check: {resp.status} — {json.dumps(body, indent=2)[:150]}")
            return True
    except Exception as e:
        print(f"Target health check FAILED: {e}")
        return False


def add_codex_mcp():
    """Add temporary MCP server to CodeX pointing at proxy."""
    result = subprocess.run(
        ["codex", "mcp", "add", "tmux-mcp-test", "--url", f"http://127.0.0.1:{PROXY_PORT}/mcp"],
        capture_output=True, text=True, timeout=10,
    )
    print(f"codex mcp add: {result.stdout.strip()}")
    if result.returncode != 0:
        print(f"STDERR: {result.stderr.strip()}")


def remove_codex_mcp():
    """Clean up test MCP server."""
    subprocess.run(
        ["codex", "mcp", "remove", "tmux-mcp-test"],
        capture_output=True, text=True, timeout=10,
    )
    print("Cleaned up test MCP server.")


def main():
    # Clear previous log
    with open(LOG_FILE, "w") as f:
        f.write(f"# CodeX ↔ tmux-mcp diagnostic run at {time.ctime()}\n\n")

    if not check_target():
        print("Target server not reachable. Is tmux-mcp running on port 8090?")
        print("Check: launchctl list | grep tmux-mcp")
        sys.exit(1)

    proxy = start_proxy()
    time.sleep(0.5)

    try:
        # Add the test MCP server
        add_codex_mcp()

        print(f"\nLogging all traffic to {LOG_FILE}")
        print(f"Start a CodeX session to trigger MCP initialization...\n")

        # Now we need to trigger CodeX to initialize the MCP server.
        # The user should do this manually, or we can try a non-interactive exec.
        # Let's try using `codex exec` which will load MCP servers.
        print("Running 'codex exec' to trigger MCP startup...")
        result = subprocess.run(
            ["codex", "exec", "echo test"],
            capture_output=True, text=True, timeout=30,
            env={**os.environ, "NO_COLOR": "1"},
        )
        print(f"codex exec exit code: {result.returncode}")
        if result.stdout:
            print(f"STDOUT: {result.stdout[:500]}")
        if result.stderr:
            print(f"STDERR: {result.stderr[:2000]}")

    finally:
        proxy.shutdown()
        time.sleep(0.5)
        remove_codex_mcp()

        print(f"\n{'='*80}")
        print(f"Full traffic log: {LOG_FILE}")
        print(f"Log size: {os.path.getsize(LOG_FILE)} bytes")
        print(f"\nTraffic summary:")
        with open(LOG_FILE) as f:
            content = f.read()
        # Print requests that have no Content-Type in response
        lines = content.split("\n")
        for i, line in enumerate(lines):
            if line.startswith("REQUEST #"):
                print(line)
            if line.startswith("RESPONSE #"):
                resp_line = line
                # Find Content-Type in following headers
                has_ct = False
                for j in range(i + 1, min(i + 20, len(lines))):
                    if lines[j].lower().startswith("content-type:"):
                        has_ct = True
                        break
                    if lines[j] == "":
                        break
                if not has_ct:
                    print(f"  WARNING: {resp_line} — NO Content-Type header!")
                else:
                    print(f"  {resp_line}")


if __name__ == "__main__":
    main()
