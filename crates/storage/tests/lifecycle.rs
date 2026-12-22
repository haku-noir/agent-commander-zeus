use acz_core_domain::*;
use acz_storage::Store;
use serde_json::json;

fn project() -> NewProject {
    NewProject {
        name: "repo".into(),
        root_path: "repo".into(),
        config_json: json!({}),
    }
}
fn setup() -> (Store, Thread, String) {
    let mut db = Store::open_in_memory().unwrap();
    let p = db.ensure_project(project()).unwrap();
    let mut create = || {
        db.create_thread(NewThread {
            project_id: p.project_id.clone(),
            parent_thread_id: None,
            role: ThreadRole::Free,
            title: "sample".into(),
            cwd: "repo".into(),
        })
        .unwrap()
    };
    create();
    let t = create();
    let item = db
        .create_approval(NewApprovalItem {
            thread_id: t.thread_id.clone(),
            run_id: None,
            kind: ApprovalKind::Question,
            payload_json: json!({}),
        })
        .unwrap();
    (db, t, item.item_id)
}

#[test]
fn tombstones_hide_threads_but_preserve_history() {
    let (mut db, t, item) = setup();
    let id = &t.thread_id;
    db.create_notification(id, "info", "title", "message")
        .unwrap();
    db.delete_thread(id, "test").unwrap();
    assert_eq!(
        db.get_approval(&item).unwrap().state,
        ApprovalState::Cancelled
    );
    assert!(db.get_thread(id).is_err());
    assert!(db.read_latest_events(id, 10).is_err());
    assert!(
        db.thread_summaries(std::slice::from_ref(&t))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        db.list_notifications(false, 10).unwrap()[0].thread_title,
        t.title
    );
    assert!(db.unarchive_thread(id).is_err());
    let conn = db.raw_connection();
    for sql in [
        "UPDATE threads SET status='idle' WHERE thread_id=?",
        "UPDATE threads SET deleted_at=NULL WHERE thread_id=?",
        "UPDATE thread_events SET kind='other' WHERE thread_id=?",
        "DELETE FROM thread_events WHERE thread_id=?",
        "INSERT INTO threads(thread_id,project_id,role,title,cwd,status,created_at,updated_at,deleted_at) SELECT 'bad',project_id,role,title,cwd,'active',1,1,1 FROM threads WHERE thread_id=?",
    ] {
        assert!(conn.execute(sql, [id]).is_err(), "{sql}");
    }
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM thread_events WHERE thread_id=?",
            [id],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
}

#[test]
fn workspace_reuses_identity_and_restores_only_requested_thread() {
    let (mut db, t, item) = setup();
    let p = &t.project_id;
    assert_eq!(
        db.delete_project_and_archive_threads(p, "test")
            .unwrap()
            .len(),
        2
    );
    assert!(db.list_projects().unwrap().is_empty());
    assert_eq!(
        db.get_approval(&item).unwrap().state,
        ApprovalState::Cancelled
    );
    assert!(
        db.list_threads()
            .unwrap()
            .iter()
            .all(|t| t.status == ThreadStatus::Archived)
    );
    assert_eq!(db.ensure_project(project()).unwrap().project_id, *p);
    assert_eq!(db.list_projects().unwrap().len(), 1);
    assert!(
        db.delete_project_and_archive_threads(p, "test")
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        db.unarchive_thread(&t.thread_id).unwrap().status,
        ThreadStatus::Idle
    );
    assert_eq!(db.list_projects().unwrap().len(), 1);
    assert_eq!(
        db.list_threads()
            .unwrap()
            .iter()
            .filter(|t| t.status == ThreadStatus::Archived)
            .count(),
        1
    );
}

#[test]
fn failed_transition_rolls_back_approvals_events_and_workspace() {
    for action in 0..4 {
        let (mut db, t, item) = setup();
        let id = &t.thread_id;
        if action == 3 {
            db.delete_project_and_archive_threads(&t.project_id, "test")
                .unwrap();
        }
        let before = db.read_latest_events(id, 10).unwrap().0.len();
        db.raw_connection()
            .execute_batch(
                "CREATE TEMP TRIGGER fail BEFORE UPDATE OF status ON threads
             WHEN EXISTS(SELECT 1 FROM approval_items WHERE thread_id=NEW.thread_id)
             BEGIN SELECT RAISE(ABORT,'test'); END;",
            )
            .unwrap();
        match action {
            0 => assert!(db.archive_thread(id, "test").is_err()),
            1 => assert!(db.delete_thread(id, "test").is_err()),
            2 => assert!(
                db.delete_project_and_archive_threads(&t.project_id, "test")
                    .is_err()
            ),
            _ => assert!(db.unarchive_thread(id).is_err()),
        }
        assert_eq!(db.list_projects().unwrap().is_empty(), action == 3);
        assert_eq!(db.read_latest_events(id, 10).unwrap().0.len(), before);
        assert_eq!(
            db.get_approval(&item).unwrap().state == ApprovalState::Open,
            action != 3
        );
        assert!(
            db.list_threads()
                .unwrap()
                .iter()
                .all(|t| (t.status == ThreadStatus::Archived) == (action == 3))
        );
    }
}
