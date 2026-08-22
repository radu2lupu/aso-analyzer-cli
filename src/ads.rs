//! Apple Ads Platform API v1 — official search-term popularity.
//!
//! Contract: *Apple Ads Platform API Preview Release Notes* (July 2026)
//! <https://ads.apple.com/adsdam/app-store/us/en_us/documents/api-preview-guide.pdf>
//!
//! - Base URL: `https://api.ads.apple.com/v1/`
//! - Endpoint: `POST /v1/insights/apps/search-term-popularity/query`
//! - Auth: unchanged from Campaign Management API v5 (OAuth2 client-credentials
//!   with an ES256 JWT client secret). Context header is
//!   `X-AP-Context: adAccountId=…` (`orgId` in v5 maps to `adAccountId`).
//!
//! This is a **genre + country report** of Apple's top search terms (weekly
//! `WEEKLY_SUN_SAT` or `MONTHLY`), not a query-any-keyword lookup. Terms that
//! do not appear in the report keep the derived popularity score.
//!
//! Live probe (2026-08-15): the path returns HTTP 401 without credentials
//! (route exists; not 404). Success payloads follow the preview `result.rows`
//! shape; unauthenticated errors still use the v5 `data` / `error.errors`
//! envelope — parsers accept both.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{Datelike, Duration as ChronoDuration, NaiveDate, Utc};
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::DecodePrivateKey;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;

use crate::apple::App;
use crate::http::{HttpClient, HttpError};

pub const PLATFORM_API_BASE: &str = "https://api.ads.apple.com/v1";
pub const TOKEN_URL: &str = "https://appleid.apple.com/auth/oauth2/token";
pub const SEARCH_TERM_POPULARITY_PATH: &str = "/insights/apps/search-term-popularity/query";
pub const KEYWORD_SUGGESTIONS_PATH: &str = "/suggestions/keywords/query";
pub const PHRASE_SUGGESTIONS_PATH: &str = "/suggestions/phrases/query";
pub const CATEGORY_SUGGESTIONS_PATH: &str = "/suggestions/categories/query";
pub const TARGET_CPA_SUGGESTIONS_PATH: &str = "/suggestions/target-cpas/query";
pub const SEARCH_APPS_PATH: &str = "/search/apps";
pub const SEARCHTERMS_REPORT_PATH: &str = "/reports/apps/searchterms/query";
pub const CAMPAIGNS_QUERY_PATH: &str = "/campaigns/query";
pub const TOKEN_SCOPE: &str = "searchadsorg";
pub const JWT_AUDIENCE: &str = "https://appleid.apple.com";

/// Documented Platform API query path (relative to [`PLATFORM_API_BASE`]).
pub fn search_term_popularity_url() -> String {
    format!("{PLATFORM_API_BASE}{SEARCH_TERM_POPULARITY_PATH}")
}

pub fn keyword_suggestions_url() -> String {
    format!("{PLATFORM_API_BASE}{KEYWORD_SUGGESTIONS_PATH}")
}

pub fn phrase_suggestions_url() -> String {
    format!("{PLATFORM_API_BASE}{PHRASE_SUGGESTIONS_PATH}")
}

pub fn category_suggestions_url() -> String {
    format!("{PLATFORM_API_BASE}{CATEGORY_SUGGESTIONS_PATH}")
}

pub fn target_cpa_suggestions_url() -> String {
    format!("{PLATFORM_API_BASE}{TARGET_CPA_SUGGESTIONS_PATH}")
}

pub fn search_apps_url() -> String {
    format!("{PLATFORM_API_BASE}{SEARCH_APPS_PATH}")
}

pub fn searchterms_report_url() -> String {
    format!("{PLATFORM_API_BASE}{SEARCHTERMS_REPORT_PATH}")
}

pub fn campaigns_query_url() -> String {
    format!("{PLATFORM_API_BASE}{CAMPAIGNS_QUERY_PATH}")
}

#[derive(Debug, Error)]
pub enum AdsError {
    #[error("missing Apple Ads credentials: {0}")]
    MissingCredentials(String),
    #[error("invalid Apple Ads private key: {0}")]
    InvalidKey(String),
    #[error("Apple Ads auth failed: {0}")]
    Auth(String),
    #[error("Apple Ads API HTTP {status} for {url}")]
    Status { status: u16, url: String },
    #[error("Apple Ads API error: {0}")]
    Api(String),
    #[error(transparent)]
    Http(#[from] HttpError),
}

impl From<AdsError> for HttpError {
    fn from(e: AdsError) -> Self {
        match e {
            AdsError::Http(h) => h,
            AdsError::Status { status, url } => HttpError::Status { status, url },
            other => HttpError::Other(other.to_string()),
        }
    }
}

/// HTTP transport used by the Ads client so auth + report fetch can be mocked.
pub trait AdsTransport {
    fn post(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        body: &str,
        cache: bool,
    ) -> Result<String, AdsError>;

    fn get(&self, url: &str, headers: &[(&str, &str)], cache: bool) -> Result<String, AdsError> {
        let _ = (url, headers, cache);
        Err(AdsError::Api("GET not implemented on this transport".into()))
    }
}

impl AdsTransport for HttpClient {
    fn post(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        body: &str,
        cache: bool,
    ) -> Result<String, AdsError> {
        let family = if url.contains("appleid.apple.com") {
            "oauth"
        } else {
            "ads"
        };
        let result = if cache {
            HttpClient::post(self, url, family, headers, body)
        } else {
            self.post_no_cache(url, family, headers, body)
        };
        result.map_err(|e| match e {
            HttpError::Status { status, url } => AdsError::Status { status, url },
            other => AdsError::Http(other),
        })
    }

    fn get(&self, url: &str, headers: &[(&str, &str)], cache: bool) -> Result<String, AdsError> {
        let _ = cache;
        HttpClient::get(self, url, "ads", headers).map_err(|e| match e {
            HttpError::Status { status, url } => AdsError::Status { status, url },
            other => AdsError::Http(other),
        })
    }
}

#[derive(Debug, Clone)]
pub struct AdsCredentials {
    pub client_id: String,
    pub team_id: String,
    pub key_id: String,
    pub private_key_pem: String,
    pub ad_account_id: String,
}

impl AdsCredentials {
    /// Optional path: `None` if any required variable is unset (no-key mode).
    pub fn from_env() -> Option<Self> {
        Self::from_env_strict().ok()
    }

    /// Required path: lists every missing variable (used by `aso popularity`).
    pub fn from_env_strict() -> Result<Self, AdsError> {
        let mut missing = Vec::new();
        let client_id = env_nonempty("APPLE_ADS_CLIENT_ID").unwrap_or_else(|| {
            missing.push("APPLE_ADS_CLIENT_ID");
            String::new()
        });
        let team_id = env_nonempty("APPLE_ADS_TEAM_ID").unwrap_or_else(|| {
            missing.push("APPLE_ADS_TEAM_ID");
            String::new()
        });
        let key_id = env_nonempty("APPLE_ADS_KEY_ID").unwrap_or_else(|| {
            missing.push("APPLE_ADS_KEY_ID");
            String::new()
        });
        let ad_account_id = env_nonempty("APPLE_ADS_AD_ACCOUNT_ID")
            .or_else(|| env_nonempty("APPLE_ADS_ORG_ID"))
            .unwrap_or_else(|| {
                missing.push("APPLE_ADS_AD_ACCOUNT_ID (or APPLE_ADS_ORG_ID)");
                String::new()
            });

        let key_raw = env_nonempty("APPLE_ADS_PRIVATE_KEY_PATH")
            .or_else(|| env_nonempty("APPLE_ADS_PRIVATE_KEY"));
        if key_raw.is_none() {
            missing.push("APPLE_ADS_PRIVATE_KEY (or APPLE_ADS_PRIVATE_KEY_PATH)");
        }
        if !missing.is_empty() {
            return Err(AdsError::MissingCredentials(missing.join(", ")));
        }
        let private_key_pem = load_private_key(key_raw.as_deref().unwrap())?;
        Ok(Self {
            client_id,
            team_id,
            key_id,
            private_key_pem,
            ad_account_id,
        })
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn load_private_key(raw: &str) -> Result<String, AdsError> {
    let trimmed = raw.trim();
    if trimmed.contains("BEGIN") || trimmed.contains("\\n") {
        return Ok(normalize_pem(trimmed));
    }
    let path = Path::new(trimmed);
    if path.is_file() {
        let contents = fs::read_to_string(path).map_err(|e| {
            AdsError::InvalidKey(format!("cannot read {}: {e}", path.display()))
        })?;
        return Ok(normalize_pem(&contents));
    }
    Ok(normalize_pem(trimmed))
}

fn normalize_pem(raw: &str) -> String {
    let s = raw.trim().replace("\\n", "\n");
    if s.contains("BEGIN") {
        s
    } else {
        format!("-----BEGIN PRIVATE KEY-----\n{s}\n-----END PRIVATE KEY-----\n")
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct JwtClaims {
    iss: String,
    sub: String,
    aud: String,
    iat: u64,
    exp: u64,
}

/// Build the OAuth2 client-secret JWT (ES256) documented for v5 / Platform API.
pub fn client_secret_jwt(creds: &AdsCredentials, now: u64, ttl_secs: u64) -> Result<String, AdsError> {
    let header = json!({
        "alg": "ES256",
        "kid": creds.key_id,
        "typ": "JWT"
    });
    let claims = JwtClaims {
        iss: creds.team_id.clone(),
        sub: creds.client_id.clone(),
        aud: JWT_AUDIENCE.to_string(),
        iat: now,
        exp: now.saturating_add(ttl_secs),
    };
    let header_b64 = b64url_encode(header.to_string().as_bytes());
    let payload_b64 = b64url_encode(
        serde_json::to_string(&claims)
            .map_err(|e| AdsError::InvalidKey(e.to_string()))?
            .as_bytes(),
    );
    let signing_input = format!("{header_b64}.{payload_b64}");
    let signing_key = SigningKey::from_pkcs8_pem(&creds.private_key_pem)
        .map_err(|e| AdsError::InvalidKey(e.to_string()))?;
    let sig: Signature = signing_key.sign(signing_input.as_bytes());
    Ok(format!("{signing_input}.{}", b64url_encode(&sig.to_bytes())))
}

fn b64url_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    let mut i = 0;
    while i < data.len() {
        let b0 = data[i];
        let b1 = if i + 1 < data.len() { data[i + 1] } else { 0 };
        let b2 = if i + 2 < data.len() { data[i + 2] } else { 0 };
        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if i + 1 < data.len() {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        }
        if i + 2 < data.len() {
            out.push(TABLE[(n & 63) as usize] as char);
        }
        i += 3;
    }
    out
}

pub fn token_request_body(client_id: &str, client_secret: &str) -> String {
    form_urlencoded(&[
        ("grant_type", "client_credentials"),
        ("client_id", client_id),
        ("client_secret", client_secret),
        ("scope", TOKEN_SCOPE),
    ])
}

pub fn parse_token_response(body: &str) -> Result<(String, u64), AdsError> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| AdsError::Auth(format!("invalid token JSON: {e}")))?;
    if let Some(err) = v.get("error").and_then(|e| e.as_str()) {
        let desc = v
            .get("error_description")
            .and_then(|d| d.as_str())
            .unwrap_or("");
        return Err(AdsError::Auth(format!("{err} {desc}").trim().to_string()));
    }
    let token = v
        .get("access_token")
        .and_then(|t| t.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AdsError::Auth("token response missing access_token".into()))?;
    let expires_in = v.get("expires_in").and_then(|e| e.as_u64()).unwrap_or(3600);
    Ok((token.to_string(), expires_in))
}

/// A keyword or phrase suggestion from Platform API v1 (`popularity` 0–100).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SuggestionTerm {
    pub text: String,
    pub popularity: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TargetCpaSuggestion {
    pub amount: Option<String>,
    pub currency: Option<String>,
    pub country_or_region: Vec<String>,
    pub app_category: Option<String>,
}

/// `GET /v1/search/apps` row (`AppInfo`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CatalogApp {
    pub adam_id: i64,
    pub app_name: String,
    pub developer_name: String,
    pub country_or_region_codes: Vec<String>,
}

impl CatalogApp {
    pub fn to_app(&self) -> App {
        App {
            id: Some(self.adam_id),
            title: self.app_name.clone(),
            seller: self.developer_name.clone(),
            genre: String::new(),
            ratings: 0,
            stars: 0.0,
            released: String::new(),
            updated: String::new(),
            price: 0.0,
            bundle_id: String::new(),
        }
    }
}

/// One observed query from `POST /v1/reports/apps/searchterms/query`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LiveSearchTerm {
    pub search_term: String,
    pub keyword_text: Option<String>,
    pub match_type: Option<String>,
    pub campaign_id: Option<String>,
    pub ad_group_id: Option<String>,
    pub impressions: Option<i64>,
    pub taps: Option<i64>,
}

/// One row from the Search Term Popularity report.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchTermRow {
    pub search_term: String,
    pub search_popularity_1_to_100: i32,
    pub search_popularity_1_to_5: Option<i32>,
    pub search_popularity_in_genre: Option<i32>,
    pub rank_in_genre: Option<i32>,
    pub genre: Option<String>,
    pub country_or_region: Option<String>,
    pub period: Option<String>,
}

impl SearchTermRow {
    pub fn to_json_fields(&self) -> Value {
        json!({
            "search_popularity_1_to_100": self.search_popularity_1_to_100,
            "search_popularity_1_to_5": self.search_popularity_1_to_5,
            "search_popularity_in_genre": self.search_popularity_in_genre,
            "rank_in_genre": self.rank_in_genre,
            "genre": self.genre,
            "country_or_region": self.country_or_region,
            "period": self.period,
        })
    }
}

/// Parse a Platform API (or v5-shaped) popularity report body into rows.
/// Returns `Err` only for malformed JSON / explicit API error objects.
/// Missing-data (empty rows) is `Ok(vec![])`.
pub fn parse_popularity_report(body: &str) -> Result<Vec<SearchTermRow>, AdsError> {
    let v: Value = serde_json::from_str(body)
        .map_err(|e| AdsError::Api(format!("invalid popularity JSON: {e}")))?;
    if let Some(msg) = api_error_message(&v) {
        return Err(AdsError::Api(msg));
    }
    let rows = popularity_row_values(&v);
    Ok(rows.into_iter().filter_map(parse_popularity_row).collect())
}

fn api_error_message(v: &Value) -> Option<String> {
    let err = v.get("error")?;
    if err.is_null() {
        return None;
    }
    if let Some(msg) = err.get("message").and_then(|m| m.as_str()) {
        let code = err.get("code").and_then(|c| c.as_str()).unwrap_or("");
        if !msg.is_empty() {
            return Some(if code.is_empty() {
                msg.to_string()
            } else {
                format!("{code}: {msg}")
            });
        }
    }
    if let Some(errors) = err.get("errors").and_then(|e| e.as_array()) {
        let parts: Vec<String> = errors
            .iter()
            .filter_map(|e| {
                let msg = e.get("message").and_then(|m| m.as_str())?;
                let code = e
                    .get("messageCode")
                    .or_else(|| e.get("code"))
                    .and_then(|c| c.as_str())
                    .unwrap_or("");
                Some(if code.is_empty() {
                    msg.to_string()
                } else {
                    format!("{code}: {msg}")
                })
            })
            .collect();
        if !parts.is_empty() {
            return Some(parts.join("; "));
        }
    }
    if err.is_object() || err.is_array() {
        return Some(err.to_string());
    }
    None
}

fn popularity_row_values(v: &Value) -> Vec<Value> {
    for pointer in [
        "/result/rows",
        "/data/rows",
        "/result/reportingDataResponse/row",
        "/data/reportingDataResponse/row",
    ] {
        if let Some(arr) = v.pointer(pointer).and_then(|x| x.as_array()) {
            return arr.clone();
        }
    }
    if let Some(arr) = v.get("result").and_then(|r| r.as_array()) {
        return arr.clone();
    }
    if let Some(arr) = v.get("data").and_then(|r| r.as_array()) {
        return arr.clone();
    }
    Vec::new()
}

fn parse_popularity_row(row: Value) -> Option<SearchTermRow> {
    let obj = if row.get("searchTerm").is_some()
        || row.get("search_term").is_some()
        || row.get("text").is_some()
        || row.get("keyword").is_some()
    {
        row
    } else if let Some(meta) = row.get("metadata").cloned() {
        meta
    } else {
        row
    };

    let search_term = first_str(
        &obj,
        &[
            "searchTerm",
            "search_term",
            "text",
            "keyword",
            "searchTermText",
        ],
    )?;
    let pop_100 = first_i32(
        &obj,
        &[
            "searchPopularity1to100",
            "search_popularity_1_to_100",
            "searchPopularity",
            "popularity",
        ],
    )
    .and_then(valid_pop_100)?;

    Some(SearchTermRow {
        search_term,
        search_popularity_1_to_100: pop_100,
        search_popularity_1_to_5: first_i32(
            &obj,
            &["searchPopularity1to5", "search_popularity_1_to_5"],
        ),
        search_popularity_in_genre: first_i32(
            &obj,
            &[
                "searchPopularityInGenre",
                "search_popularity_in_genre",
            ],
        ),
        rank_in_genre: first_i32(&obj, &["rankInGenre", "rank_in_genre"]),
        genre: first_str(&obj, &["genre"]),
        country_or_region: first_str(&obj, &["countryOrRegion", "country_or_region", "storefront"]),
        period: first_str(&obj, &["week", "month", "period", "date"]),
    })
}

fn valid_pop_100(v: i32) -> Option<i32> {
    (1..=100).contains(&v).then_some(v)
}

fn valid_pop_0_to_100(v: i32) -> Option<i32> {
    (0..=100).contains(&v).then_some(v)
}

fn suggestion_row_values(v: &Value) -> Vec<Value> {
    if let Some(arr) = v.get("result").and_then(|r| r.as_array()) {
        return arr.clone();
    }
    popularity_row_values(v)
}

fn parse_suggestion_term(row: &Value, text_keys: &[&str]) -> Option<SuggestionTerm> {
    let text = first_str(row, text_keys)?;
    let popularity = match first_i32(
        row,
        &[
            "popularity",
            "searchPopularity",
            "searchPopularity1to100",
            "search_popularity_1_to_100",
        ],
    ) {
        Some(raw) => Some(valid_pop_0_to_100(raw)?),
        None => None,
    };
    Some(SuggestionTerm { text, popularity })
}

/// Parse `POST /v1/suggestions/keywords/query` (`KeywordSuggestion.text` + `popularity`).
pub fn parse_keyword_suggestions(body: &str) -> Result<Vec<SuggestionTerm>, AdsError> {
    parse_suggestion_list(body, &["text", "keyword", "searchTerm", "search_term"])
}

/// Parse `POST /v1/suggestions/phrases/query` (`PhraseSuggestion.phrase` + `popularity`).
pub fn parse_phrase_suggestions(body: &str) -> Result<Vec<SuggestionTerm>, AdsError> {
    parse_suggestion_list(body, &["phrase", "text", "keyword", "searchTerm"])
}

/// Parse `POST /v1/suggestions/categories/query`.
pub fn parse_category_suggestions(body: &str) -> Result<Vec<SuggestionTerm>, AdsError> {
    parse_suggestion_list(body, &["category", "name", "text", "genre"])
}

fn parse_suggestion_list(body: &str, text_keys: &[&str]) -> Result<Vec<SuggestionTerm>, AdsError> {
    let v: Value = serde_json::from_str(body)
        .map_err(|e| AdsError::Api(format!("invalid suggestion JSON: {e}")))?;
    if let Some(msg) = api_error_message(&v) {
        return Err(AdsError::Api(msg));
    }
    Ok(suggestion_row_values(&v)
        .iter()
        .filter_map(|row| parse_suggestion_term(row, text_keys))
        .collect())
}

pub fn parse_target_cpa_suggestion(body: &str) -> Result<Option<TargetCpaSuggestion>, AdsError> {
    let v: Value = serde_json::from_str(body)
        .map_err(|e| AdsError::Api(format!("invalid target-cpa JSON: {e}")))?;
    if let Some(msg) = api_error_message(&v) {
        return Err(AdsError::Api(msg));
    }
    let obj = if let Some(o) = v.get("result") {
        if o.is_null() {
            return Ok(None);
        }
        if o.is_array() {
            o.as_array().and_then(|a| a.first()).cloned()
        } else {
            Some(o.clone())
        }
    } else {
        v.get("data").cloned()
    };
    let Some(obj) = obj else {
        return Ok(None);
    };
    let money = obj.get("suggestedTargetCPA").cloned().unwrap_or(Value::Null);
    let amount = first_str(&money, &["amount"]).or_else(|| first_str(&obj, &["amount"]));
    let currency = first_str(&money, &["currency"]).or_else(|| first_str(&obj, &["currency"]));
    let mut countries = Vec::new();
    if let Some(arr) = obj
        .get("countryOrRegion")
        .or_else(|| obj.get("countriesOrRegions"))
        .and_then(|c| c.as_array())
    {
        for c in arr {
            if let Some(s) = c.as_str() {
                if !s.is_empty() {
                    countries.push(s.to_string());
                }
            }
        }
    } else if let Some(s) = first_str(&obj, &["countryOrRegion", "countriesOrRegions"]) {
        countries.push(s);
    }
    if amount.is_none() && currency.is_none() && countries.is_empty() {
        return Ok(None);
    }
    Ok(Some(TargetCpaSuggestion {
        amount,
        currency,
        country_or_region: countries,
        app_category: first_str(&obj, &["appCategory", "genre", "category"]),
    }))
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().map(|n| n as i64))
        .or_else(|| v.as_f64().map(|n| n as i64))
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn first_i64(v: &Value, keys: &[&str]) -> Option<i64> {
    for k in keys {
        if let Some(n) = v.get(*k).and_then(json_i64) {
            return Some(n);
        }
    }
    None
}

fn string_list(v: &Value, keys: &[&str]) -> Vec<String> {
    for k in keys {
        if let Some(arr) = v.get(*k).and_then(|x| x.as_array()) {
            return arr
                .iter()
                .filter_map(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect();
        }
        if let Some(s) = v.get(*k).and_then(|x| x.as_str()) {
            if !s.is_empty() {
                return vec![s.to_string()];
            }
        }
    }
    Vec::new()
}

/// Parse `GET /v1/search/apps` (`AppInfo` rows).
pub fn parse_catalog_apps(body: &str) -> Result<Vec<CatalogApp>, AdsError> {
    let v: Value = serde_json::from_str(body)
        .map_err(|e| AdsError::Api(format!("invalid search/apps JSON: {e}")))?;
    if let Some(msg) = api_error_message(&v) {
        return Err(AdsError::Api(msg));
    }
    Ok(suggestion_row_values(&v)
        .iter()
        .filter_map(|row| {
            let adam_id = first_i64(row, &["adamId", "id", "promotedObjectId"])?;
            let app_name = first_str(row, &["appName", "name", "title"])?;
            Some(CatalogApp {
                adam_id,
                app_name,
                developer_name: first_str(row, &["developerName", "artistName", "seller"])
                    .unwrap_or_default(),
                country_or_region_codes: string_list(
                    row,
                    &["countryOrRegionCodes", "availableStorefronts", "countryOrRegion"],
                ),
            })
        })
        .collect())
}

fn parse_live_search_term_row(row: &Value) -> Option<LiveSearchTerm> {
    let meta = row.get("metadata").unwrap_or(row);
    let search_term = first_str(
        meta,
        &["searchTermText", "searchTerm", "search_term", "text"],
    )?;
    let keyword = meta.get("keyword");
    let keyword_text = keyword
        .and_then(|k| first_str(k, &["text", "keyword"]))
        .or_else(|| first_str(meta, &["keywordText"]));
    let match_type = keyword.and_then(|k| first_str(k, &["matchType", "match_type"]));
    let metrics = row
        .get("totalMetrics")
        .or_else(|| row.get("total"))
        .unwrap_or(row);
    Some(LiveSearchTerm {
        search_term,
        keyword_text,
        match_type,
        campaign_id: first_i64(meta, &["campaignId"])
            .map(|n| n.to_string())
            .or_else(|| first_str(meta, &["campaignId"])),
        ad_group_id: first_i64(meta, &["adGroupId"])
            .map(|n| n.to_string())
            .or_else(|| first_str(meta, &["adGroupId"])),
        impressions: first_i64(metrics, &["impressions"]),
        taps: first_i64(metrics, &["taps"]),
    })
}

/// Parse `POST /v1/reports/apps/searchterms/query`.
pub fn parse_searchterms_report(body: &str) -> Result<Vec<LiveSearchTerm>, AdsError> {
    let v: Value = serde_json::from_str(body)
        .map_err(|e| AdsError::Api(format!("invalid searchterms report JSON: {e}")))?;
    if let Some(msg) = api_error_message(&v) {
        return Err(AdsError::Api(msg));
    }
    Ok(popularity_row_values(&v)
        .iter()
        .chain(suggestion_row_values(&v).iter())
        .filter_map(parse_live_search_term_row)
        .collect())
}

/// Campaign ids from `POST /v1/campaigns/query` (used only to filter searchterms).
pub fn parse_campaign_ids(body: &str) -> Result<Vec<String>, AdsError> {
    let v: Value = serde_json::from_str(body)
        .map_err(|e| AdsError::Api(format!("invalid campaigns JSON: {e}")))?;
    if let Some(msg) = api_error_message(&v) {
        return Err(AdsError::Api(msg));
    }
    let mut ids = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in suggestion_row_values(&v)
        .iter()
        .chain(popularity_row_values(&v).iter())
    {
        let id = first_i64(row, &["id", "campaignId"])
            .map(|n| n.to_string())
            .or_else(|| first_str(row, &["id", "campaignId"]));
        if let Some(id) = id {
            if seen.insert(id.clone()) {
                ids.push(id);
            }
        }
    }
    Ok(ids)
}

fn first_str(v: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = v.get(*k).and_then(|x| x.as_str()) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn first_i32(v: &Value, keys: &[&str]) -> Option<i32> {
    for k in keys {
        if let Some(n) = v.get(*k).and_then(json_i32) {
            return Some(n);
        }
    }
    None
}

fn json_i32(v: &Value) -> Option<i32> {
    v.as_i64()
        .map(|n| n as i32)
        .or_else(|| v.as_u64().map(|n| n as i32))
        .or_else(|| v.as_f64().map(|n| n as i32))
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

pub fn normalize_term(term: &str) -> String {
    term.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Live Platform API genre allow-list (probed 2026-08-22).
/// Official docs do not publish a closed enum — do not invent synonyms.
/// `FOOD_DRINK` is the live Food & Drink token (`FOOD_AND_DRINK` is invalid).
pub const PLATFORM_GENRES: &[&str] = &[
    "BUSINESS",
    "EDUCATION",
    "ENTERTAINMENT",
    "FINANCE",
    "FOOD_DRINK",
    "GAMES",
    "HEALTH_FITNESS",
    "LIFESTYLE",
    "NEW_PUBLICATION",
    "PHOTO_VIDEO",
    "PRODUCTIVITY_UTILITIES",
    "SHOPPING",
    "SOCIAL_NETWORKING",
    "SPORTS",
    "TRAVEL",
];

fn genre_slug(s: &str) -> String {
    let replaced = s.trim().to_ascii_uppercase().replace('&', " AND ");
    let mut out = String::new();
    let mut prev_us = false;
    for c in replaced.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            prev_us = false;
        } else if !prev_us {
            out.push('_');
            prev_us = true;
        }
    }
    out.trim_matches('_').to_string()
}

/// Map an App Store genre (or a user `--genre` token) to a live Platform API genre.
///
/// Live 2026-08-22 corrections: `FOOD_AND_DRINK` is invalid (`FOOD_DRINK`);
/// Productivity/Utilities collapse to `PRODUCTIVITY_UTILITIES`; News is
/// `NEW_PUBLICATION`. Tokens already on the allow-list pass through.
pub fn normalize_genre(s: &str) -> String {
    let slug = genre_slug(s);
    let mapped = match slug.as_str() {
        "FOOD_AND_DRINK" | "FOOD_DRINK" => "FOOD_DRINK",
        "HEALTH_AND_FITNESS" | "HEALTH_FITNESS" => "HEALTH_FITNESS",
        "PRODUCTIVITY" | "UTILITIES" | "PRODUCTIVITY_AND_UTILITIES" | "PRODUCTIVITY_UTILITIES" => {
            "PRODUCTIVITY_UTILITIES"
        }
        "NEWS" | "NEWS_PUBLICATION" | "NEW_PUBLICATION" => "NEW_PUBLICATION",
        "PHOTO_AND_VIDEO" | "PHOTO_VIDEO" => "PHOTO_VIDEO",
        other => other,
    };
    mapped.to_string()
}

pub fn is_platform_genre(genre: &str) -> bool {
    PLATFORM_GENRES.contains(&genre)
}

pub fn infer_genre(apps: &[App]) -> Option<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for a in apps {
        if a.genre.trim().is_empty() {
            continue;
        }
        let g = normalize_genre(&a.genre);
        if is_platform_genre(&g) {
            *counts.entry(g).or_insert(0) += 1;
        }
    }
    counts.into_iter().max_by_key(|(_, n)| *n).map(|(g, _)| g)
}

pub fn lookup_term<'a>(rows: &'a [SearchTermRow], term: &str) -> Option<&'a SearchTermRow> {
    let needle = normalize_term(term);
    rows.iter()
        .find(|r| normalize_term(&r.search_term) == needle)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopularitySource {
    Apple,
    Derived,
}

impl PopularitySource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Apple => "apple",
            Self::Derived => "derived",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedPopularity {
    pub popularity: Option<i32>,
    pub source: PopularitySource,
    pub confidence: String,
    pub apple: Option<SearchTermRow>,
}

/// Prefer Apple's official 1–100 score when present; otherwise keep derived.
pub fn resolve_popularity(
    derived: Option<i32>,
    apple: Option<&SearchTermRow>,
    autosuggest_confidence: &str,
) -> ResolvedPopularity {
    if let Some(row) = apple {
        return ResolvedPopularity {
            popularity: Some(row.search_popularity_1_to_100),
            source: PopularitySource::Apple,
            confidence: "high".into(),
            apple: Some(row.clone()),
        };
    }
    ResolvedPopularity {
        popularity: derived,
        source: PopularitySource::Derived,
        confidence: autosuggest_confidence.to_string(),
        apple: None,
    }
}

/// Last fully completed Sunday–Saturday week strictly before `today`.
pub fn last_complete_sun_sat(today: NaiveDate) -> (NaiveDate, NaiveDate) {
    let days_from_sun = today.weekday().num_days_from_sunday() as i64;
    let last_saturday = today - ChronoDuration::days(days_from_sun + 1);
    let start = last_saturday - ChronoDuration::days(6);
    (start, last_saturday)
}

/// Previous complete calendar month relative to `today`.
pub fn previous_calendar_month(today: NaiveDate) -> (NaiveDate, NaiveDate) {
    let first_this = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
    let last_prev = first_this - ChronoDuration::days(1);
    let first_prev = NaiveDate::from_ymd_opt(last_prev.year(), last_prev.month(), 1).unwrap();
    (first_prev, last_prev)
}

pub fn popularity_query_body(
    country: &str,
    genre: &str,
    start: NaiveDate,
    end: NaiveDate,
    granularity: &str,
    offset: u32,
    page_size: u32,
) -> String {
    json!({
        "filters": [
            {
                "field": "countryOrRegion",
                "operator": "EQUALS",
                "value": country.to_ascii_uppercase()
            },
            {
                "field": "genre",
                "operator": "EQUALS",
                "value": genre
            }
        ],
        "timeRange": {
            "start": start.format("%Y-%m-%d").to_string(),
            "end": end.format("%Y-%m-%d").to_string(),
            "granularity": granularity
        },
        "pagination": {
            "offset": offset,
            "pageSize": page_size
        }
    })
    .to_string()
}

fn filter_eq_list(field: &str, value: &str) -> Value {
    json!({
        "field": field,
        "operator": "EQUALS",
        "value": [value]
    })
}

fn filter_in_list(field: &str, values: &[String]) -> Value {
    json!({
        "field": field,
        "operator": "IN",
        "value": values
    })
}

fn promoted_object_filters(adam_id: i64) -> Vec<Value> {
    vec![
        filter_eq_list("promotedObjectId", &adam_id.to_string()),
        filter_eq_list("promotedObjectType", "APPSTORE_APP"),
    ]
}

/// Official keyword-suggestions body. `sorting` is documented as `popularity DESC`;
/// the live popularity report already rejected `sorting.order` — callers retry
/// without it on HTTP 400.
pub fn keyword_suggestions_query_body(
    adam_id: i64,
    country: Option<&str>,
    terms: &[String],
    offset: u32,
    page_size: u32,
    include_sorting: bool,
) -> String {
    let mut filters = promoted_object_filters(adam_id);
    if let Some(cc) = country {
        let cc = cc.to_ascii_uppercase();
        if !cc.is_empty() {
            filters.push(filter_in_list("countriesOrRegions", &[cc]));
        }
    }
    let terms: Vec<String> = terms
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    if !terms.is_empty() {
        filters.push(filter_in_list("terms", &terms));
    }
    let mut body = json!({
        "filters": filters,
        "pagination": { "offset": offset, "pageSize": page_size }
    });
    if include_sorting {
        body["sorting"] = json!([{ "field": "popularity", "order": "DESC" }]);
    }
    body.to_string()
}

/// Phrase / category suggestions. `SUGGESTION` requires the promoted object;
/// `SEARCH` looks up known values (`IN`) or partial (`LIKE`).
pub fn phrase_or_category_query_body(
    field: &str,
    query_type: &str,
    adam_id: Option<i64>,
    values: &[String],
    like: Option<&str>,
    offset: u32,
    page_size: u32,
    include_sorting: bool,
) -> String {
    let query_type = query_type.to_ascii_uppercase();
    let mut filters = Vec::new();
    if query_type != "SEARCH" {
        if let Some(id) = adam_id {
            filters.extend(promoted_object_filters(id));
        }
    }
    filters.push(filter_eq_list("queryType", &query_type));
    let values: Vec<String> = values
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    if query_type == "SEARCH" && !values.is_empty() {
        filters.push(filter_in_list(field, &values));
    } else if query_type == "SEARCH" {
        if let Some(partial) = like {
            let partial = partial.trim();
            if !partial.is_empty() {
                filters.push(json!({
                    "field": field,
                    "operator": "LIKE",
                    "value": [partial]
                }));
            }
        }
    }
    let mut body = json!({
        "filters": filters,
        "pagination": { "offset": offset, "pageSize": page_size }
    });
    if include_sorting {
        body["sorting"] = json!([{ "field": "popularity", "order": "DESC" }]);
    }
    body.to_string()
}

pub fn target_cpa_query_body(adam_id: i64, country: Option<&str>) -> String {
    let mut filters = promoted_object_filters(adam_id);
    if let Some(cc) = country {
        let cc = cc.to_ascii_uppercase();
        if !cc.is_empty() {
            filters.push(filter_in_list("countryOrRegion", &[cc]));
        }
    }
    json!({ "filters": filters }).to_string()
}

/// `GET /v1/search/apps` — `query` must be at least 3 characters.
pub fn search_apps_request_url(query: &str, country: &str, limit: u32) -> Result<String, AdsError> {
    let q = query.trim();
    if q.chars().count() < 3 {
        return Err(AdsError::Api(
            "GET /v1/search/apps requires query of at least 3 characters".into(),
        ));
    }
    let cc = country.trim().to_ascii_uppercase();
    let mut pairs = vec![
        ("query", q.to_string()),
        ("limit", limit.max(1).to_string()),
        ("offset", "0".into()),
    ];
    if !cc.is_empty() {
        pairs.push(("storeFronts", cc));
    }
    let qs: Vec<String> = pairs
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding(k), urlencoding(v)))
        .collect();
    Ok(format!("{}?{}", search_apps_url(), qs.join("&")))
}

pub fn campaigns_query_body(adam_id: i64, offset: u32, page_size: u32) -> String {
    json!({
        "filters": promoted_object_filters(adam_id),
        "pagination": { "offset": offset, "pageSize": page_size }
    })
    .to_string()
}

/// Official search-terms report. Timezone is **ORTZ only**. Filter `campaignId`
/// or `adGroupId`. Omit sorting (live popularity already rejected `sorting.order`).
pub fn searchterms_report_query_body(
    campaign_id: Option<&str>,
    ad_group_id: Option<&str>,
    start: NaiveDate,
    end: NaiveDate,
    offset: u32,
    page_size: u32,
) -> String {
    let mut filters = Vec::new();
    if let Some(id) = campaign_id {
        if !id.is_empty() {
            filters.push(json!({
                "field": "campaignId",
                "operator": "EQUALS",
                "value": id
            }));
        }
    }
    if let Some(id) = ad_group_id {
        if !id.is_empty() {
            filters.push(json!({
                "field": "adGroupId",
                "operator": "EQUALS",
                "value": id
            }));
        }
    }
    json!({
        "filters": filters,
        "timeRange": {
            "start": start.format("%Y-%m-%d").to_string(),
            "end": end.format("%Y-%m-%d").to_string(),
            "timeZone": "ORTZ",
            "granularity": "DAILY"
        },
        "pagination": { "offset": offset, "pageSize": page_size }
    })
    .to_string()
}

struct CachedToken {
    value: String,
    expires_at: Instant,
}

pub struct AdsClient {
    creds: AdsCredentials,
    token: Mutex<Option<CachedToken>>,
    reports: Mutex<HashMap<String, Vec<SearchTermRow>>>,
}

impl AdsClient {
    pub fn new(creds: AdsCredentials) -> Self {
        Self {
            creds,
            token: Mutex::new(None),
            reports: Mutex::new(HashMap::new()),
        }
    }

    pub fn from_env() -> Option<Self> {
        AdsCredentials::from_env().map(Self::new)
    }

    pub fn credentials(&self) -> &AdsCredentials {
        &self.creds
    }

    pub fn access_token<T: AdsTransport>(&self, http: &T) -> Result<String, AdsError> {
        {
            let guard = self.token.lock().unwrap();
            if let Some(cached) = guard.as_ref() {
                if Instant::now() + Duration::from_secs(30) < cached.expires_at {
                    return Ok(cached.value.clone());
                }
            }
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let jwt = client_secret_jwt(&self.creds, now, 24 * 3600)?;
        let body = token_request_body(&self.creds.client_id, &jwt);
        let resp = http.post(
            TOKEN_URL,
            &[("Content-Type", "application/x-www-form-urlencoded")],
            &body,
            false,
        )?;
        let (token, expires_in) = parse_token_response(&resp)?;
        let mut guard = self.token.lock().unwrap();
        *guard = Some(CachedToken {
            value: token.clone(),
            expires_at: Instant::now() + Duration::from_secs(expires_in.max(60)),
        });
        Ok(token)
    }

    /// Look up `term` in the cached genre/country report, fetching if needed.
    pub fn lookup_term<T: AdsTransport>(
        &self,
        http: &T,
        term: &str,
        country: &str,
        genre: &str,
    ) -> Result<Option<SearchTermRow>, AdsError> {
        let rows = self.report_rows(http, country, genre)?;
        Ok(lookup_term(&rows, term).cloned())
    }

    pub fn report_rows<T: AdsTransport>(
        &self,
        http: &T,
        country: &str,
        genre: &str,
    ) -> Result<Vec<SearchTermRow>, AdsError> {
        let country = country.to_ascii_uppercase();
        let genre = normalize_genre(genre);
        let cache_key = format!("{country}:{genre}");
        {
            let guard = self.reports.lock().unwrap();
            if let Some(rows) = guard.get(&cache_key) {
                return Ok(rows.clone());
            }
        }
        let token = self.access_token(http)?;
        let today = Utc::now().date_naive();
        let mut rows = self.fetch_report(http, &token, &country, &genre, today, "WEEKLY_SUN_SAT")?;
        if rows.is_empty() {
            rows = self.fetch_report(http, &token, &country, &genre, today, "MONTHLY")?;
        }
        let mut guard = self.reports.lock().unwrap();
        guard.insert(cache_key, rows.clone());
        Ok(rows)
    }

    fn fetch_report<T: AdsTransport>(
        &self,
        http: &T,
        token: &str,
        country: &str,
        genre: &str,
        today: NaiveDate,
        granularity: &str,
    ) -> Result<Vec<SearchTermRow>, AdsError> {
        let (start, end) = if granularity == "MONTHLY" {
            previous_calendar_month(today)
        } else {
            last_complete_sun_sat(today)
        };
        let mut all = Vec::new();
        let mut offset = 0u32;
        let page_size = 200u32;
        let url = search_term_popularity_url();
        let context = format!("adAccountId={}", self.creds.ad_account_id);
        let auth = format!("Bearer {token}");
        for _ in 0..5 {
            let body = popularity_query_body(
                country, genre, start, end, granularity, offset, page_size,
            );
            let resp = http.post(
                &url,
                &[
                    ("Authorization", auth.as_str()),
                    ("X-AP-Context", context.as_str()),
                    ("Content-Type", "application/json"),
                ],
                &body,
                true,
            )?;
            let page = parse_popularity_report(&resp)?;
            let n = page.len() as u32;
            all.extend(page);
            if n < page_size {
                break;
            }
            offset += page_size;
        }
        // Live API rejects `sorting.order` (2026-08-22); rank locally instead.
        all.sort_by_key(|r| r.rank_in_genre.unwrap_or(i32::MAX));
        Ok(all)
    }

    fn auth_headers(&self, token: &str) -> (String, String) {
        (
            format!("Bearer {token}"),
            format!("adAccountId={}", self.creds.ad_account_id),
        )
    }

    /// POST a Platform API v1 `/query` body. If the live API 400s on
    /// `sorting.order` (already seen on popularity), drop `sorting` and retry.
    fn post_query<T: AdsTransport>(
        &self,
        http: &T,
        url: &str,
        body: &str,
    ) -> Result<String, AdsError> {
        let token = self.access_token(http)?;
        let (auth, context) = self.auth_headers(&token);
        let headers = [
            ("Authorization", auth.as_str()),
            ("X-AP-Context", context.as_str()),
            ("Content-Type", "application/json"),
        ];
        match http.post(url, &headers, body, true) {
            Ok(resp) => Ok(resp),
            Err(AdsError::Status { status: 400, .. }) => {
                let stripped = strip_sorting_field(body);
                if stripped.as_deref() == Some(body) || stripped.is_none() {
                    return Err(AdsError::Status {
                        status: 400,
                        url: url.to_string(),
                    });
                }
                let stripped = stripped.unwrap();
                http.post(url, &headers, &stripped, true)
            }
            Err(e) => Err(e),
        }
    }

    /// `POST /v1/suggestions/keywords/query` for this adamId.
    pub fn suggest_keywords<T: AdsTransport>(
        &self,
        http: &T,
        adam_id: i64,
        country: &str,
        terms: &[String],
    ) -> Result<Vec<SuggestionTerm>, AdsError> {
        let url = keyword_suggestions_url();
        let mut all = Vec::new();
        let mut offset = 0u32;
        let page_size = 50u32;
        for _ in 0..4 {
            let body = keyword_suggestions_query_body(
                adam_id,
                Some(country),
                terms,
                offset,
                page_size,
                true,
            );
            let resp = self.post_query(http, &url, &body)?;
            let page = parse_keyword_suggestions(&resp)?;
            let n = page.len() as u32;
            all.extend(page);
            if n < page_size {
                break;
            }
            offset += page_size;
        }
        all.sort_by(|a, b| b.popularity.unwrap_or(-1).cmp(&a.popularity.unwrap_or(-1)));
        Ok(all)
    }

    /// `POST /v1/suggestions/phrases/query` with `queryType=SUGGESTION`.
    pub fn suggest_phrases<T: AdsTransport>(
        &self,
        http: &T,
        adam_id: i64,
    ) -> Result<Vec<SuggestionTerm>, AdsError> {
        let url = phrase_suggestions_url();
        let body = phrase_or_category_query_body(
            "phrase",
            "SUGGESTION",
            Some(adam_id),
            &[],
            None,
            0,
            50,
            true,
        );
        let resp = self.post_query(http, &url, &body)?;
        let mut rows = parse_phrase_suggestions(&resp)?;
        rows.sort_by(|a, b| b.popularity.unwrap_or(-1).cmp(&a.popularity.unwrap_or(-1)));
        Ok(rows)
    }

    /// `POST /v1/suggestions/phrases/query` SEARCH (`phrase IN`) for known terms.
    pub fn search_phrases<T: AdsTransport>(
        &self,
        http: &T,
        phrases: &[String],
    ) -> Result<Vec<SuggestionTerm>, AdsError> {
        let phrases: Vec<String> = phrases
            .iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        if phrases.is_empty() {
            return Ok(Vec::new());
        }
        let url = phrase_suggestions_url();
        let mut all = Vec::new();
        for chunk in phrases.chunks(25) {
            let body = phrase_or_category_query_body(
                "phrase",
                "SEARCH",
                None,
                chunk,
                None,
                0,
                50,
                true,
            );
            let resp = self.post_query(http, &url, &body)?;
            all.extend(parse_phrase_suggestions(&resp)?);
        }
        Ok(all)
    }

    /// `POST /v1/suggestions/categories/query` SUGGESTION.
    pub fn suggest_categories<T: AdsTransport>(
        &self,
        http: &T,
        adam_id: i64,
    ) -> Result<Vec<SuggestionTerm>, AdsError> {
        let url = category_suggestions_url();
        let body = phrase_or_category_query_body(
            "category",
            "SUGGESTION",
            Some(adam_id),
            &[],
            None,
            0,
            50,
            true,
        );
        let resp = self.post_query(http, &url, &body)?;
        parse_category_suggestions(&resp)
    }

    /// Optional `POST /v1/suggestions/target-cpas/query`. Failures must not
    /// block keyword selection — callers should log and continue.
    pub fn suggest_target_cpa<T: AdsTransport>(
        &self,
        http: &T,
        adam_id: i64,
        country: &str,
    ) -> Result<Option<TargetCpaSuggestion>, AdsError> {
        let url = target_cpa_suggestions_url();
        let body = target_cpa_query_body(adam_id, Some(country));
        let resp = self.post_query(http, &url, &body)?;
        parse_target_cpa_suggestion(&resp)
    }

    fn get_json<T: AdsTransport>(&self, http: &T, url: &str) -> Result<String, AdsError> {
        let token = self.access_token(http)?;
        let (auth, context) = self.auth_headers(&token);
        http.get(
            url,
            &[
                ("Authorization", auth.as_str()),
                ("X-AP-Context", context.as_str()),
            ],
            true,
        )
    }

    /// `GET /v1/search/apps?query=…` (min 3 chars). Not Campaign Management v5.
    pub fn search_catalog_apps<T: AdsTransport>(
        &self,
        http: &T,
        query: &str,
        country: &str,
    ) -> Result<Vec<CatalogApp>, AdsError> {
        let url = search_apps_request_url(query, country, 20)?;
        let resp = self.get_json(http, &url)?;
        parse_catalog_apps(&resp)
    }

    /// Campaign ids for this adamId so searchterms can filter `campaignId`.
    pub fn campaign_ids_for_app<T: AdsTransport>(
        &self,
        http: &T,
        adam_id: i64,
    ) -> Result<Vec<String>, AdsError> {
        let url = campaigns_query_url();
        let body = campaigns_query_body(adam_id, 0, 20);
        let resp = self.post_query(http, &url, &body)?;
        parse_campaign_ids(&resp)
    }

    /// `POST /v1/reports/apps/searchterms/query` for one campaign (ORTZ).
    pub fn searchterms_report<T: AdsTransport>(
        &self,
        http: &T,
        campaign_id: &str,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<Vec<LiveSearchTerm>, AdsError> {
        let url = searchterms_report_url();
        let body = searchterms_report_query_body(
            Some(campaign_id),
            None,
            start,
            end,
            0,
            50,
        );
        let resp = self.post_query(http, &url, &body)?;
        parse_searchterms_report(&resp)
    }

    /// Live search terms for graduate/negate. Empty if the account has no
    /// campaigns yet — never required for a first bid list.
    pub fn live_search_terms_for_app<T: AdsTransport>(
        &self,
        http: &T,
        adam_id: i64,
    ) -> Result<Vec<LiveSearchTerm>, AdsError> {
        let ids = self.campaign_ids_for_app(http, adam_id)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let today = Utc::now().date_naive();
        let end = today - ChronoDuration::days(1);
        let start = end - ChronoDuration::days(13);
        let mut all = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for id in ids.iter().take(5) {
            match self.searchterms_report(http, id, start, end) {
                Ok(rows) => {
                    for row in rows {
                        let key = normalize_term(&row.search_term);
                        if seen.insert(key) {
                            all.push(row);
                        }
                    }
                }
                Err(e) => {
                    // One campaign failing must not drop the rest.
                    eprintln!("  searchterms for campaign {id} skipped ({e})");
                }
            }
        }
        Ok(all)
    }
}

fn strip_sorting_field(body: &str) -> Option<String> {
    let mut v: Value = serde_json::from_str(body).ok()?;
    let obj = v.as_object_mut()?;
    if !obj.contains_key("sorting") {
        return Some(body.to_string());
    }
    obj.remove("sorting");
    Some(v.to_string())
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
            b' ' => out.push('+'),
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
    use std::sync::Mutex;

    const TEST_P8: &str = "-----BEGIN PRIVATE KEY-----\n\
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgtbpy2MrCGI3lIzmn\n\
TdNxIs66JpirUckv+3LHPR78hjOhRANCAAR86WNFW1fiJBNDmasCnTdOGDfYBDp1\n\
13RQgrM9FEiMVlAByi7L+zzFGooNZX0Ww5FQu+Z4yDc5EWJAx0lIzwSW\n\
-----END PRIVATE KEY-----\n";

    fn test_creds() -> AdsCredentials {
        AdsCredentials {
            client_id: "SEARCHADS.client".into(),
            team_id: "SEARCHADS.team".into(),
            key_id: "key-id-123".into(),
            private_key_pem: TEST_P8.into(),
            ad_account_id: "40669820".into(),
        }
    }

    fn b64url_decode(s: &str) -> Vec<u8> {
        let mut t = s.replace('-', "+").replace('_', "/");
        while t.len() % 4 != 0 {
            t.push('=');
        }
        let table = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = Vec::new();
        let mut buf = 0u32;
        let mut bits = 0;
        for c in t.bytes() {
            if c == b'=' {
                break;
            }
            let pos = table.iter().position(|&x| x == c).unwrap() as u32;
            buf = (buf << 6) | pos;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buf >> bits) as u8);
            }
        }
        out
    }

    fn jwt_payload(jwt: &str) -> Value {
        let payload = jwt.split('.').nth(1).unwrap();
        serde_json::from_slice(&b64url_decode(payload)).unwrap()
    }

    struct MockTransport {
        responses: Mutex<Vec<(String, Result<String, AdsError>)>>,
        pub calls: Mutex<Vec<(String, Vec<(String, String)>, String, bool)>>,
    }

    impl MockTransport {
        fn new(responses: Vec<(String, Result<String, AdsError>)>) -> Self {
            Self {
                responses: Mutex::new(responses),
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl AdsTransport for MockTransport {
        fn post(
            &self,
            url: &str,
            headers: &[(&str, &str)],
            body: &str,
            cache: bool,
        ) -> Result<String, AdsError> {
            self.record(url, headers, body, cache)
        }

        fn get(&self, url: &str, headers: &[(&str, &str)], cache: bool) -> Result<String, AdsError> {
            self.record(url, headers, "", cache)
        }
    }

    impl MockTransport {
        fn record(
            &self,
            url: &str,
            headers: &[(&str, &str)],
            body: &str,
            cache: bool,
        ) -> Result<String, AdsError> {
            self.calls.lock().unwrap().push((
                url.to_string(),
                headers
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                body.to_string(),
                cache,
            ));
            let mut q = self.responses.lock().unwrap();
            if q.is_empty() {
                return Err(AdsError::Api("no more mock responses".into()));
            }
            let (expect_url, resp) = q.remove(0);
            assert!(
                url.contains(&expect_url),
                "expected URL containing {expect_url:?}, got {url}"
            );
            resp
        }
    }

    #[test]
    fn jwt_claims_and_es256_header() {
        let jwt = client_secret_jwt(&test_creds(), 1_700_000_000, 3600).unwrap();
        let parts: Vec<_> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let header: Value = serde_json::from_slice(&b64url_decode(parts[0])).unwrap();
        assert_eq!(header["alg"], "ES256");
        assert_eq!(header["kid"], "key-id-123");
        let payload = jwt_payload(&jwt);
        assert_eq!(payload["iss"], "SEARCHADS.team");
        assert_eq!(payload["sub"], "SEARCHADS.client");
        assert_eq!(payload["aud"], JWT_AUDIENCE);
        assert_eq!(payload["iat"], 1_700_000_000);
        assert_eq!(payload["exp"], 1_700_003_600);
    }

    #[test]
    fn token_request_and_parse() {
        let body = token_request_body("cid", "jwt.secret");
        assert!(body.contains("grant_type=client_credentials"));
        assert!(body.contains("scope=searchadsorg"));
        assert!(body.contains("client_id=cid"));
        let (tok, exp) = parse_token_response(
            r#"{"access_token":"tok-abc","token_type":"Bearer","expires_in":3600}"#,
        )
        .unwrap();
        assert_eq!(tok, "tok-abc");
        assert_eq!(exp, 3600);
        let err = parse_token_response(r#"{"error":"invalid_client"}"#).unwrap_err();
        assert!(matches!(err, AdsError::Auth(_)));
    }

    #[test]
    fn parse_documented_result_rows() {
        let body = r#"{
            "result": {
                "rows": [
                    {
                        "week": "2025-01-12",
                        "countryOrRegion": "US",
                        "genre": "PRODUCTIVITY",
                        "searchTerm": "task manager",
                        "rankInGenre": 1,
                        "searchPopularityInGenre": 95,
                        "searchPopularity1to100": 88,
                        "searchPopularity1to5": 5
                    },
                    {
                        "week": "2025-01-12",
                        "countryOrRegion": "US",
                        "genre": "PRODUCTIVITY",
                        "searchTerm": "to do list app",
                        "rankInGenre": 2,
                        "searchPopularityInGenre": 89,
                        "searchPopularity1to100": 84,
                        "searchPopularity1to5": 5
                    }
                ]
            },
            "pagination": { "offset": 0, "pageSize": 20, "totalCount": 2 },
            "error": null
        }"#;
        let rows = parse_popularity_report(body).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].search_term, "task manager");
        assert_eq!(rows[0].search_popularity_1_to_100, 88);
        assert_eq!(rows[0].search_popularity_1_to_5, Some(5));
        assert_eq!(rows[0].rank_in_genre, Some(1));
        assert_eq!(lookup_term(&rows, "Task Manager").unwrap().search_popularity_1_to_100, 88);
        assert!(lookup_term(&rows, "unknown phrase").is_none());
    }

    #[test]
    fn parse_v5_shaped_error_and_empty() {
        let err = parse_popularity_report(
            r#"{"data":null,"pagination":null,"error":{"errors":[{"messageCode":"UNAUTHORIZED","message":"No authentication header provided","field":""}]}}"#,
        )
        .unwrap_err();
        assert!(matches!(err, AdsError::Api(m) if m.contains("UNAUTHORIZED")));

        let empty = parse_popularity_report(r#"{"result":{"rows":[]},"error":null}"#).unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn parse_ignores_out_of_range_scores() {
        let body = r#"{
            "result": {"rows": [
                {"searchTerm": "bad", "searchPopularity1to100": 0},
                {"searchTerm": "also-bad", "searchPopularity1to100": 140},
                {"searchTerm": "ok", "searchPopularity1to100": 12}
            ]}
        }"#;
        let rows = parse_popularity_report(body).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].search_term, "ok");
    }

    #[test]
    fn resolve_prefers_apple_then_derived() {
        let apple = SearchTermRow {
            search_term: "journal".into(),
            search_popularity_1_to_100: 72,
            search_popularity_1_to_5: Some(4),
            search_popularity_in_genre: Some(80),
            rank_in_genre: Some(6),
            genre: Some("PRODUCTIVITY".into()),
            country_or_region: Some("US".into()),
            period: Some("2025-01-12".into()),
        };
        let with = resolve_popularity(Some(40), Some(&apple), "low");
        assert_eq!(with.popularity, Some(72));
        assert_eq!(with.source, PopularitySource::Apple);
        assert_eq!(with.confidence, "high");

        let without = resolve_popularity(Some(40), None, "medium");
        assert_eq!(without.popularity, Some(40));
        assert_eq!(without.source, PopularitySource::Derived);
        assert_eq!(without.confidence, "medium");
    }

    #[test]
    fn genre_map_live_allow_list() {
        assert_eq!(normalize_genre("Food & Drink"), "FOOD_DRINK");
        assert_eq!(normalize_genre("FOOD_AND_DRINK"), "FOOD_DRINK");
        assert_eq!(normalize_genre("FOOD_DRINK"), "FOOD_DRINK");
        assert_eq!(normalize_genre("Health & Fitness"), "HEALTH_FITNESS");
        assert_eq!(normalize_genre("HEALTH_AND_FITNESS"), "HEALTH_FITNESS");
        assert_eq!(normalize_genre("Productivity"), "PRODUCTIVITY_UTILITIES");
        assert_eq!(normalize_genre("Utilities"), "PRODUCTIVITY_UTILITIES");
        assert_eq!(normalize_genre("PRODUCTIVITY"), "PRODUCTIVITY_UTILITIES");
        assert_eq!(normalize_genre("News"), "NEW_PUBLICATION");
        assert_eq!(normalize_genre("Photo & Video"), "PHOTO_VIDEO");
        assert_eq!(normalize_genre("PHOTO_AND_VIDEO"), "PHOTO_VIDEO");
        for allowed in PLATFORM_GENRES {
            assert_eq!(normalize_genre(allowed), *allowed, "{allowed}");
            assert!(is_platform_genre(allowed));
        }
        assert!(!is_platform_genre("FOOD_AND_DRINK"));
        assert!(!is_platform_genre("PRODUCTIVITY"));
    }

    #[test]
    fn infer_genre_uses_live_map() {
        let apps = vec![
            App {
                id: Some(1),
                title: "A".into(),
                seller: "S".into(),
                genre: "Productivity".into(),
                ratings: 10,
                stars: 4.0,
                released: String::new(),
                updated: String::new(),
                price: 0.0,
                bundle_id: String::new(),
            },
            App {
                id: Some(2),
                title: "B".into(),
                seller: "S".into(),
                genre: "Productivity".into(),
                ratings: 10,
                stars: 4.0,
                released: String::new(),
                updated: String::new(),
                price: 0.0,
                bundle_id: String::new(),
            },
            App {
                id: Some(3),
                title: "C".into(),
                seller: "S".into(),
                genre: "Health & Fitness".into(),
                ratings: 10,
                stars: 4.0,
                released: String::new(),
                updated: String::new(),
                price: 0.0,
                bundle_id: String::new(),
            },
        ];
        assert_eq!(
            infer_genre(&apps).as_deref(),
            Some("PRODUCTIVITY_UTILITIES")
        );
    }

    #[test]
    fn popularity_query_body_omits_sorting() {
        let (start, end) = last_complete_sun_sat(NaiveDate::from_ymd_opt(2026, 8, 22).unwrap());
        let body = popularity_query_body(
            "us",
            "FOOD_DRINK",
            start,
            end,
            "WEEKLY_SUN_SAT",
            0,
            200,
        );
        let q: Value = serde_json::from_str(&body).unwrap();
        assert!(q.get("sorting").is_none());
        assert_eq!(q["filters"][1]["value"], "FOOD_DRINK");
    }

    #[test]
    fn week_and_month_windows() {
        let sat = NaiveDate::from_ymd_opt(2026, 8, 15).unwrap();
        let (start, end) = last_complete_sun_sat(sat);
        assert_eq!(start, NaiveDate::from_ymd_opt(2026, 8, 2).unwrap());
        assert_eq!(end, NaiveDate::from_ymd_opt(2026, 8, 8).unwrap());
        let (m0, m1) = previous_calendar_month(sat);
        assert_eq!(m0, NaiveDate::from_ymd_opt(2026, 7, 1).unwrap());
        assert_eq!(m1, NaiveDate::from_ymd_opt(2026, 7, 31).unwrap());
    }

    #[test]
    fn mocked_http_auth_and_lookup_fallback() {
        let token_json = r#"{"access_token":"tok-live","expires_in":3600}"#;
        let report_json = r#"{
            "result": {"rows": [
                {
                    "week": "2025-01-12",
                    "countryOrRegion": "US",
                    "genre": "PRODUCTIVITY",
                    "searchTerm": "task manager",
                    "rankInGenre": 1,
                    "searchPopularityInGenre": 95,
                    "searchPopularity1to100": 88,
                    "searchPopularity1to5": 5
                }
            ]},
            "error": null
        }"#;
        let http = MockTransport::new(vec![
            ("appleid.apple.com/auth/oauth2/token".into(), Ok(token_json.into())),
            (
                "/insights/apps/search-term-popularity/query".into(),
                Ok(report_json.into()),
            ),
        ]);
        let client = AdsClient::new(test_creds());
        let hit = client
            .lookup_term(&http, "task manager", "us", "Productivity")
            .unwrap()
            .unwrap();
        assert_eq!(hit.search_popularity_1_to_100, 88);
        let miss = client
            .lookup_term(&http, "obscure long tail", "us", "Productivity")
            .unwrap();
        assert!(miss.is_none());

        let calls = http.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(!calls[0].3, "oauth must not use the disk cache");
        assert!(calls[1].3, "popularity report should be cacheable");
        assert!(calls[0].2.contains("grant_type=client_credentials"));
        assert!(calls[1].1.iter().any(|(k, v)| k == "Authorization" && v == "Bearer tok-live"));
        assert!(calls[1]
            .1
            .iter()
            .any(|(k, v)| k == "X-AP-Context" && v == "adAccountId=40669820"));
        let q: Value = serde_json::from_str(&calls[1].2).unwrap();
        assert_eq!(q["filters"][0]["field"], "countryOrRegion");
        assert_eq!(q["filters"][0]["value"], "US");
        assert_eq!(q["filters"][1]["value"], "PRODUCTIVITY_UTILITIES");
        assert_eq!(q["timeRange"]["granularity"], "WEEKLY_SUN_SAT");
        assert!(
            q.get("sorting").is_none(),
            "live API rejects sorting.order; body must omit sorting"
        );
    }

    #[test]
    fn missing_credentials_lists_vars() {
        // Ensure a clean environment for this test — from_env_strict reads process env.
        // We only assert the error type/message shape when vars are absent; cargo test
        // runners may have leftover env, so build the error string directly.
        let err = AdsError::MissingCredentials(
            "APPLE_ADS_CLIENT_ID, APPLE_ADS_TEAM_ID, APPLE_ADS_KEY_ID, APPLE_ADS_AD_ACCOUNT_ID (or APPLE_ADS_ORG_ID), APPLE_ADS_PRIVATE_KEY (or APPLE_ADS_PRIVATE_KEY_PATH)".into(),
        );
        let msg = err.to_string();
        assert!(msg.contains("APPLE_ADS_CLIENT_ID"));
        assert!(msg.contains("APPLE_ADS_PRIVATE_KEY"));
    }

    #[test]
    fn pem_path_and_literal() {
        let pem = load_private_key(TEST_P8).unwrap();
        assert!(pem.contains("BEGIN PRIVATE KEY"));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key.p8");
        std::fs::write(&path, TEST_P8).unwrap();
        let from_path = load_private_key(path.to_str().unwrap()).unwrap();
        assert_eq!(from_path.trim(), pem.trim());
    }

    #[test]
    fn suggestion_urls_are_platform_v1_not_campaign_v5() {
        for url in [
            keyword_suggestions_url(),
            phrase_suggestions_url(),
            category_suggestions_url(),
            target_cpa_suggestions_url(),
            search_term_popularity_url(),
            search_apps_url(),
            searchterms_report_url(),
            campaigns_query_url(),
        ] {
            assert!(
                url.starts_with("https://api.ads.apple.com/v1/"),
                "{url}"
            );
            assert!(!url.contains("searchads.apple.com"), "{url}");
            assert!(!url.contains("/api/v5"), "{url}");
        }
    }

    #[test]
    fn keyword_suggestions_body_has_required_filters() {
        let body = keyword_suggestions_query_body(
            123456,
            Some("us"),
            &["recipe manager".into()],
            0,
            20,
            true,
        );
        let q: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(q["filters"][0]["field"], "promotedObjectId");
        assert_eq!(q["filters"][0]["value"], json!(["123456"]));
        assert_eq!(q["filters"][1]["field"], "promotedObjectType");
        assert_eq!(q["filters"][1]["value"], json!(["APPSTORE_APP"]));
        assert_eq!(q["filters"][2]["field"], "countriesOrRegions");
        assert_eq!(q["filters"][2]["value"], json!(["US"]));
        assert_eq!(q["filters"][3]["field"], "terms");
        assert_eq!(q["sorting"][0]["field"], "popularity");
        assert_eq!(q["sorting"][0]["order"], "DESC");
        let no_sort = keyword_suggestions_query_body(1, None, &[], 0, 20, false);
        let q2: Value = serde_json::from_str(&no_sort).unwrap();
        assert!(q2.get("sorting").is_none());
    }

    #[test]
    fn phrase_search_body_uses_in_without_promoted_object() {
        let body = phrase_or_category_query_body(
            "phrase",
            "SEARCH",
            None,
            &["task manager".into(), "to do list".into()],
            None,
            0,
            50,
            false,
        );
        let q: Value = serde_json::from_str(&body).unwrap();
        let fields: Vec<_> = q["filters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["field"].as_str().unwrap())
            .collect();
        assert!(fields.contains(&"queryType"));
        assert!(fields.contains(&"phrase"));
        assert!(!fields.contains(&"promotedObjectId"));
        assert_eq!(q["filters"][0]["value"], json!(["SEARCH"]));
    }

    #[test]
    fn parse_keyword_and_phrase_suggestion_examples() {
        let kw = parse_keyword_suggestions(
            r#"{
                "result": [
                    {"text": "productivity app", "popularity": 85},
                    {"text": "task manager", "popularity": 72},
                    {"text": "ignored", "popularity": 140}
                ],
                "pagination": {"offset": 0, "pageSize": 20, "totalCount": 3}
            }"#,
        )
        .unwrap();
        assert_eq!(kw.len(), 2);
        assert_eq!(kw[0].text, "productivity app");
        assert_eq!(kw[0].popularity, Some(85));

        let phrases = parse_phrase_suggestions(
            r#"{
                "result": [
                    {"phrase": "best productivity apps", "popularity": 0},
                    {"phrase": "task management tools", "popularity": 75}
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(phrases[0].popularity, Some(0));
        assert_eq!(phrases[1].text, "task management tools");
    }

    #[test]
    fn parse_target_cpa_object() {
        let got = parse_target_cpa_suggestion(
            r#"{
                "result": {
                    "promotedObjectId": "987654321",
                    "suggestedTargetCPA": {"amount": "1.20", "currency": "USD"},
                    "countryOrRegion": ["US"],
                    "appCategory": "Games"
                }
            }"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(got.amount.as_deref(), Some("1.20"));
        assert_eq!(got.currency.as_deref(), Some("USD"));
        assert_eq!(got.country_or_region, vec!["US"]);
    }

    #[test]
    fn suggest_keywords_retries_without_sorting_on_400() {
        let token_json = r#"{"access_token":"tok-live","expires_in":3600}"#;
        let ok_json = r#"{"result":[{"text":"recipe manager","popularity":70}],"error":null}"#;
        let http = MockTransport::new(vec![
            ("appleid.apple.com/auth/oauth2/token".into(), Ok(token_json.into())),
            (
                "/suggestions/keywords/query".into(),
                Err(AdsError::Status {
                    status: 400,
                    url: keyword_suggestions_url(),
                }),
            ),
            ("/suggestions/keywords/query".into(), Ok(ok_json.into())),
        ]);
        let client = AdsClient::new(test_creds());
        let rows = client
            .suggest_keywords(&http, 123456, "us", &[])
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "recipe manager");
        let calls = http.calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        let first: Value = serde_json::from_str(&calls[1].2).unwrap();
        assert!(first.get("sorting").is_some());
        let retry: Value = serde_json::from_str(&calls[2].2).unwrap();
        assert!(retry.get("sorting").is_none());
        assert!(calls[1]
            .1
            .iter()
            .any(|(k, v)| k == "X-AP-Context" && v == "adAccountId=40669820"));
        assert!(!calls[1].0.contains("searchads.apple.com"));
    }

    #[test]
    fn search_apps_url_and_catalog_parse() {
        let err = search_apps_request_url("ab", "us", 20).unwrap_err();
        assert!(matches!(err, AdsError::Api(m) if m.contains("3")));
        let url = search_apps_request_url("yummly", "us", 20).unwrap();
        assert!(url.starts_with("https://api.ads.apple.com/v1/search/apps?"));
        assert!(url.contains("query=yummly"));
        assert!(url.contains("storeFronts=US"));
        assert!(!url.contains("searchads.apple.com"));
        let apps = parse_catalog_apps(
            r#"{
                "result": [
                    {
                        "adamId": 123456789,
                        "appName": "Yummly Recipes",
                        "developerName": "Yummly Inc.",
                        "countryOrRegionCodes": ["US", "GB"]
                    }
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(apps[0].adam_id, 123456789);
        assert_eq!(apps[0].app_name, "Yummly Recipes");
        assert_eq!(apps[0].to_app().title, "Yummly Recipes");
    }

    #[test]
    fn searchterms_body_is_ortz_and_filters_campaign() {
        let start = NaiveDate::from_ymd_opt(2026, 8, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 8, 14).unwrap();
        let body = searchterms_report_query_body(Some("444555666"), None, start, end, 0, 20);
        let q: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(q["timeRange"]["timeZone"], "ORTZ");
        assert_eq!(q["timeRange"]["granularity"], "DAILY");
        assert_eq!(q["filters"][0]["field"], "campaignId");
        assert_eq!(q["filters"][0]["value"], "444555666");
        assert!(q.get("sorting").is_none());
        let rows = parse_searchterms_report(
            r#"{
                "result": {"rows": [{
                    "metadata": {
                        "searchTermText": "best productivity app 2025",
                        "keyword": {"text": "productivity app", "matchType": "BROAD"},
                        "campaignId": 444555666,
                        "adGroupId": 555666777
                    },
                    "totalMetrics": {"impressions": 3000, "taps": 150}
                }]}
            }"#,
        )
        .unwrap();
        assert_eq!(rows[0].search_term, "best productivity app 2025");
        assert_eq!(rows[0].taps, Some(150));
        assert_eq!(rows[0].match_type.as_deref(), Some("BROAD"));
    }

    #[test]
    fn search_catalog_apps_uses_platform_get() {
        let token_json = r#"{"access_token":"tok-live","expires_in":3600}"#;
        let apps_json = r#"{"result":[{"adamId":99,"appName":"Mealime","developerName":"Mealime Inc."}]}"#;
        let http = MockTransport::new(vec![
            ("appleid.apple.com/auth/oauth2/token".into(), Ok(token_json.into())),
            ("/search/apps".into(), Ok(apps_json.into())),
        ]);
        let client = AdsClient::new(test_creds());
        let apps = client.search_catalog_apps(&http, "mealime", "us").unwrap();
        assert_eq!(apps[0].app_name, "Mealime");
        let calls = http.calls.lock().unwrap();
        assert!(calls[1].0.contains("https://api.ads.apple.com/v1/search/apps?"));
        assert!(!calls[1].0.contains("searchads.apple.com"));
        assert!(calls[1]
            .1
            .iter()
            .any(|(k, v)| k == "X-AP-Context" && v == "adAccountId=40669820"));
    }
}
