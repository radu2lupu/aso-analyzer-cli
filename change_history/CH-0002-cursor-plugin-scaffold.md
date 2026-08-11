# CH-0002: Cursor Marketplace plugin scaffold

**Date**: 2026-08-11
**Type**: packaging

## What changed

Scaffolded this repository as a single Cursor Plugin at the repo root:
`.cursor-plugin/plugin.json` (name `aso-analyzer`, AGPL-3.0, v0.1.0), skill
relocated to `skills/aso-keyword-research/SKILL.md`, thin pointer left at
`skill/SKILL.md` for Claude Code, README Cursor plugin install docs, and
`scripts/validate-plugin.py` for manifest/frontmatter checks. No MCP server
(skills-only; local CLI prerequisite).

## Why

Cursor Marketplace / local plugin install needs the conventional
`.cursor-plugin/plugin.json` + `skills/<name>/SKILL.md` layout. Single-plugin
at root matches the official template guidance for repos that are already
the product.

## Affects

- README: Cursor plugin section + Claude Code path update
- skill/: pointer only; canonical content under skills/
- CLI / scoring: unchanged
