//! スキーマの不変条件の試験。

use std::sync::{Arc, Barrier};
use std::thread;

use acz_core_domain::{
    AgentRunStatus, ApprovalKind, ApprovalState, NewAgentRun, NewApprovalItem, NewProject,
    NewThread, NewThreadEvent, NewUsageRecord, ProviderKind, Thread, ThreadRole, UsageStatus,
    UsageTotals, event_kind,
};
use acz_storage::{ApprovalConflict, Store, StoreError};
use serde_json::json;

#[test]
fn bundled_sqlite_version() {
    assert_eq!(rusqlite::version(), "3.55.0");
    let store = Store::open_in_memory().unwrap();
    let version: String = store
        .raw_connection()
        .query_row("SELECT sqlite_version()", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, "3.55.0");
}

fn seed_thread(store: &mut Store) -> Thread {
    let project = store
        .ensure_project(NewProject {
            name: "sample".into(),
            root_path: "repo".into(),
            config_json: json!({}),
        })
        .unwrap();
    store
        .create_thread(NewThread {
            project_id: project.project_id,
            parent_thread_id: None,
            role: ThreadRole::Worker,
            title: "thread".into(),
            cwd: "repo".into(),
        })
        .unwrap()
}

fn run(store: &mut Store, thread_id: &str, model: &str) -> String {
    store
        .start_agent_run(NewAgentRun {
            thread_id: thread_id.into(),
            provider_kind: ProviderKind::Acp,
            provider_id: "provider".into(),
            model: model.into(),
            native_session_id: None,
            handoff_from_run_id: None,
        })
        .unwrap()
        .run_id
}

fn usage(run_id: &str, model: &str, input: Option<i64>, output: Option<i64>) -> NewUsageRecord {
    NewUsageRecord {
        run_id: run_id.into(),
        model: model.into(),
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: None,
        cache_write_tokens: None,
        cost_usd: None,
        status: UsageStatus::Reported,
    }
}

fn question(thread_id: &str) -> NewApprovalItem {
    NewApprovalItem {
        thread_id: thread_id.into(),
        run_id: None,
        kind: ApprovalKind::Question,
        payload_json: json!({ "title": "どちらにしますか" }),
    }
}

#[test]
fn a_new_thread_is_listed() {
    let mut store = Store::open_in_memory().unwrap();
    let thread = seed_thread(&mut store);
    assert_eq!(store.list_threads().unwrap(), vec![thread]);
}

// ---- thread_events ----

#[test]
fn events_are_append_only_and_ordered() {
    let mut store = Store::open_in_memory().unwrap();
    let thread = seed_thread(&mut store);
    for text in ["one", "two", "three"] {
        store
            .append_event(NewThreadEvent {
                thread_id: thread.thread_id.clone(),
                run_id: None,
                kind: event_kind::USER_MESSAGE.into(),
                payload_json: json!({ "text": text }),
            })
            .unwrap();
    }
    let events = store
        .read_events(&thread.thread_id, 1, i64::MAX, 100)
        .unwrap();
    assert_eq!(events.len(), 3);
    assert!(events.windows(2).all(|pair| pair[0].seq < pair[1].seq));
    assert_eq!(events[1].payload_json["text"], "two");

    let middle = store
        .read_events(&thread.thread_id, events[1].seq, events[1].seq, 100)
        .unwrap();
    assert_eq!(middle.len(), 1);

    let conn = store.raw_connection();
    assert!(
        conn.execute("UPDATE thread_events SET kind = 'x'", [])
            .is_err()
    );
    assert!(conn.execute("DELETE FROM thread_events", []).is_err());
}

// ---- agent_runs と usage_records ----

#[test]
fn stopping_a_run_records_its_end() {
    let mut store = Store::open_in_memory().unwrap();
    let thread = seed_thread(&mut store);
    let during = run(&mut store, &thread.thread_id, "model-a");
    store
        .set_agent_run_status(&during, AgentRunStatus::Stopped)
        .unwrap();
    let stopped = store.get_agent_run(&during).unwrap();
    assert_eq!(stopped.status, AgentRunStatus::Stopped);
    assert!(stopped.ended_at.is_some());
}

#[test]
fn usage_is_summed_and_unknown_values_stay_null() {
    let mut store = Store::open_in_memory().unwrap();
    let thread = seed_thread(&mut store);

    // モデル A の実行が 2 回とモデル B の実行が 1 回。
    let a1 = run(&mut store, &thread.thread_id, "model-a");
    let a2 = run(&mut store, &thread.thread_id, "model-a");
    let b1 = run(&mut store, &thread.thread_id, "model-b");

    store
        .record_usage(usage(&a1, "model-a", Some(100), Some(10)))
        .unwrap();
    store
        .record_usage(usage(&a2, "model-a", Some(50), None))
        .unwrap();
    store
        .record_usage(NewUsageRecord {
            cost_usd: Some(0.25),
            cache_read_tokens: Some(7),
            ..usage(&a2, "model-a", Some(1), Some(2))
        })
        .unwrap();
    // モデル B は使用量を返さなかった。
    store
        .record_usage(NewUsageRecord {
            status: UsageStatus::NotReported,
            ..usage(&b1, "model-b", None, None)
        })
        .unwrap();

    let total = store.usage_totals(&thread.thread_id).unwrap();
    assert_eq!(total.input_tokens, Some(151));
    assert_eq!(total.output_tokens, Some(12));
    assert_eq!(total.cache_read_tokens, Some(7));
    assert_eq!(
        total.cache_write_tokens, None,
        "誰も報告していない欄は 0 ではなく None"
    );
    assert_eq!(total.cost_usd, Some(0.25));
}

#[test]
fn the_database_rejects_zero_filled_unreported_usage() {
    let mut store = Store::open_in_memory().unwrap();
    let thread = seed_thread(&mut store);
    let r = run(&mut store, &thread.thread_id, "model-a");
    let err = store
        .record_usage(NewUsageRecord {
            status: UsageStatus::NotReported,
            ..usage(&r, "model-a", Some(0), Some(0))
        })
        .unwrap_err();
    assert!(err.to_string().contains("CHECK"), "{err}");
}

// ---- approval_items ----

#[test]
fn the_first_answer_wins_and_the_second_is_told_it_is_settled() {
    let mut store = Store::open_in_memory().unwrap();
    let thread = seed_thread(&mut store);
    let item = store.create_approval(question(&thread.thread_id)).unwrap();
    assert_eq!(item.version, 1);
    assert_eq!(item.state, ApprovalState::Open);

    let answered = store
        .answer_approval(&item.item_id, 1, json!({ "choice": "A" }), "human:local")
        .unwrap();
    assert_eq!(answered.state, ApprovalState::Answered);
    assert_eq!(answered.resolved_by.as_deref(), Some("human:local"));
    assert!(answered.resolved_at.is_some());

    let err = store
        .answer_approval(&item.item_id, 1, json!({ "choice": "B" }), "human:other")
        .unwrap_err();
    match err {
        StoreError::Approval(ApprovalConflict::AlreadyResolved { state, resolved_by }) => {
            assert_eq!(state, ApprovalState::Answered);
            assert_eq!(resolved_by.as_deref(), Some("human:local"));
        }
        other => panic!("確定済みエラーになるはず: {other}"),
    }

    // 負けた回答は何も書き換えていない。
    let stored = store.get_approval(&item.item_id).unwrap();
    assert_eq!(stored.resolution_json, Some(json!({ "choice": "A" })));
}

#[test]
fn an_answer_to_a_stale_version_is_rejected() {
    let mut store = Store::open_in_memory().unwrap();
    let thread = seed_thread(&mut store);
    let item = store.create_approval(question(&thread.thread_id)).unwrap();
    let revised = store
        .revise_approval(&item.item_id, 1, json!({ "title": "書き直した問い" }))
        .unwrap();
    assert_eq!(revised.version, 2);

    let err = store
        .answer_approval(&item.item_id, 1, json!({ "choice": "A" }), "human:local")
        .unwrap_err();
    assert!(matches!(
        err,
        StoreError::Approval(ApprovalConflict::VersionMismatch {
            expected: 1,
            current: 2
        })
    ));
    assert_eq!(
        store.get_approval(&item.item_id).unwrap().state,
        ApprovalState::Open
    );

    store
        .answer_approval(&item.item_id, 2, json!({ "choice": "A" }), "human:local")
        .unwrap();
}

#[test]
fn a_cancelled_item_cannot_be_answered() {
    let mut store = Store::open_in_memory().unwrap();
    let thread = seed_thread(&mut store);
    let item = store.create_approval(question(&thread.thread_id)).unwrap();
    store.cancel_approval(&item.item_id, 1, "agent").unwrap();

    let err = store
        .answer_approval(&item.item_id, 1, json!({}), "human:local")
        .unwrap_err();
    assert!(matches!(
        err,
        StoreError::Approval(ApprovalConflict::AlreadyResolved {
            state: ApprovalState::Cancelled,
            ..
        })
    ));
    assert_eq!(
        store
            .list_approvals(Some(ApprovalState::Open))
            .unwrap()
            .len(),
        0
    );
    assert_eq!(store.list_approvals(None).unwrap().len(), 1);
}

#[test]
fn answering_an_unknown_item_is_not_found() {
    let mut store = Store::open_in_memory().unwrap();
    let err = store
        .answer_approval("missing", 1, json!({}), "human:local")
        .unwrap_err();
    assert!(matches!(err, StoreError::NotFound { .. }));
}

#[test]
fn concurrent_answers_from_separate_connections_settle_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.sqlite3");
    let mut store = Store::open(&path).unwrap();
    let thread = seed_thread(&mut store);

    for round in 0..10 {
        let item = store.create_approval(question(&thread.thread_id)).unwrap();
        let contenders = 6;
        let barrier = Arc::new(Barrier::new(contenders));
        let handles: Vec<_> = (0..contenders)
            .map(|n| {
                let path = path.clone();
                let item_id = item.item_id.clone();
                let barrier = barrier.clone();
                thread::spawn(move || {
                    let mut store = Store::open(&path).unwrap();
                    barrier.wait();
                    store.answer_approval(&item_id, 1, json!({ "by": n }), &format!("answerer-{n}"))
                })
            })
            .collect();
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

        let winners: Vec<_> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
        assert_eq!(winners.len(), 1, "round {round}: 勝者はちょうど 1 人");
        for result in &results {
            if let Err(err) = result {
                assert!(
                    matches!(
                        err,
                        StoreError::Approval(ApprovalConflict::AlreadyResolved { .. })
                    ),
                    "round {round}: 負けた側は確定済みエラー: {err}"
                );
            }
        }
        let stored = store.get_approval(&item.item_id).unwrap();
        assert_eq!(stored.resolved_by, winners[0].resolved_by);
        assert_eq!(stored.resolution_json, winners[0].resolution_json);
    }
}

#[test]
fn reopening_a_database_file_keeps_the_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.sqlite3");
    let thread_id = {
        let mut store = Store::open(&path).unwrap();
        seed_thread(&mut store).thread_id
    };
    let store = Store::open(&path).unwrap();
    assert_eq!(
        store.get_thread(&thread_id).unwrap().role,
        ThreadRole::Worker
    );
    assert_eq!(store.list_projects().unwrap().len(), 1);
}

#[test]
fn attachments_are_found_by_id_and_totals_keep_unknown_fields_null() {
    let mut store = Store::open_in_memory().unwrap();
    let thread = seed_thread(&mut store);
    let other = seed_thread(&mut store);

    // 添付の記録は、ID から引ける。ほかの種類のイベントの同じ値は拾わない。
    let event = |thread_id: &str, kind: &str, id: &str| NewThreadEvent {
        thread_id: thread_id.into(),
        run_id: None,
        kind: kind.into(),
        payload_json: json!({ "id": id, "mime": "image/png", "filename": "a.png", "bytes": 3 }),
    };
    store
        .append_event(event(&thread.thread_id, event_kind::SYSTEM_NOTICE, "aaaa"))
        .unwrap();
    assert!(store.find_attachment("aaaa").unwrap().is_none());
    let saved = store
        .append_event(event(
            &thread.thread_id,
            event_kind::ATTACHMENT_UPLOADED,
            "aaaa",
        ))
        .unwrap();
    store
        .append_event(event(
            &other.thread_id,
            event_kind::ATTACHMENT_UPLOADED,
            "bbbb",
        ))
        .unwrap();
    let found = store.find_attachment("aaaa").unwrap().unwrap();
    assert_eq!(found.seq, saved.seq);
    assert_eq!(found.thread_id, thread.thread_id);
    assert_eq!(found.payload_json["filename"], "a.png");
    assert!(store.find_attachment("cccc").unwrap().is_none());

    // 記録が無い間は、どの欄も分からない。
    let empty = store.usage_totals(&thread.thread_id).unwrap();
    assert_eq!(empty, UsageTotals::default());

    let before = run(&mut store, &thread.thread_id, "m1");
    store
        .record_usage(usage(&before, "m1", Some(10), None))
        .unwrap();
    let after = run(&mut store, &thread.thread_id, "m2");
    store
        .record_usage(usage(&after, "m2", Some(5), Some(7)))
        .unwrap();
    store
        .record_usage(NewUsageRecord {
            status: UsageStatus::NotReported,
            ..usage(&after, "m2", None, None)
        })
        .unwrap();
    let elsewhere = run(&mut store, &other.thread_id, "m1");
    store
        .record_usage(usage(&elsewhere, "m1", Some(1000), Some(1000)))
        .unwrap();

    let all = store.usage_totals(&thread.thread_id).unwrap();
    assert_eq!(all.input_tokens, Some(15));
    assert_eq!(all.output_tokens, Some(7));
    assert_eq!(all.cache_read_tokens, None, "報告の無い欄は 0 にしない");
    assert_eq!(all.cost_usd, None);
}

#[test]
fn a_thread_is_renamed_and_a_conditional_rename_respects_the_current_title() {
    let mut store = Store::open_in_memory().unwrap();
    let thread = seed_thread(&mut store);

    let renamed = store
        .rename_thread(&thread.thread_id, "renamed", None)
        .unwrap()
        .unwrap();
    assert_eq!(renamed.title, "renamed");

    // いまの題が違うときは、変えない。
    let skipped = store
        .rename_thread(&thread.thread_id, "again", Some("thread"))
        .unwrap();
    assert!(skipped.is_none());
    assert_eq!(
        store.get_thread(&thread.thread_id).unwrap().title,
        "renamed"
    );

    let matched = store
        .rename_thread(&thread.thread_id, "again", Some("renamed"))
        .unwrap()
        .unwrap();
    assert_eq!(matched.title, "again");

    assert!(matches!(
        store.rename_thread("missing", "x", None),
        Err(StoreError::NotFound { .. })
    ));
}

// ---- 選択の記録、巻き戻し、分岐 ----

fn say(store: &mut Store, thread_id: &str, kind: &str, payload: serde_json::Value) -> i64 {
    store
        .append_event(NewThreadEvent {
            thread_id: thread_id.into(),
            run_id: None,
            kind: kind.into(),
            payload_json: payload,
        })
        .unwrap()
        .seq
}

#[test]
fn the_latest_event_of_a_kind_is_found_however_far_back_it_is() {
    let mut store = Store::open_in_memory().unwrap();
    let thread = seed_thread(&mut store);
    let id = thread.thread_id.as_str();
    let chosen = say(
        &mut store,
        id,
        event_kind::PROVIDER_SELECTED,
        json!({ "provider": "codex", "model": "m-1", "effort": "max" }),
    );
    for n in 0..450 {
        say(&mut store, id, event_kind::TOOL_CALL, json!({ "n": n }));
    }
    let kinds = [event_kind::THREAD_SPAWNED, event_kind::PROVIDER_SELECTED];
    let found = store.latest_event_of_kind(id, &kinds).unwrap().unwrap();
    assert_eq!(found.seq, chosen);
    assert_eq!(found.payload_json["model"], "m-1");

    // その時点より前だけを見ることもできる。
    let later = say(
        &mut store,
        id,
        event_kind::PROVIDER_SELECTED,
        json!({ "provider": "claude" }),
    );
    let upto = |store: &Store, max| {
        store
            .latest_event_of_kind_upto(id, &kinds, max)
            .unwrap()
            .map(|event| event.seq)
    };
    assert_eq!(upto(&store, i64::MAX), Some(later));
    assert_eq!(upto(&store, later - 1), Some(chosen));
    assert_eq!(upto(&store, chosen - 1), None);
    assert!(store.latest_event_of_kind(id, &[]).unwrap().is_none());

    // プロバイダごとに、最後に選んだときの記録を引ける。
    let of = |store: &Store, provider| {
        store
            .latest_selection_of_provider(id, provider)
            .unwrap()
            .map(|event| event.seq)
    };
    assert_eq!(of(&store, "codex"), Some(chosen));
    assert_eq!(of(&store, "claude"), Some(later));
    assert_eq!(of(&store, "agy"), None);
}

#[test]
fn rewinding_forgets_only_the_named_providers_and_keeps_every_record() {
    let mut store = Store::open_in_memory().unwrap();
    let thread = seed_thread(&mut store);
    let id = thread.thread_id.as_str();
    let other = seed_thread(&mut store);
    let start = |store: &mut Store, thread_id: &str, provider: &str| {
        let run = store
            .start_agent_run(NewAgentRun {
                thread_id: thread_id.into(),
                provider_kind: ProviderKind::Acp,
                provider_id: provider.into(),
                model: "m".into(),
                native_session_id: None,
                handoff_from_run_id: None,
            })
            .unwrap();
        store
            .set_agent_run_session(&run.run_id, "native-1", None)
            .unwrap();
        run.run_id
    };
    let claude = start(&mut store, id, "claude");
    let codex = start(&mut store, id, "codex");
    let elsewhere = start(&mut store, &other.thread_id, "codex");
    let first = say(
        &mut store,
        id,
        event_kind::USER_MESSAGE,
        json!({ "text": "a" }),
    );
    say(
        &mut store,
        id,
        event_kind::USER_MESSAGE,
        json!({ "text": "b" }),
    );

    let marker = store
        .rewind_thread(
            id,
            &["codex".to_string()],
            json!({ "to_seq": first }),
            Some((
                event_kind::PROVIDER_SELECTED,
                json!({ "provider": "claude" }),
            )),
        )
        .unwrap();
    assert_eq!(marker.kind, event_kind::CONVERSATION_REWOUND);

    let native =
        |store: &Store, run_id: &str| store.get_agent_run(run_id).unwrap().native_session_id;
    assert_eq!(native(&store, &claude).as_deref(), Some("native-1"));
    assert_eq!(native(&store, &codex), None);
    assert_eq!(
        native(&store, &elsewhere).as_deref(),
        Some("native-1"),
        "ほかのスレッドの実行には触れない"
    );

    // 記録は 1 件も消えず、巻き戻しの記録と、指定の記録が続けて足される。
    let kinds: Vec<String> = store
        .read_events(id, 1, i64::MAX, 100)
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            event_kind::USER_MESSAGE,
            event_kind::USER_MESSAGE,
            event_kind::CONVERSATION_REWOUND,
            event_kind::PROVIDER_SELECTED
        ]
    );
    let markers = store
        .events_of_kind(id, event_kind::CONVERSATION_REWOUND)
        .unwrap();
    assert_eq!(markers.len(), 1);
    assert_eq!(markers[0].payload_json["to_seq"], first);
}

#[test]
fn forking_copies_the_chosen_records_in_order_and_leaves_the_source_alone() {
    let mut store = Store::open_in_memory().unwrap();
    let source = seed_thread(&mut store);
    let id = source.thread_id.as_str();
    let one = say(
        &mut store,
        id,
        event_kind::USER_MESSAGE,
        json!({ "text": "one" }),
    );
    say(
        &mut store,
        id,
        event_kind::SYSTEM_NOTICE,
        json!({ "text": "skip" }),
    );
    let two = say(
        &mut store,
        id,
        event_kind::ASSISTANT_MESSAGE,
        json!({ "text": "two" }),
    );
    say(
        &mut store,
        id,
        event_kind::USER_MESSAGE,
        json!({ "text": "undone" }),
    );
    let marker = say(
        &mut store,
        id,
        event_kind::CONVERSATION_REWOUND,
        json!({ "to_seq": two }),
    );
    let three = say(
        &mut store,
        id,
        event_kind::USER_MESSAGE,
        json!({ "text": "three" }),
    );
    say(
        &mut store,
        id,
        event_kind::USER_MESSAGE,
        json!({ "text": "later" }),
    );
    let before = store.read_events(id, 1, i64::MAX, 100).unwrap();

    let fork = store
        .fork_thread(
            id,
            three,
            NewThread {
                project_id: source.project_id.clone(),
                parent_thread_id: None,
                role: ThreadRole::Worker,
                title: "fork".into(),
                cwd: source.cwd.clone(),
            },
            &[event_kind::USER_MESSAGE, event_kind::ASSISTANT_MESSAGE],
            &[(two, marker)],
            &[(event_kind::THREAD_FORKED, json!({ "from_thread_id": id }))],
        )
        .unwrap();
    assert_ne!(fork.thread_id, source.thread_id);

    let copied = store
        .read_events(&fork.thread_id, 1, i64::MAX, 100)
        .unwrap();
    let texts: Vec<&str> = copied
        .iter()
        .filter_map(|event| event.payload_json["text"].as_str())
        .collect();
    assert_eq!(
        texts,
        ["one", "two", "three"],
        "種類、取り消した範囲、場所で選ぶ"
    );
    assert_eq!(copied.last().unwrap().kind, event_kind::THREAD_FORKED);
    assert!(copied.windows(2).all(|pair| pair[0].seq < pair[1].seq));
    // 写した記録の時刻は、元のまま。
    assert_eq!(
        copied[0].created_at,
        before.iter().find(|e| e.seq == one).unwrap().created_at
    );

    assert_eq!(store.read_events(id, 1, i64::MAX, 100).unwrap(), before);

    // 無いプロジェクトへの分岐は、スレッドも記録も残さない。
    let threads = store.list_threads().unwrap().len();
    let failed = store.fork_thread(
        id,
        three,
        NewThread {
            project_id: "missing".into(),
            parent_thread_id: None,
            role: ThreadRole::Worker,
            title: "x".into(),
            cwd: "repo".into(),
        },
        &[event_kind::USER_MESSAGE],
        &[],
        &[],
    );
    assert!(failed.is_err());
    assert_eq!(store.list_threads().unwrap().len(), threads);
}

#[test]
fn promotion_is_audited_once_and_only_for_free_roots() {
    let mut store = Store::open_in_memory().unwrap();
    let worker = seed_thread(&mut store);
    assert_eq!(
        store.promote_thread(&worker.thread_id, "test").unwrap(),
        None
    );
    for (role, parent, archived) in [
        (ThreadRole::Free, Some(worker.thread_id.clone()), false),
        (ThreadRole::Reviewer, None, false),
        (ThreadRole::Free, None, true),
        (ThreadRole::Free, None, false),
    ] {
        let free_root = parent.is_none() && role == ThreadRole::Free && !archived;
        let id = store
            .create_thread(NewThread {
                project_id: worker.project_id.clone(),
                parent_thread_id: parent,
                role,
                title: "sample".into(),
                cwd: worker.cwd.clone(),
            })
            .unwrap()
            .thread_id;
        if archived {
            store
                .raw_connection()
                .execute(
                    "UPDATE threads SET status='archived' WHERE thread_id=?1",
                    [&id],
                )
                .unwrap();
        }
        let seq = store.promote_thread(&id, "test").unwrap();
        assert_eq!(seq.is_some(), free_root);
        assert_eq!(store.promote_thread(&id, "test").unwrap(), None);
        assert_eq!(
            store.get_thread(&id).unwrap().role,
            if free_root {
                ThreadRole::Coordinator
            } else {
                role
            }
        );
        let events = store
            .events_of_kind(&id, event_kind::THREAD_PROMOTED)
            .unwrap();
        assert_eq!(events.len(), usize::from(free_root));
        if let Some(seq) = seq {
            assert_eq!(events[0].seq, seq);
            assert_eq!(events[0].payload_json["changed_by"], "test");
        }
    }
}

#[test]
fn only_a_completed_reply_in_the_same_thread_can_be_a_history_point() {
    let mut store = Store::open_in_memory().unwrap();
    let a = seed_thread(&mut store);
    let b = seed_thread(&mut store);
    let run_id = run(&mut store, &a.thread_id, "test");
    store
        .set_agent_run_session(&run_id, "source", None)
        .unwrap();
    let mut add = |thread: &Thread, kind: &str| {
        store
            .append_event(NewThreadEvent {
                thread_id: thread.thread_id.clone(),
                run_id: None,
                kind: kind.into(),
                payload_json: json!({}),
            })
            .unwrap()
            .seq
    };
    let other = add(&b, event_kind::ASSISTANT_MESSAGE);
    let reply = add(&a, event_kind::ASSISTANT_MESSAGE);
    let later = add(&a, event_kind::USER_MESSAGE);
    for invalid in [other, later] {
        assert!(store.save_history_point(invalid, &run_id, "turn").is_err());
    }
    assert!(store.save_history_point(reply, &run_id, "").is_err());
    store.save_history_point(reply, &run_id, "turn").unwrap();
    assert!(store.save_history_point(reply, &run_id, "changed").is_err());
    assert_eq!(
        store
            .history_point(&a.thread_id, reply, "provider")
            .unwrap(),
        Some(("source".into(), "turn".into()))
    );
    assert!(
        store
            .history_point(&a.thread_id, later, "provider")
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .history_point(&a.thread_id, reply, "different")
            .unwrap()
            .is_none()
    );
}

#[test]
fn failed_followup_rolls_back_partial_reply() {
    let mut store = Store::open_in_memory().unwrap();
    let id = seed_thread(&mut store).thread_id;
    let row = |thread_id, kind: &str| NewThreadEvent {
        thread_id,
        run_id: None,
        kind: kind.into(),
        payload_json: json!({"text":"body"}),
    };
    assert!(
        store
            .append_events([
                row(id.clone(), event_kind::ASSISTANT_MESSAGE),
                row("missing".into(), event_kind::USER_MESSAGE),
            ])
            .is_err()
    );
    assert!(store.read_events_after(&id, 0, 10).unwrap().is_empty());
}

#[test]
fn notification_constraints_order_and_read_state() {
    let mut store = Store::open_in_memory().unwrap();
    let t = seed_thread(&mut store);
    let id = &t.thread_id;
    for (level, title, body) in [("bad", "a", "b"), ("info", " ", "b"), ("warn", "a", " ")] {
        assert!(
            matches!(store.create_notification(id,level,title,body),Err(StoreError::Sqlite(rusqlite::Error::SqliteFailure(e,_))) if e.code==rusqlite::ErrorCode::ConstraintViolation)
        );
    }
    for level in ["info", "warn", "action"] {
        store.create_notification(id, level, "a", "b").unwrap();
    }
    let all = store.list_notifications(false, 10).unwrap();
    assert_eq!(all.len(), 3);
    assert!(all.windows(2).all(
        |w| (w[0].created_at, &w[0].notification_id) > (w[1].created_at, &w[1].notification_id)
    ));
    assert_eq!(store.unread_notification_count().unwrap(), 3);
    let first = &all[0].notification_id;
    let read = store.mark_notification_read(first).unwrap();
    assert!(read.read_at.is_some());
    assert_eq!(
        store.mark_notification_read(first).unwrap().read_at,
        read.read_at
    );
    assert_eq!(
        store.list_notifications(true, 1).unwrap()[0].notification_id,
        all[1].notification_id
    );
    assert_eq!(store.mark_all_notifications_read().unwrap(), 2);
    assert_eq!(store.mark_all_notifications_read().unwrap(), 0);
    assert_eq!(store.unread_notification_count().unwrap(), 0);
    assert!(matches!(
        store.mark_notification_read("missing"),
        Err(StoreError::NotFound { .. })
    ));
}

#[test]
fn thread_summaries_match_individual_reads() {
    let mut store = Store::open_in_memory().unwrap();
    let a = seed_thread(&mut store).thread_id;
    let b = seed_thread(&mut store).thread_id;
    seed_thread(&mut store);
    let closed = store.create_approval(question(&a)).unwrap();
    store.cancel_approval(&closed.item_id, 1, "agent").unwrap();
    store.create_approval(question(&a)).unwrap();
    store.create_approval(question(&a)).unwrap();
    let kinds = [event_kind::THREAD_SPAWNED, event_kind::PROVIDER_SELECTED];
    for (id, kind, provider) in [
        (&a, kinds[0], "first"),
        (&b, kinds[0], "second"),
        (&a, kinds[1], "provider"),
        (&a, event_kind::USER_MESSAGE, "ignored"),
    ] {
        store
            .append_event(NewThreadEvent {
                thread_id: id.clone(),
                run_id: None,
                kind: kind.into(),
                payload_json: json!({"provider":provider}),
            })
            .unwrap();
    }
    let old = run(&mut store, &a, "old");
    store
        .record_usage(usage(&old, "old", Some(3), None))
        .unwrap();
    let new = run(&mut store, &a, "new");
    store
        .record_usage(usage(&new, "new", None, Some(7)))
        .unwrap();
    let threads = store.list_threads().unwrap();
    let summaries = store.thread_summaries(&threads).unwrap();
    assert_eq!(summaries.len(), 3);
    for t in &threads {
        let id = &t.thread_id;
        let s = &summaries[id];
        assert_eq!(s.open_approvals, store.open_approvals_of(id).unwrap().len());
        assert_eq!(
            s.selection,
            store
                .latest_event_of_kind(id, &kinds)
                .unwrap()
                .map(|e| e.payload_json)
        );
        assert_eq!(s.latest_run, store.latest_agent_run(id).unwrap());
        assert_eq!(
            s.models.get("provider").cloned(),
            store
                .latest_run_of_provider(id, "provider")
                .unwrap()
                .map(|r| r.model)
        );
        assert_eq!(s.usage, store.usage_totals(id).unwrap());
    }
}

#[test]
fn backward_pages_use_exclusive_bounds_and_thread_local_counts() {
    let mut store = Store::open_in_memory().unwrap();
    let a = seed_thread(&mut store).thread_id;
    let b = seed_thread(&mut store).thread_id;
    assert_eq!(store.read_latest_events(&a, 2).unwrap(), (vec![], false));
    assert_eq!(
        store.read_events_before(&a, 10, 2).unwrap(),
        (vec![], false)
    );
    let mut events = Vec::new();
    for id in [&b, &a, &b, &a, &a, &b] {
        let e = store
            .append_event(NewThreadEvent {
                thread_id: id.clone(),
                run_id: None,
                kind: event_kind::USER_MESSAGE.into(),
                payload_json: json!({}),
            })
            .unwrap();
        if id == &a {
            events.push(e);
        }
        if events.len() == 2 {
            assert_eq!(
                store.read_latest_events(&a, 2).unwrap(),
                (events.clone(), false)
            );
        }
    }
    let tail = (events[1..].to_vec(), true);
    assert_eq!(store.read_latest_events(&a, 2).unwrap(), tail);
    assert_eq!(store.read_events_before(&a, i64::MAX, 2).unwrap(), tail);
    assert_eq!(
        store.read_events_before(&a, events[2].seq, 2).unwrap(),
        (events[..2].to_vec(), false)
    );
    for before in [events[0].seq, 0, i64::MIN] {
        assert_eq!(
            store.read_events_before(&a, before, 2).unwrap(),
            (vec![], false)
        );
    }
}
