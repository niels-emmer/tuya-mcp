//! The Tuya LAN transport: a small trait plus its `rustuya`-backed
//! implementation.
//!
//! Everything above this module (the device service, the MCP tools) talks to
//! devices only through [`TuyaBackend`]. That boundary keeps the protocol
//! library swappable and lets tests run the full tool surface against a fake
//! device with no hardware and no network.

use crate::store::Device as DeviceConfig;
use anyhow::{Context, Result, anyhow};
use rustuya::tokio::{ConnectLimiter, Device as TuyaLink, Discovery, Event, Message, Version};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// A device found by LAN discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredDevice {
    pub id: String,
    pub ip: String,
    pub version: Option<String>,
    pub product_key: Option<String>,
}

/// A snapshot of a device's data points.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DpsState {
    pub dps: Map<String, Value>,
    /// When this state was last updated (RFC3339 UTC).
    pub at: String,
}

/// The result of sending DPs: what we sent, and whether the device's reply
/// confirms the values.
#[derive(Debug, Clone, Serialize)]
pub struct SetOutcome {
    pub confirmed: bool,
    pub state: Option<DpsState>,
}

/// Connection state for a configured device.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LinkStatus {
    pub connected: bool,
    pub last_error: Option<String>,
}

/// A boxed future returned by the transport trait (the trait stays
/// object-safe so the service can hold `Arc<dyn TuyaBackend>`).
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// The transport contract. One implementation talks to real hardware, the
/// test implementation answers from memory.
pub trait TuyaBackend: Send + Sync {
    /// Broadcast-probe the LAN for `timeout` and return every device that
    /// answered or announced itself.
    fn scan(&self, timeout: Duration) -> BoxFuture<'_, Result<Vec<DiscoveredDevice>>>;

    /// Resolve one device by id through discovery (cached or an active probe).
    fn find<'a>(
        &'a self,
        id: &'a str,
        timeout: Duration,
    ) -> BoxFuture<'a, Option<DiscoveredDevice>>;

    /// Ensure a live link for this device. Creates it on first call and
    /// rebuilds it when the address, version or key changed.
    fn ensure<'a>(&'a self, dev: &'a DeviceConfig) -> BoxFuture<'a, Result<()>>;

    /// Drop any link and cached state for this device id.
    fn forget<'a>(&'a self, id: &'a str) -> BoxFuture<'a, ()>;

    /// Query the device and wait (up to `timeout`) for its status reply,
    /// merged over the last state we saw.
    fn get_state<'a>(
        &'a self,
        dev: &'a DeviceConfig,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<DpsState>>;

    /// Send one or more DPs and wait (up to `timeout`) for the device to
    /// report the values back.
    fn set_dps<'a>(
        &'a self,
        dev: &'a DeviceConfig,
        dps: Map<String, Value>,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<SetOutcome>>;

    /// Fire DPs without waiting for the device to echo them: send, then wait up
    /// to `ack_wait` for any reply frame (an ack or a status push). Used for a
    /// sequence of writes to the same DP, where an echo is never expected —
    /// returns whether the device answered.
    fn fire_dps<'a>(
        &'a self,
        dev: &'a DeviceConfig,
        dps: Map<String, Value>,
        ack_wait: Duration,
    ) -> BoxFuture<'a, Result<bool>>;

    /// Current link state for a configured device.
    fn link_status(&self, id: &str) -> LinkStatus;

    /// The last state we saw for a device (from query replies, set replies or
    /// unsolicited pushes), if any.
    fn cached_state(&self, id: &str) -> Option<DpsState>;
}

/// Parse a status frame payload (`{"dps":{...}}`) into its DPS map.
pub fn dps_from_message(msg: &Message) -> Option<Map<String, Value>> {
    let v: Value = serde_json::from_slice(&msg.payload).ok()?;
    v.get("dps")?.as_object().cloned()
}

fn lock_read<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(|e| e.into_inner())
}

fn lock_write<T>(l: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(|e| e.into_inner())
}

fn merge_into(states: &RwLock<HashMap<String, DpsState>>, id: &str, dps: Map<String, Value>) {
    let mut map = lock_write(states);
    let entry = map.entry(id.to_string()).or_default();
    entry.dps.extend(dps);
    entry.at = now();
}

struct LinkEntry {
    handle: TuyaLink,
    /// ip|version|key-digest the link was built from — a change forces a rebuild.
    fingerprint: String,
}

fn fingerprint(dev: &DeviceConfig) -> String {
    let mut h = Sha256::new();
    h.update(dev.ip.as_deref().unwrap_or("").as_bytes());
    h.update(b"|");
    h.update(dev.version.as_bytes());
    h.update(b"|");
    h.update(dev.local_key.as_bytes());
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn parse_version(v: &str) -> Result<Version> {
    Version::parse(v).ok_or_else(|| anyhow!("unsupported protocol version '{v}'"))
}

/// The human-readable reason a link is not up (auth failure first — it is the
/// most actionable), if any.
fn link_problem(handle: &TuyaLink) -> Option<String> {
    if let Some(err) = handle.watch_error().borrow().clone() {
        return Some(format!("{err}"));
    }
    let failure = *handle.watch_failure().borrow();
    failure.map(|f| f.as_str().to_string())
}

async fn wait_ready(handle: &TuyaLink, timeout: Duration) -> Result<(), String> {
    if handle.is_connected() {
        return match handle.watch_error().borrow().as_ref() {
            Some(err) => Err(format!("{err}")),
            None => Ok(()),
        };
    }
    match handle
        .wait_connected(timeout.min(Duration::from_secs(5)))
        .await
    {
        Ok(()) => Ok(()),
        Err(e) => {
            let reason = link_problem(handle).unwrap_or_else(|| e.to_string());
            Err(reason)
        }
    }
}

/// Drain the device listener until a frame with a status map arrives, merging
/// every frame seen into `merged`. Returns true when at least one frame
/// arrived before the deadline.
async fn collect_frames<F: Fn(&Map<String, Value>) -> bool>(
    listener: &mut rustuya::tokio::Listener,
    deadline: Instant,
    merged: &mut Map<String, Value>,
    stop_when: F,
) -> bool {
    let mut got = false;
    loop {
        if stop_when(merged) {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, listener.recv()).await {
            Ok(Some(Event::Frame(msg))) => {
                if let Some(dps) = dps_from_message(&msg)
                    && !dps.is_empty()
                {
                    got = true;
                    merged.extend(dps);
                }
            }
            Ok(Some(Event::Lagged(_))) => continue,
            Ok(None) => break,
            Err(_) => break,
        }
    }
    got
}

fn all_match(state: &Map<String, Value>, want: &Map<String, Value>) -> bool {
    want.iter()
        .all(|(k, v)| state.get(k).is_some_and(|have| have == v))
}

/// The real transport: one `rustuya` device actor per configured device, plus
/// one shared UDP discovery socket set.
pub struct RealBackend {
    discovery: Discovery,
    limiter: ConnectLimiter,
    links: RwLock<HashMap<String, LinkEntry>>,
    states: Arc<RwLock<HashMap<String, DpsState>>>,
}

impl RealBackend {
    /// Create the shared discovery listener. Fails when the UDP discovery
    /// ports (6666/6667/7000) cannot be opened.
    pub fn new() -> Result<Self> {
        let discovery =
            Discovery::new().context("open Tuya UDP discovery sockets (UDP 6666/6667/7000)")?;
        Ok(Self {
            discovery,
            limiter: ConnectLimiter::new(64),
            links: RwLock::new(HashMap::new()),
            states: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    fn build_link(&self, dev: &DeviceConfig) -> Result<TuyaLink> {
        let version = parse_version(&dev.version)?;
        let mut builder =
            TuyaLink::builder(dev.id.clone(), dev.local_key.clone()).connect_limiter(&self.limiter);
        builder = match (dev.ip.as_deref(), version) {
            // Known address, auto version: wait for an announcement that names
            // the version, and let discovery re-wake the device on IP changes.
            (Some(ip), Version::Auto) => builder
                .address(ip)
                .version(Version::Auto)
                .rediscover(&self.discovery),
            (Some(ip), v) => builder.address(ip).version(v),
            // No address: discovery resolves it (and the version, if auto).
            (None, v) => builder.version(v).rediscover(&self.discovery),
        };
        builder.connect().map_err(|e| anyhow!("{e}"))
    }

    fn handle(&self, id: &str) -> Result<TuyaLink> {
        lock_read(&self.links)
            .get(id)
            .map(|e| e.handle.clone())
            .ok_or_else(|| anyhow!("no link for device {id}"))
    }

    fn cached_map(&self, id: &str) -> Map<String, Value> {
        lock_read(&self.states)
            .get(id)
            .map(|s| s.dps.clone())
            .unwrap_or_default()
    }
}

fn device_info(i: rustuya::tokio::DeviceInfo) -> DiscoveredDevice {
    DiscoveredDevice {
        id: i.id,
        ip: i.ip.to_string(),
        version: i.version.map(|v| v.as_str().to_string()),
        product_key: i.product_key,
    }
}

impl TuyaBackend for RealBackend {
    fn scan(&self, timeout: Duration) -> BoxFuture<'_, Result<Vec<DiscoveredDevice>>> {
        Box::pin(async move {
            // `scan(window)` yields only *new or changed* announcements — a
            // device that keeps announcing the same details is deduped, so on a
            // long-running server that call returns nothing. Merge in every
            // device the discovery cache saw recently (announcements refresh
            // `last_seen` each time) so a scan always reports the LAN as it is.
            let fresh_window = timeout.max(Duration::from_secs(15));
            let mut by_id: HashMap<String, DiscoveredDevice> = self
                .discovery
                .scan(timeout)
                .await
                .into_iter()
                .map(device_info)
                .map(|d| (d.id.clone(), d))
                .collect();
            for info in self.discovery.known() {
                let fresh = self
                    .discovery
                    .last_seen(&info.id)
                    .is_some_and(|seen| seen <= fresh_window);
                if fresh {
                    by_id
                        .entry(info.id.clone())
                        .or_insert_with(|| device_info(info));
                }
            }
            let mut found: Vec<DiscoveredDevice> = by_id.into_values().collect();
            // Deterministic order: by IPv4 numeric value, then id.
            found.sort_by_key(|d| {
                (
                    d.ip.parse::<std::net::Ipv4Addr>()
                        .map(u32::from)
                        .unwrap_or(u32::MAX),
                    d.id.clone(),
                )
            });
            Ok(found)
        })
    }

    fn find<'a>(
        &'a self,
        id: &'a str,
        timeout: Duration,
    ) -> BoxFuture<'a, Option<DiscoveredDevice>> {
        Box::pin(async move { self.discovery.find(id, timeout).await.ok().map(device_info) })
    }

    fn ensure<'a>(&'a self, dev: &'a DeviceConfig) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let fp = fingerprint(dev);
            if let Some(entry) = lock_read(&self.links).get(&dev.id)
                && entry.fingerprint == fp
            {
                return Ok(());
            }
            // Config changed (or first connect): drop the old actor, build a new one.
            let old = lock_write(&self.links).remove(&dev.id);
            if let Some(old) = old {
                old.handle.close().await;
                lock_write(&self.states).remove(&dev.id);
            }
            let handle = self.build_link(dev)?;

            // Keep the shared state cache fed by unsolicited pushes, so
            // list_devices shows a recent reading without querying every device.
            let states = self.states.clone();
            let watcher = handle.clone();
            let id = dev.id.clone();
            tokio::spawn(async move {
                let mut status = watcher.watch_status();
                if let Some(msg) = status.borrow_and_update().clone()
                    && let Some(dps) = dps_from_message(&msg)
                {
                    merge_into(&states, &id, dps);
                }
                loop {
                    if status.changed().await.is_err() {
                        break;
                    }
                    if let Some(msg) = status.borrow_and_update().clone()
                        && let Some(dps) = dps_from_message(&msg)
                    {
                        merge_into(&states, &id, dps);
                    }
                }
            });

            lock_write(&self.links).insert(
                dev.id.clone(),
                LinkEntry {
                    handle,
                    fingerprint: fp,
                },
            );
            Ok(())
        })
    }

    fn forget<'a>(&'a self, id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let old = lock_write(&self.links).remove(id);
            lock_write(&self.states).remove(id);
            if let Some(old) = old {
                old.handle.close().await;
            }
        })
    }

    fn get_state<'a>(
        &'a self,
        dev: &'a DeviceConfig,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<DpsState>> {
        Box::pin(async move {
            self.ensure(dev).await?;
            let handle = self.handle(&dev.id)?;
            if let Err(reason) = wait_ready(&handle, timeout).await {
                return Err(anyhow!("device {} is not connected: {reason}", dev.name));
            }

            // Subscribe before firing so the reply cannot race the subscription.
            let mut listener = handle.listener();
            handle.query().await.context("queue status query")?;

            // Wait for the first status frame, then a short grace window for
            // any follow-up frames — a reply usually arrives in well under a
            // second, so there is no reason to sit out the whole timeout.
            let mut merged = self.cached_map(&dev.id);
            let deadline = Instant::now() + timeout;
            let mut grace: Option<Instant> = None;
            let mut got = false;
            loop {
                let until = grace.unwrap_or(deadline);
                let remaining = until.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match tokio::time::timeout(remaining, listener.recv()).await {
                    Ok(Some(Event::Frame(msg))) => {
                        if let Some(dps) = dps_from_message(&msg)
                            && !dps.is_empty()
                        {
                            got = true;
                            merged.extend(dps);
                            grace
                                .get_or_insert_with(|| Instant::now() + Duration::from_millis(150));
                        }
                    }
                    Ok(Some(Event::Lagged(_))) => continue,
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
            if !got {
                let reason = link_problem(&handle);
                return Err(anyhow!(
                    "no status reply from {} within {}ms{}",
                    dev.name,
                    timeout.as_millis(),
                    reason.map(|r| format!(" ({r})")).unwrap_or_default()
                ));
            }
            let state = DpsState {
                dps: merged,
                at: now(),
            };
            merge_into(&self.states, &dev.id, state.dps.clone());
            Ok(state)
        })
    }

    fn set_dps<'a>(
        &'a self,
        dev: &'a DeviceConfig,
        dps: Map<String, Value>,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<SetOutcome>> {
        Box::pin(async move {
            self.ensure(dev).await?;
            let handle = self.handle(&dev.id)?;
            if let Err(reason) = wait_ready(&handle, timeout).await {
                return Err(anyhow!("device {} is not connected: {reason}", dev.name));
            }

            let mut listener = handle.listener();
            handle
                .set_dps(Value::Object(dps.clone()))
                .await
                .context("queue DP update")?;

            let mut merged = self.cached_map(&dev.id);
            let deadline = Instant::now() + timeout;
            let mut confirmed =
                collect_frames(&mut listener, deadline, &mut merged, |m| all_match(m, &dps)).await
                    && all_match(&merged, &dps);

            // Some devices ack a set with a partial frame or none at all. If the
            // echo did not confirm every value, ask for a status query and listen
            // once more before reporting `confirmed: false`.
            if !confirmed {
                let _ = handle.query().await;
                let extra = Instant::now() + (timeout / 2).max(Duration::from_millis(200));
                let _ =
                    collect_frames(&mut listener, extra, &mut merged, |m| all_match(m, &dps)).await;
                confirmed = all_match(&merged, &dps);
            }

            let state = DpsState {
                dps: merged,
                at: now(),
            };
            merge_into(&self.states, &dev.id, state.dps.clone());
            Ok(SetOutcome {
                confirmed,
                state: Some(state),
            })
        })
    }

    fn fire_dps<'a>(
        &'a self,
        dev: &'a DeviceConfig,
        dps: Map<String, Value>,
        ack_wait: Duration,
    ) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            self.ensure(dev).await?;
            let handle = self.handle(&dev.id)?;
            // A Tuya device may drop a LAN link when another client connects;
            // rustuya reconnects in the background, so give it a few seconds
            // before giving up on this write.
            if let Err(reason) = wait_ready(&handle, ack_wait.max(Duration::from_secs(3))).await {
                return Err(anyhow!("device {} is not connected: {reason}", dev.name));
            }
            let mut listener = handle.listener();
            handle
                .set_dps(Value::Object(dps))
                .await
                .context("queue DP update")?;
            let deadline = Instant::now() + ack_wait;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Ok(false);
                }
                match tokio::time::timeout(remaining, listener.recv()).await {
                    Ok(Some(Event::Frame(msg))) => {
                        if let Some(d) = dps_from_message(&msg)
                            && !d.is_empty()
                        {
                            merge_into(&self.states, &dev.id, d);
                            return Ok(true);
                        }
                    }
                    Ok(Some(Event::Lagged(_))) => continue,
                    Ok(_) | Err(_) => return Ok(false),
                }
            }
        })
    }

    fn link_status(&self, id: &str) -> LinkStatus {
        match lock_read(&self.links).get(id) {
            Some(e) => LinkStatus {
                connected: e.handle.is_connected(),
                last_error: link_problem(&e.handle),
            },
            None => LinkStatus::default(),
        }
    }

    fn cached_state(&self, id: &str) -> Option<DpsState> {
        lock_read(&self.states).get(id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn msg(payload: &str) -> Message {
        Message {
            seqno: 1,
            cmd: 8,
            retcode: Some(0),
            payload: payload.as_bytes().to_vec(),
        }
    }

    #[test]
    fn parses_dps_from_frame_payload() {
        let m = msg(r#"{"dps":{"1":true,"20":"white"}}"#);
        let dps = dps_from_message(&m).unwrap();
        assert_eq!(dps["1"], json!(true));
        assert_eq!(dps["20"], json!("white"));
        assert!(dps_from_message(&msg("not json")).is_none());
        assert!(dps_from_message(&msg(r#"{"t":1}"#)).is_none());
    }

    #[test]
    fn all_match_compares_equality() {
        let have: Map<String, Value> =
            serde_json::from_value(json!({"20": true, "21": "colour"})).unwrap();
        let want: Map<String, Value> = serde_json::from_value(json!({"20": true})).unwrap();
        assert!(all_match(&have, &want));
        let want: Map<String, Value> = serde_json::from_value(json!({"20": false})).unwrap();
        assert!(!all_match(&have, &want));
    }
}
