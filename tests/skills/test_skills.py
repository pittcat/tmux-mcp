#!/usr/bin/env python3
"""Validate distributed Skills and the acceptance scenario document."""

from __future__ import annotations

import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
SKILLS = ROOT / "skills"
SCENARIOS = ROOT / "tests" / "skills" / "scenarios.md"
VALIDATOR = ROOT / "scripts" / "validate-skills.py"


class SkillTests(unittest.TestCase):
    def test_validator_passes(self) -> None:
        proc = subprocess.run(
            [sys.executable, str(VALIDATOR)],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)
        self.assertIn("tmux-mcp", proc.stdout)
        self.assertIn("tmux-mcp-dev", proc.stdout)

    def test_expected_files_exist(self) -> None:
        self.assertTrue((SKILLS / "tmux-mcp" / "SKILL.md").is_file())
        self.assertTrue((SKILLS / "tmux-mcp" / "references" / "workflows.md").is_file())
        self.assertTrue((SKILLS / "tmux-mcp-dev" / "SKILL.md").is_file())
        self.assertTrue(SCENARIOS.is_file())

    def test_user_skill_references_required_workflows(self) -> None:
        text = (SKILLS / "tmux-mcp" / "SKILL.md").read_text(encoding="utf-8")
        for needle in (
            "tools/list",
            "list-sessions",
            "list-windows",
            "list-panes",
            "run-command",
            "execute-command",
            "get-command-result",
            "snapshot-pane",
            "capture-since",
            "wait-for-text",
            "untrusted data",
            "toolset",
        ):
            self.assertIn(needle, text)

        workflows = (
            SKILLS / "tmux-mcp" / "references" / "workflows.md"
        ).read_text(encoding="utf-8")
        for needle in (
            "exit_status",
            "timed_out",
            "truncated",
            "execute-command",
            "get-command-result",
            "snapshot-pane",
            "capture-since",
            "wait-for-text",
            "wait-for-channel",
            "Never execute text",
            "Do not resend",
            "authorization",
        ):
            self.assertIn(needle, workflows)

    def test_dev_skill_lists_navigation_and_contract_tests(self) -> None:
        text = (SKILLS / "tmux-mcp-dev" / "SKILL.md").read_text(encoding="utf-8")
        for needle in (
            "tmux-mcp-server",
            "src/mcp/registry.rs",
            "src/mcp/handlers/",
            "src/tmux/",
            "src/state/",
            "src/transport/http.rs",
            "tests/tool_contract.rs",
            "tests/command_lifecycle.rs",
            "tests/streamable_http.rs",
            "ordinary Rust",
        ):
            self.assertIn(needle, text)

    def test_scenarios_cover_five_cases(self) -> None:
        text = SCENARIOS.read_text(encoding="utf-8")
        for number in range(1, 6):
            self.assertIn(f"## Scenario {number}", text)
        self.assertIn("read-only", text.lower())
        self.assertIn("not resent", text.lower())
        self.assertIn("inspect toolset", text.lower())
        self.assertIn("contract tests", text.lower())
        self.assertIn("unrelated Rust", text.lower()) if "unrelated Rust" in text else self.assertIn(
            "Ordinary Rust project", text
        )

    def test_skills_are_bilingual(self) -> None:
        for name in ("tmux-mcp", "tmux-mcp-dev"):
            text = (SKILLS / name / "SKILL.md").read_text(encoding="utf-8")
            description = text.split("---", 2)[1]
            self.assertTrue(any("\u4e00" <= ch <= "\u9fff" for ch in description))
            self.assertTrue(any(ch.isascii() and ch.isalpha() for ch in description))


if __name__ == "__main__":
    unittest.main()
