//! Bearer-token authentication and the per-IP auth failure limiter.
//!
//! One static token (`TUYA_MCP_TOKEN`) guards every `/mcp` request. It is
//! compared in constant time over SHA-256 digests so neither content nor length
//! leaks through timing.

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Result of authenticating a bearer token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Auth {
    /// A valid bearer token.
    Agent,
    /// No or invalid credentials.
    Invalid,
}

/// Compare two byte strings without short-circuiting on the first mismatch.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().into()
}

/// True when `candidate` matches `expected`. Both sides are hashed first, so
/// the comparison is over fixed-length digests.
pub fn verify_token(expected: &str, candidate: &str) -> bool {
    if expected.is_empty() || candidate.is_empty() {
        return false;
    }
    constant_time_eq(&sha256(expected.as_bytes()), &sha256(candidate.as_bytes()))
}

/// Extract a bearer token from an `Authorization` header value.
pub fn bearer_from_header(value: &str) -> Option<&str> {
    value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
}

/// Upper bound for tracked IPs. The map is in-memory state keyed by client
/// address; a flood of distinct addresses must not grow it without limit.
const MAX_TRACKED_IPS: usize = 4096;

/// In-memory per-IP failure counter for auth attempts.
pub struct RateLimiter {
    limit: u32,
    window: Duration,
    failures: Mutex<HashMap<String, (u32, Instant)>>,
}

impl RateLimiter {
    pub fn new(limit: u32) -> Self {
        Self::with_window(limit, Duration::from_secs(60))
    }

    /// Construct a limiter with an explicit window (used by tests).
    pub fn with_window(limit: u32, window: Duration) -> Self {
        Self {
            limit,
            window,
            failures: Mutex::new(HashMap::new()),
        }
    }

    /// Returns true if the IP is currently blocked.
    pub fn is_blocked(&self, ip: &str) -> bool {
        let mut map = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((count, since)) = map.get(ip) {
            if since.elapsed() > self.window {
                map.remove(ip);
                return false;
            }
            return *count >= self.limit;
        }
        false
    }

    pub fn record_failure(&self, ip: &str) {
        let mut map = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= MAX_TRACKED_IPS && !map.contains_key(ip) {
            // Drop expired buckets first; if still full, reset. Memory stays
            // bounded and the limit still applies to this IP from here on.
            let window = self.window;
            map.retain(|_, (_, since)| since.elapsed() <= window);
            if map.len() >= MAX_TRACKED_IPS {
                map.clear();
            }
        }
        let entry = map.entry(ip.to_string()).or_insert((0, Instant::now()));
        if entry.1.elapsed() > self.window {
            *entry = (0, Instant::now());
        }
        entry.0 += 1;
    }

    /// Number of IPs currently tracked (exposed for tests).
    #[doc(hidden)]
    pub fn tracked_len(&self) -> usize {
        self.failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    pub fn record_success(&self, ip: &str) {
        self.failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(ip);
    }
}
