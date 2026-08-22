use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::OnceLock;

use crate::http::{HttpClient, HttpError};

pub const SEARCH_URL: &str = "https://itunes.apple.com/search";
pub const LOOKUP_URL: &str = "https://itunes.apple.com/lookup";
pub const HINTS_URL: &str =
    "https://search.itunes.apple.com/WebObjects/MZSearchHints.woa/wa/hints";
pub const SSR_URL_TMPL: &str = "https://apps.apple.com/{country}/iphone/search";

/// X-Apple-Store-Front ids for the autosuggest endpoint.
pub fn storefront_id(country: &str) -> u32 {
    match country.to_ascii_lowercase().as_str() {
        "us" => 143441,
        "fr" => 143442,
        "de" => 143443,
        "gb" => 143444,
        "at" => 143445,
        "be" => 143446,
        "fi" => 143447,
        "ie" => 143449,
        "it" => 143450,
        "nl" => 143452,
        "pt" => 143453,
        "es" => 143454,
        "ca" => 143455,
        "se" => 143456,
        "no" => 143457,
        "dk" => 143458,
        "ch" => 143459,
        "au" => 143460,
        "nz" => 143461,
        "jp" => 143462,
        "hk" => 143463,
        "sg" => 143464,
        "cn" => 143465,
        "kr" => 143466,
        "in" => 143467,
        "mx" => 143468,
        "br" => 143503,
        "tw" => 143470,
        _ => 143441, // US fallback
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct App {
    pub id: Option<i64>,
    pub title: String,
    pub seller: String,
    pub genre: String,
    pub ratings: i64,
    pub stars: f64,
    pub released: String,
    pub updated: String,
    pub price: f64,
    pub bundle_id: String,
}

fn parse_app(r: &Value) -> App {
    let ratings = r
        .get("userRatingCount")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let stars_raw = r
        .get("averageUserRating")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    App {
        id: r.get("trackId").and_then(|v| v.as_i64()),
        title: r
            .get("trackName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        seller: r
            .get("sellerName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        genre: r
            .get("primaryGenreName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        ratings,
        stars: (stars_raw * 100.0).round() / 100.0,
        released: r
            .get("releaseDate")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        updated: r
            .get("currentVersionReleaseDate")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        price: r.get("price").and_then(|v| v.as_f64()).unwrap_or(0.0),
        bundle_id: r
            .get("bundleId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    }
}

/// Public iTunes lookup for a numeric App Store id (trackId / adamId).
#[derive(Debug, Clone, PartialEq)]
pub struct AppLookup {
    pub app: App,
    pub description: String,
}

/// Resolve one app from the public iTunes Lookup API (title, seller, genre, description).
pub fn lookup_app(
    client: &HttpClient,
    app_id: i64,
    country: &str,
) -> Result<AppLookup, HttpError> {
    let params = form_urlencoded(&[
        ("id", &app_id.to_string()),
        ("country", country),
        ("entity", "software"),
    ]);
    let url = format!("{LOOKUP_URL}?{params}");
    let body = client.get(&url, "search", &[])?;
    parse_lookup_body(&body, app_id)
}

pub fn parse_lookup_body(body: &str, app_id: i64) -> Result<AppLookup, HttpError> {
    let data: Value =
        serde_json::from_str(body).map_err(|e| HttpError::Network(e.to_string()))?;
    let results = data
        .get("results")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    for r in &results {
        let app = parse_app(r);
        if app.id == Some(app_id) || results.len() == 1 {
            let description = r
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            return Ok(AppLookup { app, description });
        }
    }
    Err(HttpError::Other(format!(
        "App Store id {app_id} was not found via iTunes lookup"
    )))
}

/// Top apps for a term via the iTunes Search API.
pub fn search_apps(
    client: &HttpClient,
    term: &str,
    country: &str,
    limit: u32,
) -> Result<Vec<App>, HttpError> {
    let params = form_urlencoded(&[
        ("term", term),
        ("country", country),
        ("entity", "software"),
        ("media", "software"),
        ("limit", &limit.to_string()),
    ]);
    let url = format!("{SEARCH_URL}?{params}");
    let body = client.get(&url, "search", &[])?;
    let data: Value =
        serde_json::from_str(&body).map_err(|e| HttpError::Network(e.to_string()))?;
    let results = data
        .get("results")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().map(parse_app).collect())
        .unwrap_or_default();
    Ok(results)
}

/// Apple App Store autosuggest, ordered by Apple's own popularity.
pub fn suggestions(client: &HttpClient, term: &str, country: &str) -> Result<Vec<String>, HttpError> {
    let sf = storefront_id(country);
    let params = form_urlencoded(&[("clientApplication", "Software"), ("term", term)]);
    let url = format!("{HINTS_URL}?{params}");
    let header = format!("{sf}-1,29");
    let body = client.get(&url, "hints", &[("X-Apple-Store-Front", &header)])?;
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"<key>term</key>\s*<string>([^<]+)</string>").expect("hints regex")
    });
    Ok(re
        .captures_iter(&body)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect())
}

/// True App Store search ranking (ordered app ids) from the web search SSR JSON.
pub fn ssr_ranking(client: &HttpClient, term: &str, country: &str) -> Result<Vec<i64>, HttpError> {
    let params = form_urlencoded(&[("term", term)]);
    let base = SSR_URL_TMPL.replace("{country}", &country.to_ascii_lowercase());
    let url = format!("{base}?{params}");
    let body = client.get(
        &url,
        "ssr",
        &[
            ("Accept", "text/html,application/xhtml+xml"),
            ("Accept-Language", "en-US,en;q=0.9"),
        ],
    )?;

    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r#"(?s)<script[^>]*id="serialized-server-data"[^>]*>(.*?)</script>"#)
            .expect("ssr regex")
    });
    let Some(caps) = re.captures(&body) else {
        return Ok(vec![]);
    };
    let inner_raw = caps.get(1).map(|m| m.as_str()).unwrap_or("");
    let parsed: Value = match serde_json::from_str(inner_raw) {
        Ok(v) => v,
        Err(_) => return Ok(vec![]),
    };
    let inner = match parsed
        .pointer("/data/0/data")
        .cloned()
        .or_else(|| {
            parsed
                .get("data")
                .and_then(|d| d.as_array())
                .and_then(|a| a.first())
                .and_then(|o| o.get("data"))
                .cloned()
        }) {
        Some(v) => v,
        None => return Ok(vec![]),
    };

    let mut ids = Vec::new();
    let mut seen = HashSet::new();

    if let Some(shelves) = inner.get("shelves").and_then(|v| v.as_array()) {
        for shelf in shelves {
            if let Some(items) = shelf.get("items").and_then(|v| v.as_array()) {
                for item in items {
                    if let Some(id) = item.pointer("/lockup/adamId").and_then(json_id) {
                        if seen.insert(id) {
                            ids.push(id);
                        }
                    }
                }
            }
        }
    }

    if let Some(results) = inner.pointer("/nextPage/results").and_then(|v| v.as_array()) {
        for r in results {
            let is_apps = r.get("type").and_then(|v| v.as_str()) == Some("apps");
            if !is_apps {
                continue;
            }
            if let Some(id) = r.get("id").and_then(json_id) {
                if seen.insert(id) {
                    ids.push(id);
                }
            }
        }
    }

    Ok(ids)
}

fn json_id(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().map(|n| n as i64))
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn form_urlencoded(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding(k), urlencoding(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn urlencoding(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            b' ' => out.push('+'), // application/x-www-form-urlencoded
            _ => {
                out.push('%');
                const HEX: &[u8] = b"0123456789ABCDEF";
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0xf) as usize] as char);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storefront_fallback_us() {
        assert_eq!(storefront_id("us"), 143441);
        assert_eq!(storefront_id("zz"), 143441);
        assert_eq!(storefront_id("DE"), 143443);
    }

    #[test]
    fn parse_hints_plist_fragment() {
        let body = r#"
        <key>term</key><string>journal</string>
        <key>term</key>
        <string>journal prompts</string>
        "#;
        let re = Regex::new(r"<key>term</key>\s*<string>([^<]+)</string>").unwrap();
        let terms: Vec<_> = re
            .captures_iter(body)
            .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
            .collect();
        assert_eq!(terms, vec!["journal", "journal prompts"]);
    }

    #[test]
    fn parse_itunes_lookup_app() {
        let body = r#"{
            "resultCount": 1,
            "results": [{
                "trackId": 1044867788,
                "trackName": "Paprika Recipe Manager 3",
                "sellerName": "Hindsight Labs LLC",
                "primaryGenreName": "Food & Drink",
                "userRatingCount": 12000,
                "averageUserRating": 4.8,
                "bundleId": "com.hindsightlabs.paprika.ios.v3",
                "description": "Save recipes from your browser."
            }]
        }"#;
        let got = parse_lookup_body(body, 1044867788).unwrap();
        assert_eq!(got.app.id, Some(1044867788));
        assert_eq!(got.app.title, "Paprika Recipe Manager 3");
        assert_eq!(got.app.seller, "Hindsight Labs LLC");
        assert_eq!(got.app.genre, "Food & Drink");
        assert!(got.description.contains("Save recipes"));
    }

    #[test]
    fn lookup_missing_app_errors() {
        let err = parse_lookup_body(r#"{"resultCount":0,"results":[]}"#, 1).unwrap_err();
        assert!(matches!(err, HttpError::Other(m) if m.contains("1")));
    }
}
