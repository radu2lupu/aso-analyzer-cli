# CH-0005: Apple Ads Platform API search-term popularity

**Date**: 2026-08-15
**Type**: feature

## What changed

Optional integration with the Apple Ads Platform API v1 Search Term
Popularity report (`POST /v1/insights/apps/search-term-popularity/query`).

- New `src/ads.rs`: OAuth2 client-credentials (ES256 JWT from a `.p8`),
  report fetch/parse, term lookup, derived fallback.
- `research` / `score` use Apple's `searchPopularity1to100` when the term
  is in the genre/country report; otherwise keep the existing derived 5–100
  score. Credentials are never required.
- New `aso popularity` command (errors if credentials are missing).
- JSON: `popularity_source` (`apple` | `derived`), `apple_search_popularity`,
  plus 1–5 / genre-rank fields Apple returns.
- CLI/plugin version `0.3.0`.

## Why

Radu asked to use Apple's new Platform API popularity (not the collapsed
v5 `/keywords/targeting` SAP). The July 2026 preview documents a genre
report, not query-any-keyword — look up hits, fall back for the rest.

## Affects

- `src/ads.rs` (new), `src/http.rs` (POST), `src/commands.rs`, `src/main.rs`,
  `src/lib.rs`, README, ARCHITECTURE, skill, plugin.json, Cargo.toml
- CLI / scoring: derived path unchanged; opportunity uses Apple score when
  present
