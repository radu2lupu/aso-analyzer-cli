# CH-0003: Full Rust rewrite (zero Python)

**Date**: 2026-08-11
**Type**: rewrite

## What changed

Replaced the single-file Python `aso` CLI and `scripts/validate-plugin.py`
with a Rust Cargo package at the repo root (`aso-cli` v0.2.0):

- Binary `aso`: same public subcommands (`research`, `score`, `rank`,
  `suggest`, `search`), global flags (`--country`, `--fresh`, `--limit`,
  `--deep`, `--apps`, `--version`), JSON-on-stdout / progress-on-stderr,
  exit codes 0 / 1 / 130, RespectASO-derived scoring fidelity, and the
  same `~/.cache/aso-cli/` response cache (sha256 URL keys, TTL env vars).
- Binary `validate-plugin`: same Cursor plugin manifest + skill frontmatter
  checks, invoked via `cargo run --bin validate-plugin`.
- Unit tests for scoring/cache helpers without hitting Apple.
- Docs/skill/ARCHITECTURE updated; no `.py` files remain; install path is
  `cargo install --path .`.

## Why

Project owner requirement: no Python anywhere in this repository. Rust is
the preferred replacement for the CLI and the plugin validator.

## Affects

- README, ARCHITECTURE, skills/aso-keyword-research, plugin.json version
- Removes: `aso` (Python), `scripts/validate-plugin.py`
- Adds: `Cargo.toml`, `src/**`, `Cargo.lock`
- CLI / scoring: behavior intentionally equivalent; implementation language changed
