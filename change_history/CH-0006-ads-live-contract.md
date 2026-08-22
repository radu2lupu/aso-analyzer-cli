# CH-0006: Live Platform API genre + sorting contract

**Date**: 2026-08-22
**Type**: fix

## What changed

Two corrections from an authenticated live probe of
`POST /v1/insights/apps/search-term-popularity/query`:

- Drop `sorting` from the query body (`sorting.order` is rejected:
  Unrecognized property `order`). Rank rows locally by `rankInGenre`.
- Map App Store genres onto the live allow-list (`FOOD_DRINK`,
  `HEALTH_FITNESS`, `PRODUCTIVITY_UTILITIES`, `NEW_PUBLICATION`,
  `PHOTO_VIDEO`, …). `FOOD_AND_DRINK` is invalid.

## Why

The July 2026 preview used `sorting.order` and `PRODUCTIVITY` /
`FOOD_AND_DRINK`-style tokens. The live API (2026-08-22) does not.

## Affects

- `src/ads.rs` (genre map + query body), docs/examples, CLI `--genre` help
- CLI / scoring: derived fallback unchanged; only the Ads request contract
