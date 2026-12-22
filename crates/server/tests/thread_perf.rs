use acz_core_domain::{
    AgentRunStatus, ApprovalKind, NewAgentRun, NewApprovalItem, NewProject, NewThread,
    NewThreadEvent, ProviderKind, Thread, ThreadRole, ThreadStatus, event_kind,
};
use acz_provider_claude::{ClaudeAdapter, ClaudeConfig};
use acz_server::{AppState, ProviderRegistry, local_router, threads};
use acz_storage::Store;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

fn seed(store: &mut Store) -> Thread {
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
            title: "test".into(),
            cwd: "repo".into(),
        })
        .unwrap()
}

async fn get(state: &AppState, path: &str, status: StatusCode) -> Value {
    let request = Request::builder()
        .uri(path)
        .header("host", "127.0.0.1")
        .body(Body::empty())
        .unwrap();
    let res = local_router(state.clone(), None)
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(res.status(), status, "{path}");
    serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

async fn check_list(state: &AppState) -> Value {
    let all = state.store().list_threads().unwrap();
    let expected: Vec<_> = all.iter().map(|t| threads::thread_view(state, t)).collect();
    assert_eq!(threads::thread_views(state, &all), expected);
    let response = get(state, "/api/threads", StatusCode::OK).await;
    assert_eq!(response["threads"], json!(expected));
    let active: Vec<_> = all
        .iter()
        .filter(|t| t.status != ThreadStatus::Archived)
        .map(|t| threads::thread_view(state, t))
        .collect();
    assert_eq!(
        get(state, "/api/threads?include_archived=false", StatusCode::OK).await["threads"],
        json!(active)
    );
    response["threads"].clone()
}

fn view<'a>(list: &'a Value, t: &Thread) -> &'a Value {
    list.as_array()
        .unwrap()
        .iter()
        .find(|v| v["thread_id"] == t.thread_id)
        .unwrap()
}

#[tokio::test]
async fn list_preserves_archives_approvals_and_missing_usage() {
    let mut store = Store::open_in_memory().unwrap();
    let active = seed(&mut store);
    let archive = seed(&mut store);
    store
        .raw_connection()
        .execute(
            "UPDATE threads SET status='archived' WHERE thread_id=?1",
            [&archive.thread_id],
        )
        .unwrap();
    store
        .create_approval(NewApprovalItem {
            thread_id: active.thread_id.clone(),
            run_id: None,
            kind: ApprovalKind::Question,
            payload_json: json!({}),
        })
        .unwrap();
    let list = check_list(&AppState::new(store)).await;
    assert_eq!(view(&list, &active)["open_approvals"], 1);
    assert!(view(&list, &active)["usage"]["thread"]["input_tokens"].is_null());
    assert_eq!(view(&list, &archive)["usage"], json!({"thread":null}));
    assert_eq!(view(&list, &archive)["activity"], "stopped");
}

#[tokio::test]
async fn list_shows_the_selected_provider_and_its_latest_run() {
    let mut store = Store::open_in_memory().unwrap();
    let selected = seed(&mut store);
    let profile = seed(&mut store);
    let unselected = seed(&mut store);
    for t in [&selected, &profile] {
        store
            .append_event(NewThreadEvent {
                thread_id: t.thread_id.clone(),
                run_id: None,
                kind: event_kind::PROVIDER_SELECTED.into(),
                payload_json: json!({
                    "provider":"test",
                    "profile":"architect",
                    "model":"initial",
                    "effort":"high"
                }),
            })
            .unwrap();
    }
    for (provider, status) in [
        ("test", AgentRunStatus::Stopped),
        ("other", AgentRunStatus::RateLimited),
    ] {
        let run = store
            .start_agent_run(NewAgentRun {
                thread_id: profile.thread_id.clone(),
                provider_kind: ProviderKind::Acp,
                provider_id: provider.into(),
                model: format!("model-{provider}"),
                native_session_id: None,
                handoff_from_run_id: None,
            })
            .unwrap();
        store.set_agent_run_status(&run.run_id, status).unwrap();
    }
    let mut providers = ProviderRegistry::default();
    providers.register(
        "test",
        Arc::new(ClaudeAdapter::new(ClaudeConfig {
            program: env!("CARGO_BIN_EXE_fake-claude").into(),
            model: None,
            effort: None,
        })),
        None,
        None,
    );
    let state = AppState::new(store).with_providers(providers);
    let list = check_list(&state).await;
    assert_eq!(view(&list, &selected)["model"], "initial");
    assert_eq!(view(&list, &selected)["rate_limited"], false);
    assert_eq!(view(&list, &profile)["model"], "model-test");
    assert_eq!(view(&list, &profile)["rate_limited"], true);
    assert!(view(&list, &unselected)["model"].is_null());
}

#[tokio::test]
async fn events_support_tail_backward_and_legacy_forward_pages() {
    let mut store = Store::open_in_memory().unwrap();
    let t = seed(&mut store);
    let events: Vec<_> = (0..4)
        .map(|n| {
            store
                .append_event(NewThreadEvent {
                    thread_id: t.thread_id.clone(),
                    run_id: None,
                    kind: event_kind::USER_MESSAGE.into(),
                    payload_json: json!({"text":n}),
                })
                .unwrap()
        })
        .collect();
    let state = AppState::new(store);
    let path = format!("/api/threads/{}/events", t.thread_id);
    for (query, range, limit, more) in [
        (String::new(), 0..4, 500, false),
        ("?tail=true&limit=2".into(), 2..4, 2, true),
        ("?tail=true&limit=0".into(), 3..4, 1, true),
        (
            format!("?before_seq={}&limit=2", events[3].seq),
            1..3,
            2,
            true,
        ),
        (
            format!("?before_seq={}&tail=false&limit=2", events[2].seq),
            0..2,
            2,
            false,
        ),
        (
            format!("?after_seq={}&limit=1", events[1].seq),
            2..3,
            1,
            false,
        ),
        ("?after_seq=0&tail=false&limit=501".into(), 0..4, 500, false),
        ("?limit=-5".into(), 0..1, 1, false),
    ] {
        let body = get(&state, &format!("{path}{query}"), StatusCode::OK).await;
        assert_eq!(body["events"], json!(&events[range]), "{query}");
        assert_eq!(body["limit"], limit);
        assert_eq!(body["has_more_before"], more);
        assert!(body.get("stream").is_some());
        assert_eq!(body["thread"]["thread_id"], t.thread_id);
    }
    for query in [
        "after_seq=0&before_seq=2",
        "before_seq=2&tail=true",
        "after_seq=0&tail=true",
    ] {
        assert_eq!(
            get(&state, &format!("{path}?{query}"), StatusCode::BAD_REQUEST).await["error"],
            "bad_request"
        );
    }
}
