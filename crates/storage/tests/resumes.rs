use acz_core_domain::*;
use acz_storage::{PassiveQuota, ResumeResult, Store};
use serde_json::json;

fn create(db: &mut Store) -> Thread {
    let project = db
        .create_project(NewProject {
            name: "repo".into(),
            root_path: "repo".into(),
            config_json: json!({}),
        })
        .unwrap();
    db.create_thread(NewThread {
        project_id: project.project_id,
        parent_thread_id: None,
        role: ThreadRole::Free,
        title: "test".into(),
        cwd: "repo".into(),
    })
    .unwrap()
}

#[test]
fn invalid_rows_are_rejected() {
    let mut db = Store::open_in_memory().unwrap();
    let t = create(&mut db);
    let p = db.resume_policy(&t.thread_id).unwrap();
    assert_eq!((p.action, p.weekly_limit), (None, 85));
    let conn = db.raw_connection();
    for expr in [
        "rate_limit_action='other'",
        "auto_resume_weekly_limit_percent=-1",
        "auto_resume_weekly_limit_percent=101",
        "auto_resume_weekly_limit_percent=1.5",
        "resume_attempts=4",
    ] {
        assert!(
            conn.execute(&format!("UPDATE threads SET {expr}"), [])
                .is_err()
        );
    }
    for (provider, attempts) in [("", 0), ("p", -1)] {
        assert!(
            conn.execute(
                "INSERT INTO rate_limit_resumes
                 (thread_id,provider,resume_at_ms,attempts,weekly_required,created_at,updated_at)
                 VALUES(?,?,1,?,0,1,1)",
                rusqlite::params![t.thread_id, provider, attempts]
            )
            .is_err()
        );
    }
}

fn book(db: &mut Store, id: &str) {
    db.set_resume_policy(id, "auto_resume", Some(100)).unwrap();
    let g = db.resume_policy(id).unwrap().generation;
    assert!(db.schedule_resume(id, g, "p", 42, false, None).unwrap());
}

#[test]
fn a_booking_without_quota_evidence_is_plain_and_the_columns_are_checked() {
    let mut db = Store::open_in_memory().unwrap();
    let id = create(&mut db).thread_id;
    book(&mut db, &id);
    let r = db.due_resumes(42).unwrap().remove(0);
    assert_eq!(r.passive, None);
    for expr in [
        "weekly_used_percent=-0.1,snapshot_observed_at_ms=1",
        "weekly_used_percent=100.1,snapshot_observed_at_ms=1",
        "weekly_used_percent=10",
        "snapshot_observed_at_ms=1",
    ] {
        assert!(
            db.raw_connection()
                .execute(&format!("UPDATE rate_limit_resumes SET {expr}"), [])
                .is_err()
        );
    }
    assert!(matches!(
        db.consume_resume(&r, 42, None).unwrap(),
        ResumeResult::Started(_)
    ));
}

#[test]
fn passive_booking_is_atomic_and_stale_deferrals_cannot_replace_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut db = Store::open(&path).unwrap();
    let id = create(&mut db).thread_id;
    book(&mut db, &id);
    let g = db.resume_policy(&id).unwrap().generation;
    let evidence = PassiveQuota {
        weekly_used_percent: 42.5,
        snapshot_observed_at_ms: 2,
    };
    assert!(
        db.schedule_resume(
            &id,
            g,
            "p",
            43,
            true,
            Some(PassiveQuota {
                weekly_used_percent: 101.,
                ..evidence
            })
        )
        .is_err()
    );
    assert_eq!(db.resume_policy(&id).unwrap().generation, g);
    assert!(
        db.schedule_resume(&id, g, "p", 42, true, Some(evidence))
            .unwrap()
    );
    drop(db);
    let mut db = Store::open(&path).unwrap();
    let r = db.due_resumes(42).unwrap().remove(0);
    assert!(r.weekly_required);
    assert_eq!(r.passive, Some(evidence));
    let next = PassiveQuota {
        weekly_used_percent: 45.,
        snapshot_observed_at_ms: 4,
    };
    assert!(matches!(
        db.reschedule_resume(&r, 42, 60, next).unwrap(),
        ResumeResult::Rescheduled
    ));
    assert!(matches!(
        db.reschedule_resume(&r, 42, 61, next).unwrap(),
        ResumeResult::Obsolete
    ));
    assert!(matches!(
        db.consume_resume(&r, 42, None).unwrap(),
        ResumeResult::Obsolete
    ));
    let deferred = db.due_resumes(60).unwrap().remove(0);
    assert_eq!(
        (deferred.attempts, deferred.generation),
        (r.attempts, r.generation)
    );
    assert_eq!(deferred.passive, Some(next));
    db.append_event(NewThreadEvent {
        thread_id: id.clone(),
        run_id: None,
        kind: event_kind::USER_MESSAGE.into(),
        payload_json: json!({"speaker":"user"}),
    })
    .unwrap();
    assert!(matches!(
        db.reschedule_resume(&deferred, 60, 70, next).unwrap(),
        ResumeResult::Obsolete
    ));
    assert!(db.due_resumes(i64::MAX).unwrap().is_empty());
    book(&mut db, &id);
    assert!(matches!(
        db.reschedule_resume(&r, 42, 70, next).unwrap(),
        ResumeResult::Obsolete
    ));
    assert_eq!(db.due_resumes(42).unwrap()[0].passive, None);
}

#[test]
fn reopen_replace_cancel_and_consume_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut db = Store::open(&path).unwrap();
    let id = create(&mut db).thread_id;
    book(&mut db, &id);
    let old = db.due_resumes(42).unwrap().remove(0);
    assert!(db.cancel_resume(&id).unwrap());
    assert!(!db.cancel_resume(&id).unwrap());
    book(&mut db, &id);
    drop(db);
    let mut db = Store::open(&path).unwrap();
    assert!(db.due_resumes(41).unwrap().is_empty());
    let r = db.due_resumes(42).unwrap().remove(0);
    assert!(matches!(
        db.consume_resume(&old, 42, None).unwrap(),
        ResumeResult::Obsolete
    ));
    assert!(matches!(
        db.consume_resume(&r, 41, None).unwrap(),
        ResumeResult::Obsolete
    ));
    assert!(matches!(
        db.consume_resume(&r, 42, None).unwrap(),
        ResumeResult::Started(_)
    ));
    assert!(matches!(
        db.consume_resume(&r, 42, None).unwrap(),
        ResumeResult::Obsolete
    ));
    assert_eq!(db.resume_policy(&id).unwrap().attempts, 1);
    assert_eq!(db.read_events(&id, 1, i64::MAX, 10).unwrap().len(), 1);
}

#[test]
fn lifecycle_removes_reservations_and_invalidates_inflight_reads() {
    for op in 0..3 {
        let mut db = Store::open_in_memory().unwrap();
        let t = create(&mut db);
        let id = &t.thread_id;
        book(&mut db, id);
        let g = db.resume_policy(id).unwrap().generation;
        match op {
            0 => {
                db.archive_thread(id, "test").unwrap();
                db.unarchive_thread(id).unwrap();
            }
            1 => {
                db.delete_thread(id, "test").unwrap();
            }
            _ => {
                db.delete_project_and_archive_threads(&t.project_id, "test")
                    .unwrap();
            }
        }
        assert!(db.due_resumes(i64::MAX).unwrap().is_empty());
        assert!(!db.schedule_resume(id, g, "p", 42, false, None).unwrap());
    }
}

#[test]
fn every_external_input_cancels_but_only_human_input_resets_attempts() {
    for (payload, expected) in [
        (json!({"speaker":"child:worker"}), 1),
        (json!({"speaker":"peer:other"}), 1),
        (json!({"speaker":"coordinator"}), 1),
        (json!({"speaker":"user"}), 0),
        (json!({"text":"旧形式"}), 0),
    ] {
        let mut db = Store::open_in_memory().unwrap();
        let id = create(&mut db).thread_id;
        book(&mut db, &id);
        let r = db.due_resumes(42).unwrap().remove(0);
        assert!(matches!(
            db.consume_resume(&r, 42, None).unwrap(),
            ResumeResult::Started(_)
        ));
        book(&mut db, &id);
        let generation = db.resume_policy(&id).unwrap().generation;
        db.append_event(NewThreadEvent {
            thread_id: id.clone(),
            run_id: None,
            kind: event_kind::USER_MESSAGE.into(),
            payload_json: payload.clone(),
        })
        .unwrap();
        let policy = db.resume_policy(&id).unwrap();
        assert_eq!(policy.attempts, expected, "{payload}");
        assert_eq!(policy.generation, generation + 1, "{payload}");
        assert!(db.due_resumes(i64::MAX).unwrap().is_empty(), "{payload}");
    }
}
