<p align="center">
  <img src="assets/logo.png" alt="ASO Analyzer" width="180" />
</p>

# aso-analyzer-cli

**App Store keyword research from your terminal. No accounts required.** Optional Apple Ads Platform API credentials unlock official search-term popularity and a richer `aso bid` paid-keyword list; without them, organic scores stay derived and `bid` still runs on public signals.

`aso` tells you which App Store keywords are worth targeting: how much search
demand a keyword has (**popularity**), how hard it is to rank for
(**difficulty**), and whether the trade-off is worth it (**opportunity**).
It works from public Apple endpoints with zero config, outputs JSON, and is
built to be driven by AI agents as well as humans. When Apple Ads credentials
are present, `research` and `score` prefer Apple's official search-term
popularity for terms that appear in the Platform API report.

```console
$ aso research "journal"
```
```json
{
  "seed": "journal",
  "underserved": [
    { "keyword": "journal prompts", "popularity": 40, "popularity_source": "derived",
      "difficulty": 18, "opportunity": 42, "classification": "Sweet Spot",
      "popularity_confidence": "high" }
  ],
  "all": [ "...every scored candidate, sorted by opportunity..." ]
}
```

Written in Rust. No runtime language dependencies — just the `aso` binary.

## Installation

Requires a Rust toolchain ([rustup](https://rustup.rs/)).

```bash
git clone https://github.com/radu2lupu/aso-analyzer-cli.git
cd aso-analyzer-cli
cargo install --path .
aso --version
```

`cargo install --path .` puts `aso` (and `validate-plugin`) in `~/.cargo/bin`.
Ensure that directory is on your `PATH`.

To build without installing:

```bash
cargo build --release
./target/release/aso --version
```

To uninstall: `cargo uninstall aso-cli`, and optionally delete the response
cache at `~/.cache/aso-cli/`.

## Commands

### `aso research "<seed>"` — find keywords worth targeting

The main workflow. Expands a seed keyword through Apple's own autosuggest
(the suggestions the App Store search box shows, which only contains terms
real users type), scores every candidate, and returns them sorted by
opportunity. Keywords classified Sweet Spot, Hidden Gem, or Good Target are
collected in the `underserved` array — that's your shortlist.

```bash
aso research "recipe" --limit 30
aso research "pantry" --deep          # adds a-z prefix expansion + second-hop suggestions
aso --country de research "rezept"    # any storefront, local language works
```

### `aso score "<keyword>" [...]` — score specific keywords

Full analysis of keywords you already have in mind. Multiple keywords come
back sorted by opportunity. Add `--apps` to see the top 10 competing apps
with their rating counts — useful for judging a field with your own eyes.

```bash
aso score "habit tracker" "mood diary" "sleep journal"
aso score "recipe organizer" --apps
aso --genre FOOD_DRINK score "habit tracker"   # pin the Ads report genre
```

### `aso rank <app_id> "<keyword>" [...]` — measure where an app actually ranks

Checks an app's position in the real App Store search results (scraped from
the App Store web page, which mirrors device ranking — the iTunes API's
ordering does not). Run it before a metadata change to baseline, and again
after to measure movement. The numeric app id is in any App Store URL
(`apps.apple.com/us/app/.../id1044867788`) or in `aso search` output.

```bash
aso rank 1044867788 "journal" "gratitude journal" "diary"
```

### `aso suggest "<term>"` — Apple's autosuggest, raw

What the App Store suggests while typing this term, in Apple's own
popularity order. Doubles as a demand check: if a phrase never appears in
autosuggest, real users aren't typing it.

```bash
aso suggest "meal pl"
```

### `aso popularity "<term>" [...]` — official Apple Ads scores

Prints Apple's search-term popularity from the **Apple Ads Platform API v1**
report (`POST /v1/insights/apps/search-term-popularity/query`). This command
**requires** Ads API credentials (see [Apple Ads credentials](#apple-ads-credentials-optional)).
`research` and `score` do not.

This is a genre + country report of Apple's top terms (weekly or monthly),
not a query-any-keyword lookup. Terms that are not in the report come back
with `popularity: null` and a note — `aso` will not invent a score.

```bash
aso popularity "task manager" "to do list"
aso --genre PRODUCTIVITY_UTILITIES --country us popularity "journal"
```

### `aso bid <app_id> [seeds...]` — paid Apple Search Ads keywords

Builds a **paid** keyword list for Apple's four search-results campaigns
(Brand / Category / Competitor / Discovery). This is not organic metadata
research: always include your own app/company name as Brand/EXACT, do not
skip high organic difficulty, and competitor names of **comparable apps**
are in-bounds. Non-substitute brands (delivery, restaurant chains) are
rejected for a typical category app.

Works **without** Ads credentials (public iTunes lookup + autosuggest +
search). With Platform API v1 credentials, `aso` also pulls keyword
suggestions, phrase SEARCH popularity, `GET /v1/search/apps` competitor
names, and relevant genre-report terms. If the account already has
campaigns, it may read live Search Terms
(`POST /v1/reports/apps/searchterms/query`, timezone ORTZ) to graduate or
negate — that report is not required for a first bid list. It never calls
Campaign Management API v5. There is no Ads autosuggest API.

```bash
aso bid 1044867788
aso --genre FOOD_DRINK bid 1044867788 "recipe manager" "meal plan"
```

JSON includes `keywords` (EXACT for Brand/Category/Competitor, plus the
same terms as Discovery/BROAD), `negatives` (those exacts applied to
Discovery), `discovery.search_match: true` (empty Search Match ad group),
and `ads_authenticated`. Search Match is a setting, not a match type.
Exact includes close variants; match type cannot be edited after save.

See [`skills/aso-bid-keywords/SKILL.md`](skills/aso-bid-keywords/SKILL.md).

### `aso search "<term>"` — raw competitor data

The apps competing for a term with ratings, stars, release dates, and
sellers. This is the raw input every score is computed from.

```bash
aso search "pantry tracker" --limit 25
```

## How to interpret the numbers

| Field | Range | Meaning |
|---|---|---|
| `popularity` | 5–100 (derived) or 1–100 (Apple) | Search demand used for opportunity. Derived from public iTunes data, **or** Apple's `searchPopularity1to100` when Ads credentials are set and the term appears in the Platform API report. |
| `popularity_source` | `apple` / `derived` | Where `popularity` came from. |
| `apple_search_popularity` | 1–100 or null | Official Apple 1–100 score when present. Extra Apple fields (`apple_search_popularity_1_to_5`, `apple_search_popularity_in_genre`, `apple_rank_in_genre`, `apple_genre`, `apple_report_period`) are included on Apple hits. |
| `difficulty` | 1–100 | How hard it is to rank top-10 **if you target the exact phrase** in your title/subtitle. Under 30 is easy, 30–50 doable for a small app, 50–65 needs real traction, over 65 is dominated by established players. |
| `opportunity` | 0–100 | Popularity gated by difficulty. **Sort by this.** High popularity is worthless behind difficulty 80; this number encodes the trade-off. |
| `classification` | label | `Sweet Spot` (high demand, low competition — the target), `Hidden Gem` (modest demand, minimal competition), `Good Target`, `Moderate`, `High Competition`, `Low Volume`, `Avoid`. |
| `est_daily_searches` | count | Popularity mapped to a rough US-storefront daily-search figure. Treat as an index, not a measurement — and only compare within one storefront. |
| `popularity_confidence` | high/medium/low | `high` when `popularity_source` is `apple`, or when the exact term appears in autosuggest. `low` = derived popularity may be inflated by Apple backfilling results with big apps from broader terms — trust the difficulty number, distrust the popularity number. |
| `autosuggest_rank` | 1–n or null | Position of the exact term in Apple's suggestions when typed in full. |

`difficulty_breakdown` exposes the seven sub-scores (rating volume, review
velocity, dominant players, rating quality, market age, publisher diversity,
title relevance) plus `is_brand_keyword` (true means the #1 app's publisher
owns this term — "spotify" is not an opportunity no matter what the numbers
say) and `override` (set when a correction fired, see below).

### A worked example

```
pantry tracker   pop 76  diff 40  opp 57  Sweet Spot   conf: high
recipe           pop 96  diff 78  opp 37  High Competition
recipe import    pop 50  diff 45  opp 40  Moderate
```

"pantry tracker" has strong demand and the current top-10 includes apps with
double-digit rating counts: target it. "recipe" has enormous demand but the
field is owned by apps with hundreds of thousands of ratings: skip it.
"recipe import" is real (autosuggest confirms users type it) but modest:
worth a slot in your keyword field, not your title.

## How it works

There are two ways ASO tools get these numbers:

1. **Apple Ads (official).** The rearchitected **Apple Ads Platform API v1**
   (preview: [July 2026 guide](https://ads.apple.com/adsdam/app-store/us/en_us/documents/api-preview-guide.pdf);
   Campaign Management API v5 sunsets 2027-01-26) exposes a dedicated
   **Search Term Popularity** report. This is **not** the old v5
   `/keywords/targeting` Search Ads Popularity (SAP) integer that collapsed
   in October 2025 (most US keywords pinned to 5). `aso` never calls that
   v5 targeting endpoint.

2. **Derived scores from public data.** Estimate demand and competition from
   what public search results reveal: who ranks for a term, how many ratings
   they have, how many titles target it, how old and diverse the field is.

`aso` implements approach 2 by default (no accounts), following the scoring
methodology published by the open-source
[RespectASO](https://github.com/respectlytics/respectaso) project (this is an
independent reimplementation, with thanks). When Platform API credentials
are present, approach 1 is used **for terms that appear in the report**;
everything else stays on the derived score.

**Data sources:**

| Endpoint | Auth | Used for |
|---|---|---|
| `itunes.apple.com/search` | none | competitor data per keyword |
| App Store autosuggest (`MZSearchHints` + storefront header) | none | keyword expansion + the confidence cross-check |
| `apps.apple.com/{cc}/iphone/search` embedded JSON | none | true ranking order for `rank` |
| `POST https://api.ads.apple.com/v1/insights/apps/search-term-popularity/query` | optional Apple Ads OAuth2 | official search-term popularity when the term is in Apple's genre/country report |
| `POST https://api.ads.apple.com/v1/suggestions/keywords/query` (and phrases / categories / target-cpas) | optional Apple Ads OAuth2 | paid keyword ideas and phrase SEARCH popularity for `aso bid` |

**Popularity (5–100)** is built from six signals: result count, leader
strength (log-scaled ratings of the strongest top-half app), title-match
density, market depth (median ratings), a word-count specificity penalty,
and an exact-phrase bonus, with dampening for small samples and for
backfilled results.

**Difficulty (1–100)** is seven weighted factors: median rating volume (30%),
dominant players (20%), and 10% each for review velocity, rating quality,
market age, publisher diversity, and title relevance. Post-processing then
corrects for Apple's habit of padding thin results with big apps from broader
terms: a small-result-set cap, a weak-leader cap (if the #1 app has under
1,000 ratings the keyword is objectively winnable), a backfill discount, and
brand-keyword detection.

**Opportunity (0–100)** is log-normalized estimated demand multiplied by a
quadratic difficulty gate, so difficulty hurts a little at 30 and brutally at
80. When `popularity_source` is `apple`, opportunity and classification use
Apple's 1–100 score.

## Apple Ads credentials (optional)

`research` and `score` never require an account. If these environment
variables are set, `aso` fetches the Platform API Search Term Popularity
report for the keyword's genre (inferred from iTunes results, or `--genre`)
and country, then looks the term up. Misses stay on the derived score.

| Variable | Required | Meaning |
|---|---|---|
| `APPLE_ADS_CLIENT_ID` | yes | Client ID shown after you upload a public key |
| `APPLE_ADS_TEAM_ID` | yes | Team ID from the same screen |
| `APPLE_ADS_KEY_ID` | yes | Key ID from the same screen |
| `APPLE_ADS_PRIVATE_KEY` | yes* | PEM contents of the `.p8` private key, or a path to that file |
| `APPLE_ADS_PRIVATE_KEY_PATH` | yes* | Path to the `.p8` (used if `APPLE_ADS_PRIVATE_KEY` is unset) |
| `APPLE_ADS_AD_ACCOUNT_ID` | yes* | Platform API ad account id (`X-AP-Context: adAccountId=…`) |
| `APPLE_ADS_ORG_ID` | yes* | Accepted as a fallback; in the Platform API, v5 `orgId` **is** `adAccountId` |

\* One of `APPLE_ADS_PRIVATE_KEY` / `APPLE_ADS_PRIVATE_KEY_PATH`, and one of
`APPLE_ADS_AD_ACCOUNT_ID` / `APPLE_ADS_ORG_ID`.

**Create an API key** (same flow as Campaign Management API v5 — the Platform
API preview states authentication is unchanged):

1. Sign in to [Apple Ads](https://ads.apple.com) with a user that has the API
   role (invite one under **User Management** if needed).
2. Generate an ES256 / P-256 key pair on your machine (PKCS#8 `.p8`).
3. Sign in as that API user → **Account Settings → API** → paste the public
   key → **Generate API Client**.
4. Copy Client ID, Team ID, and Key ID. Keep the private `.p8` off git and
   out of chat logs.

Auth is OAuth2 client-credentials: `aso` signs an ES256 JWT and exchanges it
at `https://appleid.apple.com/auth/oauth2/token` (`scope=searchadsorg`), then
calls the Platform API with `Authorization: Bearer …` and
`X-AP-Context: adAccountId=…`. Tokens are process-local (1 hour). Report
responses use the same `~/.cache/aso-cli/` disk cache as other Apple calls.

**What the report is.** Apple's documented endpoint is a **top-terms report
for a genre + country**, with weekly (`WEEKLY_SUN_SAT`) or monthly
granularity. Response fields mapped by `aso`:

| Apple field | `aso` JSON |
|---|---|
| `searchPopularity1to100` | `popularity` (when source is apple) and `apple_search_popularity` |
| `searchPopularity1to5` | `apple_search_popularity_1_to_5` |
| `searchPopularityInGenre` | `apple_search_popularity_in_genre` |
| `rankInGenre` | `apple_rank_in_genre` |
| `genre` / `week` (or `month`) | `apple_genre` / `apple_report_period` |

There is no query-any-keyword popularity method in the July 2026 preview.
Long-tail terms that are not in the report keep `popularity_source: "derived"`.

**Live contract as of 2026-08-22.** Authenticated calls succeed. Two
corrections vs the July 2026 preview: omit `sorting` (`sorting.order` is
rejected — `Unrecognized property 'order'`), and use the live genre
allow-list (`FOOD_DRINK`, `HEALTH_FITNESS`, `PRODUCTIVITY_UTILITIES`,
`NEW_PUBLICATION`, `PHOTO_VIDEO`, …). App Store names are mapped
(`Food & Drink` → `FOOD_DRINK`, `Productivity`/`Utilities` →
`PRODUCTIVITY_UTILITIES`). If Apple later 404s the path, `research` /
`score` fall back to derived scores and `aso popularity` prints the HTTP
error.

Do not scrape `app-ads.apple.com` cookies. Official API + credentials only.

## Honest limitations

- **Estimates, not measurements** (derived mode). Use the scores to order
  keywords and make targeting decisions, not to forecast downloads. Official
  Apple scores are still a relative popularity index, not raw search counts.
- **Compound keywords with a giant head term** ("recipe X", "photo X") can
  read 10–15 popularity points hot, because the big apps Apple backfills
  into results partially count as demand evidence. The
  `popularity_confidence` field exists to catch this — check it.
- **Difficulty assumes you target the exact phrase.** It answers "can I get
  indexed and into the top 10", not "can I take the #1 spot from an app with
  238k ratings". Tools that report occupant strength (how strong the apps
  currently in the results are) will read higher than `aso` on backfilled
  keywords; both views are valid, they answer different questions.
- **Cross-country comparisons:** popularity is calibrated within a
  storefront. Compare keywords inside one country, not a keyword across
  countries.
- **Apple Ads report coverage.** The Platform API search-term popularity
  endpoint is Apple's top-term list per genre/country, not query-any-keyword.
  Terms missing from the report keep the derived score.

## For AI agents

Everything is JSON on stdout; progress and errors go to stderr. Exit code 0
on success, 1 on network/rate-limit failure, 130 on interrupt.

Agent Skills ship at
[`skills/aso-keyword-research/`](skills/aso-keyword-research/SKILL.md)
(organic metadata) and
[`skills/aso-bid-keywords/`](skills/aso-bid-keywords/SKILL.md) (paid Apple
Search Ads). They drive this CLI — **`aso` must be on your `PATH`** (see
[Installation](#installation) above).

### Cursor plugin

This repository is a single [Cursor Plugin](https://cursor.com/docs/plugins)
(manifest at [`.cursor-plugin/plugin.json`](.cursor-plugin/plugin.json)). It
exposes the ASO keyword-research skill only — there is no MCP server (the
tool is a local CLI).

**Install locally while developing / before marketplace listing:**

```bash
# from a clone of this repo (with aso already on PATH)
mkdir -p ~/.cursor/plugins/local
ln -s "$PWD" ~/.cursor/plugins/local/aso-analyzer
# then restart Cursor, or run: Developer: Reload Window
```

Verify the skill appears under **Customize → Skills**, then ask the agent
something like "find underserved App Store keywords around meditation".

Validate the plugin layout anytime:

```bash
cargo run --bin validate-plugin
# or, after cargo install --path .:
validate-plugin
```

To publish to the [Cursor Marketplace](https://cursor.com/marketplace), submit
the repository at [cursor.com/marketplace/publish](https://cursor.com/marketplace/publish).

### Claude Code

```bash
mkdir -p ~/.claude/skills
cp -r skills/aso-keyword-research ~/.claude/skills/aso-keyword-research
cp -r skills/aso-bid-keywords ~/.claude/skills/aso-bid-keywords
```

(The old [`skill/`](skill/SKILL.md) path is a thin pointer to the canonical
skill above.)

Then ask your agent things like "find underserved App Store keywords around
meditation" and it will drive the CLI itself.

## Rate limits and caching

Apple's search API allows roughly 20 requests/minute per IP, so uncached
keyword scores are spaced ~3 seconds apart: a 30-keyword research run takes
about 90 seconds cold. Every response is cached for 24 hours in
`~/.cache/aso-cli/` (override with `ASO_CACHE_DIR` / `ASO_CACHE_TTL`), so
re-runs and overlapping research are instant. `--fresh` bypasses the cache
when you need today's data.

## Development

```bash
cargo build
cargo test
cargo run --bin aso -- score "journal"
cargo run --bin validate-plugin
```

## License

[AGPL-3.0](LICENSE). The scoring methodology follows RespectASO (AGPL-3.0);
this project keeps the same license.
