#!/usr/bin/env python3
"""Manage tmux-mcp Skill distribution, client registration, and diagnostics.

Invoked via `./install.sh skills <install|update|uninstall|doctor> ...` or
directly through `scripts/install-skills.sh`. Installation manifests live in
the user data directory (default ~/.local/share/tmux-mcp/skills-manifest.json).
"""

from __future__ import annotations

import argparse
import copy
import hashlib
import importlib.util
import json
import os
import shutil
import stat
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, Iterable

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent
HOME_DEFAULT = Path.home()


def _load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load module from {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


configure = _load_module("tmux_mcp_configure", SCRIPT_DIR / "configure-mcp.py")
check_mcp = _load_module("tmux_mcp_check_mcp", SCRIPT_DIR / "check-mcp.py")
ConfigError = configure.ConfigError

PACKAGE_SOURCES = {
    "tmux-mcp": REPO_ROOT / "skills" / "tmux-mcp",
    "tmux-mcp-dev": REPO_ROOT / "skills" / "tmux-mcp-dev",
}
PACKAGE_ORDER = ("tmux-mcp", "tmux-mcp-dev")
CLIENT_ORDER = ("codex", "claude")
DEFAULT_URL = "http://127.0.0.1:8090/mcp"
MANIFEST_NAME = "skills-manifest.json"


class InstallError(Exception):
    """User-facing installer error."""


def eprint(*args: Any) -> None:
    print(*args, file=sys.stderr)


def info(message: str) -> None:
    print(f"[INFO] {message}")


def success(message: str) -> None:
    print(f"[OK] {message}")


def warn(message: str) -> None:
    print(f"[WARN] {message}")


def error(message: str) -> None:
    print(f"[ERROR] {message}", file=sys.stderr)


def home_dir() -> Path:
    return Path.home().resolve()


def data_dir() -> Path:
    raw = os.environ.get("TMUX_MCP_DATA_DIR") or os.environ.get("DATA_DIR")
    if raw:
        return Path(raw).expanduser().resolve()
    return home_dir() / ".local" / "share" / "tmux-mcp"


def manifest_path() -> Path:
    return data_dir() / MANIFEST_NAME


def packages_for_selection(selection: str) -> list[str]:
    mapping = {
        "user": ["tmux-mcp"],
        "tmux-mcp": ["tmux-mcp"],
        "dev": ["tmux-mcp-dev"],
        "tmux-mcp-dev": ["tmux-mcp-dev"],
        "all": ["tmux-mcp", "tmux-mcp-dev"],
    }
    if selection not in mapping:
        raise InstallError(f"unsupported skill selection: {selection}")
    return mapping[selection]


def clients_for_selection(selection: str) -> list[str]:
    if selection == "all":
        return list(CLIENT_ORDER)
    if selection in CLIENT_ORDER:
        return [selection]
    raise InstallError(f"unsupported client selection: {selection}")


def resolve_project(project: str | None, scope: str) -> Path | None:
    if scope == "global":
        if project:
            raise InstallError("--project cannot be used with --global")
        return None
    if not project:
        raise InstallError("project scope requires --project DIR")
    path = Path(project).expanduser()
    if not path.is_absolute():
        path = Path.cwd() / path
    resolved = path.resolve()
    if not resolved.is_dir():
        raise InstallError(f"project directory does not exist: {resolved}")
    return resolved


def target_key(scope: str, project: Path | None) -> str:
    if scope == "global":
        return "global"
    assert project is not None
    return str(project)


def installation_id(client: str, scope: str, target: str) -> str:
    return f"{client}|{scope}|{target}"


def owner_id(client: str, scope: str, target: str, package: str) -> str:
    return f"{client}|{scope}|{target}|{package}"


def owner_package(owner: str) -> str:
    return owner.rsplit("|", 1)[-1]


def registration_key(client: str, scope: str, config_path: str, name: str) -> str:
    return f"{client}|{scope}|{config_path}|{name}"


def empty_manifest() -> dict[str, Any]:
    return {"schemaVersion": 1, "installations": {}, "registrations": []}


def load_manifest(path: Path) -> tuple[dict[str, Any], configure.FileSnapshot]:
    if path.is_symlink():
        raise InstallError(f"refusing to use symlinked manifest: {path}")
    snap = configure.snapshot_file(path)
    if not snap.exists:
        return empty_manifest(), snap
    try:
        raw = (snap.data or b"").decode("utf-8")
        manifest = json.loads(raw)
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise InstallError(f"invalid skills manifest {path}: {exc}") from exc
    if not isinstance(manifest, dict):
        raise InstallError(f"invalid skills manifest {path}: top-level value must be an object")
    if manifest.get("schemaVersion") != 1:
        raise InstallError(
            f"unsupported skills manifest version in {path}: {manifest.get('schemaVersion')!r}"
        )
    installations = manifest.setdefault("installations", {})
    registrations = manifest.setdefault("registrations", [])
    if not isinstance(installations, dict) or not isinstance(registrations, list):
        raise InstallError(f"invalid skills manifest structure in {path}")
    return manifest, snap


def manifest_bytes(manifest: dict[str, Any]) -> bytes:
    return (json.dumps(manifest, indent=2, sort_keys=True, ensure_ascii=False) + "\n").encode(
        "utf-8"
    )


def validate_under_base(base: Path, path: Path, label: str) -> None:
    """Reject paths whose resolved location escapes the allowed base."""
    base_resolved = base.resolve()
    try:
        path.resolve(strict=False).relative_to(base_resolved)
    except (ValueError, OSError) as exc:
        raise InstallError(f"{label} escapes allowed directory: {path}") from exc


def ensure_not_symlink_path(path: Path, label: str) -> None:
    if path.is_symlink():
        raise InstallError(f"{label} must not be a symlink: {path}")


def check_writable_for_plan(path: Path, label: str, *, target_exists: bool | None = None) -> None:
    if target_exists is None:
        target_exists = path.exists()
    anchor = path if (target_exists and path.is_dir()) else path.parent
    while not anchor.exists():
        if anchor.parent == anchor:
            break
        anchor = anchor.parent
    if not anchor.exists() or not anchor.is_dir():
        raise InstallError(f"{label} parent directory does not exist: {anchor}")
    if not os.access(anchor, os.W_OK | os.X_OK):
        raise InstallError(f"{label} directory is not writable: {anchor}")


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    return sha256_bytes(path.read_bytes())


@dataclass
class SourceFile:
    rel: str
    data: bytes
    mode: int
    sha256: str


def collect_source_files(package: str) -> dict[str, SourceFile]:
    source = PACKAGE_SOURCES.get(package)
    if source is None:
        raise InstallError(f"unknown skill package: {package}")
    if not source.is_dir():
        raise InstallError(f"skill source directory is missing: {source}")
    files: dict[str, SourceFile] = {}
    for root, dirs, names in os.walk(source, followlinks=False):
        root_path = Path(root)
        for entry in list(dirs) + list(names):
            path = root_path / entry
            if path.is_symlink():
                raise InstallError(f"skill source contains a symlink: {path}")
        for name in names:
            path = root_path / name
            if not path.is_file():
                raise InstallError(f"skill source contains a non-regular file: {path}")
            data = path.read_bytes()
            rel = path.relative_to(source).as_posix()
            mode = stat.S_IMODE(path.stat().st_mode)
            files[rel] = SourceFile(rel=rel, data=data, mode=mode, sha256=sha256_bytes(data))
    if "SKILL.md" not in files:
        raise InstallError(f"skill source has no SKILL.md: {source}")
    return dict(sorted(files.items()))


@dataclass
class SkillWrite:
    path: Path
    rel: str
    data: bytes
    mode: int
    before: configure.FileSnapshot


@dataclass
class SkillDelete:
    path: Path
    rel: str
    before: configure.FileSnapshot


@dataclass
class PackagePlan:
    operation: str  # install | update | uninstall
    client: str
    scope: str
    target: str
    package: str
    dest: Path
    writes: list[SkillWrite] = field(default_factory=list)
    deletes: list[SkillDelete] = field(default_factory=list)
    files_meta: dict[str, dict[str, Any]] | None = None
    old_entry: dict[str, Any] | None = None
    installation_id: str = ""
    noop: bool = False
    not_installed: bool = False
    extra_files: list[str] = field(default_factory=list)
    messages: list[str] = field(default_factory=list)

    def manifest_entry(self) -> dict[str, Any] | None:
        if self.operation == "uninstall":
            return None
        return {"files": self.files_meta or {}}


def _allowed_base_for(client: str, scope: str, project: Path | None) -> Path:
    if scope == "global":
        return home_dir()
    assert project is not None
    return project


def _skill_dest(client: str, scope: str, project: Path | None, package: str) -> tuple[Path, Path]:
    root = configure.skill_root(
        client,
        scope,
        str(project) if project is not None else None,
        str(home_dir()),
    )
    return root, root / package


def _walk_extra_files(dest: Path, managed_rels: set[str]) -> list[str]:
    extras: list[str] = []
    if not dest.is_dir():
        return extras
    for root, dirs, names in os.walk(dest, followlinks=False):
        root_path = Path(root)
        # Do not descend into symlinked directories; leave them untouched.
        dirs[:] = [d for d in dirs if not (root_path / d).is_symlink()]
        for name in names:
            path = root_path / name
            rel = path.relative_to(dest).as_posix()
            if rel not in managed_rels:
                extras.append(rel)
    return sorted(extras)


def plan_skill_install_or_update(
    operation: str,
    client: str,
    scope: str,
    project: Path | None,
    package: str,
    manifest: dict[str, Any],
) -> PackagePlan:
    target = target_key(scope, project)
    inst_id = installation_id(client, scope, target)
    installation = manifest["installations"].get(inst_id, {})
    old_entry = installation.get("packages", {}).get(package)
    source_files = collect_source_files(package)
    base = _allowed_base_for(client, scope, project)
    root, dest = _skill_dest(client, scope, project, package)
    validate_under_base(base, root, "skill root")
    validate_under_base(base, dest, "skill destination")
    if dest.is_symlink():
        raise InstallError(f"refusing to replace symlinked skill directory: {dest}")
    if dest.exists() and not dest.is_dir():
        raise InstallError(f"skill destination is not a directory: {dest}")

    if operation == "update" and old_entry is None:
        raise InstallError(
            f"skill {package} is not installed for client {client} ({scope}) at {dest}"
        )

    if dest.exists() and old_entry is None:
        # Unknown same-name directory: refuse even if contents appear identical.
        raise InstallError(
            f"refusing to overwrite unknown same-name skill directory not managed by this installer: {dest}"
        )

    managed_rels: set[str] = set()
    modified: list[str] = []
    missing: list[str] = []
    if old_entry is not None:
        entry_files = old_entry.get("files")
        if not isinstance(entry_files, dict):
            raise InstallError(f"invalid manifest entry for {package} at {dest}")
        managed_rels = set(entry_files.keys())
        for rel, meta in sorted(entry_files.items()):
            rel_safe = Path(rel)
            if rel_safe.is_absolute() or ".." in rel_safe.parts:
                raise InstallError(f"unsafe managed relative path in manifest: {rel!r}")
            path = dest / rel_safe
            validate_under_base(base, path, "managed skill file")
            expected = meta.get("sha256") if isinstance(meta, dict) else None
            if not isinstance(expected, str):
                raise InstallError(f"invalid manifest digest for {package}:{rel}")
            if not path.exists():
                missing.append(rel)
                continue
            if path.is_symlink() or not path.is_file():
                modified.append(rel)
                continue
            if sha256_file(path) != expected:
                modified.append(rel)
    if modified:
        details = ", ".join(str(dest / rel) for rel in modified)
        raise InstallError(
            f"refusing to {operation} modified managed skill files: {details}"
        )
    if operation == "update" and missing:
        # A deleted managed file is a modification of the managed package.
        details = ", ".join(str(dest / rel) for rel in missing)
        raise InstallError(f"refusing to update skill with missing managed files: {details}")

    writes: list[SkillWrite] = []
    for rel, src in source_files.items():
        path = dest / Path(rel)
        validate_under_base(base, path, "skill file")
        if path.is_symlink():
            raise InstallError(f"refusing to write through symlink: {path}")
        before = configure.snapshot_file(path)
        if before.exists and before.data == src.data and before.mode == src.mode:
            continue
        if before.exists and before.mode != src.mode and before.data == src.data:
            # Content identical; metadata-only change still needs a write? Avoid
            # rewriting when only umask changed; keep content stable.
            if before.mode == src.mode:
                continue
        writes.append(SkillWrite(path=path, rel=rel, data=src.data, mode=src.mode, before=before))

    deletes: list[SkillDelete] = []
    for rel in sorted(managed_rels - set(source_files.keys())):
        path = dest / Path(rel)
        validate_under_base(base, path, "obsolete skill file")
        before = configure.snapshot_file(path)
        if before.exists:
            deletes.append(SkillDelete(path=path, rel=rel, before=before))

    extras = _walk_extra_files(dest, managed_rels | set(source_files.keys()))
    files_meta = {
        rel: {"sha256": src.sha256, "mode": src.mode} for rel, src in source_files.items()
    }
    new_entry = {"files": files_meta}
    noop = (
        not writes
        and not deletes
        and old_entry == new_entry
        and not missing
    )

    # Precheck writability of every planned destination before any apply.
    if writes or deletes:
        if dest.exists():
            check_writable_for_plan(dest, "skill directory", target_exists=True)
        else:
            check_writable_for_plan(dest, "skill directory", target_exists=False)
        for write in writes:
            check_writable_for_plan(write.path, "skill file")
        for delete in deletes:
            check_writable_for_plan(delete.path, "skill file")

    messages: list[str] = []
    if old_entry is None:
        messages.append(f"install {package} -> {dest}")
    elif noop:
        messages.append(f"{package} already up to date at {dest}")
    else:
        messages.append(f"update {package} -> {dest}")
        if deletes:
            messages.append(f"remove {len(deletes)} obsolete managed file(s) from {dest}")
    return PackagePlan(
        operation=operation,
        client=client,
        scope=scope,
        target=target,
        package=package,
        dest=dest,
        writes=writes,
        deletes=deletes,
        files_meta=files_meta,
        old_entry=old_entry,
        installation_id=inst_id,
        noop=noop,
        extra_files=extras,
        messages=messages,
    )


def plan_skill_uninstall(
    client: str,
    scope: str,
    project: Path | None,
    package: str,
    manifest: dict[str, Any],
) -> PackagePlan:
    target = target_key(scope, project)
    inst_id = installation_id(client, scope, target)
    installation = manifest["installations"].get(inst_id, {})
    old_entry = installation.get("packages", {}).get(package)
    base = _allowed_base_for(client, scope, project)
    root, dest = _skill_dest(client, scope, project, package)
    validate_under_base(base, root, "skill root")
    validate_under_base(base, dest, "skill destination")
    if dest.is_symlink():
        raise InstallError(f"refusing to remove symlinked skill directory: {dest}")
    if old_entry is None:
        if dest.exists():
            raise InstallError(
                f"refusing to remove unmanaged skill directory: {dest}"
            )
        return PackagePlan(
            operation="uninstall",
            client=client,
            scope=scope,
            target=target,
            package=package,
            dest=dest,
            installation_id=inst_id,
            not_installed=True,
            noop=True,
            messages=[f"{package} is not installed at {dest}"],
        )
    if dest.exists() and not dest.is_dir():
        raise InstallError(f"skill destination is not a directory: {dest}")

    entry_files = old_entry.get("files")
    if not isinstance(entry_files, dict):
        raise InstallError(f"invalid manifest entry for {package} at {dest}")
    managed_rels = set(entry_files.keys())
    deletes: list[SkillDelete] = []
    modified: list[str] = []
    if dest.exists():
        for rel, meta in sorted(entry_files.items()):
            rel_safe = Path(rel)
            if rel_safe.is_absolute() or ".." in rel_safe.parts:
                raise InstallError(f"unsafe managed relative path in manifest: {rel!r}")
            path = dest / rel_safe
            validate_under_base(base, path, "managed skill file")
            if not path.exists():
                continue
            if path.is_symlink() or not path.is_file():
                modified.append(rel)
                continue
            expected = meta.get("sha256") if isinstance(meta, dict) else None
            if not isinstance(expected, str) or sha256_file(path) != expected:
                modified.append(rel)
                continue
            deletes.append(
                SkillDelete(path=path, rel=rel, before=configure.snapshot_file(path))
            )
    if modified:
        details = ", ".join(str(dest / rel) for rel in modified)
        raise InstallError(f"refusing to remove modified managed skill files: {details}")
    extras = _walk_extra_files(dest, managed_rels)
    if deletes:
        check_writable_for_plan(dest, "skill directory", target_exists=True)
        for delete in deletes:
            check_writable_for_plan(delete.path, "skill file")
    message = f"uninstall {package} from {dest}"
    if extras:
        message += f" (preserving {len(extras)} user-added file(s))"
    return PackagePlan(
        operation="uninstall",
        client=client,
        scope=scope,
        target=target,
        package=package,
        dest=dest,
        deletes=deletes,
        old_entry=old_entry,
        installation_id=inst_id,
        noop=not deletes and not dest.exists(),
        extra_files=extras,
        messages=[message],
    )


class Transaction:
    """Apply filesystem/config changes and roll them back on failure."""

    def __init__(self) -> None:
        self.undos: list[tuple[str, Callable[[], None]]] = []
        self.manual_paths: list[str] = []

    def add_undo(self, label: str, undo: Callable[[], None]) -> None:
        self.undos.append((label, undo))

    def _ensure_parent_dirs(self, parent: Path) -> None:
        missing: list[Path] = []
        current = parent
        while not current.exists():
            missing.append(current)
            if current.parent == current:
                break
            current = current.parent
        for path in reversed(missing):
            path.mkdir(mode=0o755)
            mode = stat.S_IMODE(path.stat().st_mode)

            def undo(path: Path = path, mode: int = mode) -> None:
                try:
                    if path.is_dir() and not any(path.iterdir()):
                        path.rmdir()
                    else:
                        return
                except OSError:
                    return

            self.add_undo(f"mkdir {path}", undo)

    def write_bytes(
        self,
        path: Path,
        data: bytes,
        mode: int | None = None,
        *,
        before: configure.FileSnapshot | None = None,
        snapshot: configure.FileSnapshot | None = None,
        label: str = "file",
    ) -> bool:
        if before is None:
            before = configure.snapshot_file(path)
        if before.exists and before.data == data and (mode is None or before.mode == mode):
            return False
        self._ensure_parent_dirs(path.parent)
        configure.atomic_write_bytes(
            path,
            data,
            mode=mode if mode is not None else before.mode,
            snapshot=snapshot if snapshot is not None else before,
            label=label,
        )
        written_mode = mode if mode is not None else before.mode

        def undo() -> None:
            try:
                if path.is_symlink():
                    self.manual_paths.append(str(path))
                    return
                if path.exists():
                    if not path.is_file() or path.read_bytes() != data:
                        self.manual_paths.append(str(path))
                        return
                else:
                    self.manual_paths.append(str(path))
                    return
                if before.exists and before.data is not None:
                    configure.atomic_write_bytes(
                        path,
                        before.data,
                        mode=before.mode,
                        label="rollback",
                    )
                else:
                    path.unlink()
            except Exception:
                self.manual_paths.append(str(path))

        self.add_undo(f"write {path}", undo)
        return True

    def delete_file(self, item: SkillDelete) -> bool:
        path = item.path
        before = item.before
        if not before.exists or before.data is None:
            return False
        if path.exists():
            if path.is_symlink() or not path.is_file() or path.read_bytes() != before.data:
                raise InstallError(f"file changed during uninstall: {path}")
            path.unlink()

        def undo() -> None:
            try:
                if path.exists():
                    self.manual_paths.append(str(path))
                    return
                self._ensure_parent_dirs(path.parent)
                configure.atomic_write_bytes(
                    path,
                    before.data,  # type: ignore[arg-type]
                    mode=before.mode,
                    label="rollback",
                )
            except Exception:
                self.manual_paths.append(str(path))

        self.add_undo(f"delete {path}", undo)
        return True

    def prune_empty_dirs(self, root: Path) -> None:
        if not root.is_dir():
            return
        dirs: list[Path] = []
        for current_root, names, _files in os.walk(root, topdown=False, followlinks=False):
            current = Path(current_root)
            for name in names:
                candidate = current / name
                if candidate.is_dir() and not candidate.is_symlink():
                    dirs.append(candidate)
        dirs.append(root)
        for directory in dirs:
            try:
                if directory.is_dir() and not any(directory.iterdir()):
                    mode = stat.S_IMODE(directory.stat().st_mode)
                    directory.rmdir()

                    def undo(path: Path = directory, mode: int = mode) -> None:
                        try:
                            path.mkdir(parents=True, exist_ok=True)
                            os.chmod(path, mode)
                        except OSError:
                            pass

                    self.add_undo(f"rmdir {directory}", undo)
            except OSError:
                continue

    def rollback(self) -> list[str]:
        for _label, undo in reversed(self.undos):
            try:
                undo()
            except Exception:
                pass
        return sorted(set(self.manual_paths))


def apply_package_plan(tx: Transaction, plan: PackagePlan) -> bool:
    changed = False
    for write in plan.writes:
        changed = tx.write_bytes(
            write.path,
            write.data,
            write.mode,
            before=write.before,
            label="skill file",
        ) or changed
    for delete in plan.deletes:
        changed = tx.delete_file(delete) or changed
    if plan.deletes or plan.operation == "uninstall":
        # Only remove empty directories; user-added files are preserved.
        tx.prune_empty_dirs(plan.dest)
    return changed


# ---------------------------------------------------------------------------
# Registration helpers using configure-mcp.py library
# ---------------------------------------------------------------------------


def _find_manifest_registration(
    manifest: dict[str, Any], client: str, scope: str, config_path: str, name: str
) -> dict[str, Any] | None:
    key = registration_key(client, scope, config_path, name)
    for rec in manifest.get("registrations", []):
        if rec.get("key") == key:
            return rec
    return None


def _registration_plan_for_install(
    client: str,
    scope: str,
    project: Path | None,
    url: str,
    manifest: dict[str, Any],
) -> configure.RegistrationPlan:
    config_path = configure.config_path_for(
        client,
        scope,
        str(project) if project is not None else None,
        str(home_dir()),
        os.environ.get("CODEX_HOME"),
    )
    managed_records = [
        rec
        for rec in manifest.get("registrations", [])
        if rec.get("client") == client
        and rec.get("scope") == scope
        and str(rec.get("configPath")) == str(config_path)
    ]
    return configure.plan_registration(
        client,
        scope,
        url,
        project=str(project) if project is not None else None,
        home=str(home_dir()),
        codex_home=os.environ.get("CODEX_HOME"),
        managed_records=managed_records,
    )


def _record_registration(
    manifest: dict[str, Any],
    plan: configure.RegistrationPlan,
    *,
    managed: bool,
    url: str,
    owner: str,
) -> None:
    key = registration_key(plan.client, plan.scope, plan.config_path, plan.name)
    registrations = manifest.setdefault("registrations", [])
    record = None
    for rec in registrations:
        if rec.get("key") == key:
            record = rec
            break
    if record is None:
        record = {
            "key": key,
            "client": plan.client,
            "scope": plan.scope,
            "configPath": plan.config_path,
            "name": plan.name,
            "url": url,
            "managed": managed,
            "owners": [],
        }
        registrations.append(record)
    else:
        record["url"] = url
        record["managed"] = managed
    owners = record.setdefault("owners", [])
    if owner not in owners:
        owners.append(owner)
        owners.sort()


# ---------------------------------------------------------------------------
# Service probing and setup
# ---------------------------------------------------------------------------


def probe_service(url: str, *, timeout: float = 2.0, total_timeout: float = 6.0) -> Any:
    return check_mcp.probe_mcp(
        url,
        per_request_timeout=timeout,
        total_timeout=total_timeout,
    )


def service_probe_ok(probe: Any) -> bool:
    return probe.status in {"ok", "tool_limited"}


def _parse_host_port(bind: str) -> tuple[str, int]:
    value = bind.strip()
    if value.startswith("["):
        host, _, rest = value[1:].partition("]")
        port_text = rest.lstrip(":")
        host = host or "::1"
    elif ":" in value:
        host, _, port_text = value.rpartition(":")
    else:
        host, port_text = value, "8090"
    try:
        port = int(port_text)
    except ValueError as exc:
        raise InstallError(f"invalid bind address/port: {bind}") from exc
    return host or "127.0.0.1", port


def _is_loopback_bind(bind: str) -> bool:
    host, _port = _parse_host_port(bind)
    return host.lower() in {"127.0.0.1", "localhost", "::1"}


def effective_url(args: argparse.Namespace) -> str:
    if getattr(args, "url", None):
        return args.url
    if getattr(args, "bind", None):
        return configure.default_url(args.bind)
    return configure.default_url(os.environ.get("TMUX_MCP_BIND_ADDR", "127.0.0.1:8090"))


def validate_loopback_config_url(url: str) -> None:
    if not configure.is_loopback_url(url):
        raise InstallError(
            "automatic client configuration only supports loopback MCP URLs "
            f"(got {configure.redact_url(url)})"
        )


def service_bind_for_args(args: argparse.Namespace) -> str:
    bind = getattr(args, "bind", None)
    if bind:
        return str(bind)
    url = getattr(args, "url", None)
    if url:
        from urllib.parse import urlsplit

        parsed = urlsplit(url)
        host = parsed.hostname or "127.0.0.1"
        if ":" in host and not host.startswith("["):
            host = f"[{host}]"
        port = parsed.port or (443 if parsed.scheme == "https" else 80)
        return f"{host}:{port}"
    return os.environ.get("TMUX_MCP_BIND_ADDR", "127.0.0.1:8090")


def run_legacy_service_setup(args: argparse.Namespace) -> None:
    bind = service_bind_for_args(args)
    if not _is_loopback_bind(bind):
        raise InstallError(
            f"automatic service configuration only supports loopback bind addresses (got {bind})"
        )
    cmd = [str(REPO_ROOT / "install.sh")]
    for flag, attr in (
        ("--binary", "binary"),
        ("--install-dir", "install_dir"),
        ("--config-dir", "config_dir"),
        ("--max-cmd", "max_cmd"),
        ("--ttl", "ttl"),
    ):
        value = getattr(args, attr, None)
        if value:
            cmd.extend([flag, str(value)])
    cmd.extend(["--bind", bind])
    if getattr(args, "skip_build", False):
        cmd.append("--skip-build")
    env = os.environ.copy()
    env["TMUX_MCP_SKILLS_NONINTERACTIVE"] = "1"
    info("Deploying local tmux-mcp service via install.sh ...")
    proc = subprocess.run(cmd, cwd=str(REPO_ROOT), env=env, check=False)
    if proc.returncode != 0:
        raise InstallError(f"service installation failed (exit {proc.returncode})")


def deploy_or_reuse_service(url: str, args: argparse.Namespace) -> str:
    """Return service status string. Does not restart a compatible service."""
    probe = probe_service(url)
    if service_probe_ok(probe):
        kind = "reused existing compatible tmux-mcp service"
        if probe.status == "tool_limited":
            kind += " (tool-limited)"
        return f"{kind} at {configure.redact_url(url)}"
    if probe.status not in {"not_started"}:
        raise InstallError(
            f"refusing to deploy service at {configure.redact_url(url)}: {probe.message}"
        )
    run_legacy_service_setup(args)
    verify = probe_service(url, timeout=2.0, total_timeout=8.0)
    if not service_probe_ok(verify):
        raise InstallError(
            f"service deployment finished but MCP verification failed: {verify.status}: {verify.message}"
        )
    return f"deployed and verified tmux-mcp service at {configure.redact_url(url)}"


# ---------------------------------------------------------------------------
# Client visibility / doctor helpers
# ---------------------------------------------------------------------------


def _command_exists(name: str) -> bool:
    return shutil.which(name) is not None


def _claude_list(scope: str, project: Path | None) -> tuple[bool, str, str | None]:
    claude = shutil.which("claude")
    if not claude:
        return False, "", "Claude Code CLI ('claude') not found on PATH"
    cwd = str(project if (scope == "project" and project is not None) else home_dir())
    try:
        proc = subprocess.run(
            [claude, "mcp", "list"],
            cwd=cwd,
            capture_output=True,
            text=True,
            timeout=20,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return False, "", "Claude Code CLI timed out listing MCP servers"
    output = configure._strip_ansi((proc.stdout or "") + (proc.stderr or ""))
    if proc.returncode != 0:
        detail = output.strip().splitlines()[0] if output.strip() else f"exit {proc.returncode}"
        return False, output, f"Claude Code CLI failed: {detail[:200]}"
    return True, output, None


def _find_claude_line(output: str, names: list[str]) -> tuple[str | None, str | None, str | None]:
    """Return (matched name, url, status) from `claude mcp list` output."""
    for raw_line in output.splitlines():
        line = raw_line.strip()
        if not line or ":" not in line:
            continue
        match = re_match_mcp_line(line)
        if not match:
            continue
        name, url, status = match
        if name in names:
            return name, url, status
    return None, None, None


def re_match_mcp_line(line: str) -> tuple[str, str, str] | None:
    import re

    match = re.match(
        r"^(.+?):\s+(\S+)(?:\s+\(([^)]*)\))?(?:\s+-\s+(.*))?$",
        line,
    )
    if not match:
        return None
    name = match.group(1).strip()
    rest = match.group(2).strip()
    # Typical HTTP line: `tmux: http://.../mcp (HTTP) - ✔ Connected`
    # Other transports: `name: command - Not checked ...`
    if rest.startswith(("http://", "https://")):
        return name, rest, (match.group(4) or "").strip()
    return name, None, (match.group(4) or match.group(3) or "").strip()


def _codex_mcp_list(scope: str, project: Path | None) -> tuple[bool, list[dict[str, Any]], str | None]:
    codex = shutil.which("codex")
    if not codex:
        return False, [], "Codex CLI ('codex') not found on PATH"
    cwd = str(project if (scope == "project" and project is not None) else home_dir())
    try:
        proc = subprocess.run(
            [codex, "mcp", "list", "--json"],
            cwd=cwd,
            capture_output=True,
            text=True,
            timeout=20,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return False, [], "Codex CLI timed out listing MCP servers"
    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout or "").strip().splitlines()
        return False, [], f"Codex CLI failed: {(detail[0] if detail else proc.returncode)!s}"[:200]
    try:
        data = json.loads(proc.stdout)
    except json.JSONDecodeError as exc:
        return False, [], f"Codex CLI returned invalid JSON: {exc}"
    entries: list[dict[str, Any]] = []
    if isinstance(data, list):
        for item in data:
            if isinstance(item, dict):
                entries.append(item)
    elif isinstance(data, dict):
        if "name" in data:
            entries.append(data)
        else:
            for name, item in data.items():
                if isinstance(item, dict):
                    entry = dict(item)
                    entry.setdefault("name", name)
                    entries.append(entry)
    return True, entries, None


def _codex_entry_url(entry: dict[str, Any]) -> str | None:
    for key in ("url", "endpoint"):
        value = entry.get(key)
        if isinstance(value, str):
            return value
    transport = entry.get("transport")
    if isinstance(transport, dict):
        for key in ("url", "endpoint"):
            value = transport.get(key)
            if isinstance(value, str):
                return value
    return None


def client_registration_name(
    manifest: dict[str, Any],
    client: str,
    scope: str,
    project: Path | None,
) -> tuple[str | None, dict[str, Any] | None, str | None, str | None]:
    """Return (name, manifest record, current URL, pending_error) for doctor."""
    target = target_key(scope, project)
    inst_id = installation_id(client, scope, target)
    installation = manifest["installations"].get(inst_id, {})
    packages = installation.get("packages", {}) if isinstance(installation, dict) else {}
    owners = {owner_id(client, scope, target, pkg) for pkg in packages}
    reg_records = [
        rec
        for rec in manifest.get("registrations", [])
        if rec.get("client") == client
        and rec.get("scope") == scope
        and bool(set(rec.get("owners", [])) & owners)
    ]
    record = reg_records[0] if reg_records else None
    if record is not None:
        rec_name = str(record.get("name"))
        rec_url = str(record.get("url")) if record.get("url") else None
        try:
            current = configure.scan_registrations(
                client,
                scope,
                str(project) if project is not None else None,
                str(home_dir()),
                os.environ.get("CODEX_HOME"),
            )
        except ConfigError as exc:
            return rec_name, record, rec_url, str(exc)
        info = current.get(rec_name)
        if info is None:
            if rec_name != configure.PREFERRED_NAME and configure.PREFERRED_NAME in current:
                info = current[configure.PREFERRED_NAME]
            if info is None:
                return rec_name, record, None, None
        return rec_name, record, info.url or rec_url, None

    try:
        current = configure.scan_registrations(
            client,
            scope,
            str(project) if project is not None else None,
            str(home_dir()),
            os.environ.get("CODEX_HOME"),
        )
    except ConfigError:
        raise
    info = current.get(configure.PREFERRED_NAME)
    if info is not None:
        return configure.PREFERRED_NAME, None, info.url, None
    # Also reuse an equivalent external registration with a different name.
    return None, None, None, None


def formatted_registration_status(
    client: str,
    scope: str,
    project: Path | None,
    name: str,
    url: str | None,
) -> tuple[str, str]:
    """Return (level, message) for client visibility."""
    if client == "claude":
        ok, output, cli_error = _claude_list(scope, project)
        if not ok:
            return (
                "WARN",
                f"client visibility pending for Claude Code: {cli_error}. "
                "Install Claude Code or run it interactively in the project, then re-run doctor.",
            )
        matched_name, _matched_url, status = _find_claude_line(output, [name])
        if matched_name is None:
            return (
                "FAIL",
                f"service is reachable but Claude Code does not list registration '{name}'. "
                "Re-run configure/full install for this client and retry.",
            )
        lowered = (status or "").lower()
        if "pending approval" in lowered or "⏸" in (status or ""):
            return (
                "WARN",
                f"Claude Code project registration '{matched_name}' is pending approval. "
                "Open the project in Claude Code and approve the MCP server, then re-run doctor.",
            )
        if "not trusted" in lowered:
            return (
                "WARN",
                f"folder is not trusted by Claude Code; trust the project, then re-run doctor "
                f"(registration '{matched_name}').",
            )
        if "not checked" in lowered:
            return (
                "WARN",
                f"Claude Code did not check registration '{matched_name}' ({status or 'not checked'}). "
                "Trust/start Claude Code in the project and re-run doctor.",
            )
        if "oauth" in lowered or "auth" in lowered:
            return (
                "FAIL",
                f"Claude Code registration '{matched_name}' reported an OAuth/authentication issue: {status}",
            )
        if "proxy" in lowered:
            return (
                "FAIL",
                f"Claude Code registration '{matched_name}' reported a proxy issue: {status}",
            )
        if "failed" in lowered or "error" in lowered or "✗" in (status or ""):
            return (
                "FAIL",
                f"Claude Code registration '{matched_name}' health check failed: {status}",
            )
        return (
            "OK",
            f"Claude Code sees registration '{matched_name}'"
            + (f" ({status})" if status else ""),
        )

    # Codex
    ok, entries, cli_error = _codex_mcp_list(scope, project)
    if not ok:
        # If the project config exists, trust/file verification is still pending.
        return (
            "WARN",
            f"client visibility pending for Codex: {cli_error}. "
            "Install/run Codex in the target workspace and re-run doctor.",
        )
    found = None
    for entry in entries:
        entry_name = entry.get("name")
        if entry_name == name:
            found = entry
            break
    if found is None:
        return (
            "FAIL",
            f"service is reachable but Codex does not list registration '{name}'. "
            "If this is a project config, verify project trust in Codex and retry.",
        )
    entry_url = _codex_entry_url(found)
    if url and entry_url and configure.normalize_url(entry_url) != configure.normalize_url(url):
        return (
            "FAIL",
            f"Codex registration '{name}' points to {configure.redact_url(entry_url)}, "
            f"expected {configure.redact_url(url)}",
        )
    return ("OK", f"Codex sees registration '{name}'")


def report_duplicate_skill_locations(client: str, package: str, project: Path | None) -> None:
    global_root = configure.skill_root(client, "global", None, str(home_dir())) / package
    if project is None:
        return
    project_root = configure.skill_root(client, "project", str(project), str(home_dir())) / package
    if global_root.is_dir() and project_root.is_dir():
        warn(
            f"skill '{package}' exists in both global and project locations for {client}: "
            f"{global_root} and {project_root}. Clients may prefer one location; "
            "do not assume both are merged."
        )


# ---------------------------------------------------------------------------
# Commands
# ---------------------------------------------------------------------------


@dataclass
class OperationContext:
    manifest: dict[str, Any]
    manifest_snapshot: configure.FileSnapshot
    manifest_path: Path
    project: Path | None
    scope: str
    target: str
    clients: list[str]
    packages: list[str]


def build_context(args: argparse.Namespace) -> OperationContext:
    scope = "global" if args.global_scope else "project"
    project = resolve_project(args.project, scope)
    target = target_key(scope, project)
    manifest_file = manifest_path()
    manifest, snap = load_manifest(manifest_file)
    return OperationContext(
        manifest=manifest,
        manifest_snapshot=snap,
        manifest_path=manifest_file,
        project=project,
        scope=scope,
        target=target,
        clients=clients_for_selection(args.client),
        packages=packages_for_selection(args.skill),
    )


def print_plan(lines: Iterable[str]) -> None:
    for line in lines:
        print(f"[PLAN] {line}")


def cmd_install(args: argparse.Namespace) -> int:
    if args.configure and args.full:
        raise InstallError("--configure and --full cannot be used together")
    if getattr(args, "remove_config", False):
        raise InstallError("--remove-config is only valid with uninstall")
    service_arg_used = any(
        [
            args.binary,
            args.skip_build,
            args.install_dir,
            args.config_dir,
            args.bind,
            args.max_cmd,
            args.ttl,
        ]
    )
    if service_arg_used and not args.full:
        raise InstallError("service install options require --full")
    ctx = build_context(args)
    does_configure = bool(args.configure or args.full)
    url = effective_url(args)
    if does_configure:
        validate_loopback_config_url(url)
    if args.full and ctx.scope == "project":
        warn(
            "full project install uses the shared user-level tmux-mcp service; "
            "other projects can connect to the same daemon."
        )

    actions: list[str] = []
    # 1. Plan skill changes across all clients/packages before any write.
    package_plans: list[PackagePlan] = []
    for client in ctx.clients:
        for package in ctx.packages:
            plan = plan_skill_install_or_update(
                "install", client, ctx.scope, ctx.project, package, ctx.manifest
            )
            package_plans.append(plan)
            actions.extend(plan.messages)
            if plan.extra_files:
                actions.append(
                    f"preserve {len(plan.extra_files)} user-added file(s) in {plan.dest}"
                )

    # 2. Plan client registrations if requested.
    registration_plans: list[tuple[str, configure.RegistrationPlan]] = []
    if does_configure:
        for client in ctx.clients:
            reg_plan = _registration_plan_for_install(
                client, ctx.scope, ctx.project, url, ctx.manifest
            )
            if reg_plan.action == "conflict":
                details = (
                    reg_plan.existing.redacted()
                    if reg_plan.existing is not None
                    else "(unknown entry)"
                )
                raise InstallError(
                    f"{reg_plan.message} Conflicting entry: {details}"
                )
            registration_plans.append((client, reg_plan))
            actions.append(f"config {client}: {reg_plan.message}")
            if reg_plan.action == "reuse_external":
                actions.append(
                    f"mark reused registration '{reg_plan.name}' as externally managed"
                )
    # Visual duplicate notice in plan/report.
    if ctx.scope == "project":
        for client in ctx.clients:
            for package in ctx.packages:
                report_duplicate_skill_locations(client, package, ctx.project)

    if args.dry_run:
        print_plan(actions)
        if args.full:
            print_plan([f"service: deploy or reuse tmux-mcp at {configure.redact_url(url)}"])
        elif args.configure:
            print_plan([f"service: verify existing tmux-mcp at {configure.redact_url(url)}"])
        print("[PLAN] dry-run: no changes written, no build, no service started")
        return 0

    # 3. For --configure, verify an existing service before writing config.
    service_status = "not requested"
    if args.configure:
        probe = probe_service(url)
        if not service_probe_ok(probe):
            raise InstallError(
                f"cannot configure clients: existing tmux-mcp service at "
                f"{configure.redact_url(url)} is not reachable ({probe.status}: {probe.message})"
            )
        service_status = f"existing compatible service at {configure.redact_url(url)}"
        if probe.status == "tool_limited":
            warn("existing service is reachable but advertises zero tools (tool-limited)")

    # 4. For --full, deploy or reuse service before touching client config.
    service_started = False
    if args.full:
        before_probe = probe_service(url)
        if not service_probe_ok(before_probe) and before_probe.status == "not_started":
            service_started = True
        service_status = deploy_or_reuse_service(url, args)

    # 5. Apply everything in one transaction (manifest last).
    new_manifest = copy.deepcopy(ctx.manifest)
    tx = Transaction()
    registration_undone: list[str] = []
    try:
        # 5a. Skill files
        for plan in package_plans:
            apply_package_plan(tx, plan)
            inst_id = plan.installation_id
            installation = new_manifest["installations"].setdefault(
                inst_id,
                {
                    "client": plan.client,
                    "scope": plan.scope,
                    "target": plan.target,
                    "packages": {},
                },
            )
            installation.setdefault("client", plan.client)
            installation.setdefault("scope", plan.scope)
            installation.setdefault("target", plan.target)
            packages_map = installation.setdefault("packages", {})
            if plan.operation == "uninstall":
                packages_map.pop(plan.package, None)
            else:
                packages_map[plan.package] = plan.manifest_entry()

        # 5b. Registrations (if requested)
        if does_configure:
            for client, reg_plan in registration_plans:
                changed, undo = configure.apply_registration_plan(
                    reg_plan, home=str(home_dir()), dry_run=False
                )
                if undo is not None:
                    tx.add_undo(f"configure {client}", undo)
                managed = reg_plan.action not in {"reuse_external"} and not reg_plan.external
                # For add/present managed; for reuse_external external.
                if reg_plan.action == "present":
                    managed = True
                elif reg_plan.action == "reuse_external":
                    managed = False
                for package in ctx.packages:
                    owner = owner_id(client, ctx.scope, ctx.target, package)
                    _record_registration(
                        new_manifest,
                        reg_plan,
                        managed=managed,
                        url=url,
                        owner=owner,
                    )
        # 5c. Manifest last (only if changed)
        old_manifest_bytes = ctx.manifest_snapshot.data if ctx.manifest_snapshot.exists else None
        new_bytes = manifest_bytes(new_manifest)
        if old_manifest_bytes != new_bytes:
            tx.write_bytes(
                ctx.manifest_path,
                new_bytes,
                mode=ctx.manifest_snapshot.mode or 0o644,
                before=ctx.manifest_snapshot,
                snapshot=ctx.manifest_snapshot,
                label="skills manifest",
            )
    except Exception as exc:
        manual = tx.rollback()
        if manual:
            eprint("Rollback completed partially; manual review required for:")
            for path in manual:
                eprint(f"  {path}")
        if service_started:
            eprint("Service was started before the failure and was left running to avoid "
                   "disconnecting other projects.")
        if isinstance(exc, (InstallError, ConfigError)):
            raise
        raise InstallError(f"installation failed: {exc}") from exc

    # 6. Report separately.
    for plan in package_plans:
        for msg in plan.messages:
            success(msg)
            if plan.noop and plan.operation == "install":
                info(f"{plan.package} content is unchanged")
    if does_configure:
        for client, reg_plan in registration_plans:
            if reg_plan.action == "add":
                success(f"{client}: added registration '{reg_plan.name}' -> {configure.redact_url(url)}")
            elif reg_plan.action == "present":
                success(f"{client}: managed registration '{reg_plan.name}' already present")
            elif reg_plan.action == "reuse_external":
                success(
                    f"{client}: reused external registration '{reg_plan.name}' "
                    f"at {configure.redact_url(reg_plan.existing.url if reg_plan.existing else url)} "
                    "(external management)"
                )
        # Client visibility statuses are separate from service/config status.
        for client in ctx.clients:
            reg_record = None
            for rec in new_manifest.get("registrations", []):
                if rec.get("client") == client and rec.get("scope") == ctx.scope:
                    if any(
                        owner_id(client, ctx.scope, ctx.target, pkg) in rec.get("owners", [])
                        for pkg in ctx.packages
                    ):
                        reg_record = rec
                        break
            name = str(reg_record.get("name")) if reg_record else configure.PREFERRED_NAME
            level, message = formatted_registration_status(
                client, ctx.scope, ctx.project, name, url
            )
            if level == "OK":
                success(f"client visibility: {message}")
            elif level == "WARN":
                warn(f"client visibility: {message}")
            else:
                eprint(f"[ERROR] client visibility: {message}")
    print(f"[STATUS] skills: {'installed' if not args.full else 'installed'}")
    if does_configure:
        print(f"[STATUS] configuration: updated for {', '.join(ctx.clients)}")
    print(f"[STATUS] service: {service_status}")
    if ctx.scope == "project":
        for client in ctx.clients:
            for package in ctx.packages:
                report_duplicate_skill_locations(client, package, ctx.project)
    return 0


def cmd_update(args: argparse.Namespace) -> int:
    if args.configure or args.full or args.remove_config:
        raise InstallError("update only refreshes installed skill packages; configuration flags are not accepted")
    service_arg_used = any(
        [
            args.binary,
            args.skip_build,
            args.install_dir,
            args.config_dir,
            args.bind,
            args.max_cmd,
            args.ttl,
        ]
    )
    if service_arg_used:
        raise InstallError("service install options are not valid with update")
    ctx = build_context(args)
    plans: list[PackagePlan] = []
    not_installed: list[str] = []
    for client in ctx.clients:
        for package in ctx.packages:
            try:
                plan = plan_skill_install_or_update(
                    "update", client, ctx.scope, ctx.project, package, ctx.manifest
                )
            except InstallError as exc:
                if "is not installed" in str(exc):
                    not_installed.append(f"{client}:{package}")
                    continue
                raise
            plans.append(plan)
    if not plans:
        if not_installed:
            raise InstallError(
                "none of the selected packages are installed: " + ", ".join(not_installed)
            )
        raise InstallError("no installed packages selected")
    if args.dry_run:
        print_plan(line for plan in plans for line in plan.messages)
        for item in not_installed:
            print_plan([f"skip not-installed {item}"])
        print("[PLAN] dry-run: no changes written")
        return 0
    new_manifest = copy.deepcopy(ctx.manifest)
    tx = Transaction()
    try:
        for plan in plans:
            apply_package_plan(tx, plan)
            inst_id = plan.installation_id
            installation = new_manifest["installations"].setdefault(
                inst_id,
                {
                    "client": plan.client,
                    "scope": plan.scope,
                    "target": plan.target,
                    "packages": {},
                },
            )
            installation.setdefault("packages", {})[plan.package] = plan.manifest_entry()
        old_bytes = ctx.manifest_snapshot.data if ctx.manifest_snapshot.exists else None
        new_bytes = manifest_bytes(new_manifest)
        if old_bytes != new_bytes:
            tx.write_bytes(
                ctx.manifest_path,
                new_bytes,
                mode=ctx.manifest_snapshot.mode or 0o644,
                before=ctx.manifest_snapshot,
                snapshot=ctx.manifest_snapshot,
                label="skills manifest",
            )
    except Exception as exc:
        manual = tx.rollback()
        if manual:
            eprint("Rollback completed partially; manual review required for:")
            for path in manual:
                eprint(f"  {path}")
        if isinstance(exc, (InstallError, ConfigError)):
            raise
        raise InstallError(f"update failed: {exc}") from exc
    for plan in plans:
        for msg in plan.messages:
            success(msg)
    for item in not_installed:
        warn(f"skipped not-installed package {item}")
    return 0


def cmd_uninstall(args: argparse.Namespace) -> int:
    if args.configure or args.full:
        raise InstallError("--configure/--full are not valid with uninstall")
    service_arg_used = any(
        [
            args.binary,
            args.skip_build,
            args.install_dir,
            args.config_dir,
            args.bind,
            args.max_cmd,
            args.ttl,
        ]
    )
    if service_arg_used:
        raise InstallError("service install options are not valid with uninstall")
    ctx = build_context(args)
    plans: list[PackagePlan] = []
    for client in ctx.clients:
        for package in ctx.packages:
            plans.append(
                plan_skill_uninstall(client, ctx.scope, ctx.project, package, ctx.manifest)
            )

    # Plan registration removals/owner updates if requested.
    new_manifest = copy.deepcopy(ctx.manifest)
    registration_actions: list[tuple[str, dict[str, Any] | None, configure.RegistrationPlan | None, list[str]]] = []
    # action tuple: (kind, record, plan, remaining_owners)
    remove_owner_ids = {
        owner_id(client, ctx.scope, ctx.target, package)
        for client in ctx.clients
        for package in ctx.packages
    }
    if args.remove_config:
        for rec in list(ctx.manifest.get("registrations", [])):
            if rec.get("client") not in ctx.clients or rec.get("scope") != ctx.scope:
                continue
            owners = list(rec.get("owners", []))
            if not (set(owners) & remove_owner_ids):
                continue
            remaining = [o for o in owners if o not in remove_owner_ids]
            if remaining:
                registration_actions.append(("keep_dependency", rec, None, remaining))
                for new_rec in new_manifest.get("registrations", []):
                    if new_rec.get("key") == rec.get("key"):
                        new_rec["owners"] = remaining
                continue
            managed = bool(rec.get("managed"))
            if not managed:
                registration_actions.append(("preserve_external", rec, None, []))
                new_manifest["registrations"] = [
                    r for r in new_manifest["registrations"] if r.get("key") != rec.get("key")
                ]
                continue
            plan = configure.plan_remove_registration(
                str(rec.get("client")),
                str(rec.get("scope")),
                str(rec.get("name")),
                str(rec.get("url")) if rec.get("url") else None,
                project=str(ctx.project) if ctx.scope == "project" else None,
                home=str(home_dir()),
                codex_home=os.environ.get("CODEX_HOME"),
                managed=True,
            )
            if plan.action == "conflict":
                raise InstallError(plan.message)
            registration_actions.append(("remove", rec, plan, []))
            new_manifest["registrations"] = [
                r for r in new_manifest["registrations"] if r.get("key") != rec.get("key")
            ]

    # Update package manifest entries for uninstall.
    for plan in plans:
        installation = new_manifest["installations"].get(plan.installation_id)
        if installation is None:
            continue
        packages_map = installation.get("packages", {})
        packages_map.pop(plan.package, None)
        if not packages_map:
            new_manifest["installations"].pop(plan.installation_id, None)

    if args.dry_run:
        lines = [msg for plan in plans for msg in plan.messages]
        if args.remove_config:
            for kind, rec, plan, remaining in registration_actions:
                if kind == "remove" and plan is not None:
                    lines.append(f"{plan.message} ({rec.get('configPath')})")
                elif kind == "keep_dependency":
                    lines.append(
                        f"keep registration '{rec.get('name')}' (still used by: "
                        f"{', '.join(sorted({owner_package(o) for o in remaining}))})"
                    )
                elif kind == "preserve_external":
                    lines.append(
                        f"preserve externally managed registration '{rec.get('name')}'"
                    )
        print_plan(lines)
        print("[PLAN] dry-run: no changes written")
        return 0

    tx = Transaction()
    try:
        for plan in plans:
            apply_package_plan(tx, plan)
        if args.remove_config:
            for kind, rec, plan, remaining in registration_actions:
                if kind == "remove" and plan is not None:
                    changed, undo = configure.apply_registration_plan(
                        plan, home=str(home_dir()), dry_run=False
                    )
                    if undo is not None:
                        tx.add_undo(f"remove registration {plan.name}", undo)
        old_bytes = ctx.manifest_snapshot.data if ctx.manifest_snapshot.exists else None
        new_bytes = manifest_bytes(new_manifest)
        if old_bytes != new_bytes:
            tx.write_bytes(
                ctx.manifest_path,
                new_bytes,
                mode=ctx.manifest_snapshot.mode or 0o644,
                before=ctx.manifest_snapshot,
                snapshot=ctx.manifest_snapshot,
                label="skills manifest",
            )
    except Exception as exc:
        manual = tx.rollback()
        if manual:
            eprint("Rollback completed partially; manual review required for:")
            for path in manual:
                eprint(f"  {path}")
        if isinstance(exc, (InstallError, ConfigError)):
            raise
        raise InstallError(f"uninstall failed: {exc}") from exc

    for plan in plans:
        for msg in plan.messages:
            if plan.not_installed:
                info(msg)
            else:
                success(msg)
        if plan.extra_files:
            info(
                f"preserved user-added files in {plan.dest}: "
                + ", ".join(plan.extra_files[:10])
                + (" ..." if len(plan.extra_files) > 10 else "")
            )
    if args.remove_config:
        for kind, rec, plan, remaining in registration_actions:
            if kind == "remove" and plan is not None:
                success(f"{plan.message} from {rec.get('configPath')}")
            elif kind == "keep_dependency":
                pkg_names = ", ".join(sorted({owner_package(o) for o in remaining}))
                info(
                    f"kept registration '{rec.get('name')}' because other managed packages "
                    f"still depend on it: {pkg_names}"
                )
            elif kind == "preserve_external":
                info(
                    f"kept externally managed registration '{rec.get('name')}' "
                    f"at {configure.redact_url(str(rec.get('url') or ''))}"
                )
    else:
        info("registration records preserved; use --remove-config to clean them up separately")
    return 0


def cmd_doctor(args: argparse.Namespace) -> int:
    if args.configure or args.full or args.remove_config:
        raise InstallError("doctor does not accept write flags")
    ctx = build_context(args)
    failures = 0
    url = effective_url(args)

    # Resolve effective URL from any current registration for probing.
    effective_probe_url = url
    registration_names: dict[str, str] = {}
    for client in ctx.clients:
        print(f"== {client} / {ctx.scope} / {ctx.target} ==")
        # 1. Installed packages
        for package in ctx.packages:
            plan = plan_skill_install_or_update_check(
                client, ctx.scope, ctx.project, package, ctx.manifest
            )
            if plan["status"] == "OK":
                success(f"skill {package}: {plan['message']}")
            elif plan["status"] == "FAIL":
                failures += 1
                error(f"skill {package}: {plan['message']}")
            else:
                warn(f"skill {package}: {plan['message']}")
            report_duplicate_skill_locations(client, package, ctx.project)

        # 2. Registration
        pending_error: str | None = None
        try:
            name, record, configured_url, pending_error = client_registration_name(
                ctx.manifest, client, ctx.scope, ctx.project
            )
        except ConfigError as exc:
            message = str(exc)
            # A missing client CLI is a verification-pending state, not a
            # confirmed configuration failure.
            if "not found on PATH" in message or "timed out" in message:
                warn(f"client visibility pending for {client}: {message}")
                name, record, configured_url = None, None, None
            else:
                failures += 1
                error(f"registration: {message}")
                name, record, configured_url = None, None, None
        if pending_error:
            warn(f"could not confirm registration via client CLI: {pending_error}")
        if name and configured_url:
            registration_names[client] = name
            effective_probe_url = configured_url
            if record is not None and not record.get("managed"):
                warn(
                    f"registration '{name}' at {configure.redact_url(configured_url)} "
                    "is externally managed"
                )
            else:
                success(
                    f"registration '{name}' -> {configure.redact_url(configured_url)} "
                    f"({record.get('configPath') if record else 'existing config'})"
                )
            expected_record_url = (
                str(record.get("url"))
                if record is not None and record.get("managed") and record.get("url")
                else None
            )
            if expected_record_url and configure.normalize_url(configured_url) != configure.normalize_url(expected_record_url):
                failures += 1
                error(
                    f"managed registration URL {configure.redact_url(configured_url)} was modified; "
                    f"expected {configure.redact_url(expected_record_url)}"
                )
            requested_url = getattr(args, "url", None)
            if requested_url and configure.normalize_url(configured_url) != configure.normalize_url(requested_url):
                failures += 1
                error(
                    f"registration URL {configure.redact_url(configured_url)} does not match "
                    f"requested --url {configure.redact_url(requested_url)}"
                )
        elif not (pending_error or (name is None and not _command_exists(client))):
            failures += 1
            error(
                f"registration: no tmux MCP registration found for {client}; run "
                f"./install.sh skills install --{'global' if ctx.scope == 'global' else 'project ' + str(ctx.project)} "
                f"--client {client} --configure"
            )
        elif name is None and not _command_exists(client):
            warn(
                f"client visibility pending for {client}: '{client}' CLI not found on PATH; "
                f"install {('Claude Code' if client == 'claude' else 'Codex')} and re-run doctor"
            )

    # 3. Service/protocol handshake (separate status).
    probe = probe_service(effective_probe_url)
    print("== Service / MCP protocol ==")
    if probe.status == "ok":
        success(f"service: {probe.message} at {configure.redact_url(effective_probe_url)}")
    elif probe.status == "tool_limited":
        warn(
            f"service: reachable and MCP-compliant but tool-limited at "
            f"{configure.redact_url(effective_probe_url)}: {probe.message}"
        )
    elif probe.status == "not_started":
        failures += 1
        error(f"daemon unreachable: {probe.message} at {configure.redact_url(effective_probe_url)}")
    elif probe.status == "oauth_required":
        failures += 1
        error(f"OAuth authentication required: {probe.message}")
    elif probe.status == "proxy_error":
        failures += 1
        error(f"proxy error: {probe.message}")
    else:
        failures += 1
        error(f"protocol/service error ({probe.status}): {probe.message}")

    # 4. Client visibility.
    print("== Client visibility ==")
    for client in ctx.clients:
        name = registration_names.get(client)
        if not name:
            warn(f"{client}: skipped visibility check (no configured registration)")
            continue
        level, message = formatted_registration_status(
            client, ctx.scope, ctx.project, name, effective_probe_url
        )
        if level == "OK":
            success(message)
        elif level == "WARN":
            warn(message)
        else:
            failures += 1
            error(message)

    if failures:
        eprint(f"doctor found {failures} problem(s)")
        return 1
    success("doctor checks passed")
    return 0


def plan_skill_install_or_update_check(
    client: str,
    scope: str,
    project: Path | None,
    package: str,
    manifest: dict[str, Any],
) -> dict[str, str]:
    """Pure read-only package health check used by doctor."""
    target = target_key(scope, project)
    inst_id = installation_id(client, scope, target)
    installation = manifest["installations"].get(inst_id, {})
    old_entry = installation.get("packages", {}).get(package) if isinstance(installation, dict) else None
    base = _allowed_base_for(client, scope, project)
    root, dest = _skill_dest(client, scope, project, package)
    try:
        validate_under_base(base, root, "skill root")
        validate_under_base(base, dest, "skill destination")
    except InstallError as exc:
        return {"status": "FAIL", "message": str(exc)}
    if old_entry is None:
        if dest.is_dir():
            return {
                "status": "FAIL",
                "message": f"directory exists at {dest} but is not recorded as managed",
            }
        return {
            "status": "FAIL",
            "message": f"not installed at {dest} (run install)",
        }
    if not dest.is_dir():
        return {"status": "FAIL", "message": f"managed package directory is missing: {dest}"}
    entry_files = old_entry.get("files", {})
    if not isinstance(entry_files, dict):
        return {"status": "FAIL", "message": f"invalid manifest entry for {package}"}
    problems: list[str] = []
    for rel, meta in sorted(entry_files.items()):
        path = dest / Path(rel)
        if not path.is_file() or path.is_symlink():
            problems.append(f"{rel} missing")
            continue
        expected = meta.get("sha256") if isinstance(meta, dict) else None
        if not isinstance(expected, str) or sha256_file(path) != expected:
            problems.append(f"{rel} modified")
    if problems:
        return {
            "status": "FAIL",
            "message": f"package files differ from manifest: {', '.join(problems)}",
        }
    extras = _walk_extra_files(dest, set(entry_files.keys()))
    if extras:
        return {
            "status": "OK",
            "message": f"installed at {dest} with {len(extras)} user-added file(s) preserved",
        }
    return {"status": "OK", "message": f"installed at {dest}"}


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="./install.sh skills",
        description=(
            "Install, update, remove, and diagnose tmux-mcp Skills and client MCP "
            "registrations. Scope and client must be specified explicitly."
        ),
    )
    sub = parser.add_subparsers(dest="command", required=True)

    def add_common(p: argparse.ArgumentParser) -> None:
        p.add_argument("--global", dest="global_scope", action="store_true", help="Global scope")
        p.add_argument("--project", metavar="DIR", help="Project directory (relative to cwd)")
        p.add_argument(
            "--client",
            choices=["all", "claude", "codex"],
            help="Target client (explicitly required)",
        )
        p.add_argument(
            "--skill",
            choices=["all", "user", "dev", "tmux-mcp", "tmux-mcp-dev"],
            default="user",
            help="Skill package selection (default: user)",
        )
        p.add_argument("--dry-run", action="store_true", help="Preview changes without writing")

    for name in ("install", "update", "uninstall", "doctor"):
        p = sub.add_parser(name)
        add_common(p)
        if name == "install":
            p.add_argument("--configure", action="store_true", help="Configure existing service")
            p.add_argument("--full", action="store_true", help="Deploy/reuse service and configure")
            p.add_argument("--url", help="MCP endpoint URL")
            # Service passthrough options for --full
            p.add_argument("--binary", metavar="PATH", help="Existing server binary for service setup")
            p.add_argument("--skip-build", action="store_true", help="Skip server build for service setup")
            p.add_argument("--install-dir", metavar="DIR", help="Server binary install directory")
            p.add_argument("--config-dir", metavar="DIR", help="Server config directory")
            p.add_argument("--bind", metavar="ADDR", help="Service bind address (loopback only)")
            p.add_argument("--max-cmd", metavar="N", help="Maximum tracked commands for service")
            p.add_argument("--ttl", metavar="SECONDS", help="Command TTL for service")
        if name == "uninstall":
            p.add_argument(
                "--remove-config",
                action="store_true",
                help="Also remove managed client registrations",
            )
        if name in {"update", "uninstall", "doctor"}:
            p.add_argument("--url", help=argparse.SUPPRESS)
        # Hidden service flags so parser rejects them clearly in non-install commands.
        if name != "install":
            for flag in ("--configure", "--full"):
                p.add_argument(flag, action="store_true", help=argparse.SUPPRESS)
            p.add_argument("--remove-config", action="store_true", help=argparse.SUPPRESS) if name != "uninstall" else None
            for flag in (
                "--binary",
                "--skip-build",
                "--install-dir",
                "--config-dir",
                "--bind",
                "--max-cmd",
                "--ttl",
            ):
                p.add_argument(flag, help=argparse.SUPPRESS)
    return parser


def validate_common_args(args: argparse.Namespace) -> None:
    if not args.client:
        raise InstallError("--client is required (choose claude, codex, or all)")
    if bool(args.global_scope) == bool(args.project):
        raise InstallError("specify exactly one of --global or --project DIR")
    if args.global_scope and args.project:
        raise InstallError("--global and --project cannot be used together")
    if args.project and not args.global_scope:
        # Resolved later, but check existence early for clearer errors.
        resolve_project(args.project, "project")
    for attr in ("binary", "install_dir", "config_dir", "bind", "max_cmd", "ttl"):
        value = getattr(args, attr, None)
        if value is not None and not isinstance(value, str):
            setattr(args, attr, str(value))
    if getattr(args, "skip_build", False):
        args.skip_build = True
    elif not hasattr(args, "skip_build"):
        args.skip_build = False


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        validate_common_args(args)
        if args.command == "install":
            return cmd_install(args)
        if args.command == "update":
            return cmd_update(args)
        if args.command == "uninstall":
            return cmd_uninstall(args)
        if args.command == "doctor":
            return cmd_doctor(args)
    except (InstallError, ConfigError) as exc:
        error(str(exc))
        return 1
    except KeyboardInterrupt:
        error("interrupted")
        return 130
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
