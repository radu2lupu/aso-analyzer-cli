# CH-0007: `aso bid` — paid Apple Search Ads keywords (Platform API v1)

**Date**: 2026-08-22
**Type**: feature

## What changed

New `aso bid <app_id> [seeds...]` command that builds a paid Apple Search
Ads keyword list using Apple's four-campaign structure (Brand / Category /
Competitor / Discovery).

- Public path (no creds): iTunes lookup + autosuggest + category search,
  then classify / reject.
- Authenticated path: extend the existing `api.ads.apple.com/v1` client
  with `POST /v1/suggestions/keywords|phrases|categories|target-cpas/query`.
  Phrase SEARCH fills missing popularity. Genre popularity terms are kept
  only when relevant. Target CPA is optional and never blocks the list.
- No Campaign Management API v5 (`api.searchads.apple.com`) calls.
- Organic `research` / `score` / `rank` / `suggest` / `search` unchanged
  except wiring `bid` beside them.
- New skill `skills/aso-bid-keywords/SKILL.md`. CLI / README / ROADMAP
  updated. Unit tests for classify / reject and suggestion request bodies.

## Why

Paid Brand must include the app's own name; organic "never target brand
in metadata" does not apply. Competitor campaigns are official. Discovery
is BROAD copies + Search Match on an empty ad group, with exact negatives.

## Affects

- `src/ads.rs`, `src/apple.rs` (lookup), `src/bid.rs` (new), `src/main.rs`,
  `src/lib.rs`, docs, plugin version `0.4.0`
- CLI: new subcommand only; existing organic commands unchanged
