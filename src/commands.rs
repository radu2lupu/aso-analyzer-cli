use serde_json::{json, Value};
use std::collections::HashSet;

use crate::apple::{search_apps, ssr_ranking, suggestions, App};
use crate::http::{HttpClient, HttpError};
use crate::scoring::{
    classify, daily_searches, difficulty_score, opportunity_score, popularity_score,
};

pub struct AnalyzeOptions {
    pub with_apps: bool,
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
    keyword: &str,
    country: &str,
    opts: AnalyzeOptions,
) -> Result<Value, HttpError> {
    let apps = search_apps(client, keyword, country, 25)?;
    let pop = popularity_score(&apps, keyword);
    let (diff, breakdown) = difficulty_score(&apps, keyword);
    let (suggest_rank, confidence) = autosuggest_signal(client, keyword, country);
    let mut result = json!({
        "keyword": keyword,
        "country": country,
        "popularity": pop,
        "difficulty": diff,
        "opportunity": opportunity_score(pop, diff),
        "classification": classify(pop, diff),
        "est_daily_searches": if pop.is_some() { daily_searches(pop) as i64 } else { 0 },
        "result_count": apps.len(),
        "autosuggest_rank": suggest_rank,
        "popularity_confidence": confidence,
        "difficulty_breakdown": breakdown,
    });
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

pub fn cmd_score(
    client: &HttpClient,
    keywords: &[String],
    country: &str,
    with_apps: bool,
) -> Result<Value, HttpError> {
    let mut results = Vec::new();
    for (i, kw) in keywords.iter().enumerate() {
        eprintln!("[{}/{}] scoring '{kw}'...", i + 1, keywords.len());
        results.push(analyze_keyword(
            client,
            kw,
            country,
            AnalyzeOptions { with_apps },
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
    seed: &str,
    country: &str,
    limit: usize,
    deep: bool,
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
        match analyze_keyword(client, kw, country, AnalyzeOptions { with_apps: false }) {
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

/// Helper for tests that want to score apps without HTTP.
#[allow(dead_code)]
pub fn score_apps_offline(apps: &[App], keyword: &str) -> Value {
    let pop = popularity_score(apps, keyword);
    let (diff, breakdown) = difficulty_score(apps, keyword);
    json!({
        "keyword": keyword,
        "popularity": pop,
        "difficulty": diff,
        "opportunity": opportunity_score(pop, diff),
        "classification": classify(pop, diff),
        "est_daily_searches": if pop.is_some() { daily_searches(pop) as i64 } else { 0 },
        "result_count": apps.len(),
        "difficulty_breakdown": breakdown,
    })
}
