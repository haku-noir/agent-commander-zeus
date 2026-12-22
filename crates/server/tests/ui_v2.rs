//! 題を省いたスレッドの作成、題の自動の命名と手での変更、フォルダの一覧の試験。
//! 一時ディレクトリとメモリ上の DB だけを使い、プロバイダは起動しない。

use std::path::{Path, PathBuf};

use acz_core_domain::NewProject;
use acz_server::fs_browse::{BrowseSettings, MAX_ENTRIES};
use acz_server::threads::PROVISIONAL_TITLE;
use acz_server::{AppState, RemoteConfig, ServerEvent, local_router, remote_router};
use acz_storage::Store;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio::sync::broadcast::Receiver;
use tower::ServiceExt;

const HOST: &str = "127.0.0.1:4420";
const REMOTE_HOST: &str = "machine.example.test:8443";
const LOGIN: &str = "owner@example.com";

struct Fx {
    dir: tempfile::TempDir,
    state: AppState,
    events: Receiver<ServerEvent>,
}

/// クエリに入れられる形にする。
fn encoded(path: &Path) -> String {
    path.to_string_lossy()
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

/// 応答の中の場所と、手元の場所が同じフォルダを指すか。
fn same_dir(shown: &Value, expected: &Path) -> bool {
    shown.as_str().is_some_and(|text| {
        std::fs::canonicalize(text).ok() == std::fs::canonicalize(expected).ok()
    })
}

impl Fx {
    fn with(build: impl FnOnce(&Path, AppState) -> AppState) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state = build(dir.path(), AppState::new(Store::open_in_memory().unwrap()));
        let events = state.subscribe();
        Self { dir, state, events }
    }

    fn new() -> Self {
        Self::with(|_, state| state)
    }

    /// 見せてよい範囲を、一時ディレクトリの中の `root` に限った構成。
    fn rooted() -> Self {
        Self::with(|dir, state| {
            let root = dir.join("root");
            std::fs::create_dir_all(&root).unwrap();
            state.with_browse(BrowseSettings {
                roots: Some(vec![root]),
            })
        })
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("root")
    }

    fn mkdir(&self, relative: &str) -> PathBuf {
        let path = self.dir.path().join(relative);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn remote(&self) -> Router {
        remote_router(
            self.state.clone(),
            RemoteConfig {
                port: 0,
                origin: format!("https://{REMOTE_HOST}"),
                allowed_logins: vec![LOGIN.into()],
            },
            None,
        )
    }

    async fn send(router: Router, request: Request<Body>) -> (StatusCode, Value) {
        let response = router.oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        let request = Request::builder()
            .uri(uri)
            .header("host", HOST)
            .body(Body::empty())
            .unwrap();
        Self::send(local_router(self.state.clone(), None), request).await
    }

    async fn write(&self, method: Method, uri: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", HOST)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        Self::send(local_router(self.state.clone(), None), request).await
    }

    async fn remote_get(&self, uri: &str, login: Option<&str>) -> (StatusCode, Value) {
        let mut request = Request::builder().uri(uri).header("host", REMOTE_HOST);
        if let Some(login) = login {
            request = request.header("tailscale-user-login", login);
        }
        Self::send(self.remote(), request.body(Body::empty()).unwrap()).await
    }

    async fn browse(&self, path: &Path) -> (StatusCode, Value) {
        self.get(&format!("/api/fs/browse?path={}", encoded(path)))
            .await
    }

    /// 題を指定せずに、スレッドを作る。
    async fn untitled(&self) -> Value {
        let cwd = self.mkdir("work");
        let (status, body) = self
            .write(Method::POST, "/api/threads", json!({ "cwd": cwd }))
            .await;
        assert_eq!(status, StatusCode::CREATED);
        body["thread"].clone()
    }

    async fn say(&self, thread_id: &str, text: &str) {
        let (status, _) = self
            .write(
                Method::POST,
                &format!("/api/threads/{thread_id}/messages"),
                json!({ "text": text }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    fn title_of(&self, thread_id: &str) -> String {
        self.state.store().get_thread(thread_id).unwrap().title
    }

    fn renames(&mut self) -> Vec<(String, String)> {
        let mut renames = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            if let ServerEvent::ThreadRenamed { thread_id, title } = event {
                renames.push((thread_id, title));
            }
        }
        renames
    }
}

// ---- 題 ----

#[tokio::test]
async fn a_thread_without_a_title_is_named_from_the_first_message() {
    let mut fx = Fx::new();
    let thread = fx.untitled().await;
    let id = thread["thread_id"].as_str().unwrap().to_string();
    assert_eq!(thread["title"], PROVISIONAL_TITLE);

    fx.say(
        &id,
        "\n# 性格とロールプレイを分けて、開始時に選べるようにしたい。細かい条件は次のとおり\n2 行目",
    )
    .await;
    let title = fx.title_of(&id);
    assert!(title.starts_with("性格とロールプレイを分けて"));
    assert!(!title.contains("2 行目"));
    // 先頭の約 30 文字と、切った印。
    assert_eq!(title.chars().count(), 31);
    assert_eq!(fx.renames(), vec![(id.clone(), title.clone())]);

    // 2 回目の発言では変えない。
    fx.say(&id, "別の話").await;
    assert_eq!(fx.title_of(&id), title);
    assert!(fx.renames().is_empty());
}

#[tokio::test]
async fn an_empty_title_is_treated_as_omitted_and_a_given_title_is_kept() {
    let mut fx = Fx::new();
    let cwd = fx.mkdir("work");

    let (status, body) = fx
        .write(
            Method::POST,
            "/api/threads",
            json!({ "cwd": cwd, "title": "   " }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["thread"]["title"], PROVISIONAL_TITLE);

    let (status, body) = fx
        .write(
            Method::POST,
            "/api/threads",
            json!({ "cwd": cwd, "title": "決めた題" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = body["thread"]["thread_id"].as_str().unwrap().to_string();
    fx.say(&id, "最初の発言").await;
    assert_eq!(fx.title_of(&id), "決めた題");
    assert!(fx.renames().is_empty());

    let (status, _) = fx
        .write(
            Method::POST,
            "/api/threads",
            json!({ "cwd": cwd, "title": "a".repeat(201) }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_thread_is_renamed_by_hand_and_is_not_auto_named_afterwards() {
    let mut fx = Fx::new();
    let thread = fx.untitled().await;
    let id = thread["thread_id"].as_str().unwrap().to_string();
    let uri = format!("/api/threads/{id}");

    let (status, body) = fx
        .write(Method::PATCH, &uri, json!({ "title": "  手で付けた題  " }))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["thread"]["title"], "手で付けた題");
    assert_eq!(fx.renames(), vec![(id.clone(), "手で付けた題".into())]);

    fx.say(&id, "最初の発言").await;
    assert_eq!(fx.title_of(&id), "手で付けた題");

    // 一覧にも、変えた題が出る。
    let (_, list) = fx.get("/api/threads").await;
    assert_eq!(list["threads"][0]["title"], "手で付けた題");

    for bad in [
        json!({ "title": "" }),
        json!({ "title": "   " }),
        json!({ "title": "a".repeat(201) }),
    ] {
        let (status, _) = fx.write(Method::PATCH, &uri, bad).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    // 知らない欄と、題の無い要求は受けない。
    let (status, _) = fx
        .write(Method::PATCH, &uri, json!({ "title": "x", "cwd": "y" }))
        .await;
    assert!(status.is_client_error());
    let (status, _) = fx.write(Method::PATCH, &uri, json!({})).await;
    assert!(status.is_client_error());
    assert_eq!(fx.title_of(&id), "手で付けた題");

    let (status, _) = fx
        .write(
            Method::PATCH,
            "/api/threads/missing",
            json!({ "title": "x" }),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn renaming_from_the_remote_port_needs_the_same_origin() {
    let fx = Fx::new();
    let thread = fx.untitled().await;
    let id = thread["thread_id"].as_str().unwrap().to_string();
    let request = |origin: &str| {
        Request::builder()
            .method(Method::PATCH)
            .uri(format!("/api/threads/{id}"))
            .header("host", REMOTE_HOST)
            .header("tailscale-user-login", LOGIN)
            .header("origin", origin)
            .header("sec-fetch-site", "same-origin")
            .header("content-type", "application/json")
            .body(Body::from(json!({ "title": "外から" }).to_string()))
            .unwrap()
    };

    let (status, _) = Fx::send(fx.remote(), request("https://other.example")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(fx.title_of(&id), PROVISIONAL_TITLE);

    let (status, _) = Fx::send(fx.remote(), request(&format!("https://{REMOTE_HOST}"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fx.title_of(&id), "外から");
}

// ---- 停止 ----

#[tokio::test]
async fn a_thread_is_stopped_from_the_screen_and_resumes_with_the_next_input() {
    let fx = Fx::new();
    let thread = fx.untitled().await;
    let id = thread["thread_id"].as_str().unwrap().to_string();
    fx.say(&id, "最初の指示").await;
    assert_eq!(fx.state.runtimes.snapshot(&id).queued, 1);

    let (status, body) = fx
        .write(Method::POST, &format!("/api/threads/{id}/stop"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["thread"]["activity"], "stopped");
    assert_eq!(body["thread"]["queued"], 0);
    let events = fx.state.store().read_events(&id, 1, i64::MAX, 50).unwrap();
    let stopped = events.last().unwrap();
    assert_eq!(stopped.kind, "thread_stopped");
    assert_eq!(stopped.payload_json["stopped_by"], "human:local");

    // 次の入力で、また処理待ちに積まれる。
    fx.say(&id, "続き").await;
    let snapshot = fx.state.runtimes.snapshot(&id);
    assert!(!snapshot.stopped);
    assert_eq!(snapshot.queued, 1);

    let (status, _) = fx
        .write(Method::POST, "/api/threads/missing/stop", json!({}))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// ---- フォルダの一覧 ----

#[tokio::test]
async fn only_folders_are_listed_in_name_order_without_tool_folders() {
    let fx = Fx::rooted();
    fx.mkdir("root/beta");
    fx.mkdir("root/Alpha/.git");
    fx.mkdir("root/gamma/inner");
    for skipped in [".git", "node_modules", "target", "__pycache__"] {
        fx.mkdir(&format!("root/{skipped}"));
    }
    std::fs::write(fx.root().join("secret.txt"), "中身").unwrap();
    // 別の worktree では、`.git` はファイル。
    std::fs::write(fx.root().join("beta").join(".git"), "gitdir: elsewhere").unwrap();

    let (status, body) = fx.browse(&fx.root()).await;
    assert_eq!(status, StatusCode::OK);
    let entries = body["entries"].as_array().unwrap();
    let names: Vec<&str> = entries
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Alpha", "beta", "gamma"]);
    let git: Vec<bool> = entries
        .iter()
        .map(|entry| entry["is_git_repo"].as_bool().unwrap())
        .collect();
    assert_eq!(git, [true, true, false]);
    assert!(same_dir(&entries[2]["path"], &fx.root().join("gamma")));
    assert!(same_dir(&body["current"]["path"], &fx.root()));
    assert_eq!(body["truncated"], false);
    // ファイルの名前も中身も返さない。
    let text = body.to_string();
    assert!(!text.contains("secret.txt"));
    assert!(!text.contains("中身"));
    // 起点より上へは戻れない。
    assert_eq!(body["parent"], Value::Null);

    let (_, inner) = fx.browse(&fx.root().join("gamma").join("inner")).await;
    assert!(same_dir(&inner["parent"], &fx.root().join("gamma")));
    assert_eq!(inner["entries"], json!([]));
}

#[tokio::test]
async fn folders_outside_the_roots_are_refused() {
    let fx = Fx::rooted();
    fx.mkdir("root/inside");
    let outside = fx.mkdir("outside/private");

    let (status, body) = fx.browse(&outside).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "outside_browse_roots");
    assert!(!body.to_string().contains("private"));

    // 起点の親と、`..` で外へ出る指定。
    let (status, _) = fx.browse(fx.dir.path()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let escaping = fx
        .root()
        .join("inside")
        .join("..")
        .join("..")
        .join("outside");
    let (status, body) = fx.browse(&escaping).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "outside_browse_roots");

    // `..` を含んでいても、行き先が範囲の中なら通す。
    let staying = fx.root().join("inside").join("..").join("inside");
    let (status, body) = fx.browse(&staying).await;
    assert_eq!(status, StatusCode::OK);
    assert!(same_dir(
        &body["current"]["path"],
        &fx.root().join("inside")
    ));

    // 名前が起点で始まるだけの、隣のフォルダ。
    let sibling = fx.mkdir("root-sibling");
    let (status, _) = fx.browse(&sibling).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = fx.browse(&fx.root().join("missing")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = fx.browse(Path::new("relative/folder")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // ファイルは開けない。
    std::fs::write(fx.root().join("note.txt"), "x").unwrap();
    let (status, _) = fx.browse(&fx.root().join("note.txt")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_long_listing_is_cut_at_the_limit() {
    let fx = Fx::rooted();
    for n in 0..MAX_ENTRIES + 5 {
        fx.mkdir(&format!("root/d{n:04}"));
    }
    let (status, body) = fx.browse(&fx.root()).await;
    assert_eq!(status, StatusCode::OK);
    let entries = body["entries"].as_array().unwrap();
    assert_eq!(entries.len(), MAX_ENTRIES);
    assert_eq!(entries[0]["name"], "d0000");
    assert_eq!(body["truncated"], true);
}

#[tokio::test]
async fn without_a_path_only_roots_and_known_projects_are_returned() {
    let fx = Fx::with(|dir, state| {
        let root = dir.join("root");
        for repo in ["app/.git", "tools"] {
            std::fs::create_dir_all(root.join(repo)).unwrap();
        }
        state.with_browse(BrowseSettings {
            roots: Some(vec![root]),
        })
    });
    // `gone` は、登録したあとで無くなった場所。
    for name in ["app", "gone"] {
        fx.state
            .store()
            .create_project(NewProject {
                name: name.into(),
                root_path: fx.root().join(name).to_string_lossy().into_owned(),
                config_json: json!({}),
            })
            .unwrap();
    }

    let (status, body) = fx.get("/api/fs/browse").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["current"], Value::Null);
    assert_eq!(body["parent"], Value::Null);
    assert_eq!(body["entries"], json!([]));
    let roots = body["roots"].as_array().unwrap();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0]["name"], "root");
    assert!(same_dir(&roots[0]["path"], &fx.root()));
    assert_eq!(body["known_projects"].as_array().unwrap().len(), 1);

    // 同じ場所でスレッドを作っても、登録は 1 つにまとまる。
    let cwd = fx.root().join("tools");
    for path in [cwd.display().to_string(), format!("{}/", cwd.display())] {
        let (status, body) = fx
            .write(Method::POST, "/api/threads", json!({"cwd":path}))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let projects = fx.get("/api/projects").await.1;
    let rows = projects["projects"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for (name, is_git_repo) in [("app", true), ("tools", false)] {
        let row = rows.iter().find(|p| p["name"] == name).unwrap();
        assert_eq!(row["is_git_repo"], is_git_repo, "{name}");
    }

    // 無い場所は出ない。
    let after = fx.get("/api/fs/browse").await.1;
    let known = after["known_projects"].as_array().unwrap();
    let summary: Vec<(&str, bool)> = known
        .iter()
        .map(|project| {
            (
                project["name"].as_str().unwrap(),
                project["is_git_repo"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(summary, [("app", true), ("tools", false)]);
    assert!(same_dir(&known[1]["path"], &cwd));
}

#[tokio::test]
async fn without_configured_roots_the_parents_of_projects_bound_the_view() {
    let fx = Fx::new();
    let repo = fx.mkdir("workspace/repo");
    fx.mkdir("workspace/other");
    let elsewhere = fx.mkdir("elsewhere");
    fx.state
        .store()
        .create_project(NewProject {
            name: "repo".into(),
            root_path: repo.to_string_lossy().into_owned(),
            config_json: json!({}),
        })
        .unwrap();

    let workspace = fx.dir.path().join("workspace");
    let (_, body) = fx.get("/api/fs/browse").await;
    assert!(
        body["roots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|root| same_dir(&root["path"], &workspace))
    );

    let (status, body) = fx.browse(&workspace).await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["other", "repo"]);
    assert_eq!(body["parent"], Value::Null);

    let (status, _) = fx.browse(&elsewhere).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = fx.browse(fx.dir.path()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_remote_port_serves_the_listing_only_to_allowed_logins() {
    let fx = Fx::rooted();
    fx.mkdir("root/repo");
    let uri = format!("/api/fs/browse?path={}", encoded(&fx.root()));

    let (status, body) = fx.remote_get(&uri, Some(LOGIN)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["entries"][0]["name"], "repo");

    let (status, body) = fx.remote_get(&uri, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "login_missing");
    let (status, _) = fx.remote_get(&uri, Some("stranger@example.com")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 範囲の外は、この口でも拒否する。
    let outside = fx.mkdir("outside");
    let (status, _) = fx
        .remote_get(
            &format!("/api/fs/browse?path={}", encoded(&outside)),
            Some(LOGIN),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 書き込みの口は無い。
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/fs/browse")
        .header("host", HOST)
        .body(Body::empty())
        .unwrap();
    let (status, _) = Fx::send(local_router(fx.state.clone(), None), request).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn archive_can_be_read_but_rejects_input() {
    let fx = Fx::new();
    let thread = fx.untitled().await;
    let id = thread["thread_id"].as_str().unwrap();
    fx.state
        .store()
        .raw_connection()
        .execute(
            "UPDATE threads SET status='archived' WHERE thread_id=?",
            [id],
        )
        .unwrap();
    for endpoint in ["messages", "switch-provider", "attachments"] {
        let (status, body) = fx
            .write(
                Method::POST,
                &format!("/api/threads/{id}/{endpoint}"),
                json!({}),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "thread_archived");
    }
    assert_eq!(
        fx.get("/api/threads").await.1["threads"][0]["status"],
        "archived"
    );
    assert_eq!(
        fx.get("/api/threads?include_archived=false").await.1["threads"],
        json!([])
    );
    assert_eq!(
        fx.get(&format!("/api/threads/{id}/events")).await.0,
        StatusCode::OK
    );
}
