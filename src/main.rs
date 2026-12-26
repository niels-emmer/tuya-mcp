use anyhow::{Context, Result, bail};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::{Json, Router};
use clap::{Parser, Subcommand};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tower_http::limit::RequestBodyLimitLayer;
use tuya_mcp::audit;
use tuya_mcp::auth::{self, Auth};
use tuya_mcp::config::Config;
use tuya_mcp::db::Db;
use tuya_mcp::import;
use tuya_mcp::mcp::{RequestAuth, TuyaServer};
use tuya_mcp::service::DeviceService;
use tuya_mcp::store;
use tuya_mcp::tuya::RealBackend;

use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

#[derive(Parser)]
#[command(
    name = "tuya-mcp",
    version,
    about = "LAN-only Tuya device discovery and control for AI agents over MCP"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the MCP HTTP server (default).
    Serve,
    /// Import devices from a tinytuya `devices.json` export (never prints keys).
    Import {
        /// Path to the devices.json file.
        file: String,
        /// Overwrite devices that are already configured.
        #[arg(long)]
        overwrite: bool,
    },
    /// List configured devices (no secrets printed).
    Devices,
    /// Remove a configured device by id or name.
    Remove { device: String },
    /// Show recent audit log entries, newest first.
    AuditLog {
        /// Maximum number of entries to show.
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Probe the local health endpoint (used by the container healthcheck).
    Health,
}

#[derive(Clone)]
struct HttpState {
    token: Arc<String>,
    limiter: Arc<auth::RateLimiter>,
    trust_proxy: bool,
}

type AppStatePair = (
    HttpState,
    StreamableHttpService<TuyaServer, LocalSessionManager>,
);

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "tuya_mcp=info,tower_http=warn".into()),
        )
        .init();

    let cli = Cli::parse();
    let cfg = Config::from_env();
    let db = Db::open(&cfg.db_path)?;

    match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => serve(cfg, db).await,
        Command::Import { file, overwrite } => cmd_import(&db, &file, overwrite),
        Command::Devices => cmd_devices(&db),
        Command::Remove { device } => cmd_remove(&db, &device),
        Command::AuditLog { limit } => cmd_audit_log(&db, limit),
        Command::Health => cmd_health(&cfg).await,
    }
}

fn record_admin(db: &Db, action: &str, target: Option<&str>, ok: bool, detail: Option<&str>) {
    let entry = audit::NewEntry {
        actor_type: audit::ACTOR_ADMIN,
        actor: audit::ACTOR_ADMIN,
        action,
        target,
        outcome: if ok {
            audit::OUTCOME_OK
        } else {
            audit::OUTCOME_ERROR
        },
        detail,
    };
    if let Err(e) = audit::record(db, &entry) {
        eprintln!("warning: failed to record audit entry: {e}");
    }
}

fn cmd_import(db: &Db, file: &str, overwrite: bool) -> Result<()> {
    let text = std::fs::read_to_string(file).with_context(|| format!("read {file}"))?;
    let parsed = import::parse_devices_json(&text).map_err(|e| anyhow::anyhow!(e))?;

    let mut added = 0usize;
    let mut updated = 0usize;
    let mut skipped = 0usize;
    for d in &parsed.devices {
        match store::insert(db, d) {
            Ok(_) => {
                added += 1;
                println!("added    {}  ({})", d.name, d.id);
            }
            Err(store::StoreError::AlreadyExists(_)) if overwrite => {
                let patch = store::DevicePatch {
                    name: Some(d.name.clone()),
                    local_key: Some(d.local_key.clone()),
                    ip: d.ip.clone(),
                    version: Some(d.version.clone()),
                    kind: Some(d.kind.clone()),
                };
                // Only device-specific fields; existing kind is preserved.
                let patch = store::DevicePatch {
                    kind: None,
                    ..patch
                };
                store::update(db, &d.id, &patch).map_err(|e| anyhow::anyhow!("{e}"))?;
                updated += 1;
                println!("updated  {}  ({})", d.name, d.id);
            }
            Err(store::StoreError::AlreadyExists(_)) => {
                skipped += 1;
                println!(
                    "exists   {}  ({}) — use --overwrite to update",
                    d.name, d.id
                );
            }
            Err(e) => {
                skipped += 1;
                println!("skipped  {}  ({}) — {e}", d.name, d.id);
            }
        }
    }
    for e in &parsed.errors {
        println!("invalid  {e}");
    }
    let summary = format!(
        "added={added} updated={updated} skipped={skipped} invalid={}",
        parsed.errors.len()
    );
    println!("done: {summary}");
    // Counts only in the audit detail — never key material. The path is clipped
    // by the audit layer.
    record_admin(db, "import", Some(file), true, Some(&summary));
    Ok(())
}

fn cmd_devices(db: &Db) -> Result<()> {
    let devs = store::list(db).map_err(|e| anyhow::anyhow!("{e}"))?;
    if devs.is_empty() {
        println!(
            "no devices configured — scan the LAN from an agent, or run: tuya-mcp import <devices.json>"
        );
        return Ok(());
    }
    for d in devs {
        println!(
            "{}\t{}\t{}\t{}\t{}",
            d.id,
            d.name,
            d.ip.as_deref().unwrap_or("-"),
            d.version,
            d.kind
        );
    }
    Ok(())
}

fn cmd_remove(db: &Db, device: &str) -> Result<()> {
    let dev = store::find_ref(db, device).map_err(|e| anyhow::anyhow!("{e}"))?;
    let removed = store::delete(db, &dev.id).map_err(|e| anyhow::anyhow!("{e}"))?;
    if removed {
        record_admin(db, "remove_device", Some(&dev.id), true, None);
        println!("removed {} ({})", dev.name, dev.id);
    } else {
        bail!("device '{}' not found", dev.id);
    }
    Ok(())
}

fn cmd_audit_log(db: &Db, limit: u32) -> Result<()> {
    fn cell(s: &str) -> String {
        s.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect()
    }
    let rows = audit::list(db, limit)?;
    for r in &rows {
        println!(
            "{}\t{}\t{}:{}\t{}\t{}\t{}\t{}",
            r.id,
            cell(&r.ts),
            cell(&r.actor_type),
            cell(&r.actor),
            cell(&r.action),
            cell(r.target.as_deref().unwrap_or("-")),
            cell(&r.outcome),
            cell(r.detail.as_deref().unwrap_or("-")),
        );
    }
    record_admin(db, "audit_log", None, true, None);
    Ok(())
}

async fn cmd_health(cfg: &Config) -> Result<()> {
    let port = cfg.bind.port();
    let connect_ip = if cfg.bind.ip().is_unspecified() {
        "127.0.0.1".to_string()
    } else {
        cfg.bind.ip().to_string()
    };
    let host_hdr = if cfg.allowed_hosts.is_empty()
        || cfg
            .allowed_hosts
            .iter()
            .any(|h| h == &format!("{connect_ip}:{port}"))
    {
        format!("{connect_ip}:{port}")
    } else {
        cfg.allowed_hosts[0].clone()
    };
    let ok = tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let mut stream = match std::net::TcpStream::connect((connect_ip.as_str(), port)) {
            Ok(s) => s,
            Err(_) => return false,
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let req = format!("GET /health HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n\r\n");
        if stream.write_all(req.as_bytes()).is_err() {
            return false;
        }
        let mut buf = String::new();
        let _ = stream.read_to_string(&mut buf);
        buf.starts_with("HTTP/1.1 200") || buf.starts_with("HTTP/1.0 200")
    })
    .await
    .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        bail!("health check failed")
    }
}

async fn serve(cfg: Config, db: Db) -> Result<()> {
    let token = cfg.token.clone().ok_or_else(|| {
        anyhow::anyhow!(
            "TUYA_MCP_TOKEN is required — set it to a long random secret, e.g. `openssl rand -hex 32`"
        )
    })?;
    if token.len() < 16 {
        bail!(
            "TUYA_MCP_TOKEN is too short — use at least 16 characters (e.g. `openssl rand -hex 32`)"
        );
    }

    let backend = Arc::new(
        RealBackend::new().context("start Tuya LAN transport (UDP discovery could not open)")?,
    );
    let svc = Arc::new(DeviceService::new(
        db.clone(),
        backend,
        Duration::from_secs(cfg.scan_timeout_secs),
        Duration::from_millis(cfg.state_timeout_ms),
    ));

    // Open links for configured devices in the background, so pushes and the
    // state cache start filling before the first tool call.
    let warm = svc.clone();
    tokio::spawn(async move {
        let n = warm.warm_up().await;
        tracing::info!("link set up for {n} configured device(s)");
    });

    if cfg.host_check_disabled() {
        tracing::warn!(
            "ALLOWED_HOSTS=* — Host header validation is DISABLED; DNS-rebinding protection is off"
        );
    } else if cfg.bind_is_unspecified_with_default_hosts() {
        tracing::warn!(
            "BIND_ADDR is unspecified and ALLOWED_HOSTS is unset — the derived Host allow-list \
             ({} : bind address, localhost, 127.0.0.1, host.docker.internal) will reject clients \
             that use the host's LAN IP. Set ALLOWED_HOSTS to the names clients use.",
            cfg.bind
        );
    } else {
        tracing::info!("allowed Host headers: {}", cfg.allowed_hosts.join(", "));
    }

    let limiter = Arc::new(auth::RateLimiter::new(cfg.auth_fail_limit));
    let state = HttpState {
        token: Arc::new(token),
        limiter,
        trust_proxy: cfg.trust_proxy,
    };

    let mut http_cfg = StreamableHttpServerConfig::default()
        .with_json_response(true)
        .with_legacy_session_mode(false);
    if !cfg.allowed_hosts.is_empty() {
        http_cfg = http_cfg.with_allowed_hosts(cfg.allowed_hosts.clone());
    } else {
        http_cfg = http_cfg.disable_allowed_hosts();
    }

    let session_manager = Arc::new(LocalSessionManager::default());
    let svc_for_service = svc.clone();
    let service = StreamableHttpService::new(
        move || Ok(TuyaServer::new(svc_for_service.clone())),
        session_manager,
        http_cfg,
    );

    let app = Router::new()
        .route("/health", get(health))
        .route("/mcp", any(mcp_handler))
        .layer(RequestBodyLimitLayer::new(1024 * 1024))
        .layer(axum::middleware::from_fn(security_headers))
        .with_state((state, service));

    let listener = tokio::net::TcpListener::bind(cfg.bind).await?;
    tracing::info!("tuya-mcp listening on {}", cfg.bind);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    Ok(())
}

async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok" }))
}

/// Baseline security headers for every response.
async fn security_headers(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    headers.insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        axum::http::HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        axum::http::header::X_FRAME_OPTIONS,
        axum::http::HeaderValue::from_static("DENY"),
    );
    headers.insert(
        axum::http::header::REFERRER_POLICY,
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    resp
}

/// Resolve on Ctrl-C or (on Unix) SIGTERM, so `docker stop` triggers graceful shutdown.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

async fn mcp_handler(
    State((state, service)): State<AppStatePair>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    req: axum::extract::Request,
) -> Response {
    let ip = client_ip(&headers, addr, state.trust_proxy);
    if state.limiter.is_blocked(&ip) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            "too many failed auth attempts",
        )
            .into_response();
    }

    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(auth::bearer_from_header)
        .unwrap_or("");
    if !auth::verify_token(&state.token, token) {
        state.limiter.record_failure(&ip);
        return (StatusCode::UNAUTHORIZED, "invalid or missing bearer token").into_response();
    }
    state.limiter.record_success(&ip);

    // Inject the auth context so the MCP handler can read it from the request
    // extensions for the audit trail.
    let mut req = req;
    req.extensions_mut().insert(RequestAuth(Auth::Agent));

    use tower::Service;
    let mut svc = service;
    match svc.call(req).await {
        Ok(resp) => resp.into_response(),
        Err(e) => {
            // Internal detail goes to the log, not to the caller.
            tracing::error!("mcp service error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// Resolve the client IP for rate limiting.
///
/// `X-Forwarded-For` is client-controlled: a proxy appends the real peer to the
/// *end* of the list, so we take the last entry (the one appended by the
/// trusted proxy) and fall back to the socket peer when absent or malformed.
fn client_ip(headers: &HeaderMap, addr: SocketAddr, trust_proxy: bool) -> String {
    if trust_proxy
        && let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok())
        && let Some(last) = xff.rsplit(',').next()
        && let Ok(ip) = last.trim().parse::<std::net::IpAddr>()
    {
        // Only a real IP is accepted as the limiter key — a garbage or
        // attacker-chosen value cannot mint a fresh bucket.
        return ip.to_string();
    }
    addr.ip().to_string()
}
