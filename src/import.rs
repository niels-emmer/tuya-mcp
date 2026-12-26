//! Import a `devices.json` produced by `tinytuya wizard` (or the same shape
//! exported by other Tuya key tools).
//!
//! Shape: a JSON array of objects with `name`, `id`, `key`, `ip`, `version`.
//! Extra fields are ignored; empty `ip`/`version` become "resolve via
//! discovery" defaults. Entries that fail validation are reported by index and
//! skipped — one stale row must not block the rest of the import.

use crate::store::NewDevice;
use serde_json::Value;

#[derive(Debug, Default)]
pub struct ParsedImport {
    pub devices: Vec<NewDevice>,
    /// Human-readable per-entry problems (never includes key material).
    pub errors: Vec<String>,
}

fn get_str<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn parse_devices_json(text: &str) -> Result<ParsedImport, String> {
    let root: Value = serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?;
    let items = match &root {
        Value::Array(a) => a.clone(),
        Value::Object(o) => match o.get("devices").or_else(|| o.get("tuya_devices")) {
            Some(Value::Array(a)) => a.clone(),
            _ => {
                return Err(
                    "expected a JSON array of devices (tinytuya devices.json format)".into(),
                );
            }
        },
        _ => return Err("expected a JSON array of devices (tinytuya devices.json format)".into()),
    };

    let mut out = ParsedImport::default();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (i, item) in items.iter().enumerate() {
        if !item.is_object() {
            out.errors.push(format!("entry {i}: not an object"));
            continue;
        }
        let id = get_str(item, &["id", "devId", "device_id"]).unwrap_or("");
        let key = get_str(item, &["key", "local_key", "localKey"]).unwrap_or("");
        let name = get_str(item, &["name"]);
        let ip = get_str(item, &["ip", "address"]);
        let version = get_str(item, &["version", "ver"]);
        if id.is_empty() {
            out.errors.push(format!("entry {i}: missing id"));
            continue;
        }
        if key.is_empty() {
            out.errors.push(format!(
                "entry {i} ({id}): missing key — re-run the key export and import again"
            ));
            continue;
        }
        match NewDevice::build(id, name, key, ip, version, None) {
            Ok(d) => {
                if !seen.insert(d.id.clone()) {
                    out.errors
                        .push(format!("entry {i} ({id}): duplicate id, skipped"));
                    continue;
                }
                out.devices.push(d);
            }
            Err(e) => out.errors.push(format!("entry {i} ({id}): {e}")),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tinytuya_shape() {
        let text = r#"[
            {"name": "desk light", "id": "54802417dc4f22bd783c", "key": "0123456789abcdef",
             "ip": "192.168.101.79", "version": "3.3", "mac": "dc:4f:22:bd:78:3c"},
            {"name": "lightbar", "id": "bf7a189fa1bb1ca5bc8eou", "key": "fedcba9876543210",
             "ip": "", "version": ""},
            {"name": "no key", "id": "bf7a189fa1bb1ca5bc8eok", "key": ""}
        ]"#;
        let p = parse_devices_json(text).unwrap();
        assert_eq!(p.devices.len(), 2);
        assert_eq!(p.devices[0].name, "desk light");
        assert_eq!(p.devices[0].ip.as_deref(), Some("192.168.101.79"));
        assert_eq!(p.devices[0].version, "3.3");
        assert_eq!(p.devices[1].ip, None);
        assert_eq!(p.devices[1].version, "auto");
        assert_eq!(p.errors.len(), 1);
        assert!(p.errors[0].contains("missing key"));
    }

    #[test]
    fn accepts_object_wrapper_and_local_key_alias() {
        let text = r#"{"devices": [
            {"name": "lb", "id": "bf7a189fa1bb1ca5bc8eou", "local_key": "fedcba9876543210"}
        ]}"#;
        let p = parse_devices_json(text).unwrap();
        assert_eq!(p.devices.len(), 1);
        assert!(p.errors.is_empty());
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_devices_json("not json").is_err());
        assert!(parse_devices_json("42").is_err());
        assert!(parse_devices_json(r#"{"foo": 1}"#).is_err());
    }

    #[test]
    fn skips_duplicates() {
        let text = r#"[
            {"name": "a", "id": "dup1", "key": "0123456789abcdef"},
            {"name": "b", "id": "dup1", "key": "0123456789abcdef"}
        ]"#;
        let p = parse_devices_json(text).unwrap();
        assert_eq!(p.devices.len(), 1);
        assert_eq!(p.errors.len(), 1);
        assert!(p.errors[0].contains("duplicate"));
    }
}
