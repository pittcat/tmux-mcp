#!/usr/bin/env python3
"""Validate the distributed tmux-mcp Skills.

Checks:
- frontmatter delimiters and required name/description fields
- skill directory name matches frontmatter name
- description is non-empty and includes both English and Chinese trigger text
- referenced files inside the skill exist
- no unresolved template placeholders in skill instructions
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SKILLS_DIR = ROOT / "skills"
EXPECTED_SKILLS = ("tmux-mcp", "tmux-mcp-dev")


def parse_frontmatter(text: str) -> tuple[dict[str, str], str]:
    if not text.startswith("---\n"):
        raise ValueError("missing opening frontmatter delimiter")
    end = text.find("\n---\n", 4)
    if end == -1:
        raise ValueError("missing closing frontmatter delimiter")
    raw = text[4:end]
    body = text[end + 5 :]
    fields: dict[str, str] = {}
    current_key: str | None = None
    for line in raw.splitlines():
        if not line.strip():
            continue
        if line[:1] in (" ", "\t") and current_key:
            fields[current_key] += " " + line.strip()
            continue
        if ":" not in line:
            raise ValueError(f"invalid frontmatter line: {line!r}")
        key, value = line.split(":", 1)
        current_key = key.strip()
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in ('"', "'"):
            value = value[1:-1]
        fields[current_key] = value
    return fields, body


def has_cjk(text: str) -> bool:
    return any("\u4e00" <= ch <= "\u9fff" for ch in text)


def has_latin_letters(text: str) -> bool:
    return bool(re.search(r"[A-Za-z]{3,}", text))


def validate_skill(skill_dir: Path) -> list[str]:
    errors: list[str] = []
    skill_file = skill_dir / "SKILL.md"
    if not skill_file.is_file():
        return [f"{skill_dir}: missing SKILL.md"]
    text = skill_file.read_text(encoding="utf-8")
    try:
        fields, body = parse_frontmatter(text)
    except ValueError as exc:
        return [f"{skill_file}: {exc}"]
    name = fields.get("name", "")
    description = fields.get("description", "")
    if name != skill_dir.name:
        errors.append(
            f"{skill_file}: frontmatter name {name!r} does not match directory {skill_dir.name!r}"
        )
    if not description:
        errors.append(f"{skill_file}: missing description")
    else:
        if not has_latin_letters(description):
            errors.append(f"{skill_file}: description is missing English trigger text")
        if not has_cjk(description):
            errors.append(f"{skill_file}: description is missing Chinese trigger text")
    if not body.strip():
        errors.append(f"{skill_file}: skill body is empty")
    if re.search(r"\{\{[^{}]+\}\}", text):
        errors.append(f"{skill_file}: unresolved template placeholder found")

    # Validate local markdown reference links.
    for link in re.findall(r"\[[^\]]+\]\(([^)]+)\)", body):
        if re.match(r"^[a-z]+://", link) or link.startswith("#"):
            continue
        target = (skill_dir / link.split("#", 1)[0]).resolve()
        try:
            target.relative_to(skill_dir.resolve())
        except ValueError:
            errors.append(f"{skill_file}: reference escapes skill directory: {link}")
            continue
        if not target.exists():
            errors.append(f"{skill_file}: referenced file does not exist: {link}")

    # Validate that every referenced directory/file is a regular file (no symlinks).
    for path in skill_dir.rglob("*"):
        if path.is_symlink():
            errors.append(f"{skill_dir}: symlinks are not allowed in distributed skills: {path}")
    return errors


def validate_all() -> list[str]:
    errors: list[str] = []
    if not SKILLS_DIR.is_dir():
        return [f"missing skills directory: {SKILLS_DIR}"]
    found = sorted(p.name for p in SKILLS_DIR.iterdir() if p.is_dir())
    if found != sorted(EXPECTED_SKILLS):
        errors.append(
            f"expected skill directories {sorted(EXPECTED_SKILLS)}, found {found}"
        )
    for name in EXPECTED_SKILLS:
        skill_dir = SKILLS_DIR / name
        if skill_dir.is_dir():
            errors.extend(validate_skill(skill_dir))
    # The user skill must include the workflows reference required by the plan.
    workflows = SKILLS_DIR / "tmux-mcp" / "references" / "workflows.md"
    if not workflows.is_file():
        errors.append(f"missing required reference: {workflows}")
    return errors


def main() -> int:
    errors = validate_all()
    if errors:
        for error in errors:
            print(f"ERROR: {error}", file=sys.stderr)
        return 1
    print("Skills validated: " + ", ".join(EXPECTED_SKILLS))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
