use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

/// Disk cache for HTTP response bodies (sha256(url).json under cache dir).
#[derive(Debug, Clone)]
pub struct Cache {
    dir: PathBuf,
    ttl: Duration,
    fresh: bool,
}

impl Cache {
    pub fn from_env(fresh: bool) -> Self {
        let dir = std::env::var("ASO_CACHE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                dirs::home_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join(".cache")
                    .join("aso-cli")
            });
        let ttl_secs: u64 = std::env::var("ASO_CACHE_TTL")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(24 * 3600);
        Self {
            dir,
            ttl: Duration::from_secs(ttl_secs),
            fresh,
        }
    }

    pub fn path_for(&self, key: &str) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(key.as_bytes());
        let hex = hex_encode(hasher.finalize().as_slice());
        self.dir.join(format!("{hex}.json"))
    }

    pub fn get(&self, key: &str) -> Option<String> {
        if self.fresh {
            return None;
        }
        let path = self.path_for(key);
        let meta = fs::metadata(&path).ok()?;
        let modified = meta.modified().ok()?;
        let age = SystemTime::now().duration_since(modified).ok()?;
        if age >= self.ttl {
            return None;
        }
        // Cache stores a JSON-encoded string (matching the Python json.dump of a str).
        let raw = fs::read_to_string(&path).ok()?;
        serde_json::from_str::<String>(&raw).ok()
    }

    pub fn put(&self, key: &str, value: &str) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let path = self.path_for(key);
        let encoded = serde_json::to_string(value)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        atomic_write(&path, encoded.as_bytes())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

/// Epoch seconds helper used by tests.
#[allow(dead_code)]
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn cache_roundtrip() {
        let dir = tempdir().unwrap();
        let cache = Cache {
            dir: dir.path().to_path_buf(),
            ttl: Duration::from_secs(3600),
            fresh: false,
        };
        assert!(cache.get("http://example.com").is_none());
        cache.put("http://example.com", r#"{"ok":true}"#).unwrap();
        assert_eq!(
            cache.get("http://example.com").as_deref(),
            Some(r#"{"ok":true}"#)
        );
    }

    #[test]
    fn fresh_bypasses_reads() {
        let dir = tempdir().unwrap();
        let mut cache = Cache {
            dir: dir.path().to_path_buf(),
            ttl: Duration::from_secs(3600),
            fresh: false,
        };
        cache.put("k", "v").unwrap();
        cache.fresh = true;
        assert!(cache.get("k").is_none());
    }
}
