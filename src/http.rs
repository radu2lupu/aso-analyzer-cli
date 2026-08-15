use std::collections::HashMap;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::cache::Cache;

pub const UA: &str = concat!(
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) ",
    "AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15"
);

/// Min seconds between live (uncached) requests, per endpoint family.
fn rate_for(family: &str) -> f64 {
    match family {
        "search" => 3.0,
        "hints" => 1.0,
        "ssr" => 1.5,
        "ads" => 1.0,
        "oauth" => 0.5,
        _ => 1.0,
    }
}

#[derive(Debug, Error)]
pub enum HttpError {
    #[error("HTTP {status} for {url}")]
    Status { status: u16, url: String },
    #[error("network error: {0}")]
    Network(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

pub struct HttpClient {
    cache: Cache,
    last_request: Mutex<HashMap<String, Instant>>,
    agent: ureq::Agent,
}

impl HttpClient {
    pub fn new(cache: Cache) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(30))
            .user_agent(UA)
            .build();
        Self {
            cache,
            last_request: Mutex::new(HashMap::new()),
            agent,
        }
    }

    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    /// GET with caching, rate-limit spacing, and retry on 5xx/429.
    pub fn get(&self, url: &str, family: &str, headers: &[(&str, &str)]) -> Result<String, HttpError> {
        self.exchange("GET", url, family, headers, None, true)
    }

    /// POST with caching (key is method + url + body), rate-limit spacing, and retry.
    pub fn post(
        &self,
        url: &str,
        family: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Result<String, HttpError> {
        self.exchange("POST", url, family, headers, Some(body), true)
    }

    /// POST that never reads or writes the disk cache (OAuth tokens, one-off auth).
    pub fn post_no_cache(
        &self,
        url: &str,
        family: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Result<String, HttpError> {
        self.exchange("POST", url, family, headers, Some(body), false)
    }

    fn exchange(
        &self,
        method: &str,
        url: &str,
        family: &str,
        headers: &[(&str, &str)],
        body: Option<&str>,
        use_cache: bool,
    ) -> Result<String, HttpError> {
        let cache_key = cache_key(method, url, body);
        if use_cache {
            if let Some(cached) = self.cache.get(&cache_key) {
                return Ok(cached);
            }
        }

        let mut last_err: Option<HttpError> = None;
        for attempt in 0..3 {
            {
                let last = self.last_request.lock().unwrap();
                if let Some(prev) = last.get(family) {
                    let min = Duration::from_secs_f64(rate_for(family));
                    let elapsed = prev.elapsed();
                    if elapsed < min {
                        thread::sleep(min - elapsed);
                    }
                }
            }

            let result = match method {
                "POST" => {
                    let mut req = self.agent.post(url);
                    for (k, v) in headers {
                        req = req.set(k, v);
                    }
                    match body {
                        Some(b) => req.send_string(b),
                        None => req.call(),
                    }
                }
                _ => {
                    let mut req = self.agent.get(url);
                    for (k, v) in headers {
                        req = req.set(k, v);
                    }
                    req.call()
                }
            };

            match result {
                Ok(resp) => {
                    let resp_body = resp
                        .into_string()
                        .map_err(|e| HttpError::Network(e.to_string()))?;
                    if let Ok(mut last) = self.last_request.lock() {
                        last.insert(family.to_string(), Instant::now());
                    }
                    if use_cache {
                        let _ = self.cache.put(&cache_key, &resp_body);
                    }
                    return Ok(resp_body);
                }
                Err(ureq::Error::Status(code, resp)) => {
                    if let Ok(mut last) = self.last_request.lock() {
                        last.insert(family.to_string(), Instant::now());
                    }
                    let url_owned = resp.get_url().to_string();
                    let err = HttpError::Status {
                        status: code,
                        url: url_owned,
                    };
                    if matches!(code, 429 | 500 | 502 | 503) && attempt < 2 {
                        let delay = if code == 429 {
                            Duration::from_secs(10)
                        } else {
                            Duration::from_secs(1 << attempt)
                        };
                        eprintln!("  http {code}, retrying in {}s...", delay.as_secs());
                        thread::sleep(delay);
                        last_err = Some(err);
                        continue;
                    }
                    return Err(err);
                }
                Err(ureq::Error::Transport(t)) => {
                    let err = HttpError::Network(t.to_string());
                    if attempt < 2 {
                        thread::sleep(Duration::from_secs(1 << attempt));
                        last_err = Some(err);
                        continue;
                    }
                    return Err(err);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| HttpError::Network("unknown".into())))
    }
}

fn cache_key(method: &str, url: &str, body: Option<&str>) -> String {
    // Keep GET keys as the bare URL so existing ~/.cache/aso-cli/ entries still hit.
    if method == "GET" || body.is_none() {
        url.to_string()
    } else {
        format!("{method}\n{url}\n{}", body.unwrap_or(""))
    }
}
