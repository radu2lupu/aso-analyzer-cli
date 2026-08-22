use serde_json::{json, Value};
use std::collections::HashSet;

use crate::ads::{infer_genre, resolve_popularity, AdsClient, PopularitySource, SearchTermRow};
use crate::apple::{search_apps, ssr_ranking, suggestions, App};
use crate::http::{HttpClient, HttpError};
use crate::scoring::{
    classify, daily_searches, difficulty_score, opportunity_score, popularity_score,
};

pub struct AnalyzeOptions {
    pub with_apps: bool,
    pub genre: Option<String>,
}

fn autosuggest_signal(
    client: &HttpClient,
    keyword: &str,
    country: &str,
) -> (Option<usize>, &'static str) {
    let kw = keyword.to_lowercase();
    let kw = kw.trim().to_string();
    let kw_words: HashSet<&str> = kw.split_whitespace().collect();
    let terms = match suggestions(client, &kw, country) {
        Ok(t) => t
            .into_iter()
            .map(|t| t.to_lowercase().trim().to_string())
            .collect::<Vec<_>>(),
        Err(_) => return (None, "unknown"),
    };
    if let Some(pos) = terms.iter().position(|t| t == &kw) {
        return (Some(pos + 1), "high");
    }
    if terms.iter().any(|t| {
        let t_words: HashSet<&str> = t.split_whitespace().collect();
        kw_words.is_subset(&t_words)
    }) {
        return (None, "medium");
    }
    (None, "low")
}

pub fn analyze_keyword(
    client: &HttpClient,
    ads: Option<&AdsClient>,
    keyword: &str,
    country: &str,
    opts: AnalyzeOptions,
) -> Result<Value, HttpError> {
    let apps = search_apps(client, keyword, country, 25)?;
    let derived = popularity_score(&apps, keyword);
    let (diff, breakdown) = difficulty_score(&apps, keyword);
    let (suggest_rank, autosuggest_confidence) = autosuggest_signal(client, keyword, country);
    let genre = opts
        .genre
        .clone()
        .map(|g| crate::ads::normalize_genre(&g))
        .filter(|g| !g.is_empty())
        .or_else(|| infer_genre(&apps));
    let apple = lookup_apple_popularity(client, ads, keyword, country, genre.as_deref());
    let resolved = resolve_popularity(derived, apple.as_ref(), autosuggest_confidence);
    let mut result = scored_keyword_json(
        keyword,
        country,
        &resolved,
        diff,
        suggest_rank,
        apps.len(),
        breakdown,
    );
    if opts.with_apps {
        let top: Vec<Value> = apps
            .iter()
            .take(10)
            .map(|a| {
                json!({
                    "id": a.id,
                    "title": a.title,
                    "seller": a.seller,
                    "ratings": a.ratings,
                    "stars": a.stars,
                    "released": a.released,
                })
            })
            .collect();
        result["top_apps"] = Value::Array(top);
    }
    Ok(result)
}

fn lookup_apple_popularity(
    client: &HttpClient,
    ads: Option<&AdsClient>,
    keyword: &str,
    country: &str,
    genre: Option<&str>,
) -> Option<SearchTermRow> {
    let (ads, genre) = ads.zip(genre)?;
    match ads.lookup_term(client, keyword, country, genre) {
        Ok(row) => row,
        Err(e) => {
            eprintln!("  Apple Ads popularity unavailable ({e}); using derived");
            None
        }
    }
}

fn scored_keyword_json(
    keyword: &str,
    country: &str,
    resolved: &crate::ads::ResolvedPopularity,
    diff: i32,
    suggest_rank: Option<usize>,
    result_count: usize,
    breakdown: Value,
) -> Value {
    let pop = resolved.popularity;
    let mut result = json!({
        "keyword": keyword,
        "country": country,
        "popularity": pop,
        "popularity_source": resolved.source.as_str(),
        "apple_search_popularity": resolved.apple.as_ref().map(|r| r.search_popularity_1_to_100),
        "difficulty": diff,
        "opportunity": opportunity_score(pop, diff),
        "classification": classify(pop, diff),
        "est_daily_searches": if pop.is_some() { daily_searches(pop) as i64 } else { 0 },
        "result_count": result_count,
        "autosuggest_rank": suggest_rank,
        "popularity_confidence": resolved.confidence,
        "difficulty_breakdown": breakdown,
    });
    if let Some(row) = &resolved.apple {
        result["apple_search_popularity_1_to_5"] = json!(row.search_popularity_1_to_5);
        result["apple_search_popularity_in_genre"] = json!(row.search_popularity_in_genre);
        result["apple_rank_in_genre"] = json!(row.rank_in_genre);
        result["apple_genre"] = json!(row.genre);
        result["apple_report_period"] = json!(row.period);
    }
    result
}

pub fn cmd_score(
    client: &HttpClient,
    ads: Option<&AdsClient>,
    keywords: &[String],
    country: &str,
    with_apps: bool,
    genre: Option<&str>,
) -> Result<Value, HttpError> {
    let mut results = Vec::new();
    for (i, kw) in keywords.iter().enumerate() {
        eprintln!("[{}/{}] scoring '{kw}'...", i + 1, keywords.len());
        results.push(analyze_keyword(
            client,
            ads,
            kw,
            country,
            AnalyzeOptions {
                with_apps,
                genre: genre.map(|s| s.to_string()),
            },
        )?);
    }
    results.sort_by(|a, b| {
        let oa = a["opportunity"].as_i64().unwrap_or(0);
        let ob = b["opportunity"].as_i64().unwrap_or(0);
        ob.cmp(&oa)
    });
    if results.len() > 1 {
        Ok(json!({ "keywords": results }))
    } else {
        Ok(results.into_iter().next().unwrap_or(json!({})))
    }
}

pub fn cmd_suggest(client: &HttpClient, term: &str, country: &str) -> Result<Value, HttpError> {
    let terms = suggestions(client, term, country)?;
    Ok(json!({
        "term": term,
        "country": country,
        "suggestions": terms,
    }))
}

pub fn cmd_search(
    client: &HttpClient,
    term: &str,
    country: &str,
    limit: u32,
) -> Result<Value, HttpError> {
    let apps = search_apps(client, term, country, limit)?;
    Ok(json!({
        "term": term,
        "country": country,
        "result_count": apps.len(),
        "apps": apps,
    }))
}

pub fn cmd_research(
    client: &HttpClient,
    ads: Option<&AdsClient>,
    seed: &str,
    country: &str,
    limit: usize,
    deep: bool,
    genre: Option<&str>,
) -> Result<Value, HttpError> {
    let mut candidates: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    fn add_terms(seen: &mut HashSet<String>, candidates: &mut Vec<String>, terms: Vec<String>) {
        for t in terms {
            let t = t.trim().to_lowercase();
            if !t.is_empty() && seen.insert(t.clone()) {
                candidates.push(t);
            }
        }
    }

    add_terms(
        &mut seen,
        &mut candidates,
        vec![seed.trim().to_lowercase()],
    );
    eprintln!("expanding '{seed}' via App Store autosuggest...");
    add_terms(&mut seen, &mut candidates, suggestions(client, seed, country)?);

    if deep {
        for ch in b'a'..=b'z' {
            let term = format!("{seed} {}", ch as char);
            if let Ok(s) = suggestions(client, &term, country) {
                add_terms(&mut seen, &mut candidates, s);
            }
        }
        // second hop: suggestions of the first-round suggestions
        let hop: Vec<String> = candidates.iter().skip(1).take(11).cloned().collect();
        for t in hop {
            if let Ok(s) = suggestions(client, &t, country) {
                add_terms(&mut seen, &mut candidates, s);
            }
        }
    }

    candidates.truncate(limit);
    let est_secs = (candidates.len() as f64 * 3.0) as i64;
    eprintln!(
        "scoring {} keywords (~{est_secs}s uncached)...",
        candidates.len()
    );

    let mut results = Vec::new();
    for (i, kw) in candidates.iter().enumerate() {
        eprintln!("[{}/{}] {kw}", i + 1, candidates.len());
        match analyze_keyword(
            client,
            ads,
            kw,
            country,
            AnalyzeOptions {
                with_apps: false,
                genre: genre.map(|s| s.to_string()),
            },
        ) {
            Ok(mut r) => {
                if let Some(obj) = r.as_object_mut() {
                    obj.remove("difficulty_breakdown");
                }
                results.push(r);
            }
            Err(e) => eprintln!("  skipped ({e})"),
        }
    }

    results.sort_by(|a, b| {
        let oa = a["opportunity"].as_i64().unwrap_or(0);
        let ob = b["opportunity"].as_i64().unwrap_or(0);
        ob.cmp(&oa)
    });

    let underserved: Vec<&Value> = results
        .iter()
        .filter(|r| {
            matches!(
                r["classification"].as_str(),
                Some("Sweet Spot" | "Hidden Gem" | "Good Target")
            )
        })
        .collect();

    Ok(json!({
        "seed": seed,
        "country": country,
        "scored": results.len(),
        "underserved": underserved,
        "all": results,
    }))
}

pub fn cmd_rank(
    client: &HttpClient,
    app_id: i64,
    keywords: &[String],
    country: &str,
) -> Result<Value, HttpError> {
    let mut out = Vec::new();
    for kw in keywords {
        eprintln!("checking rank for '{kw}'...");
        let ids = ssr_ranking(client, kw, country)?;
        let rank = ids.iter().position(|&id| id == app_id).map(|i| i + 1);
        out.push(json!({
            "keyword": kw,
            "rank": rank,
            "results_checked": ids.len(),
        }));
    }
    Ok(json!({
        "app_id": app_id,
        "country": country,
        "ranks": out,
    }))
}

/// Official Apple search-term popularity only. Errors if credentials are missing.
pub fn cmd_popularity(
    client: &HttpClient,
    ads: &AdsClient,
    terms: &[String],
    country: &str,
    genre: Option<&str>,
) -> Result<Value, HttpError> {
    let genre = match genre.map(crate::ads::normalize_genre).filter(|g| !g.is_empty()) {
        Some(g) => g,
        None => {
            let seed = terms.first().map(|s| s.as_str()).unwrap_or("");
            let apps = search_apps(client, seed, country, 10)?;
            infer_genre(&apps).ok_or_else(|| {
                HttpError::Other(
                    "could not infer App Store genre; pass --genre (e.g. PRODUCTIVITY_UTILITIES or FOOD_DRINK)".into(),
                )
            })?
        }
    };

    let rows = ads
        .report_rows(client, country, &genre)
        .map_err(HttpError::from)?;

    let mut out = Vec::new();
    for term in terms {
        match crate::ads::lookup_term(&rows, term) {
            Some(row) => {
                out.push(json!({
                    "keyword": term,
                    "country": country,
                    "genre": genre,
                    "popularity": row.search_popularity_1_to_100,
                    "popularity_source": PopularitySource::Apple.as_str(),
                    "popularity_confidence": "high",
                    "apple_search_popularity": row.search_popularity_1_to_100,
                    "apple_search_popularity_1_to_5": row.search_popularity_1_to_5,
                    "apple_search_popularity_in_genre": row.search_popularity_in_genre,
                    "apple_rank_in_genre": row.rank_in_genre,
                    "apple_genre": row.genre,
                    "apple_report_period": row.period,
                }));
            }
            None => {
                out.push(json!({
                    "keyword": term,
                    "country": country,
                    "genre": genre,
                    "popularity": null,
                    "popularity_source": null,
                    "apple_search_popularity": null,
                    "in_apple_report": false,
                    "note": "term is not in Apple's search-term popularity report for this genre/country; research/score will use the derived fallback",
                }));
            }
        }
    }

    if out.len() == 1 {
        Ok(out.into_iter().next().unwrap())
    } else {
        Ok(json!({
            "country": country,
            "genre": genre,
            "endpoint": crate::ads::search_term_popularity_url(),
            "terms": out,
        }))
    }
}

/// Helper for tests that want to score apps without HTTP.
#[allow(dead_code)]
pub fn score_apps_offline(apps: &[App], keyword: &str) -> Value {
    let derived = popularity_score(apps, keyword);
    let (diff, breakdown) = difficulty_score(apps, keyword);
    let resolved = resolve_popularity(derived, None, "unknown");
    let mut v = scored_keyword_json(keyword, "us", &resolved, diff, None, apps.len(), breakdown);
    if let Some(obj) = v.as_object_mut() {
        obj.remove("country");
        obj.remove("autosuggest_rank");
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ads::{resolve_popularity, SearchTermRow};

    fn app(title: &str, genre: &str) -> App {
        App {
            id: Some(1),
            title: title.into(),
            seller: "Acme".into(),
            genre: genre.into(),
            ratings: 100,
            stars: 4.2,
            released: "2020-01-01T00:00:00Z".into(),
            updated: "2020-01-01T00:00:00Z".into(),
            price: 0.0,
            bundle_id: "com.example.app".into(),
        }
    }

    #[test]
    fn offline_score_marks_derived_source() {
        let apps = vec![app("Habit Tracker", "Productivity")];
        let v = score_apps_offline(&apps, "habit tracker");
        assert_eq!(v["popularity_source"], "derived");
        assert!(v["apple_search_popularity"].is_null());
        assert!(v["popularity"].as_i64().is_some());
    }

    #[test]
    fn apple_source_drives_opportunity() {
        let apps = vec![app("Habit Tracker", "Productivity")];
        let derived = popularity_score(&apps, "habit tracker");
        let apple = SearchTermRow {
            search_term: "habit tracker".into(),
            search_popularity_1_to_100: 90,
            search_popularity_1_to_5: Some(5),
            search_popularity_in_genre: Some(92),
            rank_in_genre: Some(2),
            genre: Some("PRODUCTIVITY".into()),
            country_or_region: Some("US".into()),
            period: Some("2025-01-12".into()),
        };
        let resolved = resolve_popularity(derived, Some(&apple), "low");
        let (diff, breakdown) = difficulty_score(&apps, "habit tracker");
        let v = scored_keyword_json(
            "habit tracker",
            "us",
            &resolved,
            diff,
            Some(1),
            apps.len(),
            breakdown,
        );
        assert_eq!(v["popularity"], 90);
        assert_eq!(v["popularity_source"], "apple");
        assert_eq!(v["popularity_confidence"], "high");
        assert_eq!(v["apple_search_popularity"], 90);
        assert_eq!(v["apple_rank_in_genre"], 2);
        assert_eq!(
            v["opportunity"],
            opportunity_score(Some(90), diff)
        );
        assert_ne!(v["opportunity"], opportunity_score(derived, diff));
    }
}
