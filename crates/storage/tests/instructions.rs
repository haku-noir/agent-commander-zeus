use acz_core_domain::NewProject;
use acz_storage::Store;
use serde_json::json;

#[test]
fn instructions_are_scoped_persistent_and_versioned() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("test.db");
    let mut store = Store::open(&db).unwrap();
    let mut create = |name: &str| {
        store
            .create_project(NewProject {
                name: name.into(),
                root_path: name.into(),
                config_json: json!({}),
            })
            .unwrap()
            .project_id
    };
    let a = create("a");
    let b = create("b");
    assert!(store.set_instruction(None, "全体", 0).unwrap());
    assert!(!store.set_instruction(None, "競合", 0).unwrap());
    assert!(store.set_instruction(Some(&a), "専用", 0).unwrap());
    assert!(!store.set_instruction(Some(&a), "競合", 0).unwrap());
    assert!(store.set_instruction(Some("unknown"), "なし", 0).is_err());
    assert!(store.set_instruction(None, &"あ".repeat(1366), 1).is_err());
    assert!(store.set_instruction(None, "a\0b", 1).is_err());
    drop(store);
    let store = Store::open(&db).unwrap();
    assert_eq!(store.saved_instruction(None).unwrap().body, "全体");
    assert_eq!(store.saved_instruction(Some(&a)).unwrap().body, "専用");
    assert_eq!(store.saved_instruction(Some(&b)).unwrap().revision, 0);
    assert!(store.set_instruction(Some(&a), "", 1).unwrap());
    assert!(!store.set_instruction(Some(&a), "古い版", 1).unwrap());
    let cleared = store.saved_instruction(Some(&a)).unwrap();
    assert_eq!(cleared.body, "");
    assert_eq!(cleared.revision, 2);
}
