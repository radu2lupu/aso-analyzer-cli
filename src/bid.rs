//! Paid Apple Search Ads keyword selection (`aso bid`).
//!
//! Organic research answers "which phrases should I put in metadata?"
//! Paid Brand/Category/Competitor/Discovery answers "which queries should I
//! bid on?" — including the app's own name. Apple's documented search-results
//! structure is four campaigns:
//! <https://ads.apple.com/app-store/help/campaigns/0056-structure-campaigns>
//!
//! Brand, Category, Competitor: EXACT match, Search Match off.
//! Discovery: the same terms as BROAD (Search Match off) plus an empty ad
//! group with Search Match on. Exact keywords from 1–3 become exact negatives
//! on Discovery. Search Match is an ad-group setting, not a match type.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use crate::ads::{
    infer_genre, normalize_genre, normalize_term, AdsClient, LiveSearchTerm, SuggestionTerm,
    TargetCpaSuggestion,
};
use crate::apple::{lookup_app, search_apps, suggestions, App, AppLookup};
use crate::commands::{analyze_keyword, AnalyzeOptions};
use crate::http::{HttpClient, HttpError};

const STOPWORDS: &[&str] = &[
    "a", "an", "and", "app", "apps", "for", "free", "in", "lite", "mobile", "of", "official",
    "on", "or", "plus", "pro", "the", "to", "with", "your", "my",
];

const LEGAL_SUFFIXES: &[&str] = &[
    "llc", "inc", "ltd", "gmbh", "corp", "corporation", "co", "limited", "company", "plc",
    "incorporated", "software", "studio", "studios", "labs",
];

/// Delivery / restaurant / grocery brands that are not substitutes for a
/// typical category app (e.g. a recipe manager). Not applied when the subject
/// app itself is in that marketplace.
const NON_SUBSTITUTE_BRANDS: &[&str] = &[
    "doordash",
    "door dash",
    "uber eats",
    "ubereats",
    "grubhub",
    "grub hub",
    "instacart",
    "postmates",
    "deliveroo",
    "just eat",
    "justeat",
    "wolt",
    "seamless",
    "caviar",
    "gopuff",
    "mcdonalds",
    "mcdonald",
    "starbucks",
    "chipotle",
    "dunkin",
    "dunkin donuts",
    "taco bell",
    "tacobell",
    "kfc",
    "burger king",
    "wendys",
    "wendy",
    "subway",
    "pizza hut",
    "pizzahut",
    "dominos",
    "domino",
    "chick fil a",
    "chickfila",
    "popeyes",
    "panera",
    "five guys",
    "sonic",
    "arbys",
    "dairy queen",
    "little caesars",
    "papa johns",
    "wingstop",
    "sweetgreen",
    "walmart",
    "amazon fresh",
    "whole foods",
    "kroger",
];

const MARKETPLACE_SIGNALS: &[&str] = &[
    "food delivery",
    "restaurant delivery",
    "order food",
    "order ahead",
    "takeout",
    "take out",
    "dashers",
    "delivery driver",
];

const MAX_SCORED: usize = 36;
const SUGGEST_SEED_CAP: usize = 8;
const COMPETITOR_SEARCH_LIMIT: u32 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BidCampaign {
    Brand,
    Category,
    Competitor,
}

impl BidCampaign {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Brand => "brand",
            Self::Category => "category",
            Self::Competitor => "competitor",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassifyResult {
    Keep {
        campaign: BidCampaign,
        reason: String,
    },
    Reject {
        reason: String,
    },
}

#[derive(Debug, Clone)]
pub struct BidProfile {
    pub title: String,
    pub seller: String,
    pub genre: String,
    pub description: String,
    pub brand_phrases: Vec<String>,
    pub brand_tokens: HashSet<String>,
    pub competitor_phrases: Vec<String>,
    pub feature_tokens: HashSet<String>,
    pub organic_suggested: HashSet<String>,
    pub subject_is_marketplace: bool,
}

pub fn fold_key(s: &str) -> String {
    let stripped: String = s
        .chars()
        .map(|c| match c {
            '\'' | '’' | '`' => '\0',
            _ => c,
        })
        .filter(|c| *c != '\0')
        .collect();
    normalize_term(&stripped)
}

fn is_stopword(tok: &str) -> bool {
    STOPWORDS.contains(&tok)
}

fn tokens(s: &str) -> Vec<String> {
    fold_key(s)
        .split_whitespace()
        .filter(|t| t.chars().any(|c| c.is_ascii_alphanumeric()))
        .map(|t| t.to_string())
        .collect()
}

fn distinctive_tokens(s: &str) -> Vec<String> {
    tokens(s)
        .into_iter()
        .filter(|t| !is_stopword(t) && !LEGAL_SUFFIXES.contains(&t.as_str()) && t.len() >= 2)
        .collect()
}

fn phrase_in_list(keyword: &str, phrases: &[String]) -> bool {
    let n = fold_key(keyword);
    phrases.iter().any(|p| fold_key(p) == n)
}

fn matches_non_substitute(keyword: &str) -> Option<&'static str> {
    let n = fold_key(keyword);
    let n_tokens: Vec<&str> = n.split_whitespace().collect();
    for brand in NON_SUBSTITUTE_BRANDS {
        let b = fold_key(brand);
        if n == b {
            return Some(brand);
        }
        if n.starts_with(&format!("{b} ")) || n.ends_with(&format!(" {b}")) || n.contains(&format!(" {b} "))
        {
            return Some(brand);
        }
        let b_tokens: Vec<&str> = b.split_whitespace().collect();
        if b_tokens.len() == 1 && n_tokens.iter().any(|t| *t == b_tokens[0]) {
            return Some(brand);
        }
    }
    None
}

pub fn subject_is_marketplace(title: &str, seller: &str, description: &str) -> bool {
    if matches_non_substitute(title).is_some() || matches_non_substitute(seller).is_some() {
        return true;
    }
    let blob = fold_key(&format!("{title} {seller} {description}"));
    MARKETPLACE_SIGNALS.iter().any(|s| blob.contains(&fold_key(s)))
}

pub fn brand_phrases(title: &str, seller: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |s: String| {
        let n = fold_key(&s);
        if !n.is_empty() && seen.insert(n.clone()) {
            out.push(n);
        }
    };
    push(title.to_string());
    let title_dist = distinctive_tokens(title);
    if let Some(first) = title_dist.first() {
        push(first.clone());
    }
    if title_dist.len() >= 2 {
        push(title_dist[..2].join(" "));
    }
    let seller_dist = distinctive_tokens(seller);
    if let Some(first) = seller_dist.first() {
        push(first.clone());
    }
    if seller_dist.len() >= 2 {
        push(seller_dist[..2].join(" "));
    }
    out
}

pub fn is_comparable_competitor(subject: &App, other: &App, subject_marketplace: bool) -> bool {
    if other.id.is_some() && other.id == subject.id {
        return false;
    }
    if fold_key(&other.title) == fold_key(&subject.title) {
        return false;
    }
    if !subject.genre.is_empty() && !other.genre.is_empty() {
        if normalize_genre(&other.genre) != normalize_genre(&subject.genre) {
            return false;
        }
    }
    if !subject_marketplace {
        if matches_non_substitute(&other.title).is_some() {
            return false;
        }
    }
    true
}

pub fn build_profile(
    lookup: &AppLookup,
    competitors: &[App],
    organic_suggested: HashSet<String>,
    extra_feature_seeds: &[String],
) -> BidProfile {
    let app = &lookup.app;
    let marketplace = subject_is_marketplace(&app.title, &app.seller, &lookup.description);
    let brand = brand_phrases(&app.title, &app.seller);
    // Only the distinctive name tokens (first title token + seller), not
    // generic words from the rest of the title ("recipe", "manager").
    let mut brand_tokens: HashSet<String> = HashSet::new();
    if let Some(t) = distinctive_tokens(&app.title).first() {
        brand_tokens.insert(t.clone());
    }
    for t in distinctive_tokens(&app.seller) {
        brand_tokens.insert(t);
    }

    let subject_generic: HashSet<String> = distinctive_tokens(&app.title)
        .into_iter()
        .skip(1)
        .collect();
    let mut competitor_phrases = Vec::new();
    let mut seen_comp = HashSet::new();
    for other in competitors {
        if !is_comparable_competitor(app, other, marketplace) {
            continue;
        }
        let full = fold_key(&other.title);
        if seen_comp.insert(full.clone()) {
            competitor_phrases.push(full);
        }
        if let Some(first) = distinctive_tokens(&other.title).first() {
            // Don't steal generic category words ("recipe") as competitor names.
            if !subject_generic.contains(first)
                && !brand_tokens.contains(first)
                && first.len() >= 4
                && seen_comp.insert(first.clone())
            {
                competitor_phrases.push(first.clone());
            }
        }
    }

    let mut feature_tokens: HashSet<String> = HashSet::new();
    for src in [
        app.title.as_str(),
        lookup.description.as_str(),
    ] {
        for t in distinctive_tokens(src) {
            if t.len() >= 3 {
                feature_tokens.insert(t);
            }
        }
    }
    for seed in extra_feature_seeds {
        for t in distinctive_tokens(seed) {
            feature_tokens.insert(t);
        }
    }
    for s in &organic_suggested {
        for t in distinctive_tokens(s) {
            feature_tokens.insert(t);
        }
    }

    BidProfile {
        title: app.title.clone(),
        seller: app.seller.clone(),
        genre: app.genre.clone(),
        description: lookup.description.clone(),
        brand_phrases: brand,
        brand_tokens,
        competitor_phrases,
        feature_tokens,
        organic_suggested,
        subject_is_marketplace: marketplace,
    }
}

/// Classify a paid-search candidate. Own brand always wins. Organic
/// "never target brand in metadata" does **not** apply to paid Brand.
pub fn classify_bid_keyword(keyword: &str, profile: &BidProfile) -> ClassifyResult {
    let n = fold_key(keyword);
    if n.is_empty() {
        return ClassifyResult::Reject {
            reason: "empty keyword".into(),
        };
    }
    let kw_tokens: Vec<String> = tokens(&n);
    if kw_tokens.is_empty() {
        return ClassifyResult::Reject {
            reason: "no usable tokens".into(),
        };
    }

    if phrase_in_list(&n, &profile.brand_phrases)
        || profile.brand_tokens.contains(&n)
        || (kw_tokens.len() == 1 && profile.brand_tokens.contains(&kw_tokens[0]))
    {
        return ClassifyResult::Keep {
            campaign: BidCampaign::Brand,
            reason: format!(
                "own app/company name ({}); paid Brand uses EXACT with Search Match off",
                profile.title
            ),
        };
    }

    if !profile.subject_is_marketplace {
        if let Some(brand) = matches_non_substitute(&n) {
            return ClassifyResult::Reject {
                reason: format!("non-substitute brand ({brand}); not a comparable app"),
            };
        }
    }

    if phrase_in_list(&n, &profile.competitor_phrases) {
        return ClassifyResult::Keep {
            campaign: BidCampaign::Competitor,
            reason: "comparable app name in the same genre; Competitor campaigns are official"
                .into(),
        };
    }

    let suggested = profile.organic_suggested.iter().any(|s| fold_key(s) == n);
    let overlap = kw_tokens
        .iter()
        .filter(|t| !is_stopword(t) && profile.feature_tokens.contains(*t))
        .count();
    let content_tokens = kw_tokens.iter().filter(|t| !is_stopword(t)).count().max(1);
    let relevant = suggested || overlap > 0;

    if relevant {
        return ClassifyResult::Keep {
            campaign: BidCampaign::Category,
            reason: if suggested {
                "descriptive term from App Store autosuggest / feature seeds".into()
            } else {
                format!(
                    "descriptive term overlapping this app's features ({overlap}/{content_tokens} tokens)"
                )
            },
        };
    }

    ClassifyResult::Reject {
        reason: "not brand, not a comparable competitor, and not relevant to this app".into(),
    }
}

fn add_candidate(seen: &mut HashSet<String>, out: &mut Vec<String>, term: &str) {
    let n = fold_key(term);
    if n.is_empty() || n.len() > 80 {
        return;
    }
    if seen.insert(n.clone()) {
        out.push(n);
    }
}

fn feature_seeds(title: &str, user_seeds: &[String]) -> Vec<String> {
    let mut seeds = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |s: String| {
        let n = fold_key(&s);
        if !n.is_empty() && seen.insert(n.clone()) {
            seeds.push(n);
        }
    };
    push(title.to_string());
    let dist = distinctive_tokens(title);
    if dist.len() >= 2 {
        push(dist[1..].join(" "));
    }
    for t in dist.iter().skip(1).take(2) {
        push(t.clone());
    }
    for s in user_seeds {
        push(s.clone());
    }
    seeds.truncate(SUGGEST_SEED_CAP);
    seeds
}

pub fn cmd_bid(
    client: &HttpClient,
    ads: Option<&AdsClient>,
    app_id: i64,
    seeds: &[String],
    country: &str,
    genre: Option<&str>,
) -> Result<Value, HttpError> {
    eprintln!("resolving app {app_id} via iTunes lookup...");
    let lookup = lookup_app(client, app_id, country)?;
    let app = &lookup.app;
    let genre = genre
        .map(normalize_genre)
        .filter(|g| !g.is_empty())
        .or_else(|| {
            if app.genre.trim().is_empty() {
                None
            } else {
                let g = normalize_genre(&app.genre);
                crate::ads::is_platform_genre(&g).then_some(g)
            }
        })
        .or_else(|| infer_genre(std::slice::from_ref(app)))
        .unwrap_or_else(|| normalize_genre(&app.genre));

    let ads_authenticated = ads.is_some();
    let seeds = feature_seeds(&app.title, seeds);

    eprintln!("expanding {} seed(s) via App Store autosuggest...", seeds.len());
    let mut organic_suggested = HashSet::new();
    let mut candidates: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for seed in &seeds {
        add_candidate(&mut seen, &mut candidates, seed);
        match suggestions(client, seed, country) {
            Ok(terms) => {
                for t in terms {
                    organic_suggested.insert(fold_key(&t));
                    add_candidate(&mut seen, &mut candidates, &t);
                }
            }
            Err(e) => eprintln!("  suggest '{seed}' skipped ({e})"),
        }
    }

    eprintln!("searching category seeds for comparable apps...");
    let mut competitors = Vec::new();
    let mut seen_comp_ids = HashSet::new();
    let category_seeds: Vec<String> = seeds
        .iter()
        .filter(|s| !brand_phrases(&app.title, &app.seller).iter().any(|b| b == *s))
        .cloned()
        .take(3)
        .collect();
    let search_seeds = if category_seeds.is_empty() {
        seeds.iter().take(2).cloned().collect()
    } else {
        category_seeds
    };
    for seed in &search_seeds {
        match search_apps(client, seed, country, COMPETITOR_SEARCH_LIMIT) {
            Ok(apps) => {
                for other in apps {
                    let key = other.id.unwrap_or_else(|| other.title.len() as i64);
                    if seen_comp_ids.insert(key) {
                        competitors.push(other);
                    }
                }
            }
            Err(e) => eprintln!("  search '{seed}' skipped ({e})"),
        }
    }
    if let Some(ads) = ads {
        eprintln!("looking up competitor names via Platform API GET /v1/search/apps...");
        for seed in &search_seeds {
            if seed.chars().count() < 3 {
                continue;
            }
            match ads.search_catalog_apps(client, seed, country) {
                Ok(apps) => {
                    for cat in apps {
                        let other = cat.to_app();
                        let key = other.id.unwrap_or_else(|| other.title.len() as i64);
                        if seen_comp_ids.insert(key) {
                            competitors.push(other);
                        }
                    }
                }
                Err(e) => eprintln!("  ads search/apps '{seed}' skipped ({e})"),
            }
        }
    }

    let marketplace = subject_is_marketplace(&app.title, &app.seller, &lookup.description);
    let comparable: Vec<App> = competitors
        .iter()
        .filter(|o| is_comparable_competitor(app, o, marketplace))
        .cloned()
        .collect();
    for other in &comparable {
        add_candidate(&mut seen, &mut candidates, &other.title);
        if let Some(first) = distinctive_tokens(&other.title).first() {
            add_candidate(&mut seen, &mut candidates, first);
        }
    }

    let mut suggestion_pop: HashMap<String, i32> = HashMap::new();
    let mut target_cpa: Option<TargetCpaSuggestion> = None;
    let mut live_terms: Vec<LiveSearchTerm> = Vec::new();
    if let Some(ads) = ads {
        eprintln!("fetching Apple Ads Platform API v1 keyword suggestions...");
        match ads.suggest_keywords(client, app_id, country, &seeds) {
            Ok(rows) => merge_suggestion_terms(&mut seen, &mut candidates, &mut suggestion_pop, rows),
            Err(e) => eprintln!("  keyword suggestions unavailable ({e})"),
        }
        match ads.suggest_phrases(client, app_id) {
            Ok(rows) => merge_suggestion_terms(&mut seen, &mut candidates, &mut suggestion_pop, rows),
            Err(e) => eprintln!("  phrase suggestions unavailable ({e})"),
        }
        match ads.suggest_categories(client, app_id) {
            Ok(rows) => {
                for row in rows {
                    eprintln!("  ads category suggestion: {}", row.text);
                }
            }
            Err(e) => eprintln!("  category suggestions unavailable ({e})"),
        }
        match ads.suggest_target_cpa(client, app_id, country) {
            Ok(v) => target_cpa = v,
            Err(e) => eprintln!("  target CPA suggestion skipped ({e})"),
        }
        match ads.report_rows(client, country, &genre) {
            Ok(rows) => {
                for row in rows.into_iter().take(80) {
                    add_candidate(&mut seen, &mut candidates, &row.search_term);
                    suggestion_pop
                        .entry(fold_key(&row.search_term))
                        .or_insert(row.search_popularity_1_to_100);
                }
            }
            Err(e) => eprintln!("  search-term popularity report unavailable ({e})"),
        }
        // Optional: live Search Terms from existing campaigns. Empty/failure is
        // fine — Oh A Potato may have no search-results campaigns yet.
        match ads.live_search_terms_for_app(client, app_id) {
            Ok(rows) => {
                if rows.is_empty() {
                    eprintln!("  no live search-term rows (no campaigns or low volume)");
                } else {
                    eprintln!("  {} live search term(s) for graduate/negate", rows.len());
                }
                for row in &rows {
                    add_candidate(&mut seen, &mut candidates, &row.search_term);
                }
                live_terms = rows;
            }
            Err(e) => eprintln!("  live searchterms report skipped ({e})"),
        }
    }

    let profile = build_profile(&lookup, &comparable, organic_suggested, &seeds);
    for phrase in &profile.brand_phrases {
        add_candidate(&mut seen, &mut candidates, phrase);
    }

    let mut classified: Vec<(String, BidCampaign, String)> = Vec::new();
    for kw in &candidates {
        match classify_bid_keyword(kw, &profile) {
            ClassifyResult::Keep { campaign, reason } => {
                classified.push((kw.clone(), campaign, reason));
            }
            ClassifyResult::Reject { .. } => {}
        }
    }
    // Always include own brand, even if it never appeared as a candidate.
    for phrase in &profile.brand_phrases {
        if !classified.iter().any(|(k, c, _)| k == phrase && *c == BidCampaign::Brand)
        {
            match classify_bid_keyword(phrase, &profile) {
                ClassifyResult::Keep { campaign, reason } => {
                    classified.push((phrase.clone(), campaign, reason));
                }
                ClassifyResult::Reject { .. } => {}
            }
        }
    }

    classified.sort_by(|a, b| {
        campaign_rank(a.1)
            .cmp(&campaign_rank(b.1))
            .then_with(|| {
                suggestion_pop
                    .get(&b.0)
                    .copied()
                    .unwrap_or(-1)
                    .cmp(&suggestion_pop.get(&a.0).copied().unwrap_or(-1))
            })
            .then_with(|| a.0.cmp(&b.0))
    });
    classified.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    if classified.len() > MAX_SCORED {
        // Keep every brand term; trim the rest.
        let mut kept = Vec::new();
        for row in classified {
            if row.1 == BidCampaign::Brand || kept.len() < MAX_SCORED {
                kept.push(row);
            }
        }
        classified = kept;
    }

    eprintln!(
        "scoring {} paid keywords (high organic difficulty is kept)...",
        classified.len()
    );
    let mut scored = Vec::new();
    for (i, (kw, campaign, reason)) in classified.iter().enumerate() {
        eprintln!("[{}/{}] {kw} ({})", i + 1, classified.len(), campaign.as_str());
        let analysis = analyze_keyword(
            client,
            ads,
            kw,
            country,
            AnalyzeOptions {
                with_apps: false,
                genre: Some(genre.clone()),
            },
        )
        .ok();
        scored.push((kw.clone(), *campaign, reason.clone(), analysis));
    }

    if let Some(ads) = ads {
        let missing: Vec<String> = scored
            .iter()
            .filter(|(kw, _, _, analysis)| {
                apple_pop_from_analysis(analysis.as_ref()).is_none()
                    && !suggestion_pop.contains_key(kw)
            })
            .map(|(kw, _, _, _)| kw.clone())
            .collect();
        if !missing.is_empty() {
            eprintln!(
                "phrase SEARCH for {} term(s) missing official popularity...",
                missing.len()
            );
            match ads.search_phrases(client, &missing) {
                Ok(rows) => {
                    for row in rows {
                        if let Some(p) = row.popularity {
                            suggestion_pop.insert(fold_key(&row.text), p);
                        }
                    }
                }
                Err(e) => eprintln!("  phrase SEARCH unavailable ({e})"),
            }
        }
    }

    let mut exact_rows: Vec<Value> = Vec::new();
    let mut priority_by_campaign: HashMap<&'static str, i64> = HashMap::new();
    for (kw, campaign, reason, analysis) in &scored {
        let slot = priority_by_campaign.entry(campaign.as_str()).or_insert(0);
        *slot += 1;
        let priority = *slot;
        let (apple_pop, pop_source, opp, diff) =
            paid_score_fields(analysis.as_ref(), suggestion_pop.get(kw).copied());
        exact_rows.push(json!({
            "keyword": kw,
            "campaign": campaign.as_str(),
            "match_type": "EXACT",
            "priority": priority,
            "apple_search_popularity": apple_pop,
            "popularity_source": pop_source,
            "organic_opportunity": opp,
            "organic_difficulty": diff,
            "reason": reason,
        }));
    }

    let mut keywords = exact_rows.clone();
    for row in &exact_rows {
        let mut broad = row.clone();
        broad["campaign"] = json!("discovery");
        broad["match_type"] = json!("BROAD");
        let reason = format!(
            "Discovery broad-match copy of '{}'; Search Match off on this ad group. Exact match cannot be edited after save.",
            row["keyword"].as_str().unwrap_or("")
        );
        broad["reason"] = json!(reason);
        keywords.push(broad);
    }

    let mut negatives: Vec<Value> = exact_rows
        .iter()
        .map(|row| {
            json!({
                "keyword": row["keyword"],
                "match_type": "EXACT",
                "apply_to": "discovery",
            })
        })
        .collect();

    let mut live_json = Vec::new();
    let mut extra_neg = HashSet::new();
    for row in &live_terms {
        let n = fold_key(&row.search_term);
        let (action, reason) = match classify_bid_keyword(&row.search_term, &profile) {
            ClassifyResult::Keep { reason, .. } => ("graduate", reason),
            ClassifyResult::Reject { reason } => {
                if extra_neg.insert(n.clone()) {
                    negatives.push(json!({
                        "keyword": n,
                        "match_type": "EXACT",
                        "apply_to": "discovery",
                    }));
                }
                ("negate", reason)
            }
        };
        live_json.push(json!({
            "search_term": row.search_term,
            "matched_keyword": row.keyword_text,
            "match_type": row.match_type,
            "taps": row.taps,
            "impressions": row.impressions,
            "action": action,
            "reason": reason,
        }));
    }

    let mut out = json!({
        "app": {
            "id": app.id,
            "title": app.title,
            "seller": app.seller,
            "genre": app.genre,
        },
        "country": country,
        "genre": genre,
        "keywords": keywords,
        "negatives": negatives,
        "discovery": {
            "search_match": true,
        },
        "ads_authenticated": ads_authenticated,
    });
    if !live_json.is_empty() {
        out["live_search_terms"] = json!({
            "endpoint": crate::ads::searchterms_report_url(),
            "timezone": "ORTZ",
            "note": "Low-volume terms are suppressed. Empty when the account has no search-results campaigns yet.",
            "terms": live_json,
        });
    }
    if let Some(cpa) = target_cpa {
        out["suggested_target_cpa"] = json!({
            "amount": cpa.amount,
            "currency": cpa.currency,
            "country_or_region": cpa.country_or_region,
            "app_category": cpa.app_category,
        });
    }
    Ok(out)
}

fn merge_suggestion_terms(
    seen: &mut HashSet<String>,
    candidates: &mut Vec<String>,
    pop: &mut HashMap<String, i32>,
    rows: Vec<SuggestionTerm>,
) {
    for row in rows {
        add_candidate(seen, candidates, &row.text);
        if let Some(p) = row.popularity {
            pop.insert(fold_key(&row.text), p);
        }
    }
}

fn campaign_rank(c: BidCampaign) -> u8 {
    match c {
        BidCampaign::Brand => 0,
        BidCampaign::Category => 1,
        BidCampaign::Competitor => 2,
    }
}

fn apple_pop_from_analysis(analysis: Option<&Value>) -> Option<i32> {
    analysis.and_then(|v| {
        v.get("apple_search_popularity")
            .and_then(|p| p.as_i64())
            .map(|n| n as i32)
    })
}

fn paid_score_fields(
    analysis: Option<&Value>,
    suggestion_pop: Option<i32>,
) -> (Value, Value, Value, Value) {
    let from_analysis = apple_pop_from_analysis(analysis);
    let apple = suggestion_pop.or(from_analysis);
    let apple_json = match apple {
        Some(n) => json!(n),
        None => Value::Null,
    };
    let source = if apple.is_some() {
        json!("apple")
    } else if analysis
        .and_then(|v| v.get("popularity_source"))
        .and_then(|s| s.as_str())
        == Some("derived")
    {
        json!("derived")
    } else {
        Value::Null
    };
    let opp = analysis
        .and_then(|v| v.get("opportunity").cloned())
        .unwrap_or(Value::Null);
    let diff = analysis
        .and_then(|v| v.get("difficulty").cloned())
        .unwrap_or(Value::Null);
    (apple_json, source, opp, diff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apple::App;

    fn app(title: &str, seller: &str, genre: &str, id: i64) -> App {
        App {
            id: Some(id),
            title: title.into(),
            seller: seller.into(),
            genre: genre.into(),
            ratings: 1000,
            stars: 4.5,
            released: String::new(),
            updated: String::new(),
            price: 0.0,
            bundle_id: String::new(),
        }
    }

    fn recipe_profile(competitors: Vec<App>, suggested: &[&str]) -> BidProfile {
        let lookup = AppLookup {
            app: app("Paprika Recipe Manager 3", "Hindsight Labs LLC", "Food & Drink", 1),
            description: "Save recipes from your browser. Organize your cookbook and plan meals."
                .into(),
        };
        let organic: HashSet<String> = suggested.iter().map(|s| fold_key(s)).collect();
        build_profile(
            &lookup,
            &competitors,
            organic,
            &["recipe manager".into(), "meal plan".into()],
        )
    }

    fn keep_campaign(result: ClassifyResult) -> BidCampaign {
        match result {
            ClassifyResult::Keep { campaign, .. } => campaign,
            ClassifyResult::Reject { reason } => panic!("rejected: {reason}"),
        }
    }

    fn reject_reason(result: ClassifyResult) -> String {
        match result {
            ClassifyResult::Reject { reason } => reason,
            ClassifyResult::Keep { campaign, reason } => {
                panic!("kept {:?}: {reason}", campaign)
            }
        }
    }

    #[test]
    fn classify_own_brand_and_company() {
        let p = recipe_profile(vec![], &[]);
        assert_eq!(
            keep_campaign(classify_bid_keyword("paprika", &p)),
            BidCampaign::Brand
        );
        assert_eq!(
            keep_campaign(classify_bid_keyword("Paprika Recipe Manager 3", &p)),
            BidCampaign::Brand
        );
        assert_eq!(
            keep_campaign(classify_bid_keyword("hindsight", &p)),
            BidCampaign::Brand
        );
    }

    #[test]
    fn classify_category_from_features_and_suggest() {
        let p = recipe_profile(vec![], &["recipe organizer", "meal planner"]);
        assert_eq!(
            keep_campaign(classify_bid_keyword("recipe manager", &p)),
            BidCampaign::Category
        );
        assert_eq!(
            keep_campaign(classify_bid_keyword("recipe organizer", &p)),
            BidCampaign::Category
        );
        assert_eq!(
            keep_campaign(classify_bid_keyword("meal planner", &p)),
            BidCampaign::Category
        );
    }

    #[test]
    fn classify_comparable_competitor() {
        let p = recipe_profile(
            vec![
                app("Yummly Recipes", "Yummly Inc", "Food & Drink", 2),
                app("Mealime Meal Plans", "Mealime Inc", "Food & Drink", 3),
            ],
            &[],
        );
        assert_eq!(
            keep_campaign(classify_bid_keyword("yummly", &p)),
            BidCampaign::Competitor
        );
        assert_eq!(
            keep_campaign(classify_bid_keyword("mealime", &p)),
            BidCampaign::Competitor
        );
    }

    #[test]
    fn reject_delivery_and_restaurant_on_recipe_app() {
        let p = recipe_profile(
            vec![
                app("DoorDash - Food Delivery", "DoorDash Inc", "Food & Drink", 9),
                app("McDonald's", "McDonald's USA", "Food & Drink", 10),
            ],
            &["doordash", "mcdonalds"],
        );
        let dash = reject_reason(classify_bid_keyword("doordash", &p));
        assert!(dash.contains("non-substitute"), "{dash}");
        let mcd = reject_reason(classify_bid_keyword("mcdonalds", &p));
        assert!(mcd.contains("non-substitute"), "{mcd}");
        let combo = reject_reason(classify_bid_keyword("doordash recipes", &p));
        assert!(combo.contains("non-substitute"), "{combo}");
        assert!(!p
            .competitor_phrases
            .iter()
            .any(|c| c.contains("doordash") || c.contains("mcdonald")));
    }

    #[test]
    fn reject_irrelevant_and_keep_high_difficulty_category() {
        let p = recipe_profile(vec![], &["recipe manager"]);
        let irrel = reject_reason(classify_bid_keyword("spotify playlist", &p));
        assert!(irrel.contains("not relevant"), "{irrel}");
        // Category terms stay even though organic difficulty would be high —
        // classify does not look at difficulty.
        assert_eq!(
            keep_campaign(classify_bid_keyword("recipe", &p)),
            BidCampaign::Category
        );
    }

    #[test]
    fn comparable_requires_same_genre_and_not_self() {
        let subject = app("Paprika Recipe Manager 3", "Hindsight", "Food & Drink", 1);
        assert!(!is_comparable_competitor(
            &subject,
            &subject,
            false
        ));
        assert!(!is_comparable_competitor(
            &subject,
            &app("Forest Focus", "Other", "Productivity", 2),
            false
        ));
        assert!(is_comparable_competitor(
            &subject,
            &app("Yummly Recipes", "Yummly", "Food & Drink", 3),
            false
        ));
        assert!(!is_comparable_competitor(
            &subject,
            &app("DoorDash - Food Delivery", "DoorDash", "Food & Drink", 4),
            false
        ));
    }

    #[test]
    fn marketplace_subject_does_not_reject_delivery_brands() {
        let lookup = AppLookup {
            app: app("DoorDash - Food Delivery", "DoorDash, Inc.", "Food & Drink", 9),
            description: "Food delivery from restaurants near you. Order ahead.".into(),
        };
        assert!(subject_is_marketplace(
            &lookup.app.title,
            &lookup.app.seller,
            &lookup.description
        ));
        let p = build_profile(
            &lookup,
            &[app("Uber Eats", "Uber", "Food & Drink", 11)],
            HashSet::new(),
            &[],
        );
        assert_eq!(
            keep_campaign(classify_bid_keyword("doordash", &p)),
            BidCampaign::Brand
        );
        assert_eq!(
            keep_campaign(classify_bid_keyword("uber eats", &p)),
            BidCampaign::Competitor
        );
    }
}
