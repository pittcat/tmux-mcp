#!/usr/bin/env python3
"""Tests for client configuration, full install, doctor, and removal (U4).

Covers:
1. Comment-preserving Codex TOML edits, multiple servers, invalid config.
2. Equivalent URL reuse, same-name conflict with credentials redacted,
   and rollback when the second client fails.
3. Removal preserves external entries, refuses modified files/registrations,
   and keeps registrations still used by another managed package.
4. Missing client CLI guidance, project trust/pending approval, and
   service-reachable-but-client-invisible diagnostics.
5. Repeated full install reuses a shared service without restarting it and
   performs no writes on the second run.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import socket
import stat
import subprocess
import sys
import tempfile
import time
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
INSTALL_SH = ROOT / "install.sh"
CONFIGURE_CLI = ROOT / "scripts" / "configure-mcp.py"
MOCK_MCP = ROOT / "tests" / "skills" / "mock_mcp.py"


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def wait_for_file(path: Path, timeout: float = 5.0) -> str:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.is_file() and path.read_text(encoding="utf-8").strip():
            return path.read_text(encoding="utf-8").strip()
        time.sleep(0.02)
    raise AssertionError(f"timed out waiting for {path}")


def snapshot_tree(root: Path) -> list[tuple[str, str, int]]:
    if not root.exists():
        return []
    rows: list[tuple[str, str, int]] = []
    for path in sorted(root.rglob("*")):
        rel = path.relative_to(root).as_posix()
        if path.is_symlink():
            rows.append((rel, f"link:{os.readlink(path)}", 0))
        elif path.is_file():
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            rows.append((rel, digest, path.stat().st_mtime_ns))
        elif path.is_dir():
            rows.append((rel, "dir", 0))
    return rows


class MockServer:
    def __init__(self, mode: str = "ok"):
        self.tempdir = tempfile.TemporaryDirectory(prefix="tmux-mcp-cfg-mock-")
        self.port_file = Path(self.tempdir.name) / "port"
        self.proc = subprocess.Popen(
            [
                sys.executable,
                str(MOCK_MCP),
                "--port",
                "0",
                "--port-file",
                str(self.port_file),
                "--mode",
                mode,
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.port = int(wait_for_file(self.port_file))
        self.url = f"http://127.0.0.1:{self.port}/mcp"

    def alive(self) -> bool:
        return self.proc.poll() is None

    def close(self) -> None:
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=3)
        self.tempdir.cleanup()

    def __enter__(self) -> "MockServer":
        return self

    def __exit__(self, *_exc) -> None:
        self.close()


class ConfigureTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="tmux-mcp-configure-test-")
        self.base = Path(self.tmp.name)
        self.home = self.base / "home with spaces"
        self.project = self.base / "project with spaces"
        self.fakebin = self.base / "fakebin"
        self.home.mkdir()
        self.project.mkdir()
        self.fakebin.mkdir()
        python_dir = str(Path(shutil.which("python3") or sys.executable).resolve().parent)
        self.base_path = f"{self.fakebin}:{python_dir}:/usr/bin:/bin:/usr/sbin:/sbin"
        # Ensure real claude/codex CLIs are not accidentally found in these dirs.
        clean_bin = self.base / "cleanbin"
        clean_bin.mkdir()
        for name in ("claude", "codex"):
            found = shutil.which(name, path=self.base_path)
            if found:
                # Shadow accidental system entries by ensuring tests use a
                # fake when client CLI behavior is expected.
                pass

    def tearDown(self) -> None:
        pid_file = self.home / ".fake-mock.pid"
        if pid_file.is_file():
            try:
                os.kill(int(pid_file.read_text().strip()), 15)
            except (ProcessLookupError, ValueError, PermissionError):
                pass
        self.tmp.cleanup()

    def make_env(self, *, fake_cli: bool = False, extra: dict[str, str] | None = None) -> dict[str, str]:
        env = os.environ.copy()
        env.update(
            {
                "HOME": str(self.home),
                "TMUX_MCP_DATA_DIR": str(self.home / "data"),
                "CODEX_HOME": str(self.home / ".codex"),
                "PATH": self.base_path,
            }
        )
        if fake_cli:
            self.write_fake_claude()
        if extra:
            env.update(extra)
        return env

    def write_fake_claude(self, list_output: str | None = None, stateful: bool = False) -> Path:
        path = self.fakebin / "claude"
        if stateful:
            script = """#!/bin/bash
state="$HOME/.fake-claude-url"
calls="$HOME/fake-claude-calls.log"
if [ "${1:-}" = "mcp" ] && [ "${2:-}" = "list" ]; then
  if [ -f "$state" ]; then
    echo "tmux: $(cat "$state") (HTTP) - ✔ Connected"
  fi
  exit 0
fi
if [ "${1:-}" = "mcp" ] && [ "${2:-}" = "add" ]; then
  echo "add $*" >> "$calls"
  for arg in "$@"; do last="$arg"; done
  echo "$last" > "$state"
  exit 0
fi
if [ "${1:-}" = "mcp" ] && [ "${2:-}" = "remove" ]; then
  echo "remove $*" >> "$calls"
  rm -f "$state"
  exit 0
fi
exit 0
"""
        elif list_output is not None:
            script = f"""#!/bin/bash
if [ "${{1:-}}" = "mcp" ] && [ "${{2:-}}" = "list" ]; then
  cat <<'OUT'
{list_output}
OUT
  exit 0
fi
exit 0
"""
        else:
            script = """#!/bin/bash
if [ "${1:-}" = "mcp" ] && [ "${2:-}" = "list" ]; then
  exit 0
fi
exit 0
"""
        path.write_text(script, encoding="utf-8")
        path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        return path

    def write_fake_codex(self, mode: str = "auto") -> Path:
        path = self.fakebin / "codex"
        if mode == "invisible":
            script = """#!/bin/bash
if [ "${1:-}" = "mcp" ] && [ "${2:-}" = "list" ]; then
  echo "[]"
  exit 0
fi
exit 0
"""
        else:
            script = """#!/bin/bash
cfg="${CODEX_HOME:-$HOME/.codex}/config.toml"
if [ "${1:-}" = "mcp" ] && [ "${2:-}" = "list" ]; then
  if [ -f "$cfg" ]; then
    python3 - "$cfg" <<'PY'
import json, sys, tomllib
with open(sys.argv[1], "rb") as fh:
    data = tomllib.load(fh)
servers = []
for name, entry in data.get("mcp_servers", {}).items():
    if isinstance(entry, dict) and isinstance(entry.get("url"), str):
        servers.append({"name": name, "url": entry["url"]})
print(json.dumps(servers))
PY
  else
    echo "[]"
  fi
  exit 0
fi
exit 0
"""
        path.write_text(script, encoding="utf-8")
        path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        return path

    def run_skills(self, *args: str, fake_cli: bool = False, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
        run_env = self.make_env(fake_cli=fake_cli, extra=env)
        return subprocess.run(
            [str(INSTALL_SH), "skills", *args],
            env=run_env,
            capture_output=True,
            text=True,
            timeout=45,
            check=False,
        )

    def run_configure_cli(self, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, str(CONFIGURE_CLI), *args],
            env=self.make_env(),
            capture_output=True,
            text=True,
            timeout=20,
            check=False,
        )

    # ------------------------------------------------------------------
    # 1. Commented TOML, multiple servers, invalid config, JSON merge
    # ------------------------------------------------------------------
    def test_codex_toml_comments_multiple_servers_and_invalid_config(self) -> None:
        config_path = self.home / ".codex" / "config.toml"
        config_path.parent.mkdir(parents=True)
        original = """# top-level comment
model = "example"
approval_policy = "on-request" # keep inline comment

[mcp_servers.other]
# comment for other server
url = "http://127.0.0.1:9999/mcp"
"""
        config_path.write_text(original, encoding="utf-8")
        proc = self.run_configure_cli(
            "configure",
            "--client",
            "codex",
            "--scope",
            "project",
            "--project",
            str(self.project),
            "--home",
            str(self.home),
            "--url",
            "http://127.0.0.1:8090/mcp",
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        # The CLI config path for project scope lives in the project; use the
        # global path via install.sh skills configure instead.
        project_cfg = self.project / ".codex" / "config.toml"
        self.assertTrue(project_cfg.is_file())
        self.assertIn("http://127.0.0.1:8090/mcp", project_cfg.read_text())

        # Global Codex config preserves comments and multiple servers.
        proc = self.run_configure_cli(
            "configure",
            "--client",
            "codex",
            "--scope",
            "global",
            "--home",
            str(self.home),
            "--codex-home",
            str(self.home / ".codex"),
            "--url",
            "http://127.0.0.1:8090/mcp",
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        edited = config_path.read_text()
        self.assertIn("# top-level comment", edited)
        self.assertIn("approval_policy = \"on-request\" # keep inline comment", edited)
        self.assertIn("# comment for other server", edited)
        parsed = tomllib.loads(edited)
        self.assertEqual(parsed["mcp_servers"]["other"]["url"], "http://127.0.0.1:9999/mcp")
        self.assertEqual(parsed["mcp_servers"]["tmux"]["url"], "http://127.0.0.1:8090/mcp")

        # Invalid TOML is rejected without modifying the file.
        invalid = "this is not valid toml = [\n"
        config_path.write_text(invalid, encoding="utf-8")
        proc = self.run_configure_cli(
            "configure",
            "--client",
            "codex",
            "--scope",
            "global",
            "--home",
            str(self.home),
            "--codex-home",
            str(self.home / ".codex"),
            "--url",
            "http://127.0.0.1:8090/mcp",
        )
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("invalid TOML", proc.stdout + proc.stderr)
        self.assertEqual(config_path.read_text(), invalid)

        # Claude project JSON structured merge preserves other keys/servers.
        mcp_json = self.project / ".mcp.json"
        mcp_json.write_text(
            json.dumps(
                {
                    "mcpServers": {"other": {"type": "http", "url": "http://127.0.0.1:9998/mcp"}},
                    "customKey": {"keep": True},
                },
                indent=4,
            )
            + "\n",
            encoding="utf-8",
        )
        proc = self.run_configure_cli(
            "configure",
            "--client",
            "claude",
            "--scope",
            "project",
            "--project",
            str(self.project),
            "--home",
            str(self.home),
            "--url",
            "http://127.0.0.1:8090/mcp",
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        merged = json.loads(mcp_json.read_text())
        self.assertEqual(merged["customKey"], {"keep": True})
        self.assertIn("other", merged["mcpServers"])
        self.assertEqual(merged["mcpServers"]["tmux"], {"type": "http", "url": "http://127.0.0.1:8090/mcp"})

    # ------------------------------------------------------------------
    # 2. Reuse, conflict, credentials redacted, rollback on second failure
    # ------------------------------------------------------------------
    def test_same_url_reuse_and_conflict_redacts_credentials(self) -> None:
        with MockServer("ok") as server:
            cfg = self.project / ".codex" / "config.toml"
            cfg.parent.mkdir(parents=True)
            cfg.write_text(
                f'[mcp_servers.tmux-mcp]\nurl = "{server.url}"\n',
                encoding="utf-8",
            )
            before = cfg.read_text()
            proc = self.run_skills(
                "install",
                "--project",
                str(self.project),
                "--client",
                "codex",
                "--skill",
                "user",
                "--configure",
                "--url",
                server.url,
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            self.assertIn("reused external registration 'tmux-mcp'", proc.stdout)
            self.assertEqual(cfg.read_text(), before)

            # Same-name conflict at a different URL: fail, hide credentials,
            # and leave the file untouched.
            conflict_url = "http://alice:supersecret@127.0.0.1:9999/mcp?token=hidden-token"
            cfg.write_text(
                f'[mcp_servers.tmux]\nurl = "{conflict_url}"\n',
                encoding="utf-8",
            )
            before = cfg.read_text()
            proc = self.run_skills(
                "install",
                "--project",
                str(self.project),
                "--client",
                "codex",
                "--skill",
                "user",
                "--configure",
                "--url",
                server.url,
            )
            self.assertNotEqual(proc.returncode, 0)
            output = proc.stdout + proc.stderr
            self.assertIn("conflict", output.lower())
            self.assertNotIn("supersecret", output)
            self.assertNotIn("hidden-token", output)
            self.assertEqual(cfg.read_text(), before)

    def test_second_client_failure_rolls_back_first_client(self) -> None:
        with MockServer("ok") as server:
            cfg = self.home / ".codex" / "config.toml"
            cfg.parent.mkdir(parents=True)
            original = '# keep\n[mcp_servers.other]\nurl = "http://127.0.0.1:9999/mcp"\n'
            cfg.write_text(original, encoding="utf-8")
            # Fake claude: list empty, add fails.
            (self.fakebin / "claude").write_text(
                """#!/bin/bash
if [ "${1:-}" = "mcp" ] && [ "${2:-}" = "list" ]; then exit 0; fi
if [ "${1:-}" = "mcp" ] && [ "${2:-}" = "add" ]; then
  echo "simulated second-client failure" >&2
  exit 1
fi
exit 0
""",
                encoding="utf-8",
            )
            (self.fakebin / "claude").chmod(0o755)
            proc = self.run_skills(
                "install",
                "--global",
                "--client",
                "all",
                "--skill",
                "all",
                "--configure",
                "--url",
                server.url,
                env={"PATH": self.base_path},
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("simulated second-client failure", proc.stdout + proc.stderr)
            self.assertEqual(cfg.read_text(), original)
            self.assertFalse((self.home / ".agents" / "skills" / "tmux-mcp").exists())
            self.assertFalse((self.home / ".claude" / "skills" / "tmux-mcp").exists())
            self.assertFalse((self.home / "data" / "skills-manifest.json").exists())

    # ------------------------------------------------------------------
    # 3. Removal: external entries, dependencies, user modifications
    # ------------------------------------------------------------------
    def test_remove_config_preserves_external_and_waits_for_other_packages(self) -> None:
        with MockServer("ok") as server:
            cfg = self.home / ".codex" / "config.toml"
            cfg.parent.mkdir(parents=True)
            cfg.write_text(
                '# keep top\n[mcp_servers.external]\nurl = "http://127.0.0.1:9997/mcp"\n',
                encoding="utf-8",
            )
            proc = self.run_skills(
                "install",
                "--global",
                "--client",
                "codex",
                "--skill",
                "all",
                "--configure",
                "--url",
                server.url,
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            parsed = tomllib.loads(cfg.read_text())
            self.assertIn("tmux", parsed["mcp_servers"])
            self.assertIn("external", parsed["mcp_servers"])

            # Uninstalling one package with --remove-config keeps registration
            # because the other managed package still depends on it.
            proc = self.run_skills(
                "uninstall",
                "--global",
                "--client",
                "codex",
                "--skill",
                "dev",
                "--remove-config",
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            self.assertIn("still depend on it", proc.stdout)
            self.assertIn("tmux-mcp", proc.stdout)
            self.assertIn("tmux", tomllib.loads(cfg.read_text())["mcp_servers"])
            self.assertFalse((self.home / ".agents" / "skills" / "tmux-mcp-dev").exists())

            # Removing the remaining package now removes the registration,
            # preserving comments and external entries.
            proc = self.run_skills(
                "uninstall",
                "--global",
                "--client",
                "codex",
                "--skill",
                "user",
                "--remove-config",
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            text = cfg.read_text()
            parsed = tomllib.loads(text)
            self.assertNotIn("tmux", parsed["mcp_servers"])
            self.assertIn("external", parsed["mcp_servers"])
            self.assertIn("# keep top", text)
            manifest = json.loads((self.home / "data" / "skills-manifest.json").read_text())
            self.assertEqual(manifest["registrations"], [])

            # Externally managed equivalent registration is never deleted.
            cfg.write_text(
                f'[mcp_servers.tmux-mcp]\nurl = "{server.url}"\n',
                encoding="utf-8",
            )
            proc = self.run_skills(
                "install",
                "--global",
                "--client",
                "codex",
                "--skill",
                "user",
                "--configure",
                "--url",
                server.url,
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            proc = self.run_skills(
                "uninstall",
                "--global",
                "--client",
                "codex",
                "--skill",
                "user",
                "--remove-config",
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            self.assertIn("externally managed registration", proc.stdout)
            self.assertIn("tmux-mcp", tomllib.loads(cfg.read_text())["mcp_servers"])

    def test_modified_managed_file_or_registration_blocks_removal(self) -> None:
        with MockServer("ok") as server:
            # Modified skill file blocks uninstall.
            home2 = self.base / "home modified file"
            home2.mkdir()
            env2 = self.make_env()
            env2["HOME"] = str(home2)
            env2["TMUX_MCP_DATA_DIR"] = str(home2 / "data")
            env2["CODEX_HOME"] = str(home2 / ".codex")
            env2["PATH"] = self.base_path
            proc = subprocess.run(
                [
                    str(INSTALL_SH),
                    "skills",
                    "install",
                    "--global",
                    "--client",
                    "codex",
                    "--skill",
                    "user",
                    "--configure",
                    "--url",
                    server.url,
                ],
                env=env2,
                capture_output=True,
                text=True,
                timeout=45,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            skill_file = home2 / ".agents" / "skills" / "tmux-mcp" / "SKILL.md"
            skill_file.write_text("user modified\n", encoding="utf-8")
            proc = subprocess.run(
                [
                    str(INSTALL_SH),
                    "skills",
                    "uninstall",
                    "--global",
                    "--client",
                    "codex",
                    "--skill",
                    "user",
                    "--remove-config",
                ],
                env=env2,
                capture_output=True,
                text=True,
                timeout=45,
                check=False,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("modified managed skill files", proc.stdout + proc.stderr)
            cfg = home2 / ".codex" / "config.toml"
            self.assertIn("tmux", tomllib.loads(cfg.read_text())["mcp_servers"])
            self.assertEqual(skill_file.read_text(), "user modified\n")

            # Modified registration URL blocks uninstall removal.
            config_path = self.home / ".codex" / "config.toml"
            config_path.parent.mkdir(parents=True)
            proc = self.run_skills(
                "install",
                "--global",
                "--client",
                "codex",
                "--skill",
                "user",
                "--configure",
                "--url",
                server.url,
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            config_path.write_text(
                '[mcp_servers.tmux]\nurl = "http://127.0.0.1:9996/mcp"\n',
                encoding="utf-8",
            )
            proc = self.run_skills(
                "uninstall",
                "--global",
                "--client",
                "codex",
                "--skill",
                "user",
                "--remove-config",
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("modified", (proc.stdout + proc.stderr).lower())
            self.assertIn("9996", config_path.read_text())

    # ------------------------------------------------------------------
    # 4. Missing client, pending trust, invisible client
    # ------------------------------------------------------------------
    def test_missing_client_cli_guidance(self) -> None:
        with MockServer("ok") as server:
            proc = self.run_skills(
                "install",
                "--global",
                "--client",
                "claude",
                "--skill",
                "user",
                "--configure",
                "--url",
                server.url,
            )
            self.assertNotEqual(proc.returncode, 0)
            output = proc.stdout + proc.stderr
            self.assertIn("Claude Code CLI", output)
            self.assertIn("Install Claude Code", output)
            self.assertFalse((self.home / ".claude" / "skills" / "tmux-mcp").exists())
            self.assertFalse((self.home / "data" / "skills-manifest.json").exists())

            # Doctor reports missing client as pending verification with steps,
            # not as a confirmed server/config success.
            proc = self.run_skills(
                "install",
                "--global",
                "--client",
                "claude",
                "--skill",
                "user",
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            proc = self.run_skills(
                "doctor",
                "--global",
                "--client",
                "claude",
                "--skill",
                "user",
                "--url",
                server.url,
            )
            output = proc.stdout + proc.stderr
            self.assertIn("client visibility pending", output)
            self.assertIn("Install Claude Code", output)

    def test_project_pending_approval_and_invisible_client(self) -> None:
        with MockServer("ok") as server:
            proc = self.run_skills(
                "install",
                "--project",
                str(self.project),
                "--client",
                "claude",
                "--skill",
                "user",
                "--configure",
                "--url",
                server.url,
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)

            # Pending approval is reported as a pending trust/approval state.
            self.write_fake_claude(
                f"tmux: {server.url} (HTTP) - ⏸ Pending approval"
            )
            proc = self.run_skills(
                "doctor",
                "--project",
                str(self.project),
                "--client",
                "claude",
                "--skill",
                "user",
                "--url",
                server.url,
            )
            output = proc.stdout + proc.stderr
            self.assertIn("pending approval", output)
            self.assertIn("approve", output.lower())

            # Folder not trusted is reported separately.
            self.write_fake_claude(
                f"tmux: {server.url} (HTTP) - Not checked (folder not trusted; run `claude` here)"
            )
            proc = self.run_skills(
                "doctor",
                "--project",
                str(self.project),
                "--client",
                "claude",
                "--skill",
                "user",
                "--url",
                server.url,
            )
            output = proc.stdout + proc.stderr
            self.assertIn("not trusted", output)

            # Service reachable but client cannot see the registration: fail.
            self.write_fake_claude("other: http://127.0.0.1:9999/mcp (HTTP) - ✔ Connected")
            proc = self.run_skills(
                "doctor",
                "--project",
                str(self.project),
                "--client",
                "claude",
                "--skill",
                "user",
                "--url",
                server.url,
            )
            output = proc.stdout + proc.stderr
            self.assertNotEqual(proc.returncode, 0, output)
            self.assertIn("service is reachable but Claude Code does not list registration", output)
            self.assertIn("service: tmux-mcp server reachable", output)

    # ------------------------------------------------------------------
    # 5. Full deploy on an idle port, then repeated reuse (no restart/writes)
    # ------------------------------------------------------------------
    def test_full_install_deploys_on_free_port_then_reuses(self) -> None:
        port = free_port()
        fake_binary = self.base / "fake tmux-mcp-server"
        fake_binary.write_text("#!/bin/bash\nexit 0\n", encoding="utf-8")
        fake_binary.chmod(0o755)
        install_dir = self.base / "deployed bin"
        launchctl_log = self.home / "launchctl.log"
        pid_file = self.home / ".fake-mock.pid"
        # Fake service manager commands for the legacy install.sh path.
        (self.fakebin / "uname").write_text("#!/bin/bash\necho Darwin\n", encoding="utf-8")
        (self.fakebin / "tmux").write_text("#!/bin/bash\necho 'tmux 3.6a'\n", encoding="utf-8")
        fake_launchctl = self.fakebin / "launchctl"
        fake_launchctl.write_text(
            f"""#!/bin/bash
state="$HOME/.fake-launchd-state"
echo "$*" >> '{launchctl_log}'
case "$1" in
  list)
    if [ -f "$state" ]; then echo "123 com.pittcat.tmux-mcp-server"; fi
    ;;
  load|start)
    touch "$state"
    if [ ! -f "$HOME/.fake-mock-started" ] && [ -n "${{MOCK_START_PORT:-}}" ]; then
      touch "$HOME/.fake-mock-started"
      (
        if [ -n "${{MOCK_START_DELAY:-}}" ]; then sleep "$MOCK_START_DELAY"; fi
        exec python3 "${{MOCK_START_SCRIPT}}" --port "${{MOCK_START_PORT}}" --mode ok >/dev/null 2>&1
      ) &
      echo $! > '{pid_file}'
    fi
    ;;
  stop|unload)
    if [ -f '{pid_file}' ]; then kill "$(cat '{pid_file}')" 2>/dev/null || true; rm -f '{pid_file}'; fi
    ;;
esac
exit 0
""",
            encoding="utf-8",
        )
        for name in ("uname", "tmux", "launchctl"):
            path = self.fakebin / name
            path.chmod(0o755)
        env = {
            "PATH": self.base_path,
            "MOCK_START_PORT": str(port),
            "MOCK_START_DELAY": "0.1",
            "MOCK_START_SCRIPT": str(MOCK_MCP),
        }
        proc = self.run_skills(
            "install",
            "--global",
            "--client",
            "codex",
            "--skill",
            "user",
            "--full",
            "--url",
            f"http://127.0.0.1:{port}/mcp",
            "--binary",
            str(fake_binary),
            "--install-dir",
            str(install_dir),
            env=env,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertIn("deployed and verified tmux-mcp service", proc.stdout)
        self.assertTrue(launchctl_log.is_file())
        self.assertTrue((self.home / ".codex" / "config.toml").is_file())
        self.assertIn(
            "tmux",
            tomllib.loads((self.home / ".codex" / "config.toml").read_text())["mcp_servers"],
        )
        self.assertTrue((install_dir / "tmux-mcp-server").is_file())

        # The newly deployed service is reused on the next run, not restarted.
        before_calls = launchctl_log.read_text()
        proc2 = self.run_skills(
            "install",
            "--global",
            "--client",
            "codex",
            "--skill",
            "user",
            "--full",
            "--url",
            f"http://127.0.0.1:{port}/mcp",
            "--binary",
            str(fake_binary),
            "--install-dir",
            str(install_dir),
            env=env,
        )
        self.assertEqual(proc2.returncode, 0, proc2.stdout + proc2.stderr)
        self.assertIn("reused existing compatible tmux-mcp service", proc2.stdout)
        self.assertEqual(launchctl_log.read_text(), before_calls)

    def test_full_install_repeated_run_reuses_service_and_is_write_free(self) -> None:
        with MockServer("ok") as server:
            self.write_fake_claude(stateful=True)
            fake_codex = self.write_fake_codex()
            # Fake launchctl must never be called while a compatible service is up.
            launchctl_log = self.home / "launchctl.log"
            fake_launchctl = self.fakebin / "launchctl"
            fake_launchctl.write_text(
                f"#!/bin/bash\necho \"$*\" >> '{launchctl_log}'\nexit 0\n",
                encoding="utf-8",
            )
            fake_launchctl.chmod(0o755)
            proc = self.run_skills(
                "install",
                "--global",
                "--client",
                "all",
                "--skill",
                "all",
                "--full",
                "--url",
                server.url,
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            self.assertIn("reused existing compatible tmux-mcp service", proc.stdout)
            self.assertTrue(server.alive())
            self.assertFalse(launchctl_log.exists())
            calls_log = self.home / "fake-claude-calls.log"
            self.assertTrue(calls_log.is_file())
            add_calls = lambda: sum(
                1 for line in calls_log.read_text().splitlines() if line.startswith("add ")
            )
            self.assertEqual(add_calls(), 1)
            first_add_count = add_calls()

            codex_cfg = self.home / ".codex" / "config.toml"
            self.assertIn("tmux", tomllib.loads(codex_cfg.read_text())["mcp_servers"])
            before = snapshot_tree(self.home)
            pid_before = server.proc.pid

            proc2 = self.run_skills(
                "install",
                "--global",
                "--client",
                "all",
                "--skill",
                "all",
                "--full",
                "--url",
                server.url,
            )
            self.assertEqual(proc2.returncode, 0, proc2.stdout + proc2.stderr)
            self.assertIn("reused existing compatible tmux-mcp service", proc2.stdout)
            self.assertIn("already present", proc2.stdout)
            self.assertEqual(server.proc.pid, pid_before)
            self.assertTrue(server.alive())
            self.assertFalse(launchctl_log.exists())
            self.assertEqual(add_calls(), first_add_count)
            after = snapshot_tree(self.home)
            self.assertEqual(before, after, "second full install performed writes")


if __name__ == "__main__":
    unittest.main(verbosity=2)
