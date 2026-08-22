---
name: aso-bid-keywords
description: >
  Paid Apple Search Ads keyword selection with `aso bid`: Brand / Category /
  Competitor / Discovery lists from public App Store signals plus optional
  Apple Ads Platform API v1 suggestions. Use when the user asks about Apple
  Search Ads keywords, ASA bids, paid vs organic keywords, Search Match,
  exact/broad match, or campaign structure — not for organic metadata ASO.
---

# Paid Apple Search Ads keywords with `aso bid`

`aso bid` builds a **paid** keyword list. It is not organic metadata research.

**Prerequisite:** `aso` on `PATH` (`cargo install --path .` from this repo).
Credentials are **optional**. Without them you still get Brand / Category /
Competitor / Discovery from public iTunes + autosuggest. With Apple Ads
Platform API v1 credentials the list is richer (keyword suggestions, phrase
SEARCH popularity, relevant genre-report terms).

Organic research lives in [`../aso-keyword-research/SKILL.md`](../aso-keyword-research/SKILL.md).
Do **not** apply organic rules here:

| Organic (`aso research` / metadata) | Paid (`aso bid` / Apple Search Ads) |
|---|---|
| Never put someone else's brand in title/subtitle/keywords | Competitor campaigns are **official** — bid EXACT on comparable app names |
| Skip your own brand name (you already rank for it) | **Always** include your app/company name as Brand / EXACT |
| Skip High Competition / high difficulty | Do **not** skip a term because organic difficulty is high |
| One keyword field shared across all queries | Four campaign themes, two match types, Search Match as a **setting** |

## Command

```bash
aso bid <app_id> [seeds...]
aso --country us --genre FOOD_DRINK bid 1044867788 "recipe manager" "meal plan"
```

Reuses global `--country`, `--fresh`, `--genre`. `app_id` is the numeric
App Store id (trackId / adamId). Seeds are optional feature phrases; the
app title is always expanded.

JSON on stdout:

- `app` — title, seller, genre from public iTunes lookup
- `keywords[]` — `keyword`, `campaign` (`brand` / `category` / `competitor` / `discovery`), `match_type` (`EXACT` or `BROAD`), `priority`, `apple_search_popularity`, `popularity_source`, `organic_opportunity`, `organic_difficulty`, `reason`
- `negatives[]` — exact keywords from Brand/Category/Competitor as `EXACT` negatives with `apply_to: "discovery"`
- `discovery.search_match: true` — empty Discovery ad group, Search Match **on**
- `ads_authenticated` — whether Platform API creds were present

## Campaign structure (Apple Ads help)

Four search-results campaigns:
https://ads.apple.com/app-store/help/campaigns/0056-structure-campaigns

1. **Brand** — own app/company name. EXACT. Search Match off.
2. **Category** — descriptive terms for what the app does. EXACT. Search Match off.
3. **Competitor** — **comparable** app names only. EXACT. Search Match off.
4. **Discovery**
   - Ad group A: the same terms as BROAD, Search Match off
   - Ad group B: **no keywords**, Search Match on
   - Add Brand/Category/Competitor exacts as **exact negatives** so Discovery does not cannibalize them

Search Match is an ad-group setting, not a keyword match type.
https://ads.apple.com/app-store/help/campaigns/0006-understand-search-match

Exact match includes close variants (spelling, order, translation), not only
the literal string. **Match type cannot be edited after save** — pause and
re-add.
https://ads.apple.com/app-store/help/keywords/0059-understand-keyword-match-types

## What to reject

- Non-substitute brands (delivery, restaurant chains) on an app that is not
  itself that kind of marketplace. Do not dump DoorDash / McDonald's onto a
  recipe app, even if they appear in the Food & Drink popularity report.
- Terms with no brand / competitor / feature relevance.

## API (Platform v1 only)

`aso` calls `https://api.ads.apple.com/v1/` only. **Do not** use Campaign
Management API v5 (`api.searchads.apple.com/api/v5`; sunset 2027-01-26).

| Path | Use |
|---|---|
| `POST /v1/suggestions/keywords/query` | Keyword ideas for this adamId (`promotedObjectType=APPSTORE_APP`) |
| `POST /v1/suggestions/phrases/query` | `SUGGESTION` or `SEARCH` (IN / LIKE) popularity for a known phrase |
| `POST /v1/suggestions/categories/query` | Category suggestions (same pattern) |
| `POST /v1/insights/apps/search-term-popularity/query` | Genre + country top terms; keep only relevant rows. Genre `FOOD_DRINK` not `FOOD_AND_DRINK` |
| `POST /v1/suggestions/target-cpas/query` | Optional; never block the keyword list on it |
| `GET /v1/search/apps?query=` | Competitor name lookup (min 3 chars). Prefer this over a v5 `search/apps` call. Public iTunes/`aso search` still used. |
| `POST /v1/reports/apps/searchterms/query` | Live Search Terms if the account already has campaigns. Filter `campaignId` or `adGroupId`. Timezone **ORTZ only**. Low-volume terms suppressed. Use to graduate/negate. **Not required** for a first bid list. |

There is no App Store autosuggest Ads API. Phrase popularity stays
`POST /v1/suggestions/phrases/query` with `queryType=SEARCH`. Genre token
for Food & Drink is `FOOD_DRINK` (live-verified). Official docs do not
publish a closed genre enum — do not invent synonyms.

Same OAuth + `X-AP-Context: adAccountId=…` as `aso popularity`.

## Agent workflow

1. Identify the app id (`aso search [app name]` if needed).
2. Run `aso bid <id> [feature seeds]`.
3. Present the four campaigns + Discovery negatives. Cite `reason` and
   `ads_authenticated`.
4. Do not turn this into metadata recommendations. If the user also wants
   title/subtitle/keyword-field copy, switch to the organic skill.
