use acz_server::{
    AppState, ProviderConfig, ProviderRegistry, RemoteConfig, ServerEvent, instructions,
    local_router, remote_router,
};
use acz_storage::Store;
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const T: &str = "/api/templates";
const LAUNCH: &str = "/api/templates/launch";

async fn call(router: &Router, method: &str, path: &str, value: Value, status: u16) -> Value {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1")
        .header("content-type", "application/json")
        .body(Body::from(value.to_string()))
        .unwrap();
    let res = router.clone().oneshot(req).await.unwrap();
    let code = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(code.as_u16(), status, "{method} {path} {body}");
    body
}
fn state() -> AppState {
    AppState::new(Store::open_in_memory().unwrap()).with_providers(ProviderRegistry::from_config(
        &[
            ("codex".into(), ProviderConfig::default()),
            ("claude".into(), ProviderConfig::default()),
        ]
        .into(),
        Some("codex"),
    ))
}
fn apply(s: &AppState, id: &str) -> String {
    let mut text = String::new();
    instructions::apply(s, id, &mut text).unwrap();
    text
}
#[tokio::test]
async fn templates_are_listed_but_cannot_be_edited() {
    let r = local_router(state(), None);
    let list = call(&r, "GET", T, Value::Null, 200).await;
    assert_eq!(list["templates"][0]["template_id"], "tpl-director");
    assert_eq!(list["sets"][0]["members"][1]["slot"], "lead");
    for (method, path) in [
        ("POST", T.to_string()),
        ("PUT", format!("{T}/tpl-director")),
        ("DELETE", format!("{T}/tpl-director")),
        ("POST", "/api/template-sets".to_string()),
    ] {
        let req = Request::builder()
            .method(method)
            .uri(&path)
            .header("host", "127.0.0.1")
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let status = r.clone().oneshot(req).await.unwrap().status().as_u16();
        assert!([404, 405].contains(&status), "{method} {path}: {status}");
    }
}

#[tokio::test]
async fn unresolved_profiles_create_nothing() {
    let s = state();
    let r = local_router(s.clone(), None);
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    for body in [
        json!({"cwd":cwd}),
        json!({"cwd":cwd,"template_id":"tpl-lead","set_id":"set-director-lead"}),
        json!({"cwd":"relative","template_id":"tpl-lead"}),
    ] {
        call(&r, "POST", LAUNCH, body, 400).await;
    }
    std::fs::create_dir(cwd.join(".acz")).unwrap();
    for extra in ["", "[profiles.coordinator]\nprovider='agy'"] {
        std::fs::write(
            cwd.join(".acz/profiles.toml"),
            format!("[profiles.director]\nprovider='codex'\n{extra}"),
        )
        .unwrap();
        assert_eq!(
            call(
                &r,
                "POST",
                LAUNCH,
                json!({"cwd":cwd,"set_id":"set-director-lead"}),
                400
            )
            .await["error"],
            "bad_request"
        );
        assert!(s.store().list_threads().unwrap().is_empty());
    }
}

#[tokio::test]
async fn pair_switch_latest_instructions_and_attachment() {
    let s = state();
    let mut events = s.subscribe();
    let r = local_router(s.clone(), None);
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    std::fs::create_dir(cwd.join(".acz")).unwrap();
    std::fs::write(cwd.join(".acz/profiles.toml"),"[profiles.director]\nprovider='codex'\nmodel='test'\neffort='high'\n[profiles.coordinator]\nprovider='claude'").unwrap();
    let res = call(
        &r,
        "POST",
        LAUNCH,
        json!({"cwd":cwd,"set_id":"set-director-lead"}),
        201,
    )
    .await;
    let pair = &res["threads"];
    let id = pair[0]["thread_id"].as_str().unwrap();
    let lead = pair[1]["thread_id"].as_str().unwrap();
    assert_eq!(res["primary_thread_id"], id);
    for key in [id, lead] {
        assert_eq!(
            events.try_recv().unwrap(),
            ServerEvent::ThreadCreated {
                thread_id: key.into()
            }
        );
    }
    assert_eq!(pair[0]["role"], "coordinator");
    assert_eq!(pair[0]["provider"], "codex");
    assert_eq!(pair[0]["model"], "test");
    assert_eq!(pair[0]["effort"], "high");
    assert_eq!(pair[1]["provider"], "claude");
    assert_eq!(
        s.store().linked_template(lead).unwrap().unwrap().1["director"],
        id
    );
    let list = call(&r, "GET", "/api/threads", Value::Null, 200).await;
    let view = list["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["thread_id"] == id)
        .unwrap();
    assert_eq!(view["template_id"], "tpl-director");
    assert_eq!(view["template_name"], "ディレクター");
    let before = apply(&s, id);
    assert!(before.contains(&format!("lead: {lead}")) && !before.contains("{{peer:lead}}"));
    call(
        &r,
        "POST",
        &format!("/api/threads/{id}/switch-provider"),
        json!({"provider":"claude"}),
        202,
    )
    .await;
    assert_eq!(apply(&s, id), before);
    // 指示文は、使うときに読む。
    s.store()
        .raw_connection()
        .execute(
            "UPDATE thread_templates SET name='確認',instruction='新規 {{peer:lead}}'
             WHERE template_id='tpl-director'",
            [],
        )
        .unwrap();
    assert!(apply(&s, id).contains(&format!("【このスレッドの役割（確認）】\n新規 {lead}")));
    let path = format!("/api/threads/{id}/template");
    call(&r, "PUT", &path, json!({}), 400).await;
    call(&r, "PUT", &path, json!({"template_id":null}), 200).await;
    assert_eq!(apply(&s, id), "");
    let attached = call(&r, "PUT", &path, json!({"template_id":"tpl-director"}), 200).await;
    assert_eq!(attached["thread"]["template_name"], "確認");
    assert!(apply(&s, id).contains(lead));
    s.store()
        .raw_connection()
        .execute(
            "UPDATE threads SET status='archived' WHERE thread_id=?",
            [id],
        )
        .unwrap();
    assert_eq!(
        call(&r, "PUT", &path, json!({"template_id":null}), 409).await["error"],
        "thread_archived"
    );
    let archived = call(&r, "GET", "/api/threads", Value::Null, 200).await;
    assert!(
        archived["threads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["thread_id"] == id
                && v.get("template_id") == Some(&Value::Null)
                && v.get("template_name") == Some(&Value::Null))
    );
}

#[tokio::test]
async fn remote_writes_and_local_rejects_forwarded_headers() {
    let s = state();
    let origin = "https://127.0.0.1";
    let remote = remote_router(
        s.clone(),
        RemoteConfig {
            port: 0,
            origin: origin.into(),
            allowed_logins: vec!["<login>".into()],
        },
        None,
    );
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".acz")).unwrap();
    std::fs::write(
        dir.path().join(".acz/profiles.toml"),
        "[profiles.director]\nprovider='codex'",
    )
    .unwrap();
    let body = json!({"cwd":dir.path(),"template_id":"tpl-director"}).to_string();
    for (router, status) in [(remote, 201), (local_router(s, None), 403)] {
        let req = Request::post(LAUNCH)
            .header("host", "127.0.0.1")
            .header("origin", origin)
            .header("sec-fetch-site", "same-origin")
            .header("tailscale-user-login", "<login>")
            .header("content-type", "application/json")
            .body(Body::from(body.clone()))
            .unwrap();
        assert_eq!(router.oneshot(req).await.unwrap().status().as_u16(), status);
    }
}
