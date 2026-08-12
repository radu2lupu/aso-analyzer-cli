# CH-0004: Cursor marketplace plugin logo

**Date**: 2026-08-12
**Type**: packaging

## What changed

Added marketplace plugin logo at `assets/logo.png` and referenced it from
`.cursor-plugin/plugin.json` via relative path `"logo": "assets/logo.png"`.
Bumped plugin manifest version `0.2.0` → `0.2.1`.

## Why

Cursor Marketplace listings expect a plugin logo path in `plugin.json` so the
package displays a recognizable icon in the marketplace UI.

## Affects

- `.cursor-plugin/plugin.json` (logo field + patch version)
- `assets/logo.png` (new)
- CLI / scoring: unchanged
