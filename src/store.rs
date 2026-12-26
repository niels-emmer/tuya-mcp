//! Device configuration store: one row per Tuya device (id, name, local key,
//! last known IP, protocol version, kind). The local key is a device secret —
//! it never leaves this module inside a serialized view or a log line.

use crate::db::Db;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::fmt;

#[derive(Clone)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// The Tuya local key (16 chars). Never serialized, never logged.
    pub local_key: String,
    /// Last known LAN address. `None` = resolve via discovery.
    pub ip: Option<String>,
    /// `auto` or `3.1` .. `3.5`.
    pub version: String,
    /// `auto`, `light`, `switch`, `cover`, `sensor` or `raw`.
    pub kind: String,
    pub created_at: String,
    pub updated_at: String,
}

impl fmt::Debug for Device {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Device")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("local_key", &"<redacted>")
            .field("ip", &self.ip)
            .field("version", &self.version)
            .field("kind", &self.kind)
            .finish()
    }
}

impl Device {
    /// The public view of a device — everything except the local key.
    pub fn view(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "ip": self.ip,
            "version": self.version,
            "kind": self.kind,
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("device '{0}' is already configured")]
    AlreadyExists(String),
    #[error("device '{0}' not found")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub type StoreResult<T> = std::result::Result<T, StoreError>;

const MAX_ID: usize = 64;
const MAX_NAME: usize = 64;

/// Validate and canonicalize a device id. Tuya ids are 20-22 alphanumeric
/// chars; a little slack allows test ids.
pub fn canon_id(id: &str) -> StoreResult<String> {
    let id = id.trim();
    if id.is_empty() || id.chars().count() > MAX_ID {
        return Err(StoreError::Invalid(format!(
            "device id must be 1-{MAX_ID} characters"
        )));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(StoreError::Invalid(
            "device id may contain only letters, digits, '-' and '_'".into(),
        ));
    }
    Ok(id.to_string())
}

pub fn canon_name(name: &str) -> StoreResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(StoreError::Invalid(format!(
            "name must be 1-{MAX_NAME} characters"
        )));
    }
    if name.chars().any(|c| c.is_control()) {
        return Err(StoreError::Invalid(
            "name must not contain control characters".into(),
        ));
    }
    Ok(name.to_string())
}

/// Tuya local keys are exactly 16 printable ASCII characters (letters, digits
/// and punctuation). A wrong-length key cannot work with the protocol, so
/// reject it at the edge.
pub fn canon_local_key(key: &str) -> StoreResult<String> {
    let key = key.trim();
    if key.len() != 16 || !key.chars().all(|c| c.is_ascii_graphic()) {
        return Err(StoreError::Invalid(
            "local_key must be exactly 16 printable characters".into(),
        ));
    }
    Ok(key.to_string())
}

pub fn canon_version(version: &str) -> StoreResult<String> {
    let v = version.trim().to_ascii_lowercase();
    let v = v.strip_prefix('v').unwrap_or(&v);
    match v {
        "auto" | "3.1" | "3.2" | "3.3" | "3.4" | "3.5" => Ok(v.to_string()),
        _ => Err(StoreError::Invalid(
            "version must be one of: auto, 3.1, 3.2, 3.3, 3.4, 3.5".into(),
        )),
    }
}

pub fn canon_kind(kind: &str) -> StoreResult<String> {
    let k = kind.trim().to_ascii_lowercase();
    match k.as_str() {
        "auto" | "light" | "lightbar" | "switch" | "cover" | "sensor" | "raw" => Ok(k),
        _ => Err(StoreError::Invalid(
            "kind must be one of: auto, light, lightbar, switch, cover, sensor, raw".into(),
        )),
    }
}

/// The server dials the configured IP on TCP 6668, so only routable
/// LAN/global addresses are accepted — never loopback, link-local, multicast,
/// broadcast or unspecified (which would point the device link at the server
/// or its own network).
pub fn canon_ip(ip: &str) -> StoreResult<String> {
    use std::net::IpAddr;
    let parsed: IpAddr = ip
        .trim()
        .parse()
        .map_err(|_| StoreError::Invalid("ip must be an IPv4 or IPv6 address".into()))?;
    let blocked = match parsed {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified() || v6.is_multicast(),
    };
    if blocked {
        return Err(StoreError::Invalid(
            "ip must be a routable LAN or global address (not loopback, link-local, multicast or unspecified)".into(),
        ));
    }
    Ok(parsed.to_string())
}

/// A validated, canonicalized new device row.
#[derive(Debug, Clone)]
pub struct NewDevice {
    pub id: String,
    pub name: String,
    pub local_key: String,
    pub ip: Option<String>,
    pub version: String,
    pub kind: String,
}

impl NewDevice {
    /// Validate every field and canonicalize it. `name` defaults to the id.
    pub fn build(
        id: &str,
        name: Option<&str>,
        local_key: &str,
        ip: Option<&str>,
        version: Option<&str>,
        kind: Option<&str>,
    ) -> StoreResult<Self> {
        let id = canon_id(id)?;
        let name = canon_name(name.unwrap_or(&id))?;
        let local_key = canon_local_key(local_key)?;
        let ip = match ip {
            Some(v) if !v.trim().is_empty() => Some(canon_ip(v)?),
            _ => None,
        };
        let version = match version {
            Some(v) if !v.trim().is_empty() => canon_version(v)?,
            _ => "auto".to_string(),
        };
        let kind = match kind {
            Some(k) if !k.trim().is_empty() => canon_kind(k)?,
            _ => "auto".to_string(),
        };
        Ok(Self {
            id,
            name,
            local_key,
            ip,
            version,
            kind,
        })
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn row_to_device(r: &rusqlite::Row<'_>) -> rusqlite::Result<Device> {
    Ok(Device {
        id: r.get(0)?,
        name: r.get(1)?,
        local_key: r.get(2)?,
        ip: r.get(3)?,
        version: r.get(4)?,
        kind: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

const SELECT_COLS: &str = "id, name, local_key, ip, version, kind, created_at, updated_at";

fn wrap(e: anyhow::Error) -> StoreError {
    StoreError::Other(e)
}

pub fn insert(db: &Db, new: &NewDevice) -> StoreResult<Device> {
    let ts = now();
    let res = db.with(|c| {
        let changed = c.execute(
            "INSERT INTO devices(id, name, local_key, ip, version, kind, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
             ON CONFLICT(id) DO NOTHING",
            params![
                new.id,
                new.name,
                new.local_key,
                new.ip,
                new.version,
                new.kind,
                ts
            ],
        )?;
        Ok(changed)
    });
    match res {
        Ok(0) => Err(StoreError::AlreadyExists(new.id.clone())),
        Ok(_) => get(db, &new.id)?.ok_or_else(|| StoreError::NotFound(new.id.clone())),
        Err(e) => Err(wrap(e)),
    }
}

pub fn get(db: &Db, id: &str) -> StoreResult<Option<Device>> {
    db.with(|c| {
        Ok(c.query_row(
            &format!("SELECT {SELECT_COLS} FROM devices WHERE id = ?1"),
            params![id],
            row_to_device,
        )
        .optional()?)
    })
    .map_err(wrap)
}

/// Resolve a user-supplied device reference: an exact id, or a case-insensitive
/// exact name. An ambiguous name is an error listing nothing secret — the ids
/// are not secrets, so they are named to let the caller disambiguate.
pub fn find_ref(db: &Db, reference: &str) -> StoreResult<Device> {
    let reference = reference.trim();
    if reference.is_empty() {
        return Err(StoreError::Invalid("device reference is empty".into()));
    }
    if let Some(d) = get(db, reference)? {
        return Ok(d);
    }
    let matches = db
        .with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {SELECT_COLS} FROM devices WHERE lower(name) = lower(?1)"
            ))?;
            let rows = stmt
                .query_map(params![reference], row_to_device)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .map_err(wrap)?;
    match matches.len() {
        0 => Err(StoreError::NotFound(reference.to_string())),
        1 => Ok(matches.into_iter().next().unwrap()),
        _ => {
            let ids: Vec<String> = matches.into_iter().map(|d| d.id).collect();
            Err(StoreError::Invalid(format!(
                "device name '{reference}' is ambiguous — use one of these ids: {}",
                ids.join(", ")
            )))
        }
    }
}

pub fn list(db: &Db) -> StoreResult<Vec<Device>> {
    let rows = db
        .with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {SELECT_COLS} FROM devices ORDER BY lower(name), id"
            ))?;
            let rows = stmt
                .query_map([], row_to_device)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .map_err(wrap)?;
    Ok(rows)
}

/// Partial update. `None` leaves a field unchanged.
#[derive(Debug, Default, Clone)]
pub struct DevicePatch {
    pub name: Option<String>,
    pub local_key: Option<String>,
    pub ip: Option<String>,
    pub version: Option<String>,
    pub kind: Option<String>,
}

impl DevicePatch {
    /// True when no field is set.
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.local_key.is_none()
            && self.ip.is_none()
            && self.version.is_none()
            && self.kind.is_none()
    }

    /// True when the patch changes something that requires re-establishing the
    /// device link (address, protocol version or key).
    pub fn touches_link(&self) -> bool {
        self.ip.is_some() || self.version.is_some() || self.local_key.is_some()
    }
}

pub fn update(db: &Db, id: &str, patch: &DevicePatch) -> StoreResult<Device> {
    let Some(mut dev) = get(db, id)? else {
        return Err(StoreError::NotFound(id.to_string()));
    };
    if let Some(name) = &patch.name {
        dev.name = canon_name(name)?;
    }
    if let Some(key) = &patch.local_key {
        dev.local_key = canon_local_key(key)?;
    }
    if let Some(ip) = &patch.ip {
        dev.ip = Some(canon_ip(ip)?);
    }
    if let Some(version) = &patch.version {
        dev.version = canon_version(version)?;
    }
    if let Some(kind) = &patch.kind {
        dev.kind = canon_kind(kind)?;
    }
    dev.updated_at = now();
    db.with(|c| {
        c.execute(
            "UPDATE devices SET name = ?2, local_key = ?3, ip = ?4, version = ?5, kind = ?6, updated_at = ?7
             WHERE id = ?1",
            params![
                dev.id,
                dev.name,
                dev.local_key,
                dev.ip,
                dev.version,
                dev.kind,
                dev.updated_at
            ],
        )?;
        Ok(())
    })
    .map_err(wrap)?;
    Ok(dev)
}

pub fn delete(db: &Db, id: &str) -> StoreResult<bool> {
    let n = db
        .with(|c| Ok(c.execute("DELETE FROM devices WHERE id = ?1", params![id])?))
        .map_err(wrap)?;
    Ok(n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalization_rejects_bad_input() {
        assert!(canon_id("").is_err());
        assert!(canon_id("has space").is_err());
        assert!(canon_id("ok-id_1").is_ok());
        assert!(canon_local_key("short").is_err());
        assert!(canon_local_key("0123456789abcdef").is_ok());
        // Real keys include punctuation.
        assert!(canon_local_key("a#b$c&d'e(f)g*h+").is_ok());
        assert!(canon_local_key("has space in key").is_err());
        assert!(canon_version("V3.4").unwrap() == "3.4");
        assert!(canon_version("9.9").is_err());
        assert!(canon_kind("LIGHT").unwrap() == "light");
        assert!(canon_ip("192.168.1.5").is_ok());
        assert!(canon_ip("not-an-ip").is_err());
        assert!(canon_ip("127.0.0.1").is_err());
        assert!(canon_ip("169.254.1.1").is_err());
        assert!(canon_ip("0.0.0.0").is_err());
        assert!(canon_ip("224.0.0.1").is_err());
        assert!(canon_ip("::1").is_err());
        assert!(canon_name(&"x".repeat(65)).is_err());
    }

    #[test]
    fn view_never_contains_local_key() {
        let d = Device {
            id: "id1".into(),
            name: "n".into(),
            local_key: "0123456789abcdef".into(),
            ip: None,
            version: "auto".into(),
            kind: "auto".into(),
            created_at: String::new(),
            updated_at: String::new(),
        };
        let v = d.view().to_string();
        assert!(!v.contains("0123456789abcdef"));
        assert!(v.contains("id1"));
        assert!(!format!("{d:?}").contains("0123456789abcdef"));
    }
}
