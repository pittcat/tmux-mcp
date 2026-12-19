#!/usr/bin/env python3
"""Tests for MCP POST probing and legacy service installation behavior (U3).

Covers:
1. Compatible service reuse (legacy install.sh, no restart).
2. Port conflict keeps the original listener alive and never force-kills it.
3. check-mcp.py distinguishes 404, bad JSON, timeout, wrong server name,
   OAuth/auth, tool-limited, and healthy responses.
4. Custom port and delayed service startup through install.sh.
5. Legacy install.sh and binary/skip-build modes stay usable without the
   new Python skills workflow.
"""

from __future__ import annotations

import json
import os
import socket
import stat
import subprocess
import sys
import tempfile
import time
import unittest
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
MOCK_MCP = ROOT / "tests" / "skills" / "mock_mcp.py"
CHECK_MCP = ROOT / "scripts" / "check-mcp.py"
INSTALL_SH = ROOT / "install.sh"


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


class MockServer:
    def __init__(self, mode: str = "ok", port: int = 0, delay: float = 0.0):
        self.tempdir = tempfile.TemporaryDirectory(prefix="tmux-mcp-mock-")
        self.port_file = Path(self.tempdir.name) / "port"
        self.proc = subprocess.Popen(
            [
                sys.executable,
                str(MOCK_MCP),
                "--port",
                str(port),
                "--port-file",
                str(self.port_file),
                "--mode",
                mode,
                "--delay",
                str(delay),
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


def run_check_mcp(url: str, *extra: str, timeout: float = 1.0, total: float = 3.0) -> tuple[int, dict]:
    proc = subprocess.run(
        [
            sys.executable,
            str(CHECK_MCP),
            "--url",
            url,
            "--timeout",
            str(timeout),
            "--total-timeout",
            str(total),
            "--json",
            *extra,
        ],
        capture_output=True,
        text=True,
        timeout=15,
        check=False,
    )
    payload = json.loads(proc.stdout)
    return proc.returncode, payload


class ServiceTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="tmux-mcp-service-test-")
        self.base = Path(self.tmp.name)
        self.home = self.base / "home"
        self.home.mkdir()
        self.fakebin = self.base / "fakebin"
        self.fakebin.mkdir()
        self._write_fake_commands()

    def tearDown(self) -> None:
        # Ensure delayed mock servers spawned by fake launchctl are cleaned up.
        pid_file = self.home / ".fake-mock.pid"
        if pid_file.is_file():
            try:
                os.kill(int(pid_file.read_text().strip()), 15)
            except (ProcessLookupError, ValueError, PermissionError):
                pass
        self.tmp.cleanup()

    def _write_fake_commands(self, platform: str = "Darwin") -> None:
        uname = self.fakebin / "uname"
        uname.write_text(f"#!/bin/bash\necho {platform}\n", encoding="utf-8")
        tmux = self.fakebin / "tmux"
        tmux.write_text("#!/bin/bash\necho 'tmux 3.6a'\n", encoding="utf-8")
        launchctl = self.fakebin / "launchctl"
        launchctl.write_text(
            """#!/bin/bash
set -u
state_file="$HOME/.fake-launchd-state"
pid_file="$HOME/.fake-mock.pid"
echo "$*" >> "$HOME/launchctl.log"
case "${1:-}" in
  list)
    if [ -f "$state_file" ]; then
      echo "123 com.pittcat.tmux-mcp-server"
    fi
    ;;
  load|start)
    touch "$state_file"
    if [ ! -f "$HOME/.fake-mock-started" ] && [ -n "${MOCK_START_PORT:-}" ]; then
      touch "$HOME/.fake-mock-started"
      (
        if [ -n "${MOCK_START_DELAY:-}" ]; then sleep "$MOCK_START_DELAY"; fi
        exec python3 "$MOCK_START_SCRIPT" --port "$MOCK_START_PORT" --mode "${MOCK_START_MODE:-ok}" >/dev/null 2>&1
      ) &
      echo $! > "$pid_file"
    fi
    ;;
  stop|unload)
    if [ -f "$pid_file" ]; then
      kill "$(cat "$pid_file")" 2>/dev/null || true
      rm -f "$pid_file"
    fi
    ;;
esac
exit 0
""",
            encoding="utf-8",
        )
        if platform == "Linux":
            systemctl = self.fakebin / "systemctl"
            systemctl.write_text(
                """#!/bin/bash
set -u
state_file="$HOME/.fake-systemd-state"
pid_file="$HOME/.fake-mock.pid"
echo "$*" >> "$HOME/systemctl.log"
if [ "${1:-}" = "--user" ] && [ "${2:-}" = "is-active" ]; then
  if [ -f "$state_file" ]; then exit 0; else exit 3; fi
fi
case "$*" in
  *"daemon-reload"*) exit 0 ;;
  *"enable "*)
    touch "$state_file"
    ;;
  *"restart "*)
    touch "$state_file"
    if [ ! -f "$HOME/.fake-mock-started" ] && [ -n "${MOCK_START_PORT:-}" ]; then
      touch "$HOME/.fake-mock-started"
      (
        if [ -n "${MOCK_START_DELAY:-}" ]; then sleep "$MOCK_START_DELAY"; fi
        exec python3 "$MOCK_START_SCRIPT" --port "$MOCK_START_PORT" --mode "${MOCK_START_MODE:-ok}" >/dev/null 2>&1
      ) &
      echo $! > "$pid_file"
    fi
    ;;
  *"stop "*|*"disable "*)
    if [ -f "$pid_file" ]; then
      kill "$(cat "$pid_file")" 2>/dev/null || true
      rm -f "$pid_file"
    fi
    ;;
esac
exit 0
""",
                encoding="utf-8",
            )
            systemctl.chmod(systemctl.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        for path in (uname, tmux, launchctl):
            path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)

    def _env(self, extra: dict[str, str] | None = None) -> dict[str, str]:
        env = os.environ.copy()
        env.update(
            {
                "HOME": str(self.home),
                "PATH": f"{self.fakebin}:{env.get('PATH', '')}",
                "TMUX_MCP_PYTHON": "/nonexistent-python-for-legacy-check",
                "TMUX_MCP_DATA_DIR": str(self.home / "data"),
                "CODEX_HOME": str(self.home / ".codex"),
                "MOCK_START_SCRIPT": str(MOCK_MCP),
            }
        )
        if extra:
            env.update(extra)
        return env

    def _legacy_args(self, port: int, binary: Path, install_dir: Path) -> list[str]:
        return [
            str(INSTALL_SH),
            "--binary",
            str(binary),
            "--install-dir",
            str(install_dir),
            "--config-dir",
            str(self.base / "server-config"),
            "--bind",
            f"127.0.0.1:{port}",
        ]

    def _fake_binary(self) -> Path:
        binary = self.base / "tmux-mcp-server"
        binary.write_text("#!/bin/bash\nexit 0\n", encoding="utf-8")
        binary.chmod(0o755)
        return binary

    def test_check_mcp_distinguishes_failures_and_success(self) -> None:
        with MockServer("ok") as server:
            code, payload = run_check_mcp(server.url)
            self.assertEqual(code, 0, payload)
            self.assertEqual(payload["status"], "ok")
            self.assertEqual(payload["server_name"], "tmux-mcp-server")
            self.assertEqual(payload["tool_count"], 2)
            self.assertIn("capture-pane", payload["tools"])

        with MockServer("empty-tools") as server:
            code, payload = run_check_mcp(server.url)
            self.assertEqual(code, 0, payload)
            self.assertEqual(payload["status"], "tool_limited")
            self.assertTrue(payload["tool_limited"])
            code, payload = run_check_mcp(server.url, "--require-tools")
            self.assertNotEqual(code, 0)
            self.assertFalse(payload["ok"])

        cases = {
            "http-404": "wrong_service",
            "bad-json": "protocol_error",
            "wrong-name": "wrong_service",
            "oauth": "oauth_required",
        }
        for mode, expected in cases.items():
            with self.subTest(mode=mode), MockServer(mode) as server:
                code, payload = run_check_mcp(server.url)
                self.assertNotEqual(code, 0, payload)
                self.assertEqual(payload["status"], expected, payload)
                self.assertFalse(payload["ok"])

        with MockServer("timeout") as server:
            started = time.monotonic()
            code, payload = run_check_mcp(server.url, timeout=0.3, total=0.8)
            elapsed = time.monotonic() - started
            self.assertNotEqual(code, 0)
            self.assertEqual(payload["status"], "timeout", payload)
            self.assertLess(elapsed, 4.0)

    def test_compatible_service_is_reused_without_restart(self) -> None:
        with MockServer("ok") as server:
            before_pid = server.proc.pid
            install_dir = self.base / "install-bin"
            proc = subprocess.run(
                self._legacy_args(server.port, self._fake_binary(), install_dir),
                env=self._env(),
                capture_output=True,
                text=True,
                timeout=30,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            self.assertIn("Reusing existing compatible tmux-mcp service", proc.stdout)
            self.assertIn("MCP initialize + notifications + tools/list verified", proc.stdout)
            self.assertTrue(server.alive())
            self.assertEqual(server.proc.pid, before_pid)
            log = self.home / "launchctl.log"
            self.assertFalse(log.exists() and "load" in log.read_text(), "service manager was called")
            self.assertFalse((install_dir / "tmux-mcp-server").exists(), "binary was deployed while reusing service")
            # Service still responds after install.
            code, payload = run_check_mcp(server.url)
            self.assertEqual(code, 0)
            self.assertEqual(payload["status"], "ok")

    def test_port_conflict_never_kills_original_listener(self) -> None:
        with MockServer("http-404") as server:
            original_pid = server.proc.pid
            install_dir = self.base / "install-conflict"
            proc = subprocess.run(
                self._legacy_args(server.port, self._fake_binary(), install_dir),
                env=self._env(),
                capture_output=True,
                text=True,
                timeout=30,
                check=False,
            )
            self.assertNotEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            output = proc.stdout + proc.stderr
            self.assertIn("Cannot configure port", output)
            self.assertNotIn("Force killing", output)
            self.assertTrue(server.alive(), "original listener was killed")
            self.assertEqual(server.proc.pid, original_pid)
            self.assertFalse((install_dir / "tmux-mcp-server").exists())
            log = self.home / "launchctl.log"
            self.assertFalse(log.exists() and "load" in log.read_text())

    def test_custom_port_delayed_start_and_binary_mode(self) -> None:
        port = free_port()
        install_dir = self.base / "custom install dir"
        env = self._env(
            {
                "MOCK_START_PORT": str(port),
                "MOCK_START_DELAY": "0.4",
            }
        )
        started = time.monotonic()
        proc = subprocess.run(
            self._legacy_args(port, self._fake_binary(), install_dir),
            env=env,
            capture_output=True,
            text=True,
            timeout=45,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertIn("MCP initialize + notifications + tools/list verified", proc.stdout)
        self.assertTrue((install_dir / "tmux-mcp-server").is_file())
        plist = self.home / "Library" / "LaunchAgents" / "com.pittcat.tmux-mcp-server.plist"
        self.assertTrue(plist.is_file())
        self.assertIn(f"127.0.0.1:{port}", plist.read_text())
        log = (self.home / "launchctl.log").read_text()
        self.assertIn("load", log)

        # --skip-build reuses an already installed binary and a compatible service.
        env2 = self._env()
        proc2 = subprocess.run(
            [
                str(INSTALL_SH),
                "--skip-build",
                "--install-dir",
                str(install_dir),
                "--config-dir",
                str(self.base / "server-config"),
                "--bind",
                f"127.0.0.1:{port}",
            ],
            env=env2,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        self.assertEqual(proc2.returncode, 0, proc2.stdout + proc2.stderr)
        self.assertIn("Reusing existing compatible tmux-mcp service", proc2.stdout)
        self.assertLess(time.monotonic() - started, 20.0)

        # Cleanup mock launched by fake launchctl.
        pid_file = self.home / ".fake-mock.pid"
        if pid_file.is_file():
            try:
                os.kill(int(pid_file.read_text().strip()), 15)
            except ProcessLookupError:
                pass

    def test_legacy_entry_does_not_require_skills_python_wrapper(self) -> None:
        # The legacy path must remain usable even when the skills Python wrapper
        # override is intentionally broken. Use a compatible service so no
        # service manager process is needed.
        with MockServer("ok") as server:
            env = self._env({"TMUX_MCP_PYTHON": "/definitely/missing/python"})
            proc = subprocess.run(
                self._legacy_args(server.port, self._fake_binary(), self.base / "bin-legacy"),
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
            self.assertIn("Reusing existing compatible tmux-mcp service", proc.stdout)

    def test_linux_systemd_branch_with_fake_commands(self) -> None:
        self._write_fake_commands("Linux")
        port = free_port()
        self.home.mkdir(exist_ok=True)
        install_dir = self.base / "linux-bin"
        binary = self._fake_binary()
        env = self._env(
            {
                "MOCK_START_PORT": str(port),
                "MOCK_START_DELAY": "0.2",
                "TMUX_MCP_PYTHON": "/definitely/missing/python",
            }
        )
        proc = subprocess.run(
            [
                str(INSTALL_SH),
                "--binary",
                str(binary),
                "--install-dir",
                str(install_dir),
                "--config-dir",
                str(self.base / "linux-config"),
                "--bind",
                f"127.0.0.1:{port}",
            ],
            env=env,
            capture_output=True,
            text=True,
            timeout=45,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertIn("MCP initialize + notifications + tools/list verified", proc.stdout)
        unit = self.home / ".config" / "systemd" / "user" / "tmux-mcp-server.service"
        self.assertTrue(unit.is_file())
        self.assertIn(f"127.0.0.1:{port}", unit.read_text())
        log = (self.home / "systemctl.log").read_text()
        self.assertIn("daemon-reload", log)
        self.assertIn("enable", log)
        self.assertIn("restart", log)

        # Legacy uninstall removes unit and binary without requiring Python skills flow.
        proc = subprocess.run(
            [
                str(INSTALL_SH),
                "--uninstall",
                "--install-dir",
                str(install_dir),
                "--config-dir",
                str(self.base / "linux-config"),
                "--skip-build",
            ],
            input="n\n",
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertFalse(unit.exists())
        self.assertFalse((install_dir / "tmux-mcp-server").exists())
        uninstall_log = (self.home / "systemctl.log").read_text()
        self.assertIn("stop tmux-mcp-server.service", uninstall_log)
        self.assertIn("disable tmux-mcp-server.service", uninstall_log)

    def test_legacy_uninstall_entry_removes_service_and_binary(self) -> None:
        install_dir = self.base / "uninstall-bin"
        install_dir.mkdir()
        binary = install_dir / "tmux-mcp-server"
        binary.write_text("#!/bin/bash\nexit 0\n", encoding="utf-8")
        binary.chmod(0o755)
        plist_dir = self.home / "Library" / "LaunchAgents"
        plist_dir.mkdir(parents=True)
        plist = plist_dir / "com.pittcat.tmux-mcp-server.plist"
        plist.write_text("<plist/>", encoding="utf-8")
        config_dir = self.base / "uninstall-config"
        data_dir = self.base / "uninstall-data"
        config_dir.mkdir()
        data_dir.mkdir()
        proc = subprocess.run(
            [
                str(INSTALL_SH),
                "--uninstall",
                "--install-dir",
                str(install_dir),
                "--config-dir",
                str(config_dir),
                "--skip-build",
            ],
            input="n\n",
            env=self._env({"TMUX_MCP_PYTHON": "/definitely/missing/python"}),
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertFalse(binary.exists())
        self.assertFalse(plist.exists())
        self.assertTrue(config_dir.exists())
        self.assertTrue(data_dir.exists())
        log = (self.home / "launchctl.log").read_text()
        self.assertIn("stop com.pittcat.tmux-mcp-server", log)
        self.assertIn("unload", log)


if __name__ == "__main__":
    unittest.main(verbosity=2)
