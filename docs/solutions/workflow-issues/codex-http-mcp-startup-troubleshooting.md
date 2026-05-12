---
title: Troubleshooting Codex HTTP MCP startup failures
date: 2026-05-11
category: workflow-issues
module: tmux-mcp
problem_type: workflow_issue
component: tooling
severity: medium
applies_when:
  - Codex CLI fails to start an HTTP MCP server with `Unexpected content type: Some("missing-content-type; body: ")`
  - Direct `curl` probes to `/mcp` succeed, but Codex still stops during startup
tags: [codex, tmux-mcp, mcp, streamable-http, oauth-discovery, debugging]
---

# Troubleshooting Codex HTTP MCP startup failures

## Context
Codex CLI `v0.130.0` could not start `tmux-mcp` over streamable HTTP. The visible error was `Unexpected content type: Some("missing-content-type; body: ")`, and the server itself was reachable on `127.0.0.1:8090`. This was confusing because direct probes against `/mcp` looked healthy, so the failure was not an obvious "server down" case.

The important discovery was that Codex did not begin with `POST /mcp` in every run. It first probed OAuth discovery paths such as `/.well-known/oauth-authorization-server/mcp`, `/mcp/.well-known/oauth-authorization-server`, and `/.well-known/oauth-authorization-server`.

## Guidance
Treat the startup path as a sequence, not a single request. For HTTP MCP failures, verify all three layers:

```bash
launchctl print gui/$(id -u)/com.pittcat.tmux-mcp-server
codex mcp get tmux-mcp
curl --noproxy 127.0.0.1 -i -sS http://127.0.0.1:8090/mcp
```

If direct probes look fine but Codex still fails, capture the actual startup requests with a local proxy or logger. In this case, the proxy showed that the hidden failure point was the OAuth discovery path, not the `initialize` response itself.

The server-side fixes that helped are the same ones you would keep for any future HTTP MCP compatibility work:

- return a typed response for empty `202 Accepted` notifications
- make OAuth discovery routes explicit instead of relying on Axum's default `404` empty body
- keep the installed binary in sync with the repo build so launchd is actually running the code you changed

The attempts that did not resolve the startup failure are worth keeping in the record too:

- adding `Content-Type: application/json` to `notifications/initialized`
- adding fallback routes for the OAuth well-known paths
- reinstalling `tmux-mcp-server` to `~/.local/bin`
- restarting launchd and rechecking the listener on `8090`
- passing bearer-token env vars or custom auth headers to Codex

## Why This Matters
The failure mode is easy to misread. A direct `curl` against `/mcp` can be correct while Codex still exits early on an earlier discovery request. If you only inspect the obvious MCP endpoint, you can spend time fixing the wrong response.

Capturing the actual request path shortens the loop and makes it clear whether you are dealing with:

1. a server response shape problem
2. a client-side discovery behavior change
3. a stale installed binary or launchd restart issue

## When To Apply
- Codex can list or reach the MCP server, but startup still fails
- `rmcp` reports `missing-content-type` during initialization
- the live process is managed by launchd, systemd, or another service manager
- the repo build appears correct, but the installed binary may be stale

## Examples
Before:

```bash
curl --noproxy 127.0.0.1 -i -sS http://127.0.0.1:8090/mcp \
  -H 'Content-Type: application/json' \
  --data '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}'
```

This made the endpoint look fine, but it did not explain the Codex startup failure.

After:

```text
GET /.well-known/oauth-authorization-server/mcp
GET /mcp/.well-known/oauth-authorization-server
GET /.well-known/oauth-authorization-server
```

Those requests revealed the actual startup path Codex was taking, which is the part that needed to be logged and matched against the server behavior.

## Related
- [src/transport/http.rs](/Users/pittcat/Dev/Rust/tmux-mcp/src/transport/http.rs)
- [tests/streamable_http.rs](/Users/pittcat/Dev/Rust/tmux-mcp/tests/streamable_http.rs)
- [tests/claude_reconnect_regression.rs](/Users/pittcat/Dev/Rust/tmux-mcp/tests/claude_reconnect_regression.rs)
- [specs/claude-mcp-reconnect-recovery/requirements.md](/Users/pittcat/Dev/Rust/tmux-mcp/specs/claude-mcp-reconnect-recovery/requirements.md)
