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
        if let Some(cached) = self.cache.get(url) {
            return Ok(cached);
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

            let mut req = self.agent.get(url);
            for (k, v) in headers {
                req = req.set(k, v);
            }

            match req.call() {
                Ok(resp) => {
                    let body = resp
                        .into_string()
                        .map_err(|e| HttpError::Network(e.to_string()))?;
                    if let Ok(mut last) = self.last_request.lock() {
                        last.insert(family.to_string(), Instant::now());
                    }
                    let _ = self.cache.put(url, &body);
                    return Ok(body);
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
