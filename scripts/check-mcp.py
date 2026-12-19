#!/usr/bin/env python3
"""Probe a tmux-mcp Streamable HTTP endpoint using real MCP POST requests.

Sequence:
1. POST initialize (JSON-RPC id 1) and verify serverInfo.name.
2. POST notifications/initialized and require HTTP 202 with an empty body.
3. POST tools/list (JSON-RPC id 2) and verify the JSON-RPC id and tool results.

Per-request and overall timeouts are enforced. The probe never uses GET, so it
cannot mistake an SSE stream or an HTML error page for a healthy MCP server.

Exit status is 0 for a compatible server (`ok`, or `tool_limited` when the
tools/list result is valid but exposes zero tools), and nonzero for failures.
"""

from __future__ import annotations

import argparse
import errno
import http.client
import json
import socket
import sys
import time
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from typing import Any
from urllib.parse import urlsplit

DEFAULT_PROTOCOL_VERSION = "2025-03-26"
DEFAULT_SERVER_NAME = "tmux-mcp-server"
DEFAULT_TIMEOUT = 5.0
DEFAULT_TOTAL_TIMEOUT = 30.0

EXIT_CODES = {
    "ok": 0,
    "tool_limited": 0,
    "not_started": 2,
    "timeout": 3,
    "wrong_service": 4,
    "protocol_error": 5,
    "oauth_required": 6,
    "proxy_error": 7,
    "http_error": 8,
    "unreachable": 9,
}


@dataclass
class ProbeResult:
    status: str
    url: str
    message: str
    ok: bool = False
    server_name: str | None = None
    protocol_version: str | None = None
    tool_count: int = 0
    tools: list[str] = field(default_factory=list)
    checks: dict[str, str] = field(default_factory=dict)
    error: str | None = None
    http_status: int | None = None
    tool_limited: bool = False

    def as_dict(self) -> dict[str, Any]:
        return {
            "status": self.status,
            "ok": self.ok,
            "url": self.url,
            "message": self.message,
            "server_name": self.server_name,
            "protocol_version": self.protocol_version,
            "tool_count": self.tool_count,
            "tools": self.tools,
            "checks": self.checks,
            "error": self.error,
            "http_status": self.http_status,
            "tool_limited": self.tool_limited,
            "exit_code": EXIT_CODES.get(self.status, 1),
        }


class ProbeFailure(Exception):
    def __init__(self, status: str, message: str, *, error: str | None = None, http_status: int | None = None):
        super().__init__(message)
        self.status = status
        self.message = message
        self.error = error
        self.http_status = http_status


def _is_loopback(url: str) -> bool:
    try:
        host = (urlsplit(url).hostname or "").lower()
    except ValueError:
        return False
    return host in {"localhost", "127.0.0.1", "::1"}


def _build_opener(url: str) -> urllib.request.OpenerDirector:
    # Loopback diagnostics should not be broken by an ambient HTTP proxy.
    if _is_loopback(url):
        return urllib.request.build_opener(urllib.request.ProxyHandler({}))
    return urllib.request.build_opener()


def _reason_is_proxy(reason: Any) -> bool:
    text = str(reason).lower()
    return any(token in text for token in ("proxy", "tunnel", "407", "502"))


def _classify_network_error(url: str, reason: Any) -> ProbeFailure:
    text = str(reason)
    if isinstance(reason, (socket.timeout, TimeoutError)) or "timed out" in text.lower():
        return ProbeFailure("timeout", f"request timed out: {text}", error=text)
    if isinstance(reason, ConnectionRefusedError) or getattr(reason, "errno", None) in {
        errno.ECONNREFUSED,
        61,
        111,
    } or "connection refused" in text.lower():
        return ProbeFailure("not_started", "service is not running (connection refused)", error=text)
    if _reason_is_proxy(reason):
        return ProbeFailure("proxy_error", "proxy error while reaching MCP endpoint", error=text)
    if "network is unreachable" in text.lower() or "no route to host" in text.lower():
        return ProbeFailure("not_started", "service is unreachable (no route to host)", error=text)
    return ProbeFailure(
        "unreachable",
        "could not connect to MCP endpoint",
        error=text,
    )


@dataclass
class _HttpResponse:
    status: int
    headers: Any
    body: bytes
    content_type: str


def _post(
    opener: urllib.request.OpenerDirector,
    url: str,
    payload: dict[str, Any],
    *,
    per_request_timeout: float,
    deadline: float,
    extra_headers: dict[str, str] | None = None,
) -> _HttpResponse:
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise ProbeFailure("timeout", "overall probe deadline exceeded")
    timeout = max(0.05, min(per_request_timeout, remaining))
    headers = {
        "Content-Type": "application/json",
        "Accept": "application/json, text/event-stream",
        "User-Agent": "tmux-mcp-check/1.0",
    }
    if extra_headers:
        headers.update(extra_headers)
    request = urllib.request.Request(
        url,
        data=json.dumps(payload).encode("utf-8"),
        headers=headers,
        method="POST",
    )
    try:
        with opener.open(request, timeout=timeout) as response:
            body = response.read()
            return _HttpResponse(
                status=int(response.status),
                headers=response.headers,
                body=body,
                content_type=response.headers.get("Content-Type", ""),
            )
    except urllib.error.HTTPError as exc:
        body = b""
        try:
            body = exc.read()
        except Exception:
            pass
        return _HttpResponse(
            status=int(exc.code),
            headers=exc.headers,
            body=body,
            content_type=exc.headers.get("Content-Type", "") if exc.headers else "",
        )
    except urllib.error.URLError as exc:
        raise _classify_network_error(url, exc.reason) from exc
    except (socket.timeout, TimeoutError) as exc:
        raise ProbeFailure("timeout", f"request timed out: {exc}", error=str(exc)) from exc
    except http.client.HTTPException as exc:
        raise ProbeFailure("protocol_error", f"invalid HTTP response: {exc}", error=str(exc)) from exc
    except OSError as exc:
        raise _classify_network_error(url, exc) from exc


def _decode_jsonrpc(body: bytes, expected_id: int | None, method: str) -> dict[str, Any]:
    if not body.strip():
        raise ProbeFailure(
            "protocol_error",
            f"{method}: response body was empty",
            error="empty-response",
        )
    try:
        decoded = json.loads(body.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        snippet = body[:120].decode("utf-8", errors="replace").replace("\n", " ")
        raise ProbeFailure(
            "protocol_error",
            f"{method}: response was not valid JSON ({snippet!r})",
            error=str(exc),
        ) from exc
    if not isinstance(decoded, dict):
        raise ProbeFailure(
            "protocol_error",
            f"{method}: response JSON must be an object",
        )
    if decoded.get("jsonrpc") != "2.0":
        raise ProbeFailure(
            "protocol_error",
            f"{method}: response jsonrpc field is not '2.0'",
        )
    if expected_id is not None and decoded.get("id") != expected_id:
        raise ProbeFailure(
            "protocol_error",
            f"{method}: response id {decoded.get('id')!r} did not match request id {expected_id}",
        )
    if "error" in decoded and decoded.get("error") is not None:
        err = decoded["error"]
        if isinstance(err, dict):
            message = err.get("message", "JSON-RPC error")
            code = err.get("code")
            raise ProbeFailure(
                "protocol_error",
                f"{method}: JSON-RPC error {code}: {message}",
                error=str(err),
            )
        raise ProbeFailure("protocol_error", f"{method}: JSON-RPC error: {err}")
    return decoded


def _http_failure(response: _HttpResponse, stage: str) -> ProbeFailure:
    status = response.status
    snippet = response.body[:120].decode("utf-8", errors="replace").replace("\n", " ")
    if status in {401, 403}:
        return ProbeFailure(
            "oauth_required",
            f"{stage}: authentication required (HTTP {status}); this server does not support OAuth",
            error=snippet,
            http_status=status,
        )
    if status == 404:
        return ProbeFailure(
            "wrong_service",
            f"{stage}: HTTP 404 (endpoint not found; not a tmux-mcp MCP endpoint)",
            error=snippet,
            http_status=status,
        )
    if status in {407, 502}:
        return ProbeFailure(
            "proxy_error",
            f"{stage}: HTTP {status} from proxy or gateway",
            error=snippet,
            http_status=status,
        )
    if status in {500, 502, 503, 504}:
        return ProbeFailure(
            "http_error",
            f"{stage}: HTTP {status}",
            error=snippet,
            http_status=status,
        )
    return ProbeFailure(
        "http_error",
        f"{stage}: unexpected HTTP {status}",
        error=snippet,
        http_status=status,
    )


def probe_mcp(
    url: str,
    *,
    per_request_timeout: float = DEFAULT_TIMEOUT,
    total_timeout: float = DEFAULT_TOTAL_TIMEOUT,
    expect_server: str = DEFAULT_SERVER_NAME,
    protocol_version: str = DEFAULT_PROTOCOL_VERSION,
    require_tools: bool = False,
) -> ProbeResult:
    if not url or not url.lower().startswith(("http://", "https://")):
        return ProbeResult(
            status="protocol_error",
            url=url,
            message="URL must start with http:// or https://",
            ok=False,
        )
    if per_request_timeout <= 0 or total_timeout <= 0:
        return ProbeResult(
            status="timeout",
            url=url,
            message="timeouts must be positive",
            ok=False,
        )
    opener = _build_opener(url)
    deadline = time.monotonic() + total_timeout
    checks: dict[str, str] = {}
    started = time.monotonic()

    def result(status: str, message: str, **kwargs: Any) -> ProbeResult:
        ok = status in {"ok", "tool_limited"}
        if status == "tool_limited" and require_tools:
            ok = False
        return ProbeResult(
            status=status,
            url=url,
            message=message,
            ok=ok,
            checks=checks,
            **kwargs,
        )

    # 1. initialize
    initialize_payload = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": protocol_version,
            "capabilities": {},
            "clientInfo": {"name": "tmux-mcp-check", "version": "1.0"},
        },
    }
    try:
        response = _post(
            opener,
            url,
            initialize_payload,
            per_request_timeout=per_request_timeout,
            deadline=deadline,
        )
        if response.status != 200:
            raise _http_failure(response, "initialize")
        decoded = _decode_jsonrpc(response.body, 1, "initialize")
        result_obj = decoded.get("result")
        if not isinstance(result_obj, dict):
            raise ProbeFailure("protocol_error", "initialize: missing result object")
        server_info = result_obj.get("serverInfo")
        if not isinstance(server_info, dict):
            raise ProbeFailure("wrong_service", "initialize: missing serverInfo")
        server_name = server_info.get("name")
        if server_name != expect_server:
            raise ProbeFailure(
                "wrong_service",
                f"initialize: unexpected server name {server_name!r}; expected {expect_server!r}",
                error=f"server-name:{server_name}",
            )
        negotiated = result_obj.get("protocolVersion")
        if not isinstance(negotiated, str) or not negotiated:
            raise ProbeFailure("protocol_error", "initialize: missing protocolVersion")
        capabilities = result_obj.get("capabilities")
        if not isinstance(capabilities, dict) or "tools" not in capabilities:
            raise ProbeFailure("protocol_error", "initialize: capabilities.tools is missing")
        checks["initialize"] = "ok"
    except ProbeFailure as failure:
        checks["initialize"] = failure.status
        return result(
            failure.status,
            failure.message,
            error=failure.error,
            http_status=failure.http_status,
        )

    # 2. notifications/initialized (notification: no id; expect 202 + empty body)
    notification_payload = {"jsonrpc": "2.0", "method": "notifications/initialized"}
    try:
        response = _post(
            opener,
            url,
            notification_payload,
            per_request_timeout=per_request_timeout,
            deadline=deadline,
            extra_headers={"MCP-Protocol-Version": negotiated},
        )
        if response.status != 202:
            if response.status in {401, 403}:
                raise _http_failure(response, "notifications/initialized")
            raise ProbeFailure(
                "protocol_error",
                f"notifications/initialized: expected HTTP 202, got {response.status}",
                error=response.body[:120].decode("utf-8", errors="replace"),
                http_status=response.status,
            )
        if response.body.strip():
            raise ProbeFailure(
                "protocol_error",
                "notifications/initialized: expected empty body for HTTP 202",
                error=response.body[:120].decode("utf-8", errors="replace"),
            )
        checks["notification"] = "ok"
    except ProbeFailure as failure:
        checks["notification"] = failure.status
        return result(
            failure.status,
            failure.message,
            server_name=server_name,
            protocol_version=negotiated,
            error=failure.error,
            http_status=failure.http_status,
        )

    # 3. tools/list
    tools_payload = {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}
    try:
        response = _post(
            opener,
            url,
            tools_payload,
            per_request_timeout=per_request_timeout,
            deadline=deadline,
            extra_headers={"MCP-Protocol-Version": negotiated},
        )
        if response.status != 200:
            raise _http_failure(response, "tools/list")
        decoded = _decode_jsonrpc(response.body, 2, "tools/list")
        result_obj = decoded.get("result")
        if not isinstance(result_obj, dict) or not isinstance(result_obj.get("tools"), list):
            raise ProbeFailure("protocol_error", "tools/list: result.tools must be an array")
        tools: list[str] = []
        for index, tool in enumerate(result_obj["tools"]):
            if not isinstance(tool, dict):
                raise ProbeFailure("protocol_error", f"tools/list: tools[{index}] must be an object")
            name = tool.get("name")
            if not isinstance(name, str) or not name:
                raise ProbeFailure("protocol_error", f"tools/list: tools[{index}].name is invalid")
            tools.append(name)
        checks["tools_list"] = "ok"
    except ProbeFailure as failure:
        checks["tools_list"] = failure.status
        return result(
            failure.status,
            failure.message,
            server_name=server_name,
            protocol_version=negotiated,
            error=failure.error,
            http_status=failure.http_status,
        )

    if not tools:
        return result(
            "tool_limited",
            "tmux-mcp server is reachable and MCP-compliant, but advertises zero tools "
            "(check TMUX_MCP_TOOLSETS/TMUX_MCP_TOOLS/TMUX_MCP_EXCLUDE_TOOLS)",
            server_name=server_name,
            protocol_version=negotiated,
            tool_count=0,
            tools=tools,
            tool_limited=True,
        )
    return result(
        "ok",
        f"tmux-mcp server reachable ({len(tools)} tools, {time.monotonic() - started:.2f}s)",
        server_name=server_name,
        protocol_version=negotiated,
        tool_count=len(tools),
        tools=tools,
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--url",
        default="http://127.0.0.1:8090/mcp",
        help="MCP endpoint URL (default: http://127.0.0.1:8090/mcp)",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT,
        help="per-request timeout in seconds (default: 5)",
    )
    parser.add_argument(
        "--total-timeout",
        type=float,
        default=DEFAULT_TOTAL_TIMEOUT,
        help="overall timeout in seconds (default: 30)",
    )
    parser.add_argument(
        "--expect-server",
        default=DEFAULT_SERVER_NAME,
        help="expected serverInfo.name",
    )
    parser.add_argument("--json", action="store_true", help="emit machine-readable JSON")
    parser.add_argument(
        "--require-tools",
        action="store_true",
        help="treat an empty tools/list as failure",
    )
    parser.add_argument("--quiet", action="store_true", help="suppress human output")
    args = parser.parse_args(argv)

    result = probe_mcp(
        args.url,
        per_request_timeout=args.timeout,
        total_timeout=args.total_timeout,
        expect_server=args.expect_server,
        require_tools=args.require_tools,
    )
    if args.json:
        print(json.dumps(result.as_dict(), indent=2))
    elif not args.quiet:
        label = "OK" if result.ok else "FAIL"
        print(f"[{label}] {result.status}: {result.message}")
        if result.server_name:
            print(f"  server: {result.server_name} (protocol {result.protocol_version})")
        if result.tools:
            preview = ", ".join(result.tools[:12])
            suffix = f", ... (+{len(result.tools) - 12})" if len(result.tools) > 12 else ""
            print(f"  tools ({result.tool_count}): {preview}{suffix}")
        if result.error and result.status != "ok":
            print(f"  detail: {result.error[:200]}")
    if not result.ok:
        return EXIT_CODES.get(result.status, 1) or 1
    return EXIT_CODES.get(result.status, 1)


if __name__ == "__main__":
    raise SystemExit(main())
