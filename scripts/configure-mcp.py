#!/usr/bin/env python3
"""Configure and remove tmux MCP registrations for Codex and Claude Code.

Library functions are used by scripts/skills_install.py. The CLI is also
usable directly for inspection and manual configuration.

Supported locations:
- Codex global: ${CODEX_HOME:-~/.codex}/config.toml [mcp_servers.<name>]
- Codex project: <project>/.codex/config.toml
- Claude global: Claude Code CLI with explicit user scope
- Claude project: <project>/.mcp.json {"mcpServers": {<name>: ...}}

Registration names: prefer "tmux". Existing registrations with the same URL
(reuse "tmux-mcp" or any other name) are reused and marked externally managed.
A same-name "tmux" entry pointing at a different URL is a hard conflict.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, Iterable
from urllib.parse import urlsplit, urlunsplit

try:  # Python 3.11+
    import tomllib
except ModuleNotFoundError:  # pragma: no cover - old interpreter guard
    tomllib = None  # type: ignore[assignment]

try:  # Optional: preserves comments and formatting for complex TOML layouts.
    import tomlkit  # type: ignore
except Exception:  # pragma: no cover - optional dependency
    tomlkit = None  # type: ignore

PREFERRED_NAME = "tmux"
EQUIVALENT_NAMES = ("tmux", "tmux-mcp")
PACKAGE_NAMES = ("tmux-mcp", "tmux-mcp-dev")
URL_ENV_KEYS = ("TMUX_MCP_URL",)


class ConfigError(Exception):
    """User-facing configuration error."""


@dataclass
class FileSnapshot:
    path: Path
    exists: bool
    data: bytes | None
    mode: int | None
    mtime_ns: int | None
    size: int | None


@dataclass
class RegistrationInfo:
    name: str
    url: str | None
    config_path: str
    mode: str  # "file" or "cli"
    status: str | None = None
    raw: dict[str, Any] = field(default_factory=dict)

    def redacted(self) -> dict[str, Any]:
        return {
            "name": self.name,
            "url": redact_url(self.url) if self.url else None,
            "config_path": self.config_path,
            "mode": self.mode,
            "status": self.status,
        }


@dataclass
class RegistrationPlan:
    action: str  # present | reuse_external | add | remove | absent | preserve_external
    client: str
    scope: str
    name: str
    target_url: str
    config_path: str
    mode: str
    before: FileSnapshot | None = None
    after_bytes: bytes | None = None
    existing: RegistrationInfo | None = None
    managed: bool = False
    external: bool = False
    modified: bool = False
    message: str = ""


def _strip_ansi(text: str) -> str:
    return re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", text)


def redact_url(url: str | None) -> str:
    """Remove userinfo and query/fragment values that may contain credentials."""
    if not url:
        return ""
    try:
        parts = urlsplit(url)
    except ValueError:
        return "<redacted-url>"
    host = parts.hostname or ""
    if ":" in host and not host.startswith("["):
        host = f"[{host}]"
    if parts.port:
        host = f"{host}:{parts.port}"
    query = ""
    if parts.query:
        pairs = []
        for item in parts.query.split("&"):
            if "=" in item:
                key, _ = item.split("=", 1)
                pairs.append(f"{key}=***")
            elif item:
                pairs.append("***")
        query = "&".join(pairs)
    path = parts.path or "/"
    # Never show sensitive URL query values or userinfo.
    return urlunsplit((parts.scheme, host, path, query, ""))


def normalize_url(url: str) -> str:
    parts = urlsplit(url.strip())
    scheme = parts.scheme.lower()
    host = (parts.hostname or "").lower()
    port = parts.port
    if (scheme == "http" and port == 80) or (scheme == "https" and port == 443):
        port = None
    netloc = host
    if port:
        netloc = f"{host}:{port}"
    if ":" in host and not host.startswith("["):
        netloc = f"[{host}]" + (f":{port}" if port else "")
    path = parts.path or "/"
    if path != "/":
        path = path.rstrip("/")
    return urlunsplit((scheme, netloc, path, parts.query, ""))


def is_loopback_url(url: str) -> bool:
    try:
        host = (urlsplit(url).hostname or "").lower()
    except ValueError:
        return False
    return host in {"localhost", "127.0.0.1", "::1"}


def default_url(bind_addr: str = "127.0.0.1:8090") -> str:
    bind = bind_addr.strip()
    if not bind:
        bind = "127.0.0.1:8090"
    if "://" in bind:
        return bind.rstrip("/") + ("/mcp" if not bind.rstrip("/").endswith("/mcp") else "")
    if bind.startswith("["):
        return f"http://{bind}/mcp"
    return f"http://{bind}/mcp"


def _home_from_env(home: str | None = None) -> Path:
    return Path(home).expanduser().resolve() if home else Path.home().resolve()


def codex_home_dir(home: str | None = None, codex_home: str | None = None) -> Path:
    raw = codex_home or os.environ.get("CODEX_HOME")
    if raw:
        return Path(raw).expanduser().resolve()
    return _home_from_env(home) / ".codex"


def skill_root(
    client: str,
    scope: str,
    project: str | None = None,
    home: str | None = None,
) -> Path:
    if client not in {"codex", "claude"}:
        raise ConfigError(f"unsupported client: {client}")
    if scope not in {"global", "project"}:
        raise ConfigError(f"unsupported scope: {scope}")
    home_path = _home_from_env(home)
    if scope == "project":
        if not project:
            raise ConfigError("project path is required for project scope")
        project_path = Path(project).expanduser().resolve()
        if not project_path.is_dir():
            raise ConfigError(f"project directory does not exist: {project_path}")
        return project_path / (".agents" if client == "codex" else ".claude") / "skills"
    return home_path / (".agents" if client == "codex" else ".claude") / "skills"


def config_path_for(
    client: str,
    scope: str,
    project: str | None = None,
    home: str | None = None,
    codex_home: str | None = None,
) -> Path:
    if client == "codex":
        if scope == "project":
            if not project:
                raise ConfigError("project path is required for project scope")
            project_path = Path(project).expanduser().resolve()
            if not project_path.is_dir():
                raise ConfigError(f"project directory does not exist: {project_path}")
            return project_path / ".codex" / "config.toml"
        return codex_home_dir(home, codex_home) / "config.toml"
    if client == "claude":
        if scope == "project":
            if not project:
                raise ConfigError("project path is required for project scope")
            project_path = Path(project).expanduser().resolve()
            if not project_path.is_dir():
                raise ConfigError(f"project directory does not exist: {project_path}")
            return project_path / ".mcp.json"
        return _home_from_env(home) / ".claude.json"
    raise ConfigError(f"unsupported client: {client}")


def _allowed_base(
    client: str,
    scope: str,
    project: str | None,
    home: str | None,
    codex_home: str | None,
) -> Path:
    home_path = _home_from_env(home)
    if scope == "project":
        return Path(project).expanduser().resolve()  # type: ignore[arg-type]
    if client == "codex":
        return codex_home_dir(home, codex_home)
    return home_path


def ensure_safe_target(base: Path, path: Path, label: str = "target path") -> None:
    """Reject symlinks that escape the allowed base and symlink final targets."""
    base_resolved = base.resolve()
    try:
        resolved = path.resolve(strict=False)
        resolved.relative_to(base_resolved)
    except (ValueError, OSError) as exc:
        raise ConfigError(f"{label} escapes allowed directory: {path}") from exc
    if path.is_symlink():
        raise ConfigError(f"{label} must not be a symlink: {path}")
    # Walk existing components from base to target, rejecting escaping symlinks.
    try:
        rel_parts = path.relative_to(base_resolved).parts
    except ValueError:
        rel_parts = path.absolute().relative_to(base_resolved).parts
    current = base_resolved
    for part in rel_parts:
        current = current / part
        if current.is_symlink():
            try:
                current.resolve(strict=False).relative_to(base_resolved)
            except ValueError as exc:
                raise ConfigError(
                    f"{label} uses a symlink that escapes allowed directory: {current}"
                ) from exc
            raise ConfigError(f"{label} must not traverse a symlink: {current}")


def check_parent_writable(path: Path, label: str = "target") -> None:
    parent = path.parent
    ancestor = parent
    while not ancestor.exists():
        if ancestor.parent == ancestor:
            break
        ancestor = ancestor.parent
    if not ancestor.exists() or not ancestor.is_dir():
        raise ConfigError(f"{label} parent directory does not exist: {parent}")
    if not os.access(ancestor, os.W_OK | os.X_OK):
        raise ConfigError(f"{label} directory is not writable: {ancestor}")


def snapshot_file(path: Path) -> FileSnapshot:
    try:
        st = path.stat()
    except FileNotFoundError:
        return FileSnapshot(path, False, None, None, None, None)
    if path.is_dir():
        raise ConfigError(f"expected a file but found a directory: {path}")
    try:
        data = path.read_bytes()
    except OSError as exc:
        raise ConfigError(f"cannot read {path}: {exc}") from exc
    return FileSnapshot(
        path=path,
        exists=True,
        data=data,
        mode=stat.S_IMODE(st.st_mode),
        mtime_ns=st.st_mtime_ns,
        size=st.st_size,
    )


def recheck_snapshot(snapshot: FileSnapshot, label: str = "config") -> None:
    """Re-check file version before a write to detect concurrent modification."""
    try:
        st = snapshot.path.stat()
    except FileNotFoundError:
        if snapshot.exists:
            raise ConfigError(f"{label} changed during installation: {snapshot.path}")
        return
    if not snapshot.exists:
        raise ConfigError(f"{label} appeared during installation: {snapshot.path}")
    if (st.st_mtime_ns, st.st_size) != (snapshot.mtime_ns, snapshot.size):
        raise ConfigError(f"{label} changed during installation; retry: {snapshot.path}")


def atomic_write_bytes(
    path: Path,
    data: bytes,
    mode: int | None = None,
    *,
    snapshot: FileSnapshot | None = None,
    label: str = "config",
) -> None:
    check_parent_writable(path, label)
    path.parent.mkdir(parents=True, exist_ok=True)
    if snapshot is not None:
        recheck_snapshot(snapshot, label)
    if path.exists() and path.is_symlink():
        raise ConfigError(f"{label} target must not be a symlink: {path}")
    temp_mode = mode
    if temp_mode is None:
        if path.exists():
            temp_mode = stat.S_IMODE(path.stat().st_mode)
        else:
            temp_mode = 0o644
    fd, temp_name = tempfile.mkstemp(prefix=f".{path.name}.tmp.", dir=str(path.parent))
    temp_path = Path(temp_name)
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        os.chmod(temp_path, temp_mode)
        os.replace(temp_path, path)
    except Exception:
        try:
            temp_path.unlink()
        except FileNotFoundError:
            pass
        raise


def _decode_toml(data: bytes, path: Path) -> tuple[str, dict[str, Any]]:
    if tomllib is None:
        raise ConfigError("Python 3.11+ is required for TOML configuration support")
    try:
        text = data.decode("utf-8")
        parsed = tomllib.loads(text)
    except (UnicodeDecodeError, tomllib.TOMLDecodeError) as exc:
        raise ConfigError(f"invalid TOML config {path}: {exc}") from exc
    return text, parsed


def _toml_mcp_servers(parsed: dict[str, Any], path: Path) -> dict[str, dict[str, Any]]:
    servers = parsed.get("mcp_servers")
    if servers is None:
        return {}
    if not isinstance(servers, dict):
        raise ConfigError(f"invalid Codex config {path}: mcp_servers must be a table")
    result: dict[str, dict[str, Any]] = {}
    for name, entry in servers.items():
        if isinstance(entry, dict):
            result[str(name)] = entry
    return result


def _toml_add_server_fallback(text: str, name: str, url: str) -> str:
    if re.search(rf"^\s*\[\s*mcp_servers\s*\.\s*(?:{re.escape(name)}|\"{re.escape(name)}\")\s*\]\s*$", text, re.M):
        raise ConfigError(f"mcp_servers.{name} already exists in Codex config")
    new_text = text
    if new_text and not new_text.endswith("\n"):
        new_text += "\n"
    if new_text.strip() and not new_text.endswith("\n\n"):
        new_text += "\n"
    new_text += f"[mcp_servers.{name}]\nurl = {json.dumps(url)}\n"
    if tomllib is not None:
        try:
            parsed = tomllib.loads(new_text)
        except tomllib.TOMLDecodeError as exc:
            raise ConfigError(f"cannot safely edit Codex TOML config: {exc}") from exc
        servers = _toml_mcp_servers(parsed, Path("<edited>"))
        if servers.get(name, {}).get("url") != url:
            raise ConfigError("Codex TOML edit did not produce the expected registration")
    return new_text


def _toml_remove_server_fallback(text: str, name: str) -> str:
    lines = text.splitlines(keepends=True)
    header_re = re.compile(
        rf"^\s*\[\s*mcp_servers\s*\.\s*(?:{re.escape(name)}|\"{re.escape(name)}\")\s*\]\s*(?:#.*)?$"
    )
    section_starts = [
        idx for idx, line in enumerate(lines) if header_re.match(line.rstrip("\r\n"))
    ]
    if section_starts:
        start = section_starts[0]
        end = len(lines)
        for idx in range(start + 1, len(lines)):
            stripped = lines[idx].strip()
            if stripped.startswith("[") and stripped.endswith("]"):
                end = idx
                break
        # Remove the section. Also remove one immediately preceding blank line.
        if start > 0 and not lines[start - 1].strip():
            start -= 1
        new_text = "".join(lines[:start] + lines[end:])
    else:
        # Support a single-line table/mapping entry inside [mcp_servers].
        current_section = ""
        removed = False
        kept: list[str] = []
        entry_re = re.compile(
            rf"^\s*(?:{re.escape(name)}|\"{re.escape(name)}\")\s*=\s*\{{.*\}}\s*(?:#.*)?$"
        )
        for line in lines:
            stripped = line.strip()
            if stripped.startswith("[") and stripped.endswith("]"):
                current_section = stripped.strip("[]").strip()
            if current_section.replace(" ", "") == "mcp_servers" and entry_re.match(
                line.rstrip("\r\n")
            ):
                removed = True
                continue
            kept.append(line)
        if not removed:
            raise ConfigError(
                f"cannot locate mcp_servers.{name} in Codex TOML layout; "
                "install tomlkit for complex TOML editing"
            )
        new_text = "".join(kept)

    if tomllib is not None:
        try:
            parsed = tomllib.loads(new_text)
        except tomllib.TOMLDecodeError as exc:
            raise ConfigError(f"cannot safely edit Codex TOML config: {exc}") from exc
        if name in _toml_mcp_servers(parsed, Path("<edited>")):
            raise ConfigError("Codex TOML edit did not remove the registration")
    return new_text


def _toml_add_server(text: str, name: str, url: str) -> str:
    if tomlkit is not None:
        try:
            doc = tomlkit.parse(text)
            servers = doc.get("mcp_servers")
            if servers is None:
                servers = tomlkit.table()
                doc["mcp_servers"] = servers
            if name in servers:
                raise ConfigError(f"mcp_servers.{name} already exists in Codex config")
            table = tomlkit.table()
            table["url"] = url
            servers[name] = table
            result = tomlkit.dumps(doc)
            if tomllib is not None:
                parsed = tomllib.loads(result)
                if _toml_mcp_servers(parsed, Path("<edited>")).get(name, {}).get("url") != url:
                    raise ConfigError("Codex TOML edit did not produce the expected registration")
            return result
        except ConfigError:
            raise
        except Exception:
            # Fall back to the conservative line editor.
            pass
    return _toml_add_server_fallback(text, name, url)


def _toml_remove_server(text: str, name: str) -> str:
    if tomlkit is not None:
        try:
            doc = tomlkit.parse(text)
            servers = doc.get("mcp_servers")
            if servers is not None and name in servers:
                del servers[name]
            result = tomlkit.dumps(doc)
            if tomllib is not None:
                parsed = tomllib.loads(result)
                if name in _toml_mcp_servers(parsed, Path("<edited>")):
                    raise ConfigError("Codex TOML edit did not remove the registration")
            return result
        except ConfigError:
            raise
        except Exception:
            pass
    return _toml_remove_server_fallback(text, name)


def _claude_json_servers(text: str, path: Path) -> dict[str, Any]:
    try:
        parsed = json.loads(text)
    except json.JSONDecodeError as exc:
        raise ConfigError(f"invalid JSON config {path}: {exc}") from exc
    if not isinstance(parsed, dict):
        raise ConfigError(f"invalid JSON config {path}: top-level value must be an object")
    servers = parsed.get("mcpServers", {})
    if not isinstance(servers, dict):
        raise ConfigError(f"invalid JSON config {path}: mcpServers must be an object")
    return parsed


def _json_indent(text: str) -> int | str:
    match = re.search(r"^\[|\n([ \t]+)\"", text)
    if match and match.group(1):
        indent = match.group(1)
        return "\t" if indent.startswith("\t") else len(indent)
    return 2


def _claude_json_add(text: str, path: Path, name: str, url: str) -> str:
    parsed = _claude_json_servers(text, path)
    servers = parsed.setdefault("mcpServers", {})
    if not isinstance(servers, dict):
        raise ConfigError(f"invalid JSON config {path}: mcpServers must be an object")
    if name in servers:
        raise ConfigError(f"mcpServers.{name} already exists in {path}")
    servers[name] = {"type": "http", "url": url}
    result = json.dumps(parsed, indent=_json_indent(text), ensure_ascii=False) + "\n"
    # Validate our own output.
    check = json.loads(result)
    if check["mcpServers"][name]["url"] != url:
        raise ConfigError("Claude JSON edit did not produce the expected registration")
    return result


def _claude_json_remove(text: str, path: Path, name: str) -> str:
    parsed = _claude_json_servers(text, path)
    servers = parsed.get("mcpServers", {})
    if not isinstance(servers, dict) or name not in servers:
        raise ConfigError(f"mcpServers.{name} not found in {path}")
    del servers[name]
    result = json.dumps(parsed, indent=_json_indent(text), ensure_ascii=False) + "\n"
    check = json.loads(result)
    if name in check.get("mcpServers", {}):
        raise ConfigError("Claude JSON edit did not remove the registration")
    return result


def _run_claude(args: list[str], *, cwd: Path, timeout: int = 30) -> subprocess.CompletedProcess[str]:
    claude = shutil.which("claude")
    if not claude:
        raise ConfigError(
            "Claude Code CLI ('claude') was not found on PATH. Install Claude Code, "
            "or configure the other client with --client codex."
        )
    try:
        proc = subprocess.run(
            [claude, *args],
            cwd=str(cwd),
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
    except subprocess.TimeoutExpired as exc:
        raise ConfigError("Claude Code CLI timed out while updating MCP registrations") from exc
    if proc.returncode != 0:
        detail = _strip_ansi((proc.stderr or proc.stdout or "").strip())
        # Never echo possibly credential-bearing URLs.
        raise ConfigError(f"Claude Code CLI failed (exit {proc.returncode}): {detail[:300]}")
    return proc


def scan_registrations(
    client: str,
    scope: str,
    project: str | None = None,
    home: str | None = None,
    codex_home: str | None = None,
) -> dict[str, RegistrationInfo]:
    """Read current registrations. Returns name -> RegistrationInfo."""
    home_path = _home_from_env(home)
    if client == "codex":
        path = config_path_for(client, scope, project, home, codex_home)
        result: dict[str, RegistrationInfo] = {}
        if not path.exists():
            return result
        snap = snapshot_file(path)
        text, parsed = _decode_toml(snap.data or b"", path)
        del text
        for name, entry in sorted(_toml_mcp_servers(parsed, path).items()):
            url = entry.get("url")
            result[name] = RegistrationInfo(
                name=name,
                url=url if isinstance(url, str) else None,
                config_path=str(path),
                mode="file",
                raw=entry,
            )
        return result

    if client == "claude":
        if scope == "project":
            path = config_path_for(client, scope, project, home, codex_home)
            result = {}
            if not path.exists():
                return result
            snap = snapshot_file(path)
            try:
                text = (snap.data or b"").decode("utf-8")
            except UnicodeDecodeError as exc:
                raise ConfigError(f"invalid UTF-8 in {path}: {exc}") from exc
            parsed = _claude_json_servers(text, path)
            servers = parsed.get("mcpServers", {})
            for name, entry in sorted(servers.items()):
                if isinstance(entry, dict):
                    url = entry.get("url")
                    result[str(name)] = RegistrationInfo(
                        name=str(name),
                        url=url if isinstance(url, str) else None,
                        config_path=str(path),
                        mode="file",
                        raw=entry,
                    )
            return result

        # Claude global: query CLI (explicit user scope in config file is opaque).
        proc = _run_claude(["mcp", "list"], cwd=home_path)
        result = {}
        for raw_line in _strip_ansi(proc.stdout).splitlines():
            line = raw_line.strip()
            if not line or ":" not in line:
                continue
            match = re.match(r"^(.+?):\s+(\S+)\s+\(HTTP\)(?:\s+-\s+(.*))?$", line)
            if not match:
                continue
            name, url, status = match.group(1).strip(), match.group(2).strip(), match.group(3)
            result[name] = RegistrationInfo(
                name=name,
                url=url,
                config_path=str(config_path_for(client, scope, project, home, codex_home)),
                mode="cli",
                status=status.strip() if status else None,
            )
        return result
    raise ConfigError(f"unsupported client: {client}")


def _desired_registration_name(
    existing: dict[str, RegistrationInfo], target_url: str
) -> tuple[str | None, RegistrationInfo | None, str]:
    """Return (action, matched, reason) for finding or adding a registration."""
    normalized_target = normalize_url(target_url)
    if PREFERRED_NAME in existing:
        info = existing[PREFERRED_NAME]
        if info.url and normalize_url(info.url) == normalized_target:
            return "same_name_same_url", info, ""
        return "conflict_same_name", info, "same-name registration points to a different URL"
    for candidate in sorted(
        existing.values(), key=lambda item: (item.name not in EQUIVALENT_NAMES, item.name)
    ):
        if candidate.url and normalize_url(candidate.url) == normalized_target:
            return "equivalent_url", candidate, ""
    return "add", None, ""


def plan_registration(
    client: str,
    scope: str,
    target_url: str,
    project: str | None = None,
    home: str | None = None,
    codex_home: str | None = None,
    *,
    managed_records: Iterable[dict[str, Any]] = (),
) -> RegistrationPlan:
    """Plan adding/reusing a registration without writing anything."""
    if not target_url or not url_has_http_scheme(target_url):
        raise ConfigError("MCP URL must start with http:// or https://")
    if client not in {"codex", "claude"}:
        raise ConfigError(f"unsupported client: {client}")
    if scope not in {"global", "project"}:
        raise ConfigError(f"unsupported scope: {scope}")
    if scope == "project":
        if not project:
            raise ConfigError("project path is required for project scope")
        if not Path(project).expanduser().resolve().is_dir():
            raise ConfigError(f"project directory does not exist: {Path(project).expanduser().resolve()}")
    config_path = config_path_for(client, scope, project, home, codex_home)
    mode = "cli" if (client == "claude" and scope == "global") else "file"
    existing = scan_registrations(client, scope, project, home, codex_home)

    normalized_target = normalize_url(target_url)
    managed_by_key = {
        (rec.get("client"), rec.get("scope"), str(rec.get("configPath")), rec.get("name")):
        rec
        for rec in managed_records
        if rec.get("managed")
    }

    if PREFERRED_NAME in existing:
        info = existing[PREFERRED_NAME]
        if info.url and normalize_url(info.url) == normalized_target:
            rec = managed_by_key.get((client, scope, str(config_path), PREFERRED_NAME))
            is_managed = bool(rec and rec.get("managed") and normalize_url(str(rec.get("url", ""))) == normalized_target)
            return RegistrationPlan(
                action="present" if is_managed else "reuse_external",
                client=client,
                scope=scope,
                name=PREFERRED_NAME,
                target_url=target_url,
                config_path=str(config_path),
                mode=mode,
                existing=info,
                managed=is_managed,
                external=not is_managed,
                message=(
                    "reusing existing managed registration 'tmux'"
                    if is_managed
                    else "reusing existing external registration 'tmux' at the same URL"
                ),
            )
        rec = managed_by_key.get((client, scope, str(config_path), PREFERRED_NAME))
        modified = bool(rec and rec.get("managed"))
        return RegistrationPlan(
            action="conflict",
            client=client,
            scope=scope,
            name=PREFERRED_NAME,
            target_url=target_url,
            config_path=str(config_path),
            mode=mode,
            existing=info,
            managed=modified,
            external=not modified,
            modified=modified,
            message=(
                f"registration conflict: '{PREFERRED_NAME}' already points to "
                f"{redact_url(info.url)}; requested {redact_url(target_url)}. "
                + ("The managed registration was modified." if modified else "No changes made.")
            ),
        )

    # Note: scanning already used same-name check; find equivalent URL.
    action, matched, _reason = _desired_registration_name(existing, target_url)
    if action == "equivalent_url" and matched is not None:
        return RegistrationPlan(
            action="reuse_external",
            client=client,
            scope=scope,
            name=matched.name,
            target_url=target_url,
            config_path=str(config_path),
            mode=mode,
            existing=matched,
            managed=False,
            external=True,
            message=(
                f"reusing existing equivalent external registration '{matched.name}' "
                "at the same URL"
            ),
        )

    # Need to add a new "tmux" registration. Prepare the exact file mutation.
    before: FileSnapshot | None = None
    after_bytes: bytes | None = None
    if mode == "file":
        base = _allowed_base(client, scope, project, home, codex_home)
        ensure_safe_target(base, config_path, "client config")
        check_parent_writable(config_path, "client config")
        before = snapshot_file(config_path)
        if before.data is None:
            raw_text = ""
        else:
            try:
                raw_text = before.data.decode("utf-8")
            except UnicodeDecodeError as exc:
                raise ConfigError(f"invalid UTF-8 in client config {config_path}") from exc
        if client == "codex":
            # Validate existing TOML even if empty.
            if before.exists:
                _decode_toml(before.data or b"", config_path)
            new_text = _toml_add_server(raw_text, PREFERRED_NAME, target_url)
        else:
            if before.exists:
                _claude_json_servers(raw_text, config_path)
                json_text = raw_text
            else:
                json_text = "{}"
            new_text = _claude_json_add(json_text, config_path, PREFERRED_NAME, target_url)
        after_bytes = new_text.encode("utf-8")
    else:
        # CLI-backed global Claude; ensure the CLI exists before any write.
        if not shutil.which("claude"):
            raise ConfigError(
                "Claude Code CLI ('claude') was not found on PATH. Install Claude Code, "
                "or configure the other client with --client codex."
            )
    return RegistrationPlan(
        action="add",
        client=client,
        scope=scope,
        name=PREFERRED_NAME,
        target_url=target_url,
        config_path=str(config_path),
        mode=mode,
        before=before,
        after_bytes=after_bytes,
        managed=True,
        external=False,
        message=f"add registration '{PREFERRED_NAME}' -> {redact_url(target_url)}",
    )


def url_has_http_scheme(url: str) -> bool:
    try:
        parts = urlsplit(url)
    except ValueError:
        return False
    return parts.scheme in {"http", "https"} and bool(parts.netloc)


def plan_remove_registration(
    client: str,
    scope: str,
    name: str,
    expected_url: str | None,
    project: str | None = None,
    home: str | None = None,
    codex_home: str | None = None,
    *,
    managed: bool = True,
) -> RegistrationPlan:
    """Plan removing a managed registration, checking for user modification."""
    if client not in {"codex", "claude"}:
        raise ConfigError(f"unsupported client: {client}")
    config_path = config_path_for(client, scope, project, home, codex_home)
    mode = "cli" if (client == "claude" and scope == "global") else "file"
    existing = scan_registrations(client, scope, project, home, codex_home)
    info = existing.get(name)
    if info is None:
        return RegistrationPlan(
            action="absent",
            client=client,
            scope=scope,
            name=name,
            target_url=expected_url or "",
            config_path=str(config_path),
            mode=mode,
            managed=managed,
            message=f"registration '{name}' is already absent",
        )
    if not managed:
        return RegistrationPlan(
            action="preserve_external",
            client=client,
            scope=scope,
            name=name,
            target_url=expected_url or "",
            config_path=str(config_path),
            mode=mode,
            existing=info,
            external=True,
            managed=False,
            message=(
                f"preserving externally managed registration '{name}' at "
                f"{redact_url(info.url)}"
            ),
        )
    if expected_url and info.url and normalize_url(info.url) != normalize_url(expected_url):
        return RegistrationPlan(
            action="conflict",
            client=client,
            scope=scope,
            name=name,
            target_url=expected_url,
            config_path=str(config_path),
            mode=mode,
            existing=info,
            managed=True,
            modified=True,
            message=(
                f"registration '{name}' was modified to {redact_url(info.url)}; "
                f"expected {redact_url(expected_url)}. Refusing to remove it."
            ),
        )

    before: FileSnapshot | None = None
    after_bytes: bytes | None = None
    if mode == "file":
        base = _allowed_base(client, scope, project, home, codex_home)
        ensure_safe_target(base, config_path, "client config")
        check_parent_writable(config_path, "client config")
        before = snapshot_file(config_path)
        try:
            raw_text = (before.data or b"").decode("utf-8")
        except UnicodeDecodeError as exc:
            raise ConfigError(f"invalid UTF-8 in client config {config_path}") from exc
        if client == "codex":
            _decode_toml(before.data or b"", config_path)
            new_text = _toml_remove_server(raw_text, name)
        else:
            _claude_json_servers(raw_text, config_path)
            new_text = _claude_json_remove(raw_text, config_path, name)
        after_bytes = new_text.encode("utf-8")
    else:
        if not shutil.which("claude"):
            raise ConfigError(
                "Claude Code CLI ('claude') was not found on PATH; cannot remove user registration."
            )
    return RegistrationPlan(
        action="remove",
        client=client,
        scope=scope,
        name=name,
        target_url=info.url or expected_url or "",
        config_path=str(config_path),
        mode=mode,
        before=before,
        after_bytes=after_bytes,
        existing=info,
        managed=True,
        message=f"remove registration '{name}'",
    )


def apply_registration_plan(
    plan: RegistrationPlan,
    *,
    home: str | None = None,
    dry_run: bool = False,
) -> tuple[bool, Callable[[], None] | None]:
    """Apply a registration plan.

    Returns (changed, undo). undo restores the exact previous registration if
    called; it checks for user modifications before restoring file content.
    """
    if plan.action in {
        "present",
        "reuse_external",
        "absent",
        "preserve_external",
        "conflict",
    }:
        return False, None
    home_path = _home_from_env(home)
    if plan.action == "add":
        if dry_run:
            return False, None
        if plan.mode == "file":
            assert plan.after_bytes is not None and plan.before is not None
            atomic_write_bytes(
                Path(plan.config_path),
                plan.after_bytes,
                mode=plan.before.mode,
                snapshot=plan.before,
                label="client config",
            )
            written = plan.after_bytes

            def undo_add() -> None:
                # Only undo if nobody changed the file after our write.
                try:
                    current = Path(plan.config_path).read_bytes()
                except FileNotFoundError:
                    return
                if current != written:
                    return
                if plan.before and plan.before.exists and plan.before.data is not None:
                    atomic_write_bytes(
                        Path(plan.config_path),
                        plan.before.data,
                        mode=plan.before.mode,
                        label="client config",
                    )
                else:
                    try:
                        Path(plan.config_path).unlink()
                    except FileNotFoundError:
                        pass

            return True, undo_add
        # CLI add
        _run_claude(
            ["mcp", "add", "--scope", "user", "--transport", "http", plan.name, plan.target_url],
            cwd=home_path,
        )

        def undo_cli_add() -> None:
            try:
                _run_claude(["mcp", "remove", "--scope", "user", plan.name], cwd=home_path)
            except ConfigError:
                pass

        return True, undo_cli_add

    if plan.action == "remove":
        if dry_run:
            return False, None
        if plan.mode == "file":
            assert plan.after_bytes is not None and plan.before is not None
            atomic_write_bytes(
                Path(plan.config_path),
                plan.after_bytes,
                mode=plan.before.mode,
                snapshot=plan.before,
                label="client config",
            )
            written = plan.after_bytes

            def undo_remove() -> None:
                try:
                    current = Path(plan.config_path).read_bytes()
                except FileNotFoundError:
                    current = None
                if current != written:
                    return
                if plan.before is not None and plan.before.data is not None:
                    atomic_write_bytes(
                        Path(plan.config_path),
                        plan.before.data,
                        mode=plan.before.mode,
                        label="client config",
                    )
                elif plan.before is not None and not plan.before.exists:
                    try:
                        Path(plan.config_path).unlink()
                    except FileNotFoundError:
                        pass

            return True, undo_remove
        _run_claude(["mcp", "remove", "--scope", "user", plan.name], cwd=home_path)
        previous_url = plan.existing.url if plan.existing and plan.existing.url else plan.target_url
        name = plan.name

        def undo_cli_remove() -> None:
            try:
                _run_claude(
                    ["mcp", "add", "--scope", "user", "--transport", "http", name, previous_url],
                    cwd=home_path,
                )
            except ConfigError:
                pass

        return True, undo_cli_remove
    raise ConfigError(f"unsupported registration plan action: {plan.action}")


def configure_cli(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    def add_common(p: argparse.ArgumentParser) -> None:
        p.add_argument("--client", choices=["codex", "claude"], required=True)
        p.add_argument("--scope", choices=["global", "project"], required=True)
        p.add_argument("--project")
        p.add_argument("--home")
        p.add_argument("--codex-home")
        p.add_argument("--json", action="store_true")

    p_list = sub.add_parser("list", help="List configured MCP registrations")
    add_common(p_list)

    p_conf = sub.add_parser("configure", help="Add or reuse a tmux MCP registration")
    add_common(p_conf)
    p_conf.add_argument("--url", default=default_url())
    p_conf.add_argument("--dry-run", action="store_true")

    p_remove = sub.add_parser("remove", help="Remove a managed registration")
    add_common(p_remove)
    p_remove.add_argument("--name", default=PREFERRED_NAME)
    p_remove.add_argument("--expected-url")
    p_remove.add_argument("--dry-run", action="store_true")

    args = parser.parse_args(argv)
    try:
        if args.command == "list":
            regs = scan_registrations(
                args.client,
                args.scope,
                args.project,
                args.home,
                args.codex_home,
            )
            payload = [info.redacted() for info in sorted(regs.values(), key=lambda i: i.name)]
            if args.json:
                print(json.dumps(payload, indent=2))
            else:
                if not payload:
                    print("No registrations found.")
                for item in payload:
                    print(f"{item['name']}: {item['url']} ({item['mode']}, {item['config_path']})")
            return 0

        if args.command == "configure":
            plan = plan_registration(
                args.client,
                args.scope,
                args.url,
                args.project,
                args.home,
                args.codex_home,
            )
            print(plan.message)
            if plan.action == "conflict":
                print(f"Conflicting entry: {plan.existing.redacted() if plan.existing else {}}")
                return 1
            changed, _undo = apply_registration_plan(plan, home=args.home, dry_run=args.dry_run)
            if args.dry_run and plan.action in {"add", "remove"}:
                print("[dry-run] no changes written")
            elif changed:
                print("Registration updated.")
            else:
                print("No changes needed.")
            return 0

        if args.command == "remove":
            plan = plan_remove_registration(
                args.client,
                args.scope,
                args.name,
                args.expected_url,
                args.project,
                args.home,
                args.codex_home,
                managed=True,
            )
            print(plan.message)
            if plan.action == "conflict":
                return 1
            changed, _undo = apply_registration_plan(plan, home=args.home, dry_run=args.dry_run)
            if args.dry_run and plan.action == "remove":
                print("[dry-run] no changes written")
            elif changed:
                print("Registration removed.")
            else:
                print("No changes needed.")
            return 0
    except ConfigError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(configure_cli())
