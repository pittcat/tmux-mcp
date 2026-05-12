#!/usr/bin/env python3
"""
Reproduce: CodeX HTTP MCP startup failure caused by system proxy.

Root cause: macOS system proxy (Clash/V2Ray on 127.0.0.1:7890) intercepts
HTTP requests to 127.0.0.1:8090, returning empty responses without Content-Type.
rmcp client then fails with: UnexpectedContentType(Some("missing-content-type; body: "))

This script simulates CodeX's MCP startup sequence:
  1. GET /mcp → SSE stream establishment
  2. POST /mcp → initialize request
  3. POST /mcp → notifications/initialized

Usage:
    python3 reproduce.py
"""

import urllib.request, urllib.error
import json, sys, os, time

TARGET = "http://127.0.0.1:8090"
PROXY = "http://127.0.0.1:7890"


def probe(path, method="GET", body=None, use_proxy=False, read_body=True):
    """Make an HTTP request, optionally through proxy, return status/headers/body.

    Set read_body=False for SSE streams to avoid blocking on read().
    """
    url = f"{TARGET}{path}"
    data = json.dumps(body).encode() if body else None

    if use_proxy:
        proxy_handler = urllib.request.ProxyHandler({
            "http": PROXY,
        })
        opener = urllib.request.build_opener(proxy_handler)
    else:
        # Bypass system proxy for localhost
        proxy_handler = urllib.request.ProxyHandler({})
        opener = urllib.request.build_opener(proxy_handler)

    req = urllib.request.Request(url, method=method, data=data)
    if data:
        req.add_header("Content-Type", "application/json")
    req.add_header("Accept", "text/event-stream, application/json")

    try:
        resp = opener.open(req, timeout=5)
        headers = {k.lower(): v for k, v in resp.headers.items()}
        if read_body:
            body_bytes = resp.read()
        else:
            # For SSE: read just first line of stream
            body_bytes = resp.fp.readline(500)
        return {
            "status": resp.status,
            "content_type": headers.get("content-type", "MISSING"),
            "body_len": len(body_bytes),
            "body": body_bytes.decode("utf-8", errors="replace")[:500],
        }
    except urllib.error.HTTPError as e:
        headers = {k.lower(): v for k, v in (e.headers.items() if e.headers else [])}
        body_bytes = e.read() if e.fp else b""
        return {
            "status": e.code,
            "content_type": headers.get("content-type", "MISSING"),
            "body_len": len(body_bytes),
            "body": body_bytes.decode("utf-8", errors="replace")[:500],
            "error": str(e),
        }
    except Exception as e:
        return {"status": 0, "error": str(e)}


def main():
    print("=" * 70)
    print("CodeX HTTP MCP Startup Failure — Reproduction")
    print("=" * 70)

    # Verify server is running
    print("\n[1] Checking target server...")
    r = probe("/mcp", "POST", {
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-03-26", "capabilities": {},
                   "clientInfo": {"name": "probe", "version": "0.1.0"}}
    }, use_proxy=False)
    if r.get("status") != 200:
        print(f"    FAIL: Server not reachable: {r}")
        print("    Start with: launchctl kickstart gui/$(id -u)/com.pittcat.tmux-mcp-server")
        sys.exit(1)
    print(f"    OK: POST /mcp → {r['status']} {r['content_type']} ({r['body_len']} bytes)")

    # Simulate CodeX startup sequence
    print("\n[2] Simulating CodeX startup sequence...")

    for label, use_proxy in [("WITHOUT proxy (bypass)", False), ("WITH proxy (simulates CodeX)", True)]:
        print(f"\n    --- {label} ---")

        # Step 1: GET /mcp (SSE stream) — Non-blocking since it's a stream
        print("    1. GET /mcp (SSE stream establishment)...")
        r = probe("/mcp", "GET", use_proxy=use_proxy, read_body=False)
        ct = r.get("content_type", "MISSING")
        status = r.get("status", "?")
        body_len = r.get("body_len", 0)
        print(f"       Status: {status}, Content-Type: {ct}, Body: {body_len} bytes")

        if ct == "MISSING" or body_len == 0:
            if ct == "MISSING":
                print(f"       >>> EXPECTED ERROR: missing-content-type; body: (empty)")
                print(f"       >>> This is the exact rmcp error CodeX sees!")

        # Step 2: POST /mcp (initialize)
        print("    2. POST /mcp (initialize)...")
        r = probe("/mcp", "POST", {
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-03-26", "capabilities": {},
                       "clientInfo": {"name": "codex", "version": "0.130.0"}}
        }, use_proxy=use_proxy)
        ct = r.get("content_type", "MISSING")
        status = r.get("status", "?")
        body_len = r.get("body_len", 0)
        print(f"       Status: {status}, Content-Type: {ct}, Body: {body_len} bytes")
        if ct == "MISSING":
            print(f"       >>> MISSING Content-Type!")

        # Step 3: POST /mcp (notifications/initialized)
        print("    3. POST /mcp (notifications/initialized)...")
        r = probe("/mcp", "POST", {
            "jsonrpc": "2.0", "method": "notifications/initialized", "params": {}
        }, use_proxy=use_proxy)
        ct = r.get("content_type", "MISSING")
        status = r.get("status", "?")
        body_len = r.get("body_len", 0)
        print(f"       Status: {status}, Content-Type: {ct}, Body: {body_len} bytes")
        if ct == "MISSING":
            print(f"       >>> MISSING Content-Type!")

    # Summary
    print(f"\n[3] Analysis")
    print(f"    Root cause: system proxy {PROXY} intercepts requests to {TARGET}")
    print(f"    The proxy returns empty/no-Content-Type responses to SSE GET requests,")
    print(f"    causing rmcp client to fail with:")
    print(f"    UnexpectedContentType(Some(\"missing-content-type; body: \"))")
    print(f"\n    Fix options:")
    print(f"    1. Add 127.0.0.1 to proxy bypass list: scutil --proxy")
    print(f"    2. Set NO_PROXY=127.0.0.1,localhost in codex environment")
    print(f"    3. Use 0.0.0.0:8090 instead of 127.0.0.1:8090 (may bypass proxy)")


if __name__ == "__main__":
    main()
