# CH-0008: Optional Platform v1 search/apps + live search terms

**Date**: 2026-08-22
**Type**: feature

## What changed

`aso bid` may now use two more **Platform API v1** reads when Ads
credentials are present. Neither is required for a first keyword list.

- `GET https://api.ads.apple.com/v1/search/apps?query=` (min 3 chars) for
  competitor name lookup, alongside existing public iTunes search.
- `POST https://api.ads.apple.com/v1/reports/apps/searchterms/query`
  (timezone `ORTZ` only; filter `campaignId` / `adGroupId`) to graduate or
  negate live queries. Campaign ids come from `POST /v1/campaigns/query`
  for this adamId. Empty/failure is ignored (no campaigns yet).
- Still no Campaign Management API v5. Phrase popularity remains
  `POST /v1/suggestions/phrases/query` SEARCH. Genre token `FOOD_DRINK`
  unchanged (docs have no closed enum).

## Why

Official Platform API v1 docs (2026-08-22) document these paths for
competitor lookup and Search Match / broad-match mining.

## Affects

- `src/ads.rs` (GET transport, parsers, client methods), `src/bid.rs`
- skill / README
