// Integration tests for the device store.

use tuya_mcp::db::Db;
use tuya_mcp::store::{self, DevicePatch, NewDevice, StoreError};

const KEY: &str = "0123456789abcdef";

fn temp_db() -> (Db, String) {
    let path = std::env::temp_dir().join(format!(
        "tuya-mcp-store-test-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&path);
    let db = Db::open(path.to_str().unwrap()).unwrap();
    (db, path.to_string_lossy().to_string())
}

fn new_dev(id: &str, name: Option<&str>, ip: Option<&str>) -> NewDevice {
    NewDevice::build(id, name, KEY, ip, None, None).unwrap()
}

#[test]
fn insert_get_list_and_defaults() {
    let (db, path) = temp_db();
    let d = store::insert(&db, &new_dev("dev1", None, Some("192.168.1.10"))).unwrap();
    assert_eq!(d.id, "dev1");
    assert_eq!(d.name, "dev1"); // defaults to the id
    assert_eq!(d.version, "auto");
    assert_eq!(d.kind, "auto");
    assert_eq!(d.ip.as_deref(), Some("192.168.1.10"));

    let got = store::get(&db, "dev1").unwrap().unwrap();
    assert_eq!(got.name, "dev1");

    store::insert(&db, &new_dev("dev2", Some("Kitchen light"), None)).unwrap();
    let list = store::list(&db).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, "dev1"); // ordered by name: "dev1" < "Kitchen light"
    assert_eq!(list[1].id, "dev2");
    let _ = std::fs::remove_file(path);
}

#[test]
fn duplicate_insert_is_rejected() {
    let (db, path) = temp_db();
    store::insert(&db, &new_dev("dev1", Some("A"), None)).unwrap();
    let err = store::insert(&db, &new_dev("dev1", Some("B"), None)).unwrap_err();
    assert!(matches!(err, StoreError::AlreadyExists(_)));
    let _ = std::fs::remove_file(path);
}

#[test]
fn find_ref_by_id_name_and_ambiguity() {
    let (db, path) = temp_db();
    store::insert(&db, &new_dev("dev1", Some("Desk Light"), None)).unwrap();
    store::insert(&db, &new_dev("dev2", Some("Plug"), None)).unwrap();
    store::insert(&db, &new_dev("dev3", Some("plug"), None)).unwrap();

    assert_eq!(store::find_ref(&db, "dev1").unwrap().id, "dev1");
    assert_eq!(store::find_ref(&db, "Desk Light").unwrap().id, "dev1");
    assert_eq!(store::find_ref(&db, "desk light").unwrap().id, "dev1");

    let err = store::find_ref(&db, "plug").unwrap_err();
    assert!(
        matches!(err, StoreError::Invalid(_)),
        "two 'plug' names must be ambiguous"
    );
    assert!(err.to_string().contains("dev2"));

    assert!(matches!(
        store::find_ref(&db, "missing").unwrap_err(),
        StoreError::NotFound(_)
    ));
    assert!(matches!(
        store::find_ref(&db, "  ").unwrap_err(),
        StoreError::Invalid(_)
    ));
    let _ = std::fs::remove_file(path);
}

#[test]
fn update_changes_fields_and_flags_link_touches() {
    let (db, path) = temp_db();
    store::insert(&db, &new_dev("dev1", Some("A"), Some("192.168.1.10"))).unwrap();

    let p = DevicePatch {
        name: Some("B".into()),
        ..Default::default()
    };
    assert!(!p.touches_link());
    let d = store::update(&db, "dev1", &p).unwrap();
    assert_eq!(d.name, "B");
    assert_eq!(d.ip.as_deref(), Some("192.168.1.10")); // unchanged

    let p = DevicePatch {
        ip: Some("192.168.1.20".into()),
        version: Some("v3.3".into()),
        ..Default::default()
    };
    assert!(p.touches_link());
    let d = store::update(&db, "dev1", &p).unwrap();
    assert_eq!(d.ip.as_deref(), Some("192.168.1.20"));
    assert_eq!(d.version, "3.3");

    assert!(matches!(
        store::update(&db, "nope", &p).unwrap_err(),
        StoreError::NotFound(_)
    ));

    // Invalid values are rejected and nothing changes.
    let bad = DevicePatch {
        version: Some("9.9".into()),
        ..Default::default()
    };
    assert!(store::update(&db, "dev1", &bad).is_err());
    let bad = DevicePatch {
        ip: Some("not-an-ip".into()),
        ..Default::default()
    };
    assert!(store::update(&db, "dev1", &bad).is_err());
    let unchanged = store::get(&db, "dev1").unwrap().unwrap();
    assert_eq!(unchanged.version, "3.3");
    assert_eq!(unchanged.ip.as_deref(), Some("192.168.1.20"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn delete_reports_whether_a_row_existed() {
    let (db, path) = temp_db();
    store::insert(&db, &new_dev("dev1", None, None)).unwrap();
    assert!(store::delete(&db, "dev1").unwrap());
    assert!(!store::delete(&db, "dev1").unwrap());
    assert!(store::get(&db, "dev1").unwrap().is_none());
    let _ = std::fs::remove_file(path);
}

#[test]
fn new_device_validation_messages() {
    assert!(NewDevice::build("", None, KEY, None, None, None).is_err());
    assert!(NewDevice::build("dev1", Some(""), KEY, None, None, None).is_err());
    assert!(NewDevice::build("dev1", None, "tooshort", None, None, None).is_err());
    assert!(NewDevice::build("dev1", None, KEY, Some("nope"), None, None).is_err());
    assert!(NewDevice::build("dev1", None, KEY, None, Some("9.9"), None).is_err());
    assert!(NewDevice::build("dev1", None, KEY, None, None, Some("toaster")).is_err());
    // Empty ip/version strings are treated as "not given".
    let d = NewDevice::build("dev1", None, KEY, Some("  "), Some(""), Some("")).unwrap();
    assert_eq!(d.ip, None);
    assert_eq!(d.version, "auto");
    assert_eq!(d.kind, "auto");
}
