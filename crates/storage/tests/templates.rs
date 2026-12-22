use acz_core_domain::NewProject;
use acz_storage::Store;
use serde_json::json;

#[test]
fn the_schema_enforces_bytes_roles_and_members() {
    let store = Store::open_in_memory().unwrap();
    let db = store.raw_connection();
    for (key, value) in [("user_version", 1), ("foreign_keys", 1)] {
        assert_eq!(
            db.query_row(&format!("PRAGMA {key}"), [], |r| r.get::<_, i64>(0))
                .unwrap(),
            value
        );
    }
    let t = store.templates().unwrap();
    assert_eq!(t.len(), 2);
    assert_eq!(t[0].fields.profile.as_deref(), Some("director"));
    assert_eq!(t[1].fields.profile.as_deref(), Some("coordinator"));
    let set = store.sets().unwrap().remove(0);
    assert_eq!(set.set_id, "set-director-lead");
    assert_eq!(set.fields.members[0].slot, "director");
    assert_eq!(set.fields.members[1].slot, "lead");
    for (col, value) in [
        ("name", "".into()),
        ("name", "名".repeat(41)),
        ("description", "文".repeat(167)),
    ] {
        for table in ["thread_templates", "template_sets"] {
            assert!(
                db.execute(&format!("UPDATE {table} SET {col}=?"), [&value])
                    .is_err()
            );
        }
    }
    for (col, value) in [
        ("role", "worker".into()),
        ("profile", "".into()),
        ("default_title", "".into()),
        ("default_title", "題".repeat(67)),
        ("instruction", "a\0b".into()),
        ("instruction", "a".repeat(4097)),
    ] {
        assert!(
            db.execute(&format!("UPDATE thread_templates SET {col}=?"), [value])
                .is_err()
        );
    }
    db.execute(
        "UPDATE thread_templates SET instruction=?1,name=?2",
        [&"a".repeat(4096), &"名".repeat(40)],
    )
    .unwrap();
    let member = |slot: &str, id: &str| json!({"slot": slot, "template_id": id, "title": null});
    let nine: Vec<_> = (0..9).map(|i| member(&i.to_string(), "tpl-lead")).collect();
    for (members, valid) in [
        (json!([member("a", "tpl-director")]), true),
        (json!([]), false),
        (
            json!([member("a", "tpl-lead"), member("a", "tpl-lead")]),
            false,
        ),
        (json!([member("", "tpl-lead")]), false),
        (json!([member("a", "missing")]), false),
        (json!(nine), false),
    ] {
        let inserted = db.execute(
            "INSERT INTO template_sets VALUES (?,'構成','',?,1)",
            [members.to_string(), members.to_string()],
        );
        assert_eq!(inserted.is_ok(), valid, "{members}");
    }
}
#[test]
fn second_link_failure_rolls_back() {
    let mut store = Store::open_in_memory().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = NewProject {
        name: "test".into(),
        root_path: dir.path().to_string_lossy().into_owned(),
        config_json: json!({}),
    };
    store.raw_connection().execute_batch("CREATE TRIGGER fail_second BEFORE INSERT ON thread_template_links WHEN NEW.template_id='tpl-lead' BEGIN SELECT RAISE(ABORT,'second'); END;").unwrap();
    let launch = |db: &mut Store| {
        db.launch_templates(
            project.clone(),
            None,
            Some("set-director-lead".into()),
            |_| Ok(json!({})),
        )
    };
    assert!(
        launch(&mut store)
            .unwrap_err()
            .to_string()
            .contains("second")
    );
    for table in [
        "projects",
        "threads",
        "thread_events",
        "thread_template_links",
    ] {
        assert_eq!(
            store
                .raw_connection()
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    store
        .raw_connection()
        .execute_batch("DROP TRIGGER fail_second")
        .unwrap();
    let threads = launch(&mut store).unwrap();
    let (id, peers): (Option<String>, String) = store
        .raw_connection()
        .query_row(
            "SELECT template_id,peers_json FROM thread_template_links WHERE thread_id=?",
            [&threads[1].thread_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(id.as_deref(), Some("tpl-lead"));
    assert_eq!(peers, json!({"director":threads[0].thread_id}).to_string());
}
