use std::net::SocketAddr;

/// Runtime configuration, all from environment variables.
#[derive(Debug, Clone)]
pub struct Config {
    /// Address to bind. Default `127.0.0.1:8090` — loopback-only until you
    /// deliberately set a LAN address (docker compose sets `LAN_IP:8090`).
    pub bind: SocketAddr,
    /// Path to the SQLite database file.
    pub db_path: String,
    /// Bearer token required on every `/mcp` request. Required to start.
    pub token: Option<String>,
    /// Honour `X-Forwarded-For` for client IP (only when behind a trusted proxy).
    pub trust_proxy: bool,
    /// Allowed `Host` header values. Empty = accept any host.
    pub allowed_hosts: Vec<String>,
    /// Max auth failures per IP per minute before 429.
    pub auth_fail_limit: u32,
    /// Default LAN discovery window in seconds.
    pub scan_timeout_secs: u64,
    /// How long to wait for a device reply to a query or set, in milliseconds.
    pub state_timeout_ms: u64,
    /// True when `allowed_hosts` came from the built-in default, not the env.
    pub allowed_hosts_from_default: bool,
}

/// Default `Host` allow-list when `ALLOWED_HOSTS` is unset: the bind address,
/// loopback, and `host.docker.internal` (how agent containers reach a
/// host-networked server). Accepting any `Host` leaves the server open to
/// DNS-rebinding — `ALLOWED_HOSTS=*` disables the check and logs a warning at
/// startup.
fn default_allowed_hosts(bind: &SocketAddr) -> Vec<String> {
    let port = bind.port();
    let mut hosts = vec![
        format!("{}:{}", bind.ip(), port),
        format!("localhost:{}", port),
        format!("127.0.0.1:{}", port),
        format!("host.docker.internal:{}", port),
    ];
    hosts.sort();
    hosts.dedup();
    hosts
}

impl Config {
    /// True when the `Host` header allow-list is disabled (`ALLOWED_HOSTS=*`).
    pub fn host_check_disabled(&self) -> bool {
        self.allowed_hosts.is_empty()
    }

    /// True when the bind address is unspecified (0.0.0.0 / ::) and the
    /// allow-list was derived from it — clients will be rejected by the Host
    /// check unless `ALLOWED_HOSTS` is set to the names they use.
    pub fn bind_is_unspecified_with_default_hosts(&self) -> bool {
        self.bind.ip().is_unspecified() && self.allowed_hosts_from_default
    }
}

impl Config {
    pub fn from_env() -> Self {
        let bind: SocketAddr = std::env::var("BIND_ADDR")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| "127.0.0.1:8090".parse().unwrap());
        let db_path = std::env::var("DB_PATH").unwrap_or_else(|_| "tuya-mcp.db".into());
        let token = std::env::var("TUYA_MCP_TOKEN")
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        let trust_proxy = std::env::var("TRUST_PROXY")
            .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);
        let (allowed_hosts, allowed_hosts_from_default) = match std::env::var("ALLOWED_HOSTS") {
            Ok(v) if v.trim() == "*" => (Vec::new(), false),
            Ok(v) => {
                let list: Vec<String> = v
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if list.is_empty() {
                    (default_allowed_hosts(&bind), true)
                } else {
                    (list, false)
                }
            }
            Err(_) => (default_allowed_hosts(&bind), true),
        };
        let auth_fail_limit = std::env::var("AUTH_FAIL_LIMIT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(20);
        let scan_timeout_secs = std::env::var("SCAN_TIMEOUT_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(5);
        let state_timeout_ms = std::env::var("STATE_TIMEOUT_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(2000);
        Self {
            bind,
            db_path,
            token,
            trust_proxy,
            allowed_hosts,
            auth_fail_limit,
            scan_timeout_secs,
            state_timeout_ms,
            allowed_hosts_from_default,
        }
    }
}
