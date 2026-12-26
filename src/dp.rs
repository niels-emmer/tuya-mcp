//! Tuya data-point (DP) conventions and decoding.
//!
//! Raw DPs are the universal interface; these helpers add a thin, friendly
//! layer for the common Tuya standard layouts (light / switch / cover) plus the
//! Battletron light bar's per-segment DP 61 — and keep the value scaling in one
//! place. Everything here is pure and unit-tested — no I/O.

use base64::Engine as _;
use serde::Serialize;
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    Auto,
    Light,
    /// Battletron Gaming Light Bar: light layout plus 20 addressable segments
    /// (DP 61). Pinned by the operator or suggested from the product key — the
    /// DPs alone look like a plain light.
    Lightbar,
    Switch,
    Cover,
    Sensor,
    Raw,
}

impl DeviceKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "light" => Some(Self::Light),
            "lightbar" => Some(Self::Lightbar),
            "switch" => Some(Self::Switch),
            "cover" => Some(Self::Cover),
            "sensor" => Some(Self::Sensor),
            "raw" => Some(Self::Raw),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Lightbar => "lightbar",
            Self::Switch => "switch",
            Self::Cover => "cover",
            Self::Sensor => "sensor",
            Self::Raw => "raw",
        }
    }

    /// Resolve `auto` to a concrete kind using the DPs a device reported.
    pub fn resolve(self, dps: &Map<String, Value>) -> Self {
        match self {
            Self::Auto => detect(dps),
            other => other,
        }
    }
}

/// Standard Tuya DP ids for the common device layouts.
pub mod ids {
    /// Light: on/off (bool).
    pub const LIGHT_POWER: &str = "20";
    /// Light: work mode (enum: `white` / `colour` / `scene`).
    pub const LIGHT_MODE: &str = "21";
    /// Light: brightness (int 10..=1000).
    pub const LIGHT_BRIGHT: &str = "22";
    /// Light: colour temperature (int 0..=1000, 0 warm → 1000 cool).
    pub const LIGHT_TEMP: &str = "23";
    /// Light: colour (12-char hex `HHHHSSSSVVVV`, hue in degrees).
    pub const LIGHT_COLOUR: &str = "24";
    /// Switch / socket: channel 1 on/off (bool). Channels 1..=6 are DP 1..=6.
    pub const SWITCH_1: &str = "1";
    /// Cover: control (enum: `open` / `close` / `stop`).
    pub const COVER_CONTROL: &str = "1";
    /// Cover: position (int 0..=100).
    pub const COVER_PERCENT: &str = "2";
    /// Light bar: 20 addressable segments, one base64 13-byte payload per write.
    pub const LIGHTBAR_SEGMENT: &str = "61";
}

/// Product keys whose DP layout is known beyond the generic heuristics.
/// `keyj3w8cmutjmwk5` is the Battletron Gaming Light Bar (v3.5, 20 segments on
/// DP 61) — a scan reports it as `suggested_kind: "lightbar"`.
const KNOWN_PRODUCT_KINDS: &[(&str, DeviceKind)] = &[("keyj3w8cmutjmwk5", DeviceKind::Lightbar)];

/// The kind a product key suggests, when the model is known.
pub fn kind_for_product(product_key: &str) -> Option<DeviceKind> {
    KNOWN_PRODUCT_KINDS
        .iter()
        .find(|(k, _)| *k == product_key)
        .map(|(_, kind)| *kind)
}

/// Tuya colour: `HHHHSSSSVVVV` — hue in degrees (0..=360), saturation and
/// value scaled 0..=1000, each as 4 hex digits. Hue is **not** scaled to 1000.
pub fn colour_data(hue_deg: u16, saturation: u16, value: u16) -> String {
    format!("{:04x}{:04x}{:04x}", hue_deg, saturation, value)
}

/// Parse a `HHHHSSSSVVVV` colour string into `(hue_deg, saturation, value)`.
pub fn parse_colour_data(s: &str) -> Option<(u16, u16, u16)> {
    if s.len() != 12 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let hue = u16::from_str_radix(&s[0..4], 16).ok()?;
    let sat = u16::from_str_radix(&s[4..8], 16).ok()?;
    let val = u16::from_str_radix(&s[8..12], 16).ok()?;
    Some((hue, sat, val))
}

/// Brightness percent (0..=100) → Tuya brightness value (10..=1000).
pub fn brightness_pct_to_dp(pct: u8) -> u16 {
    let pct = pct.min(100) as u32;
    10 + (pct * 990 / 100) as u16
}

/// A 0..=1000 Tuya integer scale → percent (0..=100).
pub fn dp_to_pct(v: u16) -> u8 {
    ((v.min(1000) as u32 * 100 + 500) / 1000).min(100) as u8
}

/// Percent (0..=100) → 0..=1000 Tuya integer scale.
pub fn pct_to_dp(pct: u8) -> u16 {
    pct.min(100) as u16 * 10
}

/// Infer a device kind from the DPs it reported. Conservative: when the layout
/// is not clearly one of the common kinds, the answer is `Raw`.
pub fn detect(dps: &Map<String, Value>) -> DeviceKind {
    // Cover: DP 1 is the open/close/stop enum.
    if let Some(Value::String(s)) = dps.get(ids::COVER_CONTROL)
        && matches!(s.as_str(), "open" | "close" | "stop")
    {
        return DeviceKind::Cover;
    }
    // Light: DP 20 is the switch_led boolean, or the colour + mode pair exists.
    if dps.get(ids::LIGHT_POWER).is_some_and(Value::is_boolean)
        || (dps.contains_key(ids::LIGHT_MODE)
            && (dps.contains_key(ids::LIGHT_COLOUR)
                || dps.contains_key(ids::LIGHT_BRIGHT)
                || dps.contains_key(ids::LIGHT_TEMP)))
    {
        return DeviceKind::Light;
    }
    // Switch / socket: any channel 1..=6 is a boolean.
    for ch in 1..=6 {
        if dps.get(&ch.to_string()).is_some_and(Value::is_boolean) {
            return DeviceKind::Switch;
        }
    }
    DeviceKind::Raw
}

fn as_u16(v: &Value) -> Option<u16> {
    v.as_u64().and_then(|n| u16::try_from(n).ok())
}

/// A decoded DP 61 segment payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct LightbarSegment {
    pub index: u8,
    pub on: bool,
    pub hue: u16,
    pub saturation_pct: u8,
    pub value_pct: u8,
}

/// The Battletron light bar's DP 61 payload: 13 bytes, base64-encoded.
///
/// `[0x00][0x01][0x00][0x14][MODE][H][H][S][S][V][V][0x81][SEG]` — MODE 0x01 =
/// on / 0x02 = off, hue in degrees (0..=360, not scaled), saturation and value
/// scaled 0..=1000, SEG 1..=20. The device silently ignores DP 61 unless DP 21
/// is `colour`.
pub fn lightbar_segment_payload(
    index: u8,
    hue_deg: u16,
    saturation: u8,
    value: u8,
    on: bool,
) -> Result<String, String> {
    if !(1..=20).contains(&index) {
        return Err("segment index must be 1-20".into());
    }
    if hue_deg > 360 {
        return Err("hue must be 0-360".into());
    }
    if saturation > 100 {
        return Err("saturation must be 0-100".into());
    }
    if value > 100 {
        return Err("value must be 0-100".into());
    }
    let mode: u8 = if on { 0x01 } else { 0x02 };
    let sat = pct_to_dp(saturation);
    let val = pct_to_dp(value);
    let mut bytes = [0u8; 13];
    bytes[0] = 0x00;
    bytes[1] = 0x01;
    bytes[2] = 0x00;
    bytes[3] = 0x14;
    bytes[4] = mode;
    bytes[5] = (hue_deg >> 8) as u8;
    bytes[6] = (hue_deg & 0xff) as u8;
    bytes[7] = (sat >> 8) as u8;
    bytes[8] = (sat & 0xff) as u8;
    bytes[9] = (val >> 8) as u8;
    bytes[10] = (val & 0xff) as u8;
    bytes[11] = 0x81;
    bytes[12] = index;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// Parse a DP 61 payload into its segment reading. Returns `None` for anything
/// that is not a well-formed light bar segment payload.
pub fn parse_lightbar_segment(s: &str) -> Option<LightbarSegment> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(s).ok()?;
    if bytes.len() != 13 || bytes[0] != 0x00 || bytes[1] != 0x01 || bytes[2] != 0x00 {
        return None;
    }
    if bytes[3] != 0x14 || bytes[11] != 0x81 || !(1..=20).contains(&bytes[12]) {
        return None;
    }
    let on = match bytes[4] {
        0x01 => true,
        0x02 => false,
        _ => return None,
    };
    Some(LightbarSegment {
        index: bytes[12],
        on,
        hue: u16::from_be_bytes([bytes[5], bytes[6]]),
        saturation_pct: dp_to_pct(u16::from_be_bytes([bytes[7], bytes[8]])),
        value_pct: dp_to_pct(u16::from_be_bytes([bytes[9], bytes[10]])),
    })
}

/// A friendly reading of a DP map for a concrete kind. Only keys the device
/// actually reported are present. `Raw`/`Sensor` decode to an empty object —
/// the raw DPs are the answer for those.
pub fn decode(dps: &Map<String, Value>, kind: DeviceKind) -> Value {
    match kind {
        DeviceKind::Light | DeviceKind::Lightbar => {
            let mut out = Map::new();
            if let Some(v) = dps.get(ids::LIGHT_POWER) {
                out.insert("on".into(), v.clone());
            }
            if let Some(v) = dps.get(ids::LIGHT_MODE) {
                out.insert("mode".into(), v.clone());
            }
            if let Some(v) = dps.get(ids::LIGHT_BRIGHT).and_then(as_u16) {
                out.insert("brightness_pct".into(), json!(dp_to_pct(v)));
            }
            if let Some(v) = dps.get(ids::LIGHT_TEMP).and_then(as_u16) {
                out.insert("color_temp_pct".into(), json!(dp_to_pct(v)));
            }
            if let Some(s) = dps.get(ids::LIGHT_COLOUR).and_then(Value::as_str)
                && let Some((h, s, v)) = parse_colour_data(s)
            {
                out.insert(
                    "colour".into(),
                    json!({
                        "hue": h,
                        "saturation_pct": dp_to_pct(s),
                        "value_pct": dp_to_pct(v),
                    }),
                );
            }
            if kind == DeviceKind::Lightbar
                && let Some(s) = dps.get(ids::LIGHTBAR_SEGMENT).and_then(Value::as_str)
                && let Some(seg) = parse_lightbar_segment(s)
            {
                out.insert("segment".into(), json!(seg));
            }
            Value::Object(out)
        }
        DeviceKind::Switch => {
            let mut out = Map::new();
            if let Some(v) = dps.get(ids::SWITCH_1) {
                out.insert("on".into(), v.clone());
            }
            let mut channels = Map::new();
            for ch in 1..=6u8 {
                if let Some(v) = dps.get(&ch.to_string())
                    && v.is_boolean()
                {
                    channels.insert(ch.to_string(), v.clone());
                }
            }
            if !channels.is_empty() {
                out.insert("channels".into(), Value::Object(channels));
            }
            Value::Object(out)
        }
        DeviceKind::Cover => {
            let mut out = Map::new();
            if let Some(v) = dps.get(ids::COVER_CONTROL) {
                out.insert("state".into(), v.clone());
            }
            if let Some(v) = dps.get(ids::COVER_PERCENT).and_then(as_u16) {
                out.insert("position_pct".into(), json!(dp_to_pct(v)));
            }
            Value::Object(out)
        }
        DeviceKind::Auto | DeviceKind::Sensor | DeviceKind::Raw => json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_data_matches_lightbar_doc() {
        // From the Battletron lightbar protocol notes: red = hue 0, s=v 1000;
        // blue = hue 231 (0x00e7) raw degrees; 50% value = 0x01f4.
        assert_eq!(colour_data(0, 1000, 1000), "000003e803e8");
        assert_eq!(colour_data(231, 1000, 1000), "00e703e803e8");
        assert_eq!(colour_data(231, 1000, 500), "00e703e801f4");
        assert_eq!(parse_colour_data("00e703e801f4"), Some((231, 1000, 500)));
        assert_eq!(parse_colour_data("nope"), None);
    }

    #[test]
    fn brightness_scaling() {
        assert_eq!(brightness_pct_to_dp(0), 10);
        assert_eq!(brightness_pct_to_dp(100), 1000);
        assert_eq!(brightness_pct_to_dp(50), 505);
        assert_eq!(dp_to_pct(10), 1);
        assert_eq!(dp_to_pct(1000), 100);
        assert_eq!(dp_to_pct(500), 50);
        assert_eq!(pct_to_dp(100), 1000);
        assert_eq!(pct_to_dp(0), 0);
    }

    #[test]
    fn detects_common_layouts() {
        let light: Map<String, Value> = serde_json::from_value(json!({
            "20": true, "21": "colour", "22": 500, "24": "00e703e803e8"
        }))
        .unwrap();
        assert_eq!(detect(&light), DeviceKind::Light);

        let lightbar: Map<String, Value> =
            serde_json::from_value(json!({"20": true, "21": "colour", "24": "000003e803e8"}))
                .unwrap();
        assert_eq!(detect(&lightbar), DeviceKind::Light);

        let switch: Map<String, Value> =
            serde_json::from_value(json!({"1": false, "9": 0})).unwrap();
        assert_eq!(detect(&switch), DeviceKind::Switch);

        let cover: Map<String, Value> =
            serde_json::from_value(json!({"1": "stop", "2": 40})).unwrap();
        assert_eq!(detect(&cover), DeviceKind::Cover);

        let raw: Map<String, Value> = serde_json::from_value(json!({"1": 235, "2": 48})).unwrap();
        assert_eq!(detect(&raw), DeviceKind::Raw);
    }

    #[test]
    fn decodes_light_state() {
        let dps: Map<String, Value> = serde_json::from_value(json!({
            "20": true, "21": "colour", "22": 500, "23": 1000, "24": "00e703e803e8"
        }))
        .unwrap();
        let d = decode(&dps, DeviceKind::Light);
        assert_eq!(d["on"], json!(true));
        assert_eq!(d["mode"], json!("colour"));
        assert_eq!(d["brightness_pct"], json!(50));
        assert_eq!(d["color_temp_pct"], json!(100));
        assert_eq!(d["colour"]["hue"], json!(231));
        assert_eq!(d["colour"]["saturation_pct"], json!(100));
        assert_eq!(d["colour"]["value_pct"], json!(100));
    }

    #[test]
    fn resolve_auto() {
        let dps: Map<String, Value> = serde_json::from_value(json!({"1": true})).unwrap();
        assert_eq!(DeviceKind::Auto.resolve(&dps), DeviceKind::Switch);
        assert_eq!(DeviceKind::Light.resolve(&dps), DeviceKind::Light);
    }
    #[test]
    fn lightbar_segment_payload_matches_spec() {
        // seg 5, hue 120, saturation 100%, value 100%, on
        // bytes: 00 01 00 14 01 00 78 03 e8 03 e8 81 05
        let p = lightbar_segment_payload(5, 120, 100, 100, true).unwrap();
        assert_eq!(p, "AAEAFAEAeAPoA+iBBQ==");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&p)
            .unwrap();
        assert_eq!(
            bytes,
            vec![
                0x00, 0x01, 0x00, 0x14, 0x01, 0x00, 0x78, 0x03, 0xe8, 0x03, 0xe8, 0x81, 0x05
            ]
        );
        let seg = parse_lightbar_segment(&p).unwrap();
        assert_eq!(
            seg,
            LightbarSegment {
                index: 5,
                on: true,
                hue: 120,
                saturation_pct: 100,
                value_pct: 100,
            }
        );

        // seg 20 off, all zeros: mode 0x02
        let off = lightbar_segment_payload(20, 0, 0, 0, false).unwrap();
        assert_eq!(off, "AAEAFAIAAAAAAACBFA==");
        let seg = parse_lightbar_segment(&off).unwrap();
        assert!(!seg.on);
        assert_eq!(seg.index, 20);
        assert_eq!(seg.saturation_pct, 0);
    }

    #[test]
    fn lightbar_segment_validation() {
        assert!(lightbar_segment_payload(0, 0, 0, 0, true).is_err());
        assert!(lightbar_segment_payload(21, 0, 0, 0, true).is_err());
        assert!(lightbar_segment_payload(1, 361, 0, 0, true).is_err());
        assert!(lightbar_segment_payload(1, 0, 101, 0, true).is_err());
        assert!(lightbar_segment_payload(1, 0, 0, 101, true).is_err());
        assert!(parse_lightbar_segment("not base64!").is_none());
        assert!(parse_lightbar_segment("AAAA").is_none());
    }

    #[test]
    fn lightbar_decode_includes_reported_segment() {
        let mut dps: Map<String, Value> =
            serde_json::from_value(json!({"20": true, "21": "colour"})).unwrap();
        assert_eq!(decode(&dps, DeviceKind::Lightbar)["segment"], Value::Null);
        dps.insert("61".into(), json!("AAEAFAEAeAPoA+iBBQ=="));
        let d = decode(&dps, DeviceKind::Lightbar);
        assert_eq!(d["segment"]["index"], json!(5));
        assert_eq!(d["segment"]["hue"], json!(120));
        assert_eq!(d["segment"]["on"], json!(true));
        // A plain light has no segment notion.
        let d = decode(&dps, DeviceKind::Light);
        assert!(d.get("segment").is_none());
    }

    #[test]
    fn product_key_suggests_lightbar() {
        assert_eq!(
            kind_for_product("keyj3w8cmutjmwk5"),
            Some(DeviceKind::Lightbar)
        );
        assert_eq!(kind_for_product("something-else"), None);
        assert_eq!(DeviceKind::parse("lightbar"), Some(DeviceKind::Lightbar));
        assert_eq!(DeviceKind::Lightbar.as_str(), "lightbar");
    }
}
