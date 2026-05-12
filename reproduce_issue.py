#!/usr/bin/env python3
"""
Reproduce Codex HTTP MCP startup issue locally.
Tests the server without using the test framework.
"""
import subprocess
import time
import sys
import os
import signal
import json
import urllib.request
import urllib.error

# Build the release binary first
print("Building release binary...")
result = subprocess.run(["cargo", "build", "--release"], capture_output=True, text=True)
if result.returncode != 0:
    print(f"Build failed: {result.stderr}")
    sys.exit(1)
print("Build complete.")

# Path to the binary
binary_path = os.path.join(os.path.dirname(__file__), "target/release/tmux-mcp-server")

# Start the server on a specific port
PORT = 18090
server_proc = None

def start_server():
    global server_proc
    print(f"\nStarting server on port {PORT}...")
    server_proc = subprocess.Popen(
        [binary_path],
        env={**os.environ, "TMUX_MCP_BIND_ADDR": f"127.0.0.1:{PORT}"},
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    time.sleep(2)  # Give server time to start

    # Check if server is running
    if server_proc.poll() is not None:
        stdout, stderr = server_proc.communicate()
        print(f"Server exited immediately: {stderr.decode()}")
        return False
    return True

def stop_server():
    global server_proc
    if server_proc:
        print("Stopping server...")
        server_proc.terminate()
        try:
            server_proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            server_proc.kill()

def test_endpoint(path, method="GET", data=None, headers=None):
    url = f"http://127.0.0.1:{PORT}{path}"
    req = urllib.request.Request(url, method=method, data=data)

    if headers:
        for k, v in headers.items():
            req.add_header(k, v)

    try:
        with urllib.request.urlopen(req, timeout=5) as response:
            return {
                "status": response.status,
                "headers": dict(response.headers),
                "body": response.read().decode(),
            }
    except urllib.error.HTTPError as e:
        return {
            "status": e.code,
            "headers": dict(e.headers) if e.headers else {},
            "body": e.read().decode() if e.fp else "",
        }
    except Exception as e:
        return {"error": str(e)}

def run_tests():
    start_server()
    try:
        # Test 1: GET /mcp (SSE stream)
        print("\n=== Test 1: GET /mcp (SSE stream) ===")
        result = test_endpoint("/mcp")
        print(f"Status: {result.get('status', result.get('error'))}")
        if result.get('headers'):
            print(f"Content-Type: {result['headers'].get('Content-Type', 'N/A')}")

        # Test 2: POST /mcp with initialize
        print("\n=== Test 2: POST /mcp with initialize ===")
        initialize_req = json.dumps({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-05",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "0.1.0"}
            }
        }).encode()
        result = test_endpoint("/mcp", "POST", initialize_req, {
            "Content-Type": "application/json"
        })
        print(f"Status: {result.get('status', result.get('error'))}")
        if result.get('body'):
            try:
                body = json.loads(result['body'])
                print(f"Response: {json.dumps(body, indent=2)[:200]}")
            except:
                print(f"Body: {result['body'][:200]}")

        # Test 3: OAuth discovery paths (the problematic ones)
        print("\n=== Test 3: OAuth discovery paths ===")
        oauth_paths = [
            "/.well-known/oauth-authorization-server/mcp",
            "/mcp/.well-known/oauth-authorization-server",
            "/.well-known/oauth-authorization-server",
        ]
        for path in oauth_paths:
            result = test_endpoint(path)
            print(f"  {path}: {result.get('status', result.get('error'))}")

        # Test 4: Auth endpoints
        print("\n=== Test 4: Auth endpoints ===")
        auth_paths = ["/mcp/auth", "/oauth", "/authorize"]
        for path in auth_paths:
            result = test_endpoint(path)
            print(f"  {path}: {result.get('status', result.get('error'))}")

    finally:
        stop_server()

if __name__ == "__main__":
    run_tests()
    print("\n=== All tests complete ===")