use acz_core_domain::NewProject;
use acz_storage::{Store, StoreError};
use serde_json::json;

#[test]
fn one_workspace_exists_per_root() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .create_project(NewProject {
            name: "repo".into(),
            root_path: "repo/".into(),
            config_json: json!({}),
        })
        .unwrap();
    let err = store
        .raw_connection()
        .execute(
            "INSERT INTO projects(project_id,name,root_path,root_key,created_at,updated_at)
             SELECT 'd','d','repo',root_key,1,1 FROM projects",
            [],
        )
        .unwrap_err();
    assert!(err.to_string().contains("UNIQUE"));
}

#[test]
fn a_database_with_a_newer_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store");
    drop(Store::open(&path).unwrap());
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 2)
        .unwrap();
    assert!(matches!(
        Store::open(&path),
        Err(StoreError::SchemaTooNew {
            found: 2,
            supported: 1
        })
    ));
}

#[test]
fn the_same_folder_is_one_workspace() {
    let mut store = Store::open_in_memory().unwrap();
    let mut ensure = |root: &str| {
        store
            .ensure_project(NewProject {
                name: "repo".into(),
                root_path: root.into(),
                config_json: json!({}),
            })
            .unwrap()
            .project_id
    };
    let id = ensure("repo/");
    assert_eq!(ensure("repo"), id);
    assert_ne!(ensure("other"), id);
}
