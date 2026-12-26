// Integration tests for the MCP tool dispatch layer.
// These exercise the real `TuyaServer` and `DeviceService` against a real
// SQLite database and a fake transport — no network, no hardware.

use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tuya_mcp::audit;
use tuya_mcp::auth::Auth;
use tuya_mcp::db::Db;
use tuya_mcp::mcp::TuyaServer;
use tuya_mcp::service::DeviceService;
use tuya_mcp::tuya::{BoxFuture, DiscoveredDevice, DpsState, LinkStatus, SetOutcome, TuyaBackend};

const KEY: &str = "0123456789abcdef";
const LIGHT_ID: &str = "lightdev00000000000001";
const LIGHTBAR_ID: &str = "lightbar00000000000002";

fn light_state() -> Map<String, Value> {
    serde_json::from_value(json!({
        "20": true, "21": "white", "22": 500, "23": 400, "24": "000003e803e8"
    }))
    .unwrap()
}

fn lightbar_state() -> Map<String, Value> {
    serde_json::from_value(json!({"20": false, "21": "colour", "24": "000003e803e8"})).unwrap()
}

fn switch_state() -> Map<String, Value> {
    serde_json::from_value(json!({"1": false, "2": true, "9": 0})).unwrap()
}

#[derive(Default)]
struct FakeBackend {
    discovered: Mutex<Vec<DiscoveredDevice>>,
    states: Mutex<HashMap<String, Map<String, Value>>>,
    sent: Mutex<Vec<(String, Map<String, Value>)>>,
    ensure_calls: Mutex<Vec<String>>,
    forget_calls: Mutex<Vec<String>>,
    confirm: Mutex<bool>,
    fail: Mutex<Option<String>>,
}

impl FakeBackend {
    fn new() -> Self {
        let f = FakeBackend::default();
        *f.confirm.lock().unwrap() = true;
        f.states
            .lock()
            .unwrap()
            .insert(LIGHT_ID.into(), light_state());
        f.states
            .lock()
            .unwrap()
            .insert(LIGHTBAR_ID.into(), lightbar_state());
        f.states
            .lock()
            .unwrap()
            .insert("switchdev000000000000003".into(), switch_state());
        f
    }
    fn sent_calls(&self) -> Vec<(String, Map<String, Value>)> {
        self.sent.lock().unwrap().clone()
    }
    fn set_state(&self, id: &str, dps: Map<String, Value>) {
        self.states.lock().unwrap().insert(id.to_string(), dps);
    }
    fn snapshot(&self, id: &str) -> DpsState {
        let dps = self
            .states
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .unwrap_or_default();
        DpsState {
            dps,
            at: "2026-12-26T00:00:00.000Z".into(),
        }
    }
}

impl TuyaBackend for FakeBackend {
    fn scan(&self, _timeout: Duration) -> BoxFuture<'_, anyhow::Result<Vec<DiscoveredDevice>>> {
        Box::pin(async move { Ok(self.discovered.lock().unwrap().clone()) })
    }

    fn find<'a>(
        &'a self,
        id: &'a str,
        _timeout: Duration,
    ) -> BoxFuture<'a, Option<DiscoveredDevice>> {
        Box::pin(async move {
            self.discovered
                .lock()
                .unwrap()
                .iter()
                .find(|d| d.id == id)
                .cloned()
        })
    }

    fn ensure<'a>(&'a self, dev: &'a tuya_mcp::store::Device) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            self.ensure_calls.lock().unwrap().push(dev.id.clone());
            if let Some(e) = self.fail.lock().unwrap().clone() {
                return Err(anyhow::anyhow!(e));
            }
            Ok(())
        })
    }

    fn forget<'a>(&'a self, id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.forget_calls.lock().unwrap().push(id.to_string());
        })
    }

    fn get_state<'a>(
        &'a self,
        dev: &'a tuya_mcp::store::Device,
        _timeout: Duration,
    ) -> BoxFuture<'a, anyhow::Result<DpsState>> {
        Box::pin(async move {
            if let Some(e) = self.fail.lock().unwrap().clone() {
                return Err(anyhow::anyhow!(e));
            }
            if !self.states.lock().unwrap().contains_key(&dev.id) {
                return Err(anyhow::anyhow!("no fake state for {}", dev.id));
            }
            Ok(self.snapshot(&dev.id))
        })
    }

    fn set_dps<'a>(
        &'a self,
        dev: &'a tuya_mcp::store::Device,
        dps: Map<String, Value>,
        _timeout: Duration,
    ) -> BoxFuture<'a, anyhow::Result<SetOutcome>> {
        Box::pin(async move {
            if let Some(e) = self.fail.lock().unwrap().clone() {
                return Err(anyhow::anyhow!(e));
            }
            self.sent
                .lock()
                .unwrap()
                .push((dev.id.clone(), dps.clone()));
            if *self.confirm.lock().unwrap() {
                let mut states = self.states.lock().unwrap();
                let entry = states.entry(dev.id.clone()).or_default();
                entry.extend(dps);
            }
            Ok(SetOutcome {
                confirmed: *self.confirm.lock().unwrap(),
                state: Some(self.snapshot(&dev.id)),
            })
        })
    }

    fn fire_dps<'a>(
        &'a self,
        dev: &'a tuya_mcp::store::Device,
        dps: Map<String, Value>,
        _ack_wait: Duration,
    ) -> BoxFuture<'a, anyhow::Result<bool>> {
        Box::pin(async move {
            if let Some(e) = self.fail.lock().unwrap().clone() {
                return Err(anyhow::anyhow!(e));
            }
            self.sent.lock().unwrap().push((dev.id.clone(), dps));
            Ok(true)
        })
    }

    fn link_status(&self, id: &str) -> LinkStatus {
        LinkStatus {
            connected: self.states.lock().unwrap().contains_key(id),
            last_error: None,
        }
    }

    fn cached_state(&self, id: &str) -> Option<DpsState> {
        if self.states.lock().unwrap().contains_key(id) {
            Some(self.snapshot(id))
        } else {
            None
        }
    }
}

fn temp_db() -> (Db, String) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "tuya-mcp-test-{}-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        n
    ));
    let _ = std::fs::remove_file(&path);
    let db = Db::open(path.to_str().unwrap()).unwrap();
    (db, path.to_string_lossy().to_string())
}

fn server() -> (TuyaServer, Arc<FakeBackend>, Db, String) {
    let (db, path) = temp_db();
    let fake = Arc::new(FakeBackend::new());
    let svc = DeviceService::new(
        db.clone(),
        fake.clone(),
        Duration::from_secs(1),
        Duration::from_millis(200),
    );
    (TuyaServer::new(Arc::new(svc)), fake, db, path)
}

async fn call(server: &TuyaServer, name: &str, args: Value) -> Value {
    let map = args.as_object().cloned().unwrap_or_default();
    let result = server.dispatch_for_test(name, &map, Auth::Agent).await;
    result
        .structured_content
        .unwrap_or_else(|| json!({ "error": "no structured content" }))
}

fn is_err(v: &Value) -> bool {
    v.get("error").is_some()
}

#[tokio::test]
async fn requires_auth_except_help() {
    let (server, _fake, _db, path) = server();
    let r = server
        .dispatch_for_test("list_devices", &Map::new(), Auth::Invalid)
        .await;
    let v = r.structured_content.unwrap();
    assert!(
        v["error"]
            .as_str()
            .unwrap()
            .contains("authentication required")
    );
    let r = server
        .dispatch_for_test("help", &Map::new(), Auth::Invalid)
        .await;
    let v = r.structured_content.unwrap();
    assert!(v["guide"].as_str().unwrap().contains("scan_network"));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn scan_reports_discovered_and_configured() {
    let (server, fake, _db, path) = server();
    fake.discovered.lock().unwrap().push(DiscoveredDevice {
        id: LIGHT_ID.into(),
        ip: "192.168.1.50".into(),
        version: Some("3.3".into()),
        product_key: Some("key123".into()),
    });
    let out = call(&server, "scan_network", json!({"timeout_s": 1})).await;
    assert_eq!(out["count"], json!(1));
    assert_eq!(out["devices"][0]["version"], json!("3.3"));
    assert_eq!(out["devices"][0]["configured"], json!(false));

    // add, then scan again -> configured true
    let add = call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "name": "desk light", "ip": "192.168.1.50", "version": "3.3"}),
    )
    .await;
    assert_eq!(add["reachable"], json!(true));
    let out = call(&server, "scan_network", json!({"timeout_s": 1})).await;
    assert_eq!(out["devices"][0]["configured"], json!(true));
    assert_eq!(out["devices"][0]["name"], json!("desk light"));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn add_device_stores_without_leaking_key() {
    let (server, _fake, db, path) = server();
    let out = call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50", "version": "3.3", "name": "Desk"}),
    )
    .await;
    assert_eq!(out["reachable"], json!(true));
    assert_eq!(out["device"]["name"], json!("Desk"));
    assert_eq!(out["device"]["kind"], json!("auto"));
    assert_eq!(out["state"]["decoded"]["on"], json!(true));
    assert!(
        !out.to_string().contains(KEY),
        "local key leaked in add_device result"
    );

    // Duplicate add is a clear error.
    let dup = call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50"}),
    )
    .await;
    assert!(is_err(&dup));
    assert!(
        dup["error"]
            .as_str()
            .unwrap()
            .contains("already configured")
    );

    // The list view never contains the key either.
    let list = call(&server, "list_devices", json!({})).await;
    assert!(!list.to_string().contains(KEY));
    assert_eq!(list["count"], json!(1));

    // And neither do the audit rows.
    let rows = audit::list(&db, 100).unwrap();
    assert!(!rows.is_empty());
    for r in &rows {
        let s = serde_json::to_string(r).unwrap();
        assert!(!s.contains(KEY), "local key leaked into audit log: {s}");
    }
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn add_device_rejects_bad_key_and_bad_id() {
    let (server, _fake, _db, path) = server();
    let out = call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": "short"}),
    )
    .await;
    assert!(is_err(&out));
    assert!(out["error"].as_str().unwrap().contains("16"));
    let out = call(
        &server,
        "add_device",
        json!({"id": "bad id", "local_key": KEY}),
    )
    .await;
    assert!(is_err(&out));
    let out = call(&server, "add_device", json!({"id": LIGHT_ID})).await;
    assert!(is_err(&out));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn add_unreachable_device_succeeds_with_note() {
    let (server, fake, _db, path) = server();
    *fake.fail.lock().unwrap() = Some("not connected: auth failed".into());
    let out = call(
        &server,
        "add_device",
        json!({"id": "unreachable0000000000001", "local_key": KEY, "ip": "192.168.1.99"}),
    )
    .await;
    assert!(out.get("error").is_none(), "add should succeed: {out}");
    assert_eq!(out["reachable"], json!(false));
    assert!(out["note"].as_str().unwrap().contains("auth failed"));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn add_device_without_ip_resolves_via_discovery() {
    let (server, fake, _db, path) = server();
    fake.discovered.lock().unwrap().push(DiscoveredDevice {
        id: LIGHT_ID.into(),
        ip: "10.0.0.7".into(),
        version: Some("3.4".into()),
        product_key: None,
    });
    let out = call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY}),
    )
    .await;
    assert_eq!(out["device"]["ip"], json!("10.0.0.7"));
    assert_eq!(out["device"]["version"], json!("3.4"));
    assert_eq!(out["reachable"], json!(true));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn get_state_decodes_light_and_searches_by_name() {
    let (server, _fake, _db, path) = server();
    call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50", "version": "3.3", "name": "Desk Light"}),
    )
    .await;
    let out = call(&server, "get_state", json!({"device": "Desk Light"})).await;
    assert_eq!(out["device"]["id"], json!(LIGHT_ID));
    assert_eq!(out["kind"], json!("light"));
    assert_eq!(out["dps"]["20"], json!(true));
    assert_eq!(out["decoded"]["brightness_pct"], json!(50));
    assert_eq!(out["decoded"]["color_temp_pct"], json!(40));
    // By id works too, case-insensitively for the name.
    let out2 = call(&server, "get_state", json!({"device": "desk light"})).await;
    assert_eq!(out2["device"]["id"], json!(LIGHT_ID));
    let missing = call(&server, "get_state", json!({"device": "nope"})).await;
    assert!(is_err(&missing));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn set_dp_and_set_dps_validate_and_send() {
    let (server, fake, _db, path) = server();
    call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50", "name": "Desk"}),
    )
    .await;

    let out = call(
        &server,
        "set_dp",
        json!({"device": "Desk", "dp": 20, "value": false}),
    )
    .await;
    assert_eq!(out["confirmed"], json!(true));
    assert_eq!(out["dps"]["20"], json!(false));
    assert_eq!(fake.sent_calls().last().unwrap().1["20"], json!(false));

    // String DP id is accepted too.
    let out = call(
        &server,
        "set_dp",
        json!({"device": "Desk", "dp": "21", "value": "colour"}),
    )
    .await;
    assert!(out.get("error").is_none());

    let out = call(
        &server,
        "set_dps",
        json!({"device": "Desk", "dps": {"21": "colour", "24": "00e703e803e8"}}),
    )
    .await;
    assert_eq!(out["sent"]["24"], json!("00e703e803e8"));
    let last = fake.sent_calls().pop().unwrap();
    assert_eq!(last.1.len(), 2);

    // Validation errors.
    for bad in [
        json!({"device": "Desk", "dp": 0, "value": true}),
        json!({"device": "Desk", "dp": 300, "value": true}),
        json!({"device": "Desk", "dp": "x", "value": true}),
        json!({"device": "Desk", "dp": 20, "value": null}),
        json!({"device": "Desk", "dps": {}}),
        json!({"device": "Desk", "dps": {"ok": 1}}),
    ] {
        let out = call(&server, "set_dp", bad.clone()).await;
        let out2 = call(&server, "set_dps", bad.clone()).await;
        assert!(is_err(&out) || is_err(&out2), "should reject {bad}");
    }
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn unconfirmed_set_reports_note() {
    let (server, fake, _db, path) = server();
    call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50", "name": "Desk"}),
    )
    .await;
    *fake.confirm.lock().unwrap() = false;
    let out = call(
        &server,
        "set_dp",
        json!({"device": "Desk", "dp": 22, "value": 700}),
    )
    .await;
    assert_eq!(out["confirmed"], json!(false));
    assert!(out["note"].as_str().unwrap().contains("get_state"));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn set_power_light_switch_and_channel() {
    let (server, fake, _db, path) = server();
    call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50", "name": "Desk"}),
    )
    .await;
    call(
        &server,
        "add_device",
        json!({"id": "switchdev000000000000003", "local_key": KEY, "ip": "192.168.1.51", "name": "Plug"}),
    )
    .await;

    let out = call(&server, "set_power", json!({"device": "Desk", "on": false})).await;
    assert_eq!(out["dp"], json!("20"));
    assert_eq!(fake.sent_calls().last().unwrap().1["20"], json!(false));

    let out = call(&server, "set_power", json!({"device": "Plug", "on": true})).await;
    assert_eq!(out["dp"], json!("1"));

    let out = call(
        &server,
        "set_power",
        json!({"device": "Plug", "on": false, "channel": 2}),
    )
    .await;
    assert_eq!(out["dp"], json!("2"));
    assert_eq!(fake.sent_calls().last().unwrap().1["2"], json!(false));

    let out = call(
        &server,
        "set_power",
        json!({"device": "Plug", "on": true, "channel": 9}),
    )
    .await;
    assert!(is_err(&out));

    // Missing `on` is a parse error.
    let out = call(&server, "set_power", json!({"device": "Desk"})).await;
    assert!(is_err(&out));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn set_light_white_colour_and_power() {
    let (server, fake, _db, path) = server();
    call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50", "name": "Desk"}),
    )
    .await;

    // White brightness.
    let out = call(
        &server,
        "set_light",
        json!({"device": "Desk", "brightness": 80}),
    )
    .await;
    assert_eq!(out["mode"], json!("white"));
    let sent = fake.sent_calls().last().unwrap().1.clone();
    assert_eq!(sent["21"], json!("white"));
    assert_eq!(sent["22"], json!(802));

    // Colour mode: hue + saturation, value defaults to 100%.
    let out = call(
        &server,
        "set_light",
        json!({"device": "Desk", "hue": 231, "saturation": 100}),
    )
    .await;
    assert_eq!(out["mode"], json!("colour"));
    let sent = fake.sent_calls().last().unwrap().1.clone();
    assert_eq!(sent["21"], json!("colour"));
    assert_eq!(sent["24"], json!("00e703e803e8"));

    // Colour with brightness -> value component.
    let out = call(
        &server,
        "set_light",
        json!({"device": "Desk", "hue": 0, "brightness": 50}),
    )
    .await;
    assert!(out.get("error").is_none());
    assert_eq!(
        fake.sent_calls().last().unwrap().1["24"],
        json!("000003e801f4")
    );

    // Power only.
    let out = call(&server, "set_light", json!({"device": "Desk", "on": true})).await;
    assert_eq!(out["mode"], json!("power"));
    assert_eq!(fake.sent_calls().last().unwrap().1["20"], json!(true));

    // Validation.
    assert!(is_err(
        &call(&server, "set_light", json!({"device": "Desk"})).await
    ));
    assert!(is_err(
        &call(
            &server,
            "set_light",
            json!({"device": "Desk", "brightness": 101})
        )
        .await
    ));
    assert!(is_err(
        &call(&server, "set_light", json!({"device": "Desk", "hue": 361})).await
    ));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn set_light_unconfirmed_names_the_missing_dp() {
    let (server, fake, _db, path) = server();
    // The lightbar layout has no brightness (22) or colour temp (23) DP.
    call(
        &server,
        "add_device",
        json!({"id": LIGHTBAR_ID, "local_key": KEY, "ip": "192.168.1.52", "name": "Lightbar"}),
    )
    .await;
    // A device that does not echo the write back.
    *fake.confirm.lock().unwrap() = false;
    let out = call(
        &server,
        "set_light",
        json!({"device": "Lightbar", "brightness": 50}),
    )
    .await;
    assert_eq!(out["confirmed"], json!(false));
    let note = out["note"].as_str().unwrap();
    assert!(note.contains("DP 22"), "{note}");
    assert!(note.contains("may not support"), "{note}");
    assert!(note.contains("re-check with get_state"), "{note}");

    // Colour works on the lightbar (DP 21 + 24).
    *fake.confirm.lock().unwrap() = true;
    let out = call(
        &server,
        "set_light",
        json!({"device": "Lightbar", "hue": 231}),
    )
    .await;
    assert!(out.get("error").is_none(), "{out}");
    assert_eq!(out["mode"], json!("colour"));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn set_cover_and_kind_guards() {
    let (server, fake, _db, path) = server();
    fake.set_state(
        "coverdev0000000000000003",
        serde_json::from_value(json!({"1": "stop", "2": 0})).unwrap(),
    );
    call(
        &server,
        "add_device",
        json!({"id": "coverdev0000000000000003", "local_key": KEY, "ip": "192.168.1.53", "name": "Blind"}),
    )
    .await;
    call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50", "name": "Desk"}),
    )
    .await;

    let out = call(
        &server,
        "set_cover",
        json!({"device": "Blind", "action": "open"}),
    )
    .await;
    assert_eq!(fake.sent_calls().last().unwrap().1["1"], json!("open"));
    assert!(out.get("error").is_none());

    let out = call(
        &server,
        "set_cover",
        json!({"device": "Blind", "action": "position", "position": 40}),
    )
    .await;
    assert_eq!(fake.sent_calls().last().unwrap().1["2"], json!(40));
    assert!(out.get("error").is_none());

    assert!(is_err(
        &call(
            &server,
            "set_cover",
            json!({"device": "Blind", "action": "position"})
        )
        .await
    ));
    assert!(is_err(
        &call(
            &server,
            "set_cover",
            json!({"device": "Blind", "action": "fly"})
        )
        .await
    ));
    // Wrong kind.
    let out = call(
        &server,
        "set_cover",
        json!({"device": "Desk", "action": "open"}),
    )
    .await;
    assert!(is_err(&out));
    // Cover rejects set_power.
    let out = call(&server, "set_power", json!({"device": "Blind", "on": true})).await;
    assert!(is_err(&out));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn update_device_resets_link_only_when_needed() {
    let (server, fake, _db, path) = server();
    call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50", "name": "Desk"}),
    )
    .await;

    let out = call(
        &server,
        "update_device",
        json!({"device": "Desk", "name": "Renamed"}),
    )
    .await;
    assert_eq!(out["device"]["name"], json!("Renamed"));
    assert_eq!(out["link_reset"], json!(false));
    assert!(fake.forget_calls.lock().unwrap().is_empty());

    let out = call(
        &server,
        "update_device",
        json!({"device": "Renamed", "ip": "192.168.1.60", "version": "3.4"}),
    )
    .await;
    assert_eq!(out["device"]["ip"], json!("192.168.1.60"));
    assert_eq!(out["link_reset"], json!(true));
    assert_eq!(
        *fake.forget_calls.lock().unwrap(),
        vec![LIGHT_ID.to_string()]
    );

    let out = call(&server, "update_device", json!({"device": "Renamed"})).await;
    assert!(is_err(&out));
    let out = call(
        &server,
        "update_device",
        json!({"device": "Renamed", "version": "9.9"}),
    )
    .await;
    assert!(is_err(&out));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn remove_device_deletes_and_forgets() {
    let (server, fake, _db, path) = server();
    call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50", "name": "Desk"}),
    )
    .await;
    let out = call(&server, "remove_device", json!({"device": "Desk"})).await;
    assert_eq!(out["removed"], json!(true));
    assert_eq!(
        *fake.forget_calls.lock().unwrap(),
        vec![LIGHT_ID.to_string()]
    );
    let list = call(&server, "list_devices", json!({})).await;
    assert_eq!(list["count"], json!(0));
    let out = call(&server, "remove_device", json!({"device": "Desk"})).await;
    assert!(is_err(&out));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn diagnose_reports_link_and_hints() {
    let (server, fake, _db, path) = server();
    call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50", "name": "Desk"}),
    )
    .await;
    let out = call(&server, "diagnose_device", json!({"device": "Desk"})).await;
    assert_eq!(out["link"]["connected"], json!(true));
    assert!(!out["hints"].as_array().unwrap().is_empty());

    // Discovery seeing a different IP produces an update hint.
    fake.discovered.lock().unwrap().push(DiscoveredDevice {
        id: LIGHT_ID.into(),
        ip: "192.168.1.99".into(),
        version: Some("3.3".into()),
        product_key: None,
    });
    let out = call(&server, "diagnose_device", json!({"device": "Desk"})).await;
    let hints = out["hints"].to_string();
    assert!(hints.contains("192.168.1.99"), "{hints}");
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn unknown_tool_is_an_error() {
    let (server, _fake, _db, path) = server();
    let out = call(&server, "frobnicate", json!({})).await;
    assert!(out["error"].as_str().unwrap().contains("unknown tool"));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn guide_resource_reads() {
    let (server, _fake, _db, path) = server();
    let res = server.read_resource_for_test("tuya://guide", Auth::Agent);
    assert!(res.is_ok());
    let err = server.read_resource_for_test("tuya://nope", Auth::Agent);
    assert!(err.is_err());
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn oversized_dp_value_is_rejected() {
    let (server, fake, _db, path) = server();
    call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50", "name": "Desk"}),
    )
    .await;
    let out = call(
        &server,
        "set_dp",
        json!({"device": "Desk", "dp": 24, "value": "x".repeat(5000)}),
    )
    .await;
    assert!(is_err(&out));
    assert!(out["error"].as_str().unwrap().contains("too large"));
    // Nothing was sent to the device.
    assert!(
        fake.sent_calls().iter().all(|(_, d)| !d.contains_key("24")),
        "oversized value must not reach the device"
    );
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn ip_must_be_a_routable_address() {
    let (server, _fake, _db, path) = server();
    for bad in ["127.0.0.1", "169.254.10.10", "0.0.0.0", "224.0.0.1", "::1"] {
        let out = call(
            &server,
            "add_device",
            json!({"id": LIGHT_ID, "local_key": KEY, "ip": bad, "name": "Desk"}),
        )
        .await;
        assert!(is_err(&out), "ip {bad} must be rejected");
    }
    let out = call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50", "name": "Desk"}),
    )
    .await;
    assert!(out.get("error").is_none(), "{out}");
    let _ = std::fs::remove_file(path);
}

// ---- lightbar (DP 61 per-segment) ----

async fn add_lightbar(server: &TuyaServer, kind: &str) -> Value {
    call(
        server,
        "add_device",
        json!({"id": LIGHTBAR_ID, "local_key": KEY, "ip": "192.168.1.52", "name": "Lightbar", "kind": kind}),
    )
    .await
}

#[tokio::test]
async fn set_lightbar_sends_mode_then_segment_payloads() {
    let (server, fake, _db, path) = server();
    let out = add_lightbar(&server, "lightbar").await;
    assert_eq!(out["device"]["kind"], json!("lightbar"));
    assert!(out.get("error").is_none(), "{out}");
    fake.sent.lock().unwrap().clear();

    let out = call(
        &server,
        "set_lightbar",
        json!({"device": "Lightbar", "segments": [
            {"index": 5, "hue": 120, "saturation": 100, "value": 100},
            {"index": 20, "on": false}
        ]}),
    )
    .await;
    assert!(out.get("error").is_none(), "{out}");
    assert_eq!(out["sent"], json!(2));
    assert_eq!(out["acked"], json!(2));

    let sent = fake.sent_calls();
    // 3 writes: mode colour, then one DP 61 per segment (DP 61 cannot be batched).
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(sent[0].1["21"], json!("colour"));
    assert_eq!(sent[1].1.len(), 1);
    assert_eq!(sent[1].1["61"], json!("AAEAFAEAeAPoA+iBBQ==")); // seg 5, h120, s/v 100%, on
    assert_eq!(sent[2].1["61"], json!("AAEAFAIAAAAAAACBFA==")); // seg 20, off
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn set_lightbar_requires_lightbar_kind() {
    let (server, fake, _db, path) = server();
    // Plain light (no kind pinned) cannot use set_lightbar.
    call(
        &server,
        "add_device",
        json!({"id": LIGHT_ID, "local_key": KEY, "ip": "192.168.1.50", "name": "Desk"}),
    )
    .await;
    let out = call(
        &server,
        "set_lightbar",
        json!({"device": "Desk", "segments": [{"index": 1, "hue": 0}]}),
    )
    .await;
    assert!(is_err(&out));
    assert!(out["error"].as_str().unwrap().contains("not a lightbar"));
    assert!(out["error"].as_str().unwrap().contains("update_device"));
    // Pinning the kind makes it work (the fake accepts any DP sequence).
    let up = call(
        &server,
        "update_device",
        json!({"device": "Desk", "kind": "lightbar"}),
    )
    .await;
    assert_eq!(up["device"]["kind"], json!("lightbar"));
    fake.sent.lock().unwrap().clear();
    let out = call(
        &server,
        "set_lightbar",
        json!({"device": "Desk", "segments": [{"index": 1, "hue": 0}]}),
    )
    .await;
    assert!(out.get("error").is_none(), "{out}");
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn set_lightbar_validates_segments() {
    let (server, _fake, _db, path) = server();
    add_lightbar(&server, "lightbar").await;
    let bad = [
        json!({"device": "Lightbar"}),
        json!({"device": "Lightbar", "segments": []}),
        json!({"device": "Lightbar", "segments": [{"index": 0}]}),
        json!({"device": "Lightbar", "segments": [{"index": 21}]}),
        json!({"device": "Lightbar", "segments": [{"index": 1, "hue": 361}]}),
        json!({"device": "Lightbar", "segments": [{"index": 1, "saturation": 101}]}),
        json!({"device": "Lightbar", "segments": [{"index": 1, "value": 101}]}),
        json!({"device": "Lightbar", "segments": [{"index": 1}, {"index": 1}]}),
        json!({"device": "Lightbar", "segments": ["nope"]}),
        json!({"device": "Lightbar", "segments": [{"index": 1, "on": "yes"}]}),
    ];
    for args in bad {
        let out = call(&server, "set_lightbar", args.clone()).await;
        assert!(is_err(&out), "should reject {args}");
    }
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn lightbar_kind_works_with_light_and_power_helpers() {
    let (server, fake, _db, path) = server();
    add_lightbar(&server, "lightbar").await;
    fake.sent.lock().unwrap().clear();

    let out = call(
        &server,
        "set_power",
        json!({"device": "Lightbar", "on": true}),
    )
    .await;
    assert_eq!(out["dp"], json!("20"));
    let out = call(
        &server,
        "set_light",
        json!({"device": "Lightbar", "hue": 231}),
    )
    .await;
    assert!(out.get("error").is_none(), "{out}");
    assert_eq!(out["mode"], json!("colour"));
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn scan_suggests_lightbar_kind_from_product_key() {
    let (server, fake, _db, path) = server();
    fake.discovered.lock().unwrap().push(DiscoveredDevice {
        id: LIGHTBAR_ID.into(),
        ip: "192.168.1.52".into(),
        version: Some("3.5".into()),
        product_key: Some("keyj3w8cmutjmwk5".into()),
    });
    let out = call(&server, "scan_network", json!({"timeout_s": 1})).await;
    let dev = &out["devices"][0];
    assert_eq!(dev["suggested_kind"], json!("lightbar"));
    assert_eq!(dev["configured"], json!(false));
    let _ = std::fs::remove_file(path);
}
