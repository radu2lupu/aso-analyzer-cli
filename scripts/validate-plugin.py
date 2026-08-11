#!/usr/bin/env python3
"""Validate Cursor plugin manifest + skill frontmatter consistency.

Stdlib only. Exit 0 on success, 1 on failure.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
PLUGIN_MANIFEST = REPO_ROOT / ".cursor-plugin" / "plugin.json"
SKILLS_DIR = REPO_ROOT / "skills"

PLUGIN_NAME_RE = re.compile(r"^[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?$")
SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+$")

errors: list[str] = []


def err(message: str) -> None:
    errors.append(message)


def parse_frontmatter(text: str) -> dict[str, str] | None:
    if not text.startswith("---\n"):
        return None
    end = text.find("\n---\n", 4)
    if end == -1:
        return None
    block = text[4:end]
    fields: dict[str, str] = {}
    current_key: str | None = None
    current_parts: list[str] = []

    def flush() -> None:
        nonlocal current_key, current_parts
        if current_key is None:
            return
        value = " ".join(part.strip() for part in current_parts).strip()
        if value.startswith(">") or value.startswith("|"):
            value = value[1:].strip()
        fields[current_key] = value
        current_key = None
        current_parts = []

    for line in block.split("\n"):
        if not line.strip() or line.strip().startswith("#"):
            continue
        if re.match(r"^[A-Za-z0-9_-]+:", line) and not line.startswith(" "):
            flush()
            key, _, rest = line.partition(":")
            current_key = key.strip()
            current_parts = [rest.strip()] if rest.strip() else []
        elif current_key is not None and (line.startswith(" ") or line.startswith("\t")):
            current_parts.append(line.strip())
        else:
            # Continuation without indent (common for folded scalars after `>`).
            if current_key is not None:
                current_parts.append(line.strip())
    flush()
    return fields


def validate_manifest() -> dict:
    if not PLUGIN_MANIFEST.is_file():
        err(f"Missing plugin manifest: {PLUGIN_MANIFEST.relative_to(REPO_ROOT)}")
        return {}

    try:
        data = json.loads(PLUGIN_MANIFEST.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        err(f"Invalid JSON in plugin.json: {exc}")
        return {}

    if not isinstance(data, dict):
        err("plugin.json must be a JSON object")
        return {}

    name = data.get("name")
    if not isinstance(name, str) or not PLUGIN_NAME_RE.fullmatch(name):
        err('plugin.json "name" must be lowercase kebab-case (e.g. aso-analyzer)')

    for field in ("displayName", "description", "license", "version"):
        value = data.get(field)
        if not isinstance(value, str) or not value.strip():
            err(f'plugin.json missing or empty "{field}"')

    version = data.get("version")
    if isinstance(version, str) and not SEMVER_RE.fullmatch(version):
        err(f'plugin.json "version" should be semver like 0.1.0 (got {version!r})')

    if data.get("license") != "AGPL-3.0":
        err('plugin.json "license" must be "AGPL-3.0" to match the repository')

    author = data.get("author")
    if not isinstance(author, dict) or not isinstance(author.get("name"), str) or not author["name"].strip():
        err('plugin.json "author.name" is required')

    keywords = data.get("keywords")
    if not isinstance(keywords, list) or not keywords or not all(isinstance(k, str) and k for k in keywords):
        err('plugin.json "keywords" must be a non-empty array of strings')

    if (REPO_ROOT / "mcp.json").exists():
        err("mcp.json present but this plugin is skills-only; remove fake/unrunnable MCP config")

    if (REPO_ROOT / ".cursor-plugin" / "marketplace.json").exists():
        err(
            "marketplace.json found; this repo is a single-plugin root layout "
            "(remove marketplace.json or switch to multi-plugin)"
        )

    return data


def validate_skills() -> None:
    if not SKILLS_DIR.is_dir():
        err("Missing skills/ directory")
        return

    skill_files = sorted(SKILLS_DIR.glob("*/SKILL.md"))
    if not skill_files:
        err("No skills/*/SKILL.md files found")
        return

    for skill_md in skill_files:
        folder_name = skill_md.parent.name
        text = skill_md.read_text(encoding="utf-8")
        fields = parse_frontmatter(text)
        rel = skill_md.relative_to(REPO_ROOT)
        if fields is None:
            err(f"{rel}: missing YAML frontmatter")
            continue
        name = fields.get("name", "").strip()
        description = fields.get("description", "").strip()
        if not name:
            err(f'{rel}: frontmatter missing "name"')
        elif not PLUGIN_NAME_RE.fullmatch(name):
            err(f'{rel}: "name" must be lowercase kebab-case')
        elif name != folder_name:
            err(f'{rel}: frontmatter name "{name}" must match folder "{folder_name}"')
        if not description:
            err(f'{rel}: frontmatter missing "description"')


def main() -> int:
    validate_manifest()
    validate_skills()
    if errors:
        print("Validation failed:", file=sys.stderr)
        for message in errors:
            print(f"- {message}", file=sys.stderr)
        return 1
    print("Validation passed.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
