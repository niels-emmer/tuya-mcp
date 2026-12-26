//! The device service: every tool-level operation in one place, above the
//! transport trait and the store. `mcp.rs` and `main.rs` are thin adapters
//! over this module.

use crate::db::Db;
use crate::dp::{self, DeviceKind, ids};
use crate::store::{self, Device, DevicePatch, NewDevice, StoreError};
use crate::tuya::{DiscoveredDevice, DpsState, LinkStatus, TuyaBackend};
use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The agent-facing guide, served by the `help` tool and the `tuya://guide`
/// MCP resource.
pub const GUIDE: &str = r#"# tuya-mcp guide

Control Tuya devices on the local network. No Tuya cloud is contacted at runtime.

## Workflow

1. `scan_network` — lists every Tuya device that answered UDP discovery
   (id, ip, version, product_key, configured).
2. A device needs its 16-character `local_key` before it can be controlled.
   Keys come from a one-time export (see the README); ask the operator. Then:

   `add_device(id, local_key, name?, ip?, version?, kind?)`

   - `version` — the value `scan_network` reported (`3.3`, `3.4`, `3.5`), or omit for `auto`.
   - `kind` — `auto` (default), `light`, `lightbar`, `switch`, `cover`, `sensor`, `raw`.
   - The result reports `reachable` and the first state; if `reachable` is false, read `note`.
3. `list_devices` — configured devices, connection state, last known reading.
4. `get_state(device)` — fresh DP map plus a decoded reading.
5. Control:
   - `set_power(device, on, channel?)` — lights (DP 20) and switches (DP 1, channel 1-6).
   - `set_light(device, on?, brightness? 0-100, color_temp? 0-100 warm→cool, hue? 0-360, saturation? 0-100)` — switches to white or colour mode as needed.
   - `set_lightbar(device, segments=[{index, hue?, saturation?, value?, on?}])` — Battletron light bar only (kind `lightbar`): paint segments 1-20 via DP 61; switches the bar to colour mode first.
   - `set_cover(device, action: open|close|stop|position, position? 0-100)`.
   - `set_dp(device, dp, value)` / `set_dps(device, {dp: value, ...})` — raw DPs for anything else.

`device` may be the device id or its exact name (case-insensitive).

## Common DP layouts (they do vary per product — trust get_state)

- Light: 20 on/off, 21 mode (white|colour|scene), 22 brightness 10-1000,
  23 colour temperature 0-1000, 24 colour `HHHHSSSSVVVV` (hue in degrees,
  saturation/value 0-1000, hex).
- Switch/socket: DP 1..6 = channel on/off.
- Cover: 1 control (open|close|stop), 2 position 0-100.
- Battletron light bar (kind `lightbar`): the light layout above plus DP 61 =
  one base64 13-byte payload per segment (1-20, hue degrees, S/V 0-1000,
  `[00 01 00 14 MODE H H S S V V 81 SEG]`). DP 61 is ignored unless DP 21 is
  `colour`; the bar does not report segment state back. `scan_network` marks a
  known product key with `suggested_kind: "lightbar"`; otherwise pin it with
  `update_device(kind="lightbar")`.

`kind: auto` infers light/switch/cover from the reported DPs; set it explicitly with
`update_device(kind=...)` when the guess is wrong.

## Confirmation

`set_*` tools report `confirmed`. `true` means the device reported the value back.
`false` can still mean it worked on a device that does not echo — re-check with `get_state`.

## Rules

- `list_devices` first; do not guess device names.
- Ask the operator before changing several devices at once, or before `update_device` / `remove_device`.
- `local_key` is a secret: never echo it into chat or notes. The server never returns it.
- This server holds one connection per device. Tuya devices usually allow a few; if
  another client (the phone app, Home Assistant localtuya) competes for one, a link may
  drop and reconnect. `diagnose_device` shows the link state and last error.
"#;

pub struct DeviceService {
    db: Db,
    backend: Arc<dyn TuyaBackend>,
    scan_timeout: Duration,
    state_timeout: Duration,
}

fn store_err(e: StoreError) -> anyhow::Error {
    anyhow!("{e}")
}

/// Arguments for `add_device`.
pub struct AddParams<'a> {
    pub id: &'a str,
    pub local_key: &'a str,
    pub name: Option<&'a str>,
    pub ip: Option<&'a str>,
    pub version: Option<&'a str>,
    pub kind: Option<&'a str>,
}

/// Arguments for `update_device`.
#[derive(Default)]
pub struct UpdateParams<'a> {
    pub name: Option<&'a str>,
    pub local_key: Option<&'a str>,
    pub ip: Option<&'a str>,
    pub version: Option<&'a str>,
    pub kind: Option<&'a str>,
}

/// How long to wait for the bar to answer one DP write.
const LIGHTBAR_ACK_WAIT: Duration = Duration::from_millis(400);

/// One segment for `set_lightbar` (index 1–20, hue degrees, saturation/value %).
#[derive(Debug, Clone, Copy)]
pub struct LightbarSegmentSpec {
    pub index: u8,
    pub hue: u16,
    pub saturation: u8,
    pub value: u8,
    pub on: bool,
}

/// Arguments for `set_light`.
#[derive(Default, Debug)]
pub struct LightParams {
    pub on: Option<bool>,
    pub brightness: Option<u8>,
    pub color_temp: Option<u8>,
    pub hue: Option<u16>,
    pub saturation: Option<u8>,
}

impl DeviceService {
    pub fn new(
        db: Db,
        backend: Arc<dyn TuyaBackend>,
        scan_timeout: Duration,
        state_timeout: Duration,
    ) -> Self {
        Self {
            db,
            backend,
            scan_timeout,
            state_timeout,
        }
    }

    /// The store handle (used by the MCP layer to append audit rows).
    pub fn db(&self) -> Db {
        self.db.clone()
    }

    /// Open links for every configured device (best effort, for startup). A
    /// device that is offline stays registered and reconnects in the
    /// background.
    pub async fn warm_up(&self) -> usize {
        let mut n = 0;
        let Ok(devs) = store::list(&self.db) else {
            return 0;
        };
        for dev in devs {
            match self.backend.ensure(&dev).await {
                Ok(()) => n += 1,
                Err(e) => tracing::warn!("could not set up link for {}: {e}", dev.id),
            }
        }
        n
    }

    /// The configured kind, or `auto` resolved from the DPs when we have them.
    fn resolve_kind(&self, dev: &Device, dps: Option<&Map<String, Value>>) -> DeviceKind {
        let base = DeviceKind::parse(&dev.kind).unwrap_or(DeviceKind::Auto);
        match (base, dps) {
            (DeviceKind::Auto, Some(d)) => DeviceKind::Auto.resolve(d),
            _ => base,
        }
    }

    fn device_summary(&self, dev: &Device) -> Value {
        let link = self.backend.link_status(&dev.id);
        let cached = self.backend.cached_state(&dev.id);
        let kind = self.resolve_kind(dev, cached.as_ref().map(|s| &s.dps));
        let summary = cached
            .as_ref()
            .map(|s| dp::decode(&s.dps, kind))
            .filter(|v| v.as_object().is_some_and(|o| !o.is_empty()));
        json!({
            "id": dev.id,
            "name": dev.name,
            "ip": dev.ip,
            "version": dev.version,
            "kind": kind.as_str(),
            "connected": link.connected,
            "last_error": link.last_error,
            "summary": summary,
            "state_at": cached.as_ref().map(|s| s.at.clone()),
        })
    }

    fn state_payload(&self, dev: &Device, state: &DpsState) -> Value {
        let kind = self.resolve_kind(dev, Some(&state.dps));
        json!({
            "device": dev.view(),
            "kind": kind.as_str(),
            "dps": state.dps,
            "decoded": dp::decode(&state.dps, kind),
            "at": state.at,
        })
    }

    fn device(&self, reference: &str) -> Result<Device> {
        store::find_ref(&self.db, reference).map_err(store_err)
    }

    /// Discover Tuya devices on the LAN.
    pub async fn scan(&self, timeout_s: Option<u64>) -> Result<Value> {
        let secs = timeout_s
            .unwrap_or(self.scan_timeout.as_secs())
            .clamp(1, 30);
        let started = Instant::now();
        let found = self.backend.scan(Duration::from_secs(secs)).await?;
        let configured: std::collections::HashMap<String, Device> = store::list(&self.db)
            .map_err(store_err)?
            .into_iter()
            .map(|d| (d.id.clone(), d))
            .collect();
        let devices: Vec<Value> = found
            .iter()
            .map(|d: &DiscoveredDevice| {
                let cfg = configured.get(&d.id);
                let suggested = d
                    .product_key
                    .as_deref()
                    .and_then(dp::kind_for_product)
                    .map(|k| k.as_str());
                json!({
                    "id": d.id,
                    "ip": d.ip,
                    "version": d.version,
                    "product_key": d.product_key,
                    "suggested_kind": suggested,
                    "configured": cfg.is_some(),
                    "name": cfg.map(|c| c.name.clone()),
                })
            })
            .collect();
        let mut out = json!({
            "count": devices.len(),
            "devices": devices,
            "scanned_ms": started.elapsed().as_millis() as u64,
        });
        if devices.is_empty() {
            out["note"] = json!(
                "No devices answered. Check that this server shares a network with the devices \
                 (Docker needs host networking), and that UDP 6666/6667/7000 and broadcast are allowed."
            );
        }
        Ok(out)
    }

    /// Configured devices, with connection state and last known reading.
    pub fn list(&self) -> Result<Value> {
        let devs = store::list(&self.db).map_err(store_err)?;
        let devices: Vec<Value> = devs.iter().map(|d| self.device_summary(d)).collect();
        Ok(json!({ "count": devices.len(), "devices": devices }))
    }

    /// Add a device and try to reach it right away.
    pub async fn add(&self, p: AddParams<'_>) -> Result<Value> {
        let mut new = NewDevice::build(p.id, p.name, p.local_key, p.ip, p.version, p.kind)
            .map_err(store_err)?;

        // No address given: resolve it (and an auto version) through a short
        // discovery lookup so the device is reachable immediately.
        if new.ip.is_none()
            && let Some(info) = self
                .backend
                .find(&new.id, Duration::from_millis(1500))
                .await
        {
            new.ip = Some(info.ip.clone());
            if new.version == "auto"
                && let Some(v) = info.version.as_deref()
            {
                new.version = store::canon_version(v).map_err(store_err)?;
            }
        }

        let dev = store::insert(&self.db, &new).map_err(|e| match e {
            StoreError::AlreadyExists(_) => anyhow!(
                "device '{}' is already configured — use update_device to change it",
                new.id
            ),
            other => store_err(other),
        })?;

        let mut reachable = false;
        let mut state = Value::Null;
        let mut note: Option<String> = None;
        match self.backend.ensure(&dev).await {
            Ok(()) => match self.backend.get_state(&dev, self.state_timeout).await {
                Ok(s) => {
                    reachable = true;
                    state = self.state_payload(&dev, &s);
                }
                Err(e) => note = Some(e.to_string()),
            },
            Err(e) => note = Some(e.to_string()),
        }
        Ok(json!({
            "device": dev.view(),
            "reachable": reachable,
            "state": state,
            "note": note,
        }))
    }

    /// Change a device's configuration. Absent fields stay unchanged. A change
    /// to address/version/key resets the link.
    pub async fn update(&self, reference: &str, p: UpdateParams<'_>) -> Result<Value> {
        let dev = self.device(reference)?;
        let patch = DevicePatch {
            name: p.name.map(str::to_string),
            local_key: p.local_key.map(str::to_string),
            ip: p.ip.map(str::to_string),
            version: p.version.map(str::to_string),
            kind: p.kind.map(str::to_string),
        };
        if patch.is_empty() {
            bail!("nothing to update — pass at least one of: name, ip, version, kind, local_key");
        }
        let reset = patch.touches_link();
        let updated = store::update(&self.db, &dev.id, &patch).map_err(store_err)?;
        if reset {
            self.backend.forget(&dev.id).await;
        }
        Ok(json!({
            "updated": true,
            "device": updated.view(),
            "link_reset": reset,
        }))
    }

    /// Remove a configured device.
    pub async fn remove(&self, reference: &str) -> Result<Value> {
        let dev = self.device(reference)?;
        let removed = store::delete(&self.db, &dev.id).map_err(store_err)?;
        if !removed {
            bail!("device '{}' not found", dev.id);
        }
        self.backend.forget(&dev.id).await;
        Ok(json!({ "removed": true, "id": dev.id, "name": dev.name }))
    }

    /// Query one device and return its DP map plus a decoded reading.
    pub async fn state(&self, reference: &str) -> Result<Value> {
        let dev = self.device(reference)?;
        match self.backend.get_state(&dev, self.state_timeout).await {
            Ok(s) => Ok(self.state_payload(&dev, &s)),
            Err(e) => Err(anyhow!(
                "could not read {}: {} — check ip/version/local_key, and that the device is \
                 powered and on the LAN; diagnose_device shows link details",
                dev.name,
                sanitize_text(&e.to_string())
            )),
        }
    }

    /// The last state seen without asking the device.
    pub fn cached(&self, reference: &str) -> Result<Value> {
        let dev = self.device(reference)?;
        Ok(match self.backend.cached_state(&dev.id) {
            Some(s) => self.state_payload(&dev, &s),
            None => json!({ "device": dev.view(), "state": null }),
        })
    }

    /// Raw DP write: one or more DPs. Keys are DP ids (`"1"`..`"254"`).
    pub async fn set_dps(&self, reference: &str, dps: Map<String, Value>) -> Result<Value> {
        validate_dps(&dps)?;
        let dev = self.device(reference)?;
        let outcome = self
            .backend
            .set_dps(&dev, dps.clone(), self.state_timeout)
            .await
            .map_err(|e| {
                anyhow!(
                    "could not reach {}: {}",
                    dev.name,
                    sanitize_text(&e.to_string())
                )
            })?;
        let mut out = json!({
            "device": dev.id,
            "sent": dps,
            "confirmed": outcome.confirmed,
        });
        if let Some(s) = &outcome.state {
            let payload = self.state_payload(&dev, s);
            out["kind"] = payload["kind"].clone();
            out["dps"] = payload["dps"].clone();
            out["decoded"] = payload["decoded"].clone();
            out["at"] = payload["at"].clone();
        }
        if !outcome.confirmed {
            out["note"] = json!(
                "the device did not report these values back. Some devices accept a DP silently; \
                 re-check with get_state."
            );
        }
        Ok(out)
    }

    /// Switch a light (DP 20) or a switch/socket channel (DP 1..6) on or off.
    pub async fn set_power(&self, reference: &str, on: bool, channel: Option<u8>) -> Result<Value> {
        let dev = self.device(reference)?;
        let kind = self.concrete_kind(&dev).await?;
        let dp_id = match kind {
            DeviceKind::Light | DeviceKind::Lightbar => ids::LIGHT_POWER.to_string(),
            DeviceKind::Cover => {
                bail!(
                    "{} is a cover — use set_cover (open/close/stop/position)",
                    dev.name
                )
            }
            DeviceKind::Switch | DeviceKind::Raw | DeviceKind::Sensor | DeviceKind::Auto => {
                let ch = channel.unwrap_or(1);
                if !(1..=6).contains(&ch) {
                    bail!("channel must be 1-6");
                }
                ch.to_string()
            }
        };
        let mut dps = Map::new();
        dps.insert(dp_id.clone(), json!(on));
        let outcome = self
            .backend
            .set_dps(&dev, dps, self.state_timeout)
            .await
            .map_err(|e| {
                anyhow!(
                    "could not reach {}: {}",
                    dev.name,
                    sanitize_text(&e.to_string())
                )
            })?;
        let state = outcome.state.as_ref().map(|s| self.state_payload(&dev, s));
        Ok(json!({
            "device": dev.id,
            "dp": dp_id,
            "on": on,
            "confirmed": outcome.confirmed,
            "state": state,
        }))
    }

    /// Light helper: one call to set on/off, white brightness, colour
    /// temperature, or an HSV colour. Switches DP 21 to `white` or `colour` as
    /// needed. Device layouts are only partially visible in a status snapshot
    /// (a light reports DP 24 only once a colour is set), so there is no hard
    /// capability check: an unconfirmed value is reported with a note instead.
    pub async fn set_light(&self, reference: &str, p: LightParams) -> Result<Value> {
        let dev = self.device(reference)?;
        let kind = self.concrete_kind(&dev).await?;
        if !matches!(kind, DeviceKind::Light | DeviceKind::Lightbar) {
            bail!(
                "{} is not a light (kind: {}) — use set_dp for raw control or set kind with update_device",
                dev.name,
                kind.as_str()
            );
        }
        if p.on.is_none()
            && p.brightness.is_none()
            && p.color_temp.is_none()
            && p.hue.is_none()
            && p.saturation.is_none()
        {
            bail!("nothing to set — pass on, brightness, color_temp, or hue/saturation");
        }
        if let Some(b) = p.brightness
            && b > 100
        {
            bail!("brightness must be 0-100 (percent)");
        }
        if let Some(t) = p.color_temp
            && t > 100
        {
            bail!("color_temp must be 0-100 (0 warm → 100 cool)");
        }
        if let Some(h) = p.hue
            && h > 360
        {
            bail!("hue must be 0-360 (degrees)");
        }
        if let Some(s) = p.saturation
            && s > 100
        {
            bail!("saturation must be 0-100 (percent)");
        }

        let cached = self.backend.cached_state(&dev.id).map(|s| s.dps);
        let colour_mode = p.hue.is_some() || p.saturation.is_some();
        let mut dps = Map::new();
        if let Some(on) = p.on {
            dps.insert(ids::LIGHT_POWER.to_string(), json!(on));
        }
        let mode;
        if colour_mode {
            mode = "colour";
            let hue = p.hue.unwrap_or(0);
            let sat = dp::pct_to_dp(p.saturation.unwrap_or(100));
            let val = p.brightness.map(dp::pct_to_dp).unwrap_or(1000);
            dps.insert(ids::LIGHT_MODE.to_string(), json!("colour"));
            dps.insert(
                ids::LIGHT_COLOUR.to_string(),
                json!(dp::colour_data(hue, sat, val)),
            );
        } else if p.brightness.is_some() || p.color_temp.is_some() {
            mode = "white";
            dps.insert(ids::LIGHT_MODE.to_string(), json!("white"));
            if let Some(b) = p.brightness {
                dps.insert(
                    ids::LIGHT_BRIGHT.to_string(),
                    json!(dp::brightness_pct_to_dp(b)),
                );
            }
            if let Some(t) = p.color_temp {
                dps.insert(ids::LIGHT_TEMP.to_string(), json!(dp::pct_to_dp(t)));
            }
        } else {
            mode = "power";
        }

        let outcome = self
            .backend
            .set_dps(&dev, dps.clone(), self.state_timeout)
            .await
            .map_err(|e| {
                anyhow!(
                    "could not reach {}: {}",
                    dev.name,
                    sanitize_text(&e.to_string())
                )
            })?;
        let state = outcome.state.as_ref().map(|s| self.state_payload(&dev, s));
        let mut out = json!({
            "device": dev.id,
            "mode": mode,
            "sent": dps,
            "confirmed": outcome.confirmed,
            "state": state,
        });
        if !outcome.confirmed {
            let state_dps = outcome.state.as_ref().map(|s| &s.dps);
            let missing: Vec<&str> = dps
                .iter()
                .filter(|(k, v)| state_dps.and_then(|m| m.get(*k)) != Some(*v))
                .map(|(k, _)| k.as_str())
                .collect();
            let never_reported: Vec<&str> = missing
                .iter()
                .copied()
                .filter(|k| {
                    cached
                        .as_ref()
                        .is_some_and(|c| !c.is_empty() && !c.contains_key(*k))
                })
                .collect();
            let mut note = format!("the device did not report DP {} back", missing.join(", "));
            if !never_reported.is_empty() {
                note.push_str(&format!(
                    "; it has not reported DP {} before, so it may not support that feature",
                    never_reported.join(", ")
                ));
            }
            note.push_str(". Some devices accept a DP silently — re-check with get_state.");
            out["note"] = json!(note);
        }
        Ok(out)
    }

    /// Cover helper: open/close/stop, or move to a position (0-100).
    pub async fn set_cover(
        &self,
        reference: &str,
        action: &str,
        position: Option<u8>,
    ) -> Result<Value> {
        let dev = self.device(reference)?;
        let kind = self.concrete_kind(&dev).await?;
        if kind != DeviceKind::Cover {
            bail!(
                "{} is not a cover (kind: {}) — use set_dp for raw control",
                dev.name,
                kind.as_str()
            );
        }
        let mut dps = Map::new();
        match action {
            "open" | "close" | "stop" => {
                dps.insert(ids::COVER_CONTROL.to_string(), json!(action));
            }
            "position" => {
                let Some(pos) = position else {
                    bail!("action 'position' requires position (0-100)");
                };
                if pos > 100 {
                    bail!("position must be 0-100");
                }
                dps.insert(ids::COVER_PERCENT.to_string(), json!(pos));
            }
            other => bail!("action must be open, close, stop or position (got '{other}')"),
        }
        let outcome = self
            .backend
            .set_dps(&dev, dps.clone(), self.state_timeout)
            .await
            .map_err(|e| {
                anyhow!(
                    "could not reach {}: {}",
                    dev.name,
                    sanitize_text(&e.to_string())
                )
            })?;
        let state = outcome.state.as_ref().map(|s| self.state_payload(&dev, s));
        Ok(json!({
            "device": dev.id,
            "sent": dps,
            "confirmed": outcome.confirmed,
            "state": state,
        }))
    }

    /// Light bar helper: paint one or more of the 20 segments (DP 61) on a
    /// Battletron Gaming Light Bar. Switches the bar to `colour` mode first —
    /// the device silently discards DP 61 otherwise — then fires one DP 61
    /// write per segment. The bar does not report segment state, so `acked`
    /// counts device replies to the writes, not a readback.
    pub async fn set_lightbar(
        &self,
        reference: &str,
        segments: &[LightbarSegmentSpec],
    ) -> Result<Value> {
        let dev = self.device(reference)?;
        let kind = self.concrete_kind(&dev).await?;
        if kind != DeviceKind::Lightbar {
            bail!(
                "{} is not a lightbar (kind: {}). If it is a Battletron Gaming Light Bar, pin \
                 the kind with update_device(kind=\"lightbar\"); a plain light works with set_light.",
                dev.name,
                kind.as_str()
            );
        }
        if segments.is_empty() {
            bail!("segments must contain at least one segment (1-20)");
        }
        if segments.len() > 20 {
            bail!("at most 20 segments per call");
        }
        let mut seen = std::collections::HashSet::new();
        let mut payloads: Vec<(u8, String)> = Vec::with_capacity(segments.len());
        for seg in segments {
            if !seen.insert(seg.index) {
                bail!("segment index {} appears twice", seg.index);
            }
            // An "off" segment carries zeros, like the reference payloads.
            let payload = if seg.on {
                dp::lightbar_segment_payload(seg.index, seg.hue, seg.saturation, seg.value, true)
            } else {
                dp::lightbar_segment_payload(seg.index, 0, 0, 0, false)
            }
            .map_err(|e| anyhow!("segment {}: {e}", seg.index))?;
            payloads.push((seg.index, payload));
        }

        // DP 61 is ignored unless the bar is in 'colour' mode.
        let mut mode = Map::new();
        mode.insert(ids::LIGHT_MODE.to_string(), json!("colour"));
        self.fire_lightbar_write(&dev, mode).await?;

        let mut acked = 0usize;
        for (_, payload) in &payloads {
            let mut dps = Map::new();
            dps.insert(ids::LIGHTBAR_SEGMENT.to_string(), json!(payload));
            if self.fire_lightbar_write(&dev, dps).await? {
                acked += 1;
            }
        }

        let sent: Vec<Value> = segments
            .iter()
            .map(|s| {
                json!({
                    "index": s.index,
                    "on": s.on,
                    "hue": s.hue,
                    "saturation": s.saturation,
                    "value": s.value,
                })
            })
            .collect();
        Ok(json!({
            "device": dev.id,
            "kind": kind.as_str(),
            "mode": "colour",
            "segments": sent,
            "sent": payloads.len(),
            "acked": acked,
            "note": "the lightbar does not report DP 61 in its status; acked counts device replies to each write, not a readback",
        }))
    }

    /// One DP write for the light bar: on a link error, wait for the reconnect
    /// and retry once (a device can drop the link when another LAN client
    /// connects — the lightbar-monitor shares this bar).
    async fn fire_lightbar_write(&self, dev: &Device, dps: Map<String, Value>) -> Result<bool> {
        match self
            .backend
            .fire_dps(dev, dps.clone(), LIGHTBAR_ACK_WAIT)
            .await
        {
            Ok(acked) => Ok(acked),
            Err(_) => {
                let _ = self.backend.ensure(dev).await;
                self.backend
                    .fire_dps(dev, dps, LIGHTBAR_ACK_WAIT)
                    .await
                    .map_err(|e| {
                        anyhow!(
                            "could not reach {}: {}",
                            dev.name,
                            sanitize_text(&e.to_string())
                        )
                    })
            }
        }
    }

    /// Link state, cached reading and what discovery currently sees.
    pub async fn diagnose(&self, reference: &str) -> Result<Value> {
        let dev = self.device(reference)?;
        let raw_link = self.backend.link_status(&dev.id);
        let link = LinkStatus {
            connected: raw_link.connected,
            last_error: raw_link.last_error.as_deref().map(sanitize_text),
        };
        let cached = self.backend.cached_state(&dev.id);
        let seen = self.backend.find(&dev.id, Duration::from_millis(800)).await;
        let mut hints: Vec<String> = Vec::new();
        if let Some(err) = &link.last_error {
            let e = err.to_ascii_lowercase();
            if e.contains("auth")
                || e.contains("crc")
                || e.contains("hmac")
                || e.contains("decrypt")
            {
                hints.push(
                    "authentication mismatch — the local_key or protocol version is wrong. \
                     Re-fetch the key, or try another version (3.3 is the most common)."
                        .into(),
                );
            }
            if e.contains("not_located") || e.contains("no address") {
                hints.push(
                    "device not located — give it an ip with update_device, or make sure UDP \
                     discovery broadcasts reach the LAN."
                        .into(),
                );
            }
            if e.contains("refused") || e.contains("unreachable") || e.contains("dial") {
                hints.push(
                    "address unreachable — the device may have a new DHCP address; scan_network \
                     and update_device the ip."
                        .into(),
                );
            }
        }
        if let (Some(cfg_ip), Some(seen)) = (&dev.ip, &seen)
            && cfg_ip != &seen.ip
        {
            hints.push(format!(
                "discovery sees this device at {} but the configured ip is {cfg_ip} — \
                 update it with update_device",
                seen.ip
            ));
        }
        if hints.is_empty() && link.connected {
            hints.push("link is up".into());
        }
        let state = cached.as_ref().map(|s| self.state_payload(&dev, s));
        Ok(json!({
            "device": dev.view(),
            "link": link,
            "discovery": seen,
            "state": state,
            "hints": hints,
        }))
    }

    /// The concrete kind for a device, querying once when configured as `auto`
    /// and no state has been seen yet.
    async fn concrete_kind(&self, dev: &Device) -> Result<DeviceKind> {
        let base = DeviceKind::parse(&dev.kind).unwrap_or(DeviceKind::Auto);
        if base != DeviceKind::Auto {
            return Ok(base);
        }
        if let Some(s) = self.backend.cached_state(&dev.id)
            && !s.dps.is_empty()
        {
            return Ok(DeviceKind::Auto.resolve(&s.dps));
        }
        let s = self
            .backend
            .get_state(dev, self.state_timeout)
            .await
            .map_err(|e| {
                anyhow!(
                    "could not determine {}'s kind: {}",
                    dev.name,
                    sanitize_text(&e.to_string())
                )
            })?;
        Ok(DeviceKind::Auto.resolve(&s.dps))
    }
}

/// Strip control characters and cap the length of text that came from a
/// device or the protocol layer before it is returned to an agent.
fn sanitize_text(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(300).collect()
}

/// Validate a raw DP map: DP ids 1-254, at most 32 entries, no null values,
/// and a bounded serialized size (these values go to a constrained device).
fn validate_dps(dps: &Map<String, Value>) -> Result<()> {
    if dps.is_empty() {
        bail!("dps must contain at least one DP id");
    }
    if dps.len() > 32 {
        bail!("at most 32 DPs per call");
    }
    let size = serde_json::to_vec(&Value::Object(dps.clone()))
        .map(|v| v.len())
        .unwrap_or(usize::MAX);
    if size > 4096 {
        bail!("dps payload too large ({size} bytes, max 4096)");
    }
    for (k, v) in dps {
        let ok_id = k
            .parse::<u16>()
            .map(|n| (1..=254).contains(&n))
            .unwrap_or(false);
        if !ok_id {
            bail!("'{k}' is not a DP id (1-254)");
        }
        if v.is_null() {
            bail!("DP {k}: null is not a valid value");
        }
    }
    Ok(())
}
