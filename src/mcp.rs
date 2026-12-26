//! The MCP front end: tool definitions, argument parsing, dispatch and audit.
//! All device logic lives in [`crate::service::DeviceService`].

use crate::audit;
use crate::auth::Auth;
use crate::service::{AddParams, DeviceService, LightParams, LightbarSegmentSpec, UpdateParams};
use rmcp::model::*;
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ErrorData, ServerHandler};
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// Per-request auth context injected by the HTTP layer.
#[derive(Clone)]
pub struct RequestAuth(pub Auth);

#[derive(Clone)]
pub struct TuyaServer {
    svc: Arc<DeviceService>,
}

fn ok_json(v: Value) -> CallToolResult {
    CallToolResult::structured(v)
}

fn err_json(msg: impl Into<String>) -> CallToolResult {
    CallToolResult::structured_error(json!({ "error": msg.into() }))
}

fn tool(name: &'static str, desc: &'static str, schema: Value) -> Tool {
    let obj = schema.as_object().cloned().unwrap_or_default();
    Tool::new(name, desc, Arc::new(obj))
}

fn schema(props: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false
    })
}

fn req_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    match args.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s),
        Some(Value::String(_)) => Err(format!("{key} must not be empty")),
        Some(_) => Err(format!("{key} must be a string")),
        None => Err(format!("missing required argument: {key}")),
    }
}

fn opt_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn opt_u64(args: &Map<String, Value>, key: &str) -> Result<Option<u64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("{key} must be a non-negative integer")),
        Some(_) => Err(format!("{key} must be an integer")),
    }
}

fn opt_bool(args: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("{key} must be a boolean")),
    }
}

fn req_bool(args: &Map<String, Value>, key: &str) -> Result<bool, String> {
    match args.get(key) {
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("{key} must be a boolean")),
        None => Err(format!("missing required argument: {key}")),
    }
}

fn opt_u8(args: &Map<String, Value>, key: &str) -> Result<Option<u8>, String> {
    match opt_u64(args, key)? {
        None => Ok(None),
        Some(n) => u8::try_from(n)
            .map(Some)
            .map_err(|_| format!("{key} is out of range")),
    }
}

fn opt_u16(args: &Map<String, Value>, key: &str) -> Result<Option<u16>, String> {
    match opt_u64(args, key)? {
        None => Ok(None),
        Some(n) => u16::try_from(n)
            .map(Some)
            .map_err(|_| format!("{key} is out of range")),
    }
}

const DEVICE_ARG: &str = "device (device id or exact name)";

impl TuyaServer {
    pub fn new(svc: Arc<DeviceService>) -> Self {
        Self { svc }
    }

    fn auth_of(ctx: &RequestContext<RoleServer>) -> Auth {
        // rmcp injects the HTTP request `Parts` into the request extensions;
        // our auth context lives in `Parts.extensions`.
        if let Some(parts) = ctx.extensions.get::<http::request::Parts>()
            && let Some(a) = parts.extensions.get::<RequestAuth>()
        {
            return a.0.clone();
        }
        ctx.extensions
            .get::<RequestAuth>()
            .map(|a| a.0.clone())
            .unwrap_or(Auth::Invalid)
    }
}

impl ServerHandler for TuyaServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
        .with_server_info(Implementation::new("tuya-mcp", env!("CARGO_PKG_VERSION")))
        .with_instructions(
            "LAN-only Tuya device discovery and control. No cloud is contacted at runtime. \
             Read the tuya://guide resource (or call help) first: scan_network, then add_device \
             with a local_key, then get_state / set_power / set_light / set_dp.",
        )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let version_desc =
            "Protocol version: 3.1, 3.2, 3.3, 3.4, 3.5, or auto (discovery resolves it)";
        let kind_desc = "Device kind: auto (infer), light, lightbar (Battletron light bar, DP 61 segments), switch, cover, sensor, raw";
        let tools = vec![
            tool(
                "help",
                "Return the onboarding and usage guide for this server.",
                schema(json!({}), &[]),
            ),
            tool(
                "scan_network",
                "Broadcast-probe the LAN for Tuya devices (UDP discovery, default 5 s). Returns id, ip, \
                 version, product_key, and whether the device is already configured.",
                schema(
                    json!({
                        "timeout_s": { "type": "integer", "minimum": 1, "maximum": 30, "description": "Scan window in seconds (default 5)" }
                    }),
                    &[],
                ),
            ),
            tool(
                "list_devices",
                "List configured devices with connection state and the last known decoded reading.",
                schema(json!({}), &[]),
            ),
            tool(
                "add_device",
                "Configure a Tuya device: store its local_key and try to reach it. Returns reachable + first state. \
                 The local_key is a secret; the server never returns it.",
                schema(
                    json!({
                        "id": { "type": "string", "description": "Tuya device id (from scan_network or the device list)" },
                        "local_key": { "type": "string", "description": "16-character Tuya local key" },
                        "name": { "type": "string", "description": "Friendly name (defaults to the id)" },
                        "ip": { "type": "string", "description": "LAN IPv4 address; omit to resolve via discovery" },
                        "version": { "type": "string", "enum": ["auto", "3.1", "3.2", "3.3", "3.4", "3.5"], "description": version_desc },
                        "kind": { "type": "string", "enum": ["auto", "light", "lightbar", "switch", "cover", "sensor", "raw"], "description": kind_desc }
                    }),
                    &["id", "local_key"],
                ),
            ),
            tool(
                "update_device",
                "Change a configured device. Only supplied fields change; ip/version/local_key reset the link.",
                schema(
                    json!({
                        "device": { "type": "string", "description": DEVICE_ARG },
                        "name": { "type": "string" },
                        "ip": { "type": "string" },
                        "version": { "type": "string", "enum": ["auto", "3.1", "3.2", "3.3", "3.4", "3.5"], "description": version_desc },
                        "kind": { "type": "string", "enum": ["auto", "light", "lightbar", "switch", "cover", "sensor", "raw"], "description": kind_desc },
                        "local_key": { "type": "string", "description": "New 16-character local key" }
                    }),
                    &["device"],
                ),
            ),
            tool(
                "remove_device",
                "Remove a configured device and drop its connection.",
                schema(
                    json!({ "device": { "type": "string", "description": DEVICE_ARG } }),
                    &["device"],
                ),
            ),
            tool(
                "get_state",
                "Query the device now and return its raw DP map plus a decoded reading.",
                schema(
                    json!({ "device": { "type": "string", "description": DEVICE_ARG } }),
                    &["device"],
                ),
            ),
            tool(
                "set_dp",
                "Write one raw data point: set_dp(device, dp, value). Use for anything the typed helpers do not cover.",
                schema(
                    json!({
                        "device": { "type": "string", "description": DEVICE_ARG },
                        "dp": { "type": ["integer", "string"], "description": "DP id, 1-254" },
                        "value": { "description": "DP value: boolean, number, string, array or object" }
                    }),
                    &["device", "dp", "value"],
                ),
            ),
            tool(
                "set_dps",
                "Write several raw data points in one command: {dp_id: value, ...}.",
                schema(
                    json!({
                        "device": { "type": "string", "description": DEVICE_ARG },
                        "dps": { "type": "object", "description": "Map of DP id (string) to value", "additionalProperties": true }
                    }),
                    &["device", "dps"],
                ),
            ),
            tool(
                "set_power",
                "Turn a light (DP 20) or switch/socket channel (DP 1-6) on or off.",
                schema(
                    json!({
                        "device": { "type": "string", "description": DEVICE_ARG },
                        "on": { "type": "boolean" },
                        "channel": { "type": "integer", "minimum": 1, "maximum": 6, "description": "Switch channel (default 1; ignored for lights)" }
                    }),
                    &["device", "on"],
                ),
            ),
            tool(
                "set_light",
                "Light helper: on/off, white brightness 0-100, colour temperature 0-100 (warm→cool), or HSV colour \
                 (hue 0-360, saturation 0-100). Handles the white/colour mode switch. brightness with a colour sets its value.",
                schema(
                    json!({
                        "device": { "type": "string", "description": DEVICE_ARG },
                        "on": { "type": "boolean" },
                        "brightness": { "type": "integer", "minimum": 0, "maximum": 100, "description": "Percent" },
                        "color_temp": { "type": "integer", "minimum": 0, "maximum": 100, "description": "0 warm → 100 cool" },
                        "hue": { "type": "integer", "minimum": 0, "maximum": 360, "description": "Degrees" },
                        "saturation": { "type": "integer", "minimum": 0, "maximum": 100, "description": "Percent (default 100 with hue)" }
                    }),
                    &["device"],
                ),
            ),
            tool(
                "set_lightbar",
                "Battletron Gaming Light Bar helper (kind lightbar): paint one or more of the 20 segments with an \
                 HSV colour, or turn them off. Switches the bar to colour mode first (the device ignores DP 61 otherwise). \
                 The bar does not report segment state back — acked counts device replies to the writes.",
                schema(
                    json!({
                        "device": { "type": "string", "description": DEVICE_ARG },
                        "segments": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 20,
                            "description": "Segments to set, index 1-20 left to right",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "index": { "type": "integer", "minimum": 1, "maximum": 20 },
                                    "hue": { "type": "integer", "minimum": 0, "maximum": 360, "description": "Degrees (default 0)" },
                                    "saturation": { "type": "integer", "minimum": 0, "maximum": 100, "description": "Percent (default 100)" },
                                    "value": { "type": "integer", "minimum": 0, "maximum": 100, "description": "Percent (default 100)" },
                                    "on": { "type": "boolean", "description": "false = segment off (default true)" }
                                },
                                "required": ["index"],
                                "additionalProperties": false
                            }
                        }
                    }),
                    &["device", "segments"],
                ),
            ),
            tool(
                "set_cover",
                "Cover helper: open, close, stop, or move to a position 0-100.",
                schema(
                    json!({
                        "device": { "type": "string", "description": DEVICE_ARG },
                        "action": { "type": "string", "enum": ["open", "close", "stop", "position"] },
                        "position": { "type": "integer", "minimum": 0, "maximum": 100, "description": "Required for action=position" }
                    }),
                    &["device", "action"],
                ),
            ),
            tool(
                "diagnose_device",
                "Explain a device's link: connection state, last error, discovery sighting, cached state, and hints.",
                schema(
                    json!({ "device": { "type": "string", "description": DEVICE_ARG } }),
                    &["device"],
                ),
            ),
        ];
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let args = request.arguments.unwrap_or_default();
        let auth = Self::auth_of(&context);
        Ok(self.dispatch(&request.name, &args, auth).await.into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let res = Resource::new("tuya://guide", "guide")
            .with_title("tuya-mcp guide")
            .with_description("Onboarding and usage guide for the Tuya device server")
            .with_mime_type("text/markdown");
        Ok(ListResourcesResult::with_all_items(vec![res]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let auth = Self::auth_of(&context);
        self.read_resource_inner(&request.uri, &auth)
    }
}

fn actor_of(auth: &Auth) -> (&'static str, &str) {
    match auth {
        Auth::Agent => (audit::ACTOR_AGENT, audit::ACTOR_AGENT),
        Auth::Invalid => (audit::ACTOR_ANONYMOUS, audit::ACTOR_ANONYMOUS),
    }
}

impl TuyaServer {
    /// Test-only entry point for the tool dispatch path.
    #[doc(hidden)]
    pub async fn dispatch_for_test(
        &self,
        name: &str,
        args: &Map<String, Value>,
        auth: Auth,
    ) -> CallToolResult {
        self.dispatch(name, args, auth).await
    }

    /// Test-only entry point for the resource read path.
    #[doc(hidden)]
    pub fn read_resource_for_test(
        &self,
        uri: &str,
        auth: Auth,
    ) -> Result<ReadResourceResponse, ErrorData> {
        self.read_resource_inner(uri, &auth)
    }

    fn record_audit(
        &self,
        auth: &Auth,
        action: &str,
        target: Option<&str>,
        ok: bool,
        detail: Option<&str>,
    ) {
        let (actor_type, actor) = actor_of(auth);
        let entry = audit::NewEntry {
            actor_type,
            actor,
            action,
            target,
            outcome: if ok {
                audit::OUTCOME_OK
            } else {
                audit::OUTCOME_ERROR
            },
            detail,
        };
        if let Err(e) = audit::record(&self.svc.db(), &entry) {
            tracing::error!("failed to record audit entry: {e}");
        }
    }

    fn read_resource_inner(
        &self,
        uri: &str,
        auth: &Auth,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let known = uri == "tuya://guide";
        self.record_audit(auth, "read_resource", Some(uri), known, None);
        if known {
            Ok(ReadResourceResult::new(vec![
                ResourceContents::text(crate::service::GUIDE, "tuya://guide")
                    .with_mime_type("text/markdown"),
            ])
            .into())
        } else {
            Err(ErrorData::resource_not_found(
                format!("unknown resource: {uri}"),
                None,
            ))
        }
    }

    async fn dispatch(&self, name: &str, args: &Map<String, Value>, auth: Auth) -> CallToolResult {
        let result = self.dispatch_tool(name, args, &auth).await;
        let ok = !result.is_error.unwrap_or(false);
        let (target, detail) = audit_target_detail(name, args);
        self.record_audit(&auth, name, target.as_deref(), ok, detail.as_deref());
        result
    }

    async fn dispatch_tool(
        &self,
        name: &str,
        args: &Map<String, Value>,
        auth: &Auth,
    ) -> CallToolResult {
        if name == "help" {
            return ok_json(json!({ "guide": crate::service::GUIDE }));
        }
        if !matches!(auth, Auth::Agent) {
            return err_json("authentication required: send Authorization: Bearer <token>");
        }
        match self.run_tool(name, args).await {
            Ok(v) => ok_json(v),
            Err(e) => err_json(e.to_string()),
        }
    }

    async fn run_tool(&self, name: &str, args: &Map<String, Value>) -> Result<Value, String> {
        match name {
            "scan_network" => {
                let t = opt_u64(args, "timeout_s")?;
                self.svc.scan(t).await.map_err(|e| format!("{e}"))
            }
            "list_devices" => self.svc.list().map_err(|e| format!("{e}")),
            "add_device" => {
                let p = AddParams {
                    id: req_str(args, "id")?,
                    local_key: req_str(args, "local_key")?,
                    name: opt_str(args, "name")?,
                    ip: opt_str(args, "ip")?,
                    version: opt_str(args, "version")?,
                    kind: opt_str(args, "kind")?,
                };
                self.svc.add(p).await.map_err(|e| format!("{e}"))
            }
            "update_device" => {
                let device = req_str(args, "device")?;
                let p = UpdateParams {
                    name: opt_str(args, "name")?,
                    local_key: opt_str(args, "local_key")?,
                    ip: opt_str(args, "ip")?,
                    version: opt_str(args, "version")?,
                    kind: opt_str(args, "kind")?,
                };
                self.svc.update(device, p).await.map_err(|e| format!("{e}"))
            }
            "remove_device" => {
                let device = req_str(args, "device")?;
                self.svc.remove(device).await.map_err(|e| format!("{e}"))
            }
            "get_state" => {
                let device = req_str(args, "device")?;
                self.svc.state(device).await.map_err(|e| format!("{e}"))
            }
            "set_dp" => {
                let device = req_str(args, "device")?;
                let dp = dp_arg(args)?;
                let value = args
                    .get("value")
                    .cloned()
                    .ok_or_else(|| "missing required argument: value".to_string())?;
                let mut dps = Map::new();
                dps.insert(dp, value);
                self.svc
                    .set_dps(device, dps)
                    .await
                    .map_err(|e| format!("{e}"))
            }
            "set_dps" => {
                let device = req_str(args, "device")?;
                let dps = match args.get("dps") {
                    Some(Value::Object(o)) => o.clone(),
                    Some(_) => return Err("dps must be an object of {dp: value}".into()),
                    None => return Err("missing required argument: dps".into()),
                };
                self.svc
                    .set_dps(device, dps)
                    .await
                    .map_err(|e| format!("{e}"))
            }
            "set_power" => {
                let device = req_str(args, "device")?;
                let on = req_bool(args, "on")?;
                let channel = opt_u8(args, "channel")?;
                self.svc
                    .set_power(device, on, channel)
                    .await
                    .map_err(|e| format!("{e}"))
            }
            "set_light" => {
                let device = req_str(args, "device")?;
                let p = LightParams {
                    on: opt_bool(args, "on")?,
                    brightness: opt_u8(args, "brightness")?,
                    color_temp: opt_u8(args, "color_temp")?,
                    hue: opt_u16(args, "hue")?,
                    saturation: opt_u8(args, "saturation")?,
                };
                self.svc
                    .set_light(device, p)
                    .await
                    .map_err(|e| format!("{e}"))
            }
            "set_lightbar" => {
                let device = req_str(args, "device")?;
                let segments = parse_lightbar_segments(args)?;
                self.svc
                    .set_lightbar(device, &segments)
                    .await
                    .map_err(|e| format!("{e}"))
            }
            "set_cover" => {
                let device = req_str(args, "device")?;
                let action = req_str(args, "action")?;
                let position = opt_u8(args, "position")?;
                self.svc
                    .set_cover(device, action, position)
                    .await
                    .map_err(|e| format!("{e}"))
            }
            "diagnose_device" => {
                let device = req_str(args, "device")?;
                self.svc.diagnose(device).await.map_err(|e| format!("{e}"))
            }
            other => Err(format!("unknown tool: {other}")),
        }
    }
}

/// A DP id argument: accepted as an integer or a numeric string.
fn dp_arg(args: &Map<String, Value>) -> Result<String, String> {
    match args.get("dp") {
        Some(Value::Number(n)) => {
            let v = n.as_u64().ok_or_else(|| "dp must be 1-254".to_string())?;
            if !(1..=254).contains(&v) {
                return Err("dp must be 1-254".into());
            }
            Ok(v.to_string())
        }
        Some(Value::String(s)) => {
            let n: u64 = s.parse().map_err(|_| "dp must be 1-254".to_string())?;
            if !(1..=254).contains(&n) {
                return Err("dp must be 1-254".into());
            }
            Ok(n.to_string())
        }
        Some(_) => Err("dp must be an integer or numeric string".into()),
        None => Err("missing required argument: dp".into()),
    }
}

/// Parse and type-check the `segments` array for `set_lightbar`. Ranges are
/// checked by `dp::lightbar_segment_payload` in the service.
fn parse_lightbar_segments(args: &Map<String, Value>) -> Result<Vec<LightbarSegmentSpec>, String> {
    let arr = match args.get("segments") {
        Some(Value::Array(a)) => a,
        Some(_) => {
            return Err(
                "segments must be an array of {index, hue?, saturation?, value?, on?}".into(),
            );
        }
        None => return Err("missing required argument: segments".into()),
    };
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| format!("segments[{i}] must be an object"))?;
        let index = match obj.get("index") {
            Some(Value::Number(n)) => n
                .as_u64()
                .and_then(|v| u8::try_from(v).ok())
                .ok_or_else(|| format!("segments[{i}].index must be an integer 1-20"))?,
            Some(_) => return Err(format!("segments[{i}].index must be an integer 1-20")),
            None => return Err(format!("segments[{i}].index is required (1-20)")),
        };
        let hue = match obj.get("hue") {
            None | Some(Value::Null) => 0u16,
            Some(Value::Number(n)) => n
                .as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .ok_or_else(|| format!("segments[{i}].hue must be an integer 0-360"))?,
            Some(_) => return Err(format!("segments[{i}].hue must be an integer 0-360")),
        };
        let saturation = segment_pct(obj, "saturation", i, 100)?;
        let value = segment_pct(obj, "value", i, 100)?;
        let on = match obj.get("on") {
            None | Some(Value::Null) => true,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(format!("segments[{i}].on must be a boolean")),
        };
        out.push(LightbarSegmentSpec {
            index,
            hue,
            saturation,
            value,
            on,
        });
    }
    Ok(out)
}

fn segment_pct(obj: &Map<String, Value>, key: &str, i: usize, default: u8) -> Result<u8, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|v| u8::try_from(v).ok())
            .ok_or_else(|| format!("segments[{i}].{key} must be an integer 0-100")),
        Some(_) => Err(format!("segments[{i}].{key} must be an integer 0-100")),
    }
}

/// Compact `(target, detail)` for an audit row: identifiers and field names
/// only. Never local keys, never DP values.
fn audit_target_detail(name: &str, args: &Map<String, Value>) -> (Option<String>, Option<String>) {
    let device = args
        .get("device")
        .and_then(Value::as_str)
        .map(|s| format!("device:{s}"));
    let fields = |keys: &[&str]| -> Option<String> {
        let present: Vec<&str> = keys
            .iter()
            .copied()
            .filter(|k| args.get(*k).is_some_and(|v| !v.is_null()))
            .collect();
        if present.is_empty() {
            None
        } else {
            Some(format!("fields={}", present.join(",")))
        }
    };
    match name {
        "scan_network" => (Some("lan".into()), None),
        "list_devices" | "help" => (None, None),
        "add_device" => {
            let target = args
                .get("id")
                .and_then(Value::as_str)
                .map(|s| format!("device:{s}"));
            (target, None)
        }
        "update_device" => (
            device,
            fields(&["name", "ip", "version", "kind", "local_key"]),
        ),
        "remove_device" | "get_state" | "diagnose_device" => (device, None),
        "set_dp" => {
            let dp = args
                .get("dp")
                .map(|v| v.to_string().trim_matches('"').to_string());
            (device, dp.map(|d| format!("dp={d}")))
        }
        "set_dps" => {
            let keys = args
                .get("dps")
                .and_then(Value::as_object)
                .map(|o| o.keys().cloned().collect::<Vec<_>>().join(","));
            (device, keys.map(|k| format!("dps={k}")))
        }
        "set_power" => {
            let on = args.get("on").and_then(Value::as_bool);
            let ch = args.get("channel").and_then(|v| v.as_u64());
            let mut parts = Vec::new();
            if let Some(on) = on {
                parts.push(format!("on={on}"));
            }
            if let Some(c) = ch {
                parts.push(format!("channel={c}"));
            }
            (device, (!parts.is_empty()).then(|| parts.join(" ")))
        }
        "set_light" => (
            device,
            fields(&["on", "brightness", "color_temp", "hue", "saturation"]),
        ),
        "set_lightbar" => {
            let idx = args.get("segments").and_then(Value::as_array).map(|a| {
                a.iter()
                    .filter_map(|s| s.get("index").and_then(|v| v.as_u64()))
                    .map(|n| n.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            });
            (device, idx.map(|i| format!("segments={i}")))
        }
        "set_cover" => {
            let mut detail = Vec::new();
            if let Some(a) = args.get("action").and_then(Value::as_str) {
                detail.push(format!("action={a}"));
            }
            if let Some(p) = args.get("position").and_then(|v| v.as_u64()) {
                detail.push(format!("position={p}"));
            }
            (device, (!detail.is_empty()).then(|| detail.join(" ")))
        }
        _ => (device, Some("unknown".into())),
    }
}
