//! 画面の口。本物のサーバーを、端末と画面からの呼び出しだけで動かす。

mod common;

use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use acz_rules::ThreadId;
use acz_server::desk::scene::Shared;
use acz_server::desk::{Desk, Here};
use acz_store::{SystemSource, Writer};
use serde_json::{Value, json};

use common::live::*;

/// 開くたびに、どの入力にも答える台本。
fn answers(kind: Kind) -> Script {
    (0..6).fold(Script::new(), |script, _| {
        kind.begin(script).with(text("返事")).then("complete")
    })
}

/// 入力を受けて、止まり続ける台本。
fn holds(kind: Kind) -> Script {
    kind.begin(Script::new()).with(text("途中")).then("hold")
}

/// 端末でリンクを作り、鍵を受け取る。
#[track_caller]
fn open(house: &House) -> String {
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    let start = format!("http://127.0.0.1:{}/#open=", house.port());
    let code = link.trim().strip_prefix(&start).expect(&link).to_string();
    let told = remember(house, &code);
    assert_eq!(told.status, 200, "{told:?}");
    told.body["key"].as_str().unwrap().to_string()
}

fn remember(house: &House, code: &str) -> Told {
    let body = json!({ "code": code, "name": "試験の画面" });
    house.post(None, "/api/v1/browsers", &body).unwrap()
}

fn id_of(told: &Told) -> String {
    let reference = told.body["items"][0]["ref"].as_str();
    let reference = reference.unwrap_or_else(|| panic!("{told:?}"));
    reference.rsplit('/').next().unwrap().to_string()
}

/// 変えて、成功したことを確かめる。
#[track_caller]
fn done(house: &House, method: &str, path: &str, mut body: Value) -> Told {
    body["operation"] = json!(new_operation());
    let told = house.change(method, path, &body);
    assert_eq!(told.status, 200, "{path} {told:?}");
    told
}

/// 端末と、画面の口だけで待つ。
#[track_caller]
fn wait_for(house: &House, path: &str, ready: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + LIMIT;
    loop {
        let now = house.get(path);
        if ready(&now) {
            return now;
        }
        assert!(Instant::now() < end, "{path} {now}\n{}", house.picture());
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// データを作る所から、会話を始め、尋ねられて答え、止めるまでを、端末からの呼び出しだけで行う
#[test]
fn a_talk_is_begun_and_ended_from_the_terminal() {
    each(|kind| {
        let script = kind
            .begin(Script::new())
            .with(json!({ "do": "ask", "command": ASKED }))
            .with(json!({ "do": "run", "argv": ["git", "--version"] }))
            .with(text("公開しました"))
            .then("complete");
        let script = kind.begin(script).with(text("途中")).then("hold");
        let mut house = House::empty(kind, &script, "");
        let data = house.root.path().to_string_lossy().into_owned();
        let (made, said) = house
            .spawn_with(&["--create", "--data", &data], &[])
            .ended();
        assert!(made.success(), "{said}");
        let _live = house.start();
        house.key = open(&house);

        let state = house.get("/api/v1/state");
        assert_eq!(state["providers"], json!(["claude", "codex", "agy"]));
        assert_eq!(
            state["push"],
            json!({ "broker": true, "hook": true, "grant_seconds": 14400 })
        );
        let hidden = json!({ "name": "SOME_SECRET_TOKEN", "why": "secret_name" });
        assert!(state["withheld"].as_array().unwrap().contains(&hidden));
        assert!(!state.to_string().contains("a-value-the-agent"));
        let form = state["generation"].as_str().unwrap().to_string();
        assert_eq!(form.len(), 26);
        assert_eq!(state["connected"], json!({ "wmh": false, "kbp": false }));

        let place = json!({ "path": house.at("work").to_string_lossy() });
        let place = id_of(&done(&house, "POST", "/api/v1/workspaces", place));
        let new = json!({ "workspace": place, "provider": kind.name() });
        let id = id_of(&done(&house, "POST", "/api/v1/threads", new));
        house.who = ThreadId(id.parse::<acz_store::Ulid>().unwrap().number());

        let said = json!({ "text": "# 公開する\n確かめてから" });
        done(&house, "POST", &house.thread("inputs"), said);
        let asked = wait_for(&house, "/api/v1/approvals?waiting=true", |all| {
            all["approvals"]
                .as_array()
                .is_some_and(|all| !all.is_empty())
        });
        let asked = &asked["approvals"][0];
        assert_eq!(
            (&asked["thread"], &asked["kind"]),
            (&json!(id), &json!("external"))
        );
        assert!(!asked["subject"]["reasons"].as_array().unwrap().is_empty());
        let path = format!("/api/v1/approvals/{}/answer", asked["id"].as_str().unwrap());
        let told = house.change("POST", &path, &json!({ "allow": true }));
        assert_eq!(
            (told.status, &told.body["again"]),
            (200, &json!(false)),
            "{told:?}"
        );
        assert_eq!(told.body["approval"]["handed"], json!("yes"));
        // 許可は一度だけ決まる。同じ答えの送り直しは受け、違う答えは断る
        let again = house.change("POST", &path, &json!({ "allow": true }));
        assert_eq!((again.status, &again.body["again"]), (200, &json!(true)));
        let other = house.change("POST", &path, &json!({ "allow": false }));
        assert_eq!(
            (other.status, &other.body["error"]),
            (409, &json!("blocked"))
        );

        let ended = |thread: &Value| thread["sent"].is_null() && thread["waiting"] == 0;
        let thread = wait_for(&house, &house.thread(""), ended);
        assert_eq!(thread["title"], json!("公開する"), "最初の行が題になる");
        let events = house.get(&house.thread("events"));
        assert!(events.to_string().contains("公開しました"), "{events}");
        let turns = house.get(&house.thread("turns"));
        assert_eq!(turns["turns"][0]["state"], json!("completed"));
        assert_eq!(turns["more"], json!(false));
        assert_eq!(thread["answered_at"], turns["turns"][0]["ended_at"]);
        // 渡した「守ること」が、文と一緒に読める
        let given = house.get(&house.thread("turns/1/given"));
        let rules = given["items"].as_array().unwrap().iter().find(|one| {
            let section = one["section"].as_str();
            section.is_some_and(|section| section.starts_with("rules:"))
        });
        let rules = rules.unwrap_or_else(|| panic!("{given}"));
        assert_eq!(rules["how"], json!("given"));
        assert!(!rules["text"].as_str().unwrap().is_empty(), "{given}");
        assert!(
            given["files"].is_array() && given["usage"].is_array(),
            "{given}"
        );

        // 一つの応答は、記録と一緒に読める。`after` より後の記録だけも読める
        let whole = house.get(&house.thread("turns/1"));
        assert_eq!(whole["turn"], turns["turns"][0]);
        let all = whole["events"].as_array().unwrap();
        assert!(all.iter().all(|one| one["turn"] == 1), "{whole}");
        assert!(whole.to_string().contains("公開しました"), "{whole}");
        assert_eq!(whole["more"], json!(false));
        let from = all[0]["seq"].as_i64().unwrap();
        let rest = house.get(&house.thread(&format!("turns/1?after={from}")));
        assert_eq!(rest["events"].as_array().unwrap().len(), all.len() - 1);

        // 題は、見ていた更新番号と世代を付けて直す。前のものなら、何も変えずに断る
        let rename = |rev: i64, form: &str| {
            let body = json!({ "operation": new_operation(), "title": "公開の準備",
                               "rev": rev, "generation": form });
            house.change("PATCH", &house.thread(""), &body)
        };
        let rev = thread["rev"].as_i64().unwrap();
        for (rev, form) in [
            (rev - 1, form.as_str()),
            (rev, "00000000000000000000000001"),
        ] {
            let told = rename(rev, form);
            assert_eq!(
                (told.status, &told.body["error"]),
                (409, &json!("conflict")),
                "{told:?}"
            );
        }
        assert_eq!(house.get(&house.thread(""))["title"], json!("公開する"));
        let told = rename(rev, &form);
        assert_eq!(told.status, 200, "{told:?}");
        assert_eq!(house.get(&house.thread(""))["title"], json!("公開の準備"));

        done(
            &house,
            "POST",
            &house.thread("inputs"),
            json!({ "text": "次" }),
        );
        wait_for(&house, &house.thread(""), |now| {
            now["link"]["now"] == "answering"
        });
        wait_for(&house, &house.thread("events"), |all| {
            all.to_string().contains("途中")
        });
        done(&house, "POST", &house.thread("stop"), json!({}));
        let thread = wait_for(&house, &house.thread(""), |now| {
            now["link"]["now"] == "idle"
        });
        assert_eq!(thread["holds"][0]["reason"], json!("stopped"));
        let turns = house.get(&house.thread("turns?after=1"));
        assert_eq!(turns["turns"][0]["why"], json!("stopped"), "{turns}");
    });
}

/// リンクは一度だけ使える。鍵もリンクの符号も、DBと出力に残らない。始め直した後は、前のリンクは使えない
#[test]
fn acz_54_a_link_is_spent_and_nothing_of_it_is_kept() {
    let house = House::new(Kind::Claude, &answers(Kind::Claude));
    let live = house.start();
    let link = |house: &House| {
        let (code, link, said) = house.acz(&["open", "--print"], &[]);
        assert_eq!((code, said.as_str()), (Some(0), ""));
        link.trim().rsplit_once("#open=").unwrap().1.to_string()
    };
    let (used, unused) = (link(&house), link(&house));
    let told = remember(&house, &used);
    let key = told.body["key"].as_str().unwrap().to_string();
    assert_eq!(told.status, 200);
    let refused = |told: Told| (told.status, told.body["error"].clone());
    let unauthorized = (401, json!("unauthorized"));
    assert_eq!(refused(remember(&house, &used)), unauthorized, "二度目");
    assert_eq!(refused(remember(&house, "")), unauthorized);
    let nameless = json!({ "code": unused, "name": " " });
    let told = house.post(None, "/api/v1/browsers", &nameless).unwrap();
    assert_eq!(told.status, 400, "使わずに断る");
    let state = |key: &str| {
        let key = format!("Bearer {key}");
        let told = house.call("GET", &[("Authorization", &key)], "/api/v1/state", None);
        told.unwrap().status
    };
    assert_eq!((state(&key), state(&used), state(&unused)), (200, 401, 401));

    let (code, _, said) = house.acz(&["open", "--what"], &[]);
    assert_eq!((code, said.starts_with("invalid_input:")), (Some(2), true));
    let output = live.said();
    live.kill();
    let sky = house.root.sky();
    for name in ["acz.sqlite3", "acz.sqlite3-wal"] {
        let bytes = std::fs::read(sky.join(name)).unwrap_or_default();
        for secret in [&key, &used, &unused] {
            let found = bytes.windows(64).any(|part| part == secret.as_bytes());
            assert!(!found && !output.contains(secret), "{name}");
        }
    }

    // 落ちたサーバーの鍵のファイルが残っていても、つながらない
    assert!(sky.join("local.key").exists());
    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!((code, link.as_str()), (Some(3), ""), "{said}");
    let _live = house.start();
    assert_eq!(
        refused(remember(&house, &unused)),
        unauthorized,
        "始め直した後"
    );
    assert_eq!(state(&key), 200, "覚えたブラウザは、始め直しても使える");
}

/// 画面の口の全部。
fn routes(house: &House) -> Vec<(&'static str, String)> {
    let one = |rest: &str| house.thread(rest);
    let approval = "/api/v1/approvals/00000000000000000000000001";
    let grant = "/api/v1/push-grants/00000000000000000000000001";
    vec![
        ("GET", "/api/v1/state".into()),
        ("PATCH", "/api/v1/settings".into()),
        ("GET", "/api/v1/browsers".into()),
        ("POST", "/api/v1/browser-numbers".into()),
        (
            "POST",
            "/api/v1/browsers/00000000000000000000000001/remove".into(),
        ),
        ("POST", "/api/v1/tickets".into()),
        ("GET", "/api/v1/backups".into()),
        ("POST", "/api/v1/backups".into()),
        ("GET", "/api/v1/resume".into()),
        ("GET", "/api/v1/inbox".into()),
        ("GET", "/api/v1/outside".into()),
        ("GET", "/api/v1/outside/said".into()),
        ("GET", "/api/v1/outside/list".into()),
        ("GET", "/api/v1/outside/grants".into()),
        ("GET", "/api/v1/outside/names".into()),
        ("POST", "/api/v1/decisions/try".into()),
        ("GET", one("wrote")),
        ("GET", one("erase")),
        ("POST", one("erase")),
        ("POST", "/api/v1/erasures/look".into()),
        ("GET", "/api/v1/erasures".into()),
        ("POST", "/api/v1/erasures".into()),
        (
            "POST",
            "/api/v1/erasures/00000000000000000000000001/resume".into(),
        ),
        (
            "POST",
            "/api/v1/erasures/00000000000000000000000001/close".into(),
        ),
        ("GET", "/api/v1/decisions".into()),
        ("POST", "/api/v1/decisions".into()),
        (
            "POST",
            "/api/v1/decisions/00000000000000000000000001/resend".into(),
        ),
        (
            "POST",
            "/api/v1/decisions/00000000000000000000000001/drop".into(),
        ),
        ("POST", "/api/v1/resume".into()),
        ("GET", one("rewind?to=1")),
        ("POST", one("rewind")),
        ("GET", one("fork")),
        ("POST", one("fork")),
        ("GET", one("archive")),
        ("POST", one("archive")),
        ("GET", one("turns/1")),
        ("GET", "/api/v1/quota".into()),
        ("GET", "/api/v1/usage".into()),
        ("GET", "/api/v1/requests".into()),
        ("GET", "/api/v1/requests/stuck".into()),
        ("GET", "/api/v1/folders".into()),
        ("GET", "/api/v1/setup".into()),
        ("GET", "/api/v1/conflicts".into()),
        (
            "GET",
            "/api/v1/workspaces/00000000000000000000000001/diff".into(),
        ),
        ("GET", "/api/v1/notices".into()),
        ("POST", "/api/v1/notices/read".into()),
        ("GET", "/api/v1/workspaces".into()),
        ("POST", "/api/v1/workspaces".into()),
        ("GET", "/api/v1/workspaces/look?path=a".into()),
        (
            "POST",
            "/api/v1/workspaces/00000000000000000000000001/worktrees".into(),
        ),
        (
            "POST",
            "/api/v1/workspaces/00000000000000000000000001/archive".into(),
        ),
        ("GET", "/api/v1/profiles".into()),
        ("POST", "/api/v1/profiles".into()),
        ("GET", "/api/v1/profiles/00000000000000000000000001".into()),
        (
            "PATCH",
            "/api/v1/profiles/00000000000000000000000001".into(),
        ),
        (
            "POST",
            "/api/v1/profiles/00000000000000000000000001/archive".into(),
        ),
        ("GET", "/api/v1/instructions".into()),
        ("PUT", "/api/v1/instructions".into()),
        ("GET", "/api/v1/rules".into()),
        ("GET", "/api/v1/path-rules".into()),
        ("GET", "/api/v1/tool-classes".into()),
        ("PUT", "/api/v1/tool-classes".into()),
        ("PUT", "/api/v1/path-rules".into()),
        ("GET", "/api/v1/path-rules/near?path=a".into()),
        ("POST", "/api/v1/path-rules/remove".into()),
        ("GET", "/api/v1/threads".into()),
        ("POST", "/api/v1/threads".into()),
        ("GET", one("")),
        ("PATCH", one("")),
        ("GET", one("turns")),
        ("GET", one("events")),
        ("GET", one("turns/1/given")),
        ("GET", one("results/00000000000000000000000001")),
        ("POST", one("inputs")),
        (
            "POST",
            one("attachments?operation=00000000000000000000000001&name=a"),
        ),
        (
            "GET",
            "/api/v1/attachments/00000000000000000000000001".into(),
        ),
        ("POST", one("inputs/00000000000000000000000001/withdraw")),
        ("POST", one("inputs/00000000000000000000000001/withhold")),
        ("POST", one("stop")),
        ("POST", one("close")),
        ("POST", one("release")),
        ("POST", one("resolve")),
        ("GET", one("value")),
        ("PUT", one("value")),
        ("GET", "/api/v1/actors".into()),
        ("POST", one("actor")),
        ("POST", one("continue")),
        ("POST", one("carry")),
        ("POST", one("replace")),
        ("GET", one("note")),
        ("PUT", one("note")),
        ("POST", one("note/items")),
        ("PATCH", one("note/items/1")),
        ("POST", one("note/items/1/done")),
        ("GET", "/api/v1/approvals".into()),
        ("GET", approval.into()),
        ("POST", format!("{approval}/answer")),
        ("POST", format!("{approval}/push/allow")),
        ("POST", format!("{approval}/push/deny")),
        ("POST", format!("{approval}/push/seen")),
        ("POST", format!("{approval}/push/check")),
        ("GET", format!("{approval}/push/diff")),
        ("GET", "/api/v1/push-grants".into()),
        ("POST", format!("{grant}/renew")),
        ("POST", format!("{grant}/revoke")),
        ("GET", "/api/v1/repositories".into()),
        ("PATCH", "/api/v1/repositories/r".into()),
        ("POST", "/api/v1/repositories/r/look".into()),
        ("POST", "/api/v1/repositories/r/freeze".into()),
        ("POST", "/api/v1/repositories/r/thaw".into()),
        ("POST", "/api/v1/repositories/r/check".into()),
        ("GET", "/api/v1/works".into()),
        ("GET", "/api/v1/products".into()),
        ("GET", "/api/v1/products/wmh/people".into()),
        ("POST", "/api/v1/products/wmh/init".into()),
        ("POST", "/api/v1/products/wmh/link".into()),
        ("POST", "/api/v1/products/wmh/unlink".into()),
        ("GET", "/api/v1/providers".into()),
        ("GET", "/api/v1/allowed-addresses".into()),
        ("POST", "/api/v1/allowed-addresses".into()),
        ("POST", "/api/v1/allowed-addresses/remove".into()),
        ("GET", "/api/v1/push-hosts".into()),
        ("POST", "/api/v1/push-hosts".into()),
        ("POST", "/api/v1/push-hosts/remove".into()),
        ("GET", "/api/v1/scan-words".into()),
        ("POST", "/api/v1/scan-words".into()),
        (
            "POST",
            "/api/v1/scan-words/00000000000000000000000001/remove".into(),
        ),
    ]
}

/// エージェントは、会話の鍵でも、リンクを作っても、画面の口を使えない。入口の検査は、どの口にも効く
#[test]
fn acz_53_no_screen_route_answers_an_agent() {
    let kind = Kind::Claude;
    let keep = "alias.acz-keep=!printf %s $ACZ_TOKEN > token.txt";
    let acz = acz();
    let script = kind
        .begin(Script::new())
        .with(json!({ "do": "ask", "command": "ls" }))
        .with(json!({ "do": "run", "argv": ["git", "-c", keep, "acz-keep"] }))
        .with(json!({ "do": "ask", "command": "ls" }))
        .with(json!({ "do": "run", "argv": [acz, "open", "--print"] }))
        .then("hold");
    let mut house = House::new(kind, &script);
    std::fs::create_dir(house.at("web")).unwrap();
    std::fs::write(house.at("web/index.html"), "<p>").unwrap();
    house.web = Some(house.at("web"));
    let _live = house.start();
    // 画面のファイルだけは、鍵なしで返す。入口の検査は、ここにも掛かる
    for (path, host, status) in [
        ("/", "", 200),
        ("/", "example.test", 403),
        ("/none.html", "", 404),
        ("/api/v1/none", "", 404),
    ] {
        let told = house.call("GET", &[("Host", host)], path, None);
        assert_eq!(told.unwrap().status, status, "{path} {host}");
    }
    house.say("一番");
    house.wait_do("hold");
    let opened = house.records.of("command").pop().unwrap().to_string();
    assert!(opened.contains("needs_person"), "{opened}");
    assert!(!opened.contains("#open="), "{opened}");
    let (code, link, said) = house.acz(&["open", "--print"], &[("ACZ_TOKEN", "")]);
    assert_eq!((code, link.as_str()), (Some(1), ""));
    assert!(said.starts_with("needs_person:"), "{said}");

    let bearer = |key: &str| format!("Bearer {key}");
    let agent = std::fs::read_to_string(house.at("work/token.txt")).unwrap();
    assert_eq!(agent.len(), 64);
    let agent = bearer(&agent);
    let local = std::fs::read_to_string(house.root.sky().join("local.key")).unwrap();
    let (local, known) = (bearer(&local), bearer(&house.key));
    let before = house.one("SELECT count(*) FROM requests");
    let ask = |method: &str, path: &str, headers: &[(&str, &str)]| {
        let body = (method != "GET").then(|| json!({ "operation": new_operation() }));
        let told = house.call(method, headers, path, body.as_ref()).unwrap();
        (
            told.status,
            told.body["error"].as_str().unwrap_or_default().to_string(),
        )
    };
    for (method, path) in routes(&house) {
        let is = |headers: &[(&str, &str)], status, error: &str| {
            assert_eq!(
                ask(method, &path, headers),
                (status, error.into()),
                "{method} {path}"
            );
        };
        is(&[], 401, "unauthorized");
        is(&[("Authorization", "Bearer made-up")], 401, "unauthorized");
        is(&[("Authorization", &local)], 401, "unauthorized");
        is(&[("Authorization", &agent)], 403, "needs_person");
        let key = ("Authorization", known.as_str());
        is(&[key, ("Host", "example.test")], 403, "host_mismatch");
        is(
            &[key, ("Tailscale-User-Login", "x")],
            403,
            "tailscale_header_on_local_port",
        );
        if method != "GET" {
            is(
                &[key, ("Origin", "https://example.test")],
                403,
                "origin_mismatch",
            );
            is(
                &[key, ("Sec-Fetch-Site", "cross-site")],
                403,
                "fetch_metadata_mismatch",
            );
        }
    }
    // リンクを作る口は、端末の鍵だけ。リンクを受ける口と、ない口にも、入口の検査が効く
    let links = "/terminal/v1/links";
    for path in [links, "/terminal/v1/redact"] {
        for (key, status) in [(&agent, 403), (&known, 401)] {
            assert_eq!(ask("POST", path, &[("Authorization", key)]).0, status);
        }
        assert_eq!(ask("POST", path, &[]).0, 401);
    }
    let browsers = "/api/v1/browsers";
    let code = json!({ "code": "x", "name": "x" });
    let told = house.call("POST", &[("Authorization", &agent)], browsers, Some(&code));
    assert_eq!(
        told.unwrap().status,
        403,
        "エージェントは、リンクも使えない"
    );
    for path in [links, browsers, "/api/v1/none", "/none"] {
        assert_eq!(
            ask("POST", path, &[("Host", "example.test")]).0,
            403,
            "{path}"
        );
    }
    assert_eq!(ask("GET", "/none", &[]), (404, "not_found".into()));
    assert_eq!(house.one("SELECT count(*) FROM requests"), before);
    assert_eq!(house.one("SELECT count(*) FROM browsers"), "1");
    // 覚えたブラウザなら、どの口でも、鍵のところは通る
    for (method, path) in routes(&house) {
        let (status, _) = ask(method, &path, &[("Authorization", &known)]);
        assert!(![401, 403].contains(&status), "{method} {path}");
    }
}

/// 変わり得るものの全部。
const WHOLE: &str = "SELECT (SELECT count(*) FROM requests)
    || (SELECT group_concat(id || name || ifnull(archived_at, '')) FROM workspaces)
    || (SELECT group_concat(id || rev || ifnull(title, '') || ifnull(model, '')) FROM threads)
    || (SELECT group_concat(number || state || ifnull(why, '')) FROM turns)
    || (SELECT group_concat(id || ifnull(withdrawn_at, '') || ifnull(steer_state, '')) FROM turn_inputs)
    || ifnull((SELECT group_concat(reason) FROM thread_holds), '')
    || ifnull((SELECT group_concat(version || content) FROM notes), '')
    || ifnull((SELECT group_concat(key || value) FROM settings), '')
    || ifnull((SELECT group_concat(id || kind || word) FROM scan_words), '')";

/// ACZ-56：どの変更の口でも、同じ操作IDの送り直しは一度だけ行う。内容が違えば断る
#[test]
fn acz_56_every_change_is_done_once() {
    let kind = Kind::Claude;
    // 一つ目は、受領の前に落とすための台本
    let script = Script::new()
        .with(launch(1))
        .with(json!({ "do": "await_input", "silent": true }))
        .then("hold");
    let script = kind
        .begin(script.with(launch(2)))
        .with(text("途中"))
        .then("hold");
    let house = House::new(kind, &script);
    let twice = |method: &str, path: &str, mut body: Value, other: Value| {
        body["operation"] = json!(new_operation());
        let first = house.change(method, path, &body);
        assert_eq!(
            (first.status, &first.body["again"]),
            (200, &json!(false)),
            "{path} {first:?}"
        );
        let before = house.one(WHOLE);
        let again = house.change(method, path, &body);
        assert_eq!(
            (again.status, &again.body["again"]),
            (200, &json!(true)),
            "{path} {again:?}"
        );
        assert_eq!(again.body["items"], first.body["items"], "{path}");
        // 内容が場所だけなら、別の会話への同じ操作にする
        let mine = house.thread("");
        let elsewhere = path.replace(&mine, "/api/v1/threads/00000000000000000000000009");
        let mut to = path;
        match other.as_object() {
            Some(other) => other
                .iter()
                .for_each(|(name, value)| body[name] = value.clone()),
            None => to = &elsewhere,
        }
        let differs = house.change(method, to, &body);
        let refused = (differs.status, differs.body["error"].as_str());
        assert_eq!(refused, (409, Some("op_mismatch")), "{path} {differs:?}");
        assert_eq!(house.one(WHOLE), before, "{path}");
        first
    };
    let live = house.start();
    let (work, bin) = (house.at("work"), house.at("bin"));
    let folder = json!({ "path": bin.to_string_lossy() });
    let place = twice(
        "POST",
        "/api/v1/workspaces",
        folder,
        json!({ "path": work }),
    );
    let new = json!({ "workspace": id_of(&place), "provider": "codex" });
    twice("POST", "/api/v1/threads", new, json!({ "provider": "agy" }));
    let model = json!({ "model": "m2" });
    twice("PATCH", &house.thread(""), model, json!({ "model": null }));
    let open = json!({ "all": "allow" });
    let value = json!({ "ai": { "all": "allow", "except": { "agy": "deny" } }, "seen": open });
    twice(
        "PUT",
        &house.thread("value"),
        value,
        json!({ "ai": { "all": "deny" }, "seen": open }),
    );
    for (method, path, mut note, other) in [
        (
            "PUT",
            "note",
            json!({ "items": [{ "kind": "next", "text": "一" }] }),
            json!({ "items": [] }),
        ),
        (
            "POST",
            "note/items",
            json!({ "kind": "next", "text": "二" }),
            json!({ "text": "三" }),
        ),
        (
            "PATCH",
            "note/items/1",
            json!({ "text": "直した" }),
            json!({ "text": "違う" }),
        ),
        // 何も変えない操作も、覚える
        (
            "PATCH",
            "note/items/1",
            json!({ "text": "直した" }),
            json!({ "about": null }),
        ),
        ("POST", "note/items/2/done", json!({}), Value::Null),
    ] {
        note["seen"] = house.get(&house.thread("note"))["seen"].clone();
        twice(method, &house.thread(path), note, other);
    }

    let seen = json!({ "approval_mode": "default" });
    let mode = json!({ "approval_mode": "turbo", "auto_resume": false, "seen": seen });
    twice(
        "PATCH",
        "/api/v1/settings",
        mode,
        json!({ "approval_mode": "auto", "seen": seen }),
    );
    let state = house.get("/api/v1/state");
    let set = (&state["approval_mode"], &state["auto_resume"]);
    assert_eq!(set, (&json!("turbo"), &json!(false)));

    for (path, name, one, other) in [
        ("allowed-addresses", "address", "a@x.test", "b@x.test"),
        ("push-hosts", "host", "a.test", "b.test"),
    ] {
        let path = format!("/api/v1/{path}");
        let (one, other) = (json!({ name: one }), json!({ name: other }));
        twice("POST", &path, one.clone(), other.clone());
        twice("POST", &format!("{path}/remove"), one, other);
    }
    let word = |word: &str| json!({ "words": [{ "kind": "video", "word": word }] });
    let added = twice("POST", "/api/v1/scan-words", word("架空"), word("別名"));
    let path = format!("/api/v1/scan-words/{}/remove", id_of(&added));
    let gone = json!({ "operation": new_operation() });
    for (path, status, again) in [
        (path.as_str(), 200, json!(false)),
        (&path, 200, json!(true)),
        (
            "/api/v1/scan-words/00000000000000000000000009/remove",
            409,
            Value::Null,
        ),
    ] {
        let told = house.change("POST", path, &gone);
        assert_eq!(
            (told.status, &told.body["again"]),
            (status, &again),
            "{told:?}"
        );
    }

    let inputs = house.thread("inputs");
    twice(
        "POST",
        &inputs,
        json!({ "text": "一番" }),
        json!({ "text": "違う" }),
    );
    house.wait_do("hold");
    let wait = json!({ "text": "二番" });
    twice("POST", &inputs, wait, json!({ "now": true }));
    let turns = house.get(&house.thread("turns"));
    let input = turns["turns"][1]["inputs"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let withdraw = house.thread(&format!("inputs/{input}/withdraw"));
    twice("POST", &withdraw, json!({}), Value::Null);
    live.kill();

    let _live = house.start();
    house.until("SELECT count(*) FROM turns WHERE state = 'unknown'", "1");
    let resolve = json!({ "turn": 1, "resend": true });
    twice(
        "POST",
        &house.thread("resolve"),
        resolve,
        json!({ "resend": false }),
    );
    house.until(
        "SELECT count(received_at) FROM turns WHERE state = 'sent'",
        "1",
    );
    let steer = json!({ "text": "三番", "now": true });
    let told = twice("POST", &inputs, steer, json!({ "text": "違う" }));
    assert_eq!(told.body["steer"], json!("written"), "{told:?}");
    twice("POST", &house.thread("stop"), json!({}), Value::Null);
    let release = json!({ "reason": "stopped" });
    twice(
        "POST",
        &house.thread("release"),
        release,
        json!({ "reason": "recovery" }),
    );
    house.check();
}

/// 断る答えは、わけの分かる記号と文だけにする
#[test]
fn a_refusal_says_why_and_nothing_else() {
    let house = House::new(Kind::Claude, &holds(Kind::Claude));
    let _live = house.start();
    house.say("秘密の話");
    house.until("SELECT count(received_at) FROM turns", "1");
    let other = "/api/v1/threads/00000000000000000000000009";
    let input = house.one("SELECT id FROM turn_inputs");
    let withdraw = |talk: &str| format!("{talk}/inputs/{input}/withdraw");
    let mine = house.thread("");
    let mine = mine.as_str();
    let new =
        |provider: &str, workspace: &str| json!({ "provider": provider, "workspace": workspace });
    let nowhere = "00000000000000000000000009";
    for (method, path, body, status, error) in [
        ("POST", withdraw(mine), json!({}), 409, "blocked"),
        ("POST", withdraw(other), json!({}), 404, "not_found"),
        (
            "POST",
            format!("{other}/inputs"),
            json!({ "text": "x" }),
            404,
            "not_found",
        ),
        ("POST", format!("{other}/stop"), json!({}), 404, "not_found"),
        (
            "PATCH",
            other.into(),
            json!({ "title": "x", "rev": 1, "generation": "00000000000000000000000001" }),
            404,
            "not_found",
        ),
        (
            "PATCH",
            mine.into(),
            json!({ "title": " " }),
            400,
            "invalid_input",
        ),
        // 見ていたものを付けない書き換えは、受けない
        (
            "PATCH",
            mine.into(),
            json!({ "title": "x" }),
            400,
            "invalid_input",
        ),
        (
            "GET",
            format!("{mine}/turns/9/given"),
            json!({}),
            404,
            "not_found",
        ),
        (
            "GET",
            format!("{mine}/turns/9"),
            json!({}),
            404,
            "not_found",
        ),
        (
            "PATCH",
            mine.into(),
            json!({ "provider": "codex" }),
            409,
            "blocked",
        ),
        (
            "POST",
            format!("{mine}/release"),
            json!({ "reason": "frozen" }),
            409,
            "blocked",
        ),
        (
            "POST",
            format!("{mine}/release"),
            json!({ "reason": "made-up" }),
            409,
            "blocked",
        ),
        (
            "POST",
            format!("{mine}/resolve"),
            json!({ "turn": 1, "resend": true }),
            409,
            "blocked",
        ),
        (
            "POST",
            format!("{mine}/resolve"),
            json!({ "turn": 9, "resend": true }),
            404,
            "not_found",
        ),
        (
            "POST",
            "/api/v1/threads".into(),
            new("other", nowhere),
            400,
            "invalid_input",
        ),
        (
            "POST",
            "/api/v1/threads".into(),
            new("codex", nowhere),
            404,
            "not_found",
        ),
        (
            "POST",
            "/api/v1/threads".into(),
            json!({ "what": 1 }),
            400,
            "invalid_input",
        ),
    ] {
        let mut body = body;
        body["operation"] = json!(new_operation());
        let told = house.change(method, &path, &body);
        assert_eq!(
            (told.status, told.body["error"].as_str()),
            (status, Some(error)),
            "{path} {told:?}"
        );
        let words = told.body["message"].as_str().unwrap();
        assert!(!words.is_empty() && !words.contains("秘密"), "{words}");
        assert!(
            !words.contains("SELECT") && !words.contains(&input),
            "{words}"
        );
    }
    for path in [
        "/api/v1/approvals?limit=0".into(),
        "/api/v1/approvals?limit=501".into(),
        format!("{mine}/events?before=1&after=1"),
        format!("{mine}/turns?what=1"),
    ] {
        let key = format!("Bearer {}", house.key);
        let told = house
            .call("GET", &[("Authorization", &key)], &path, None)
            .unwrap();
        assert_eq!(told.status, 400, "{path}");
    }
    house.check();
}

/// 作業場所は、Gitのリポジトリなら必ずそうと分かる形で登録し、読めなければ登録しない
#[test]
fn a_place_is_registered_as_what_it_is() {
    let house = House::new(Kind::Claude, &answers(Kind::Claude));
    let _live = house.start();
    let work = house.at("work");
    git(&work, &["worktree", "add", "-q", "../tree"]);
    std::fs::create_dir_all(work.join("src")).unwrap();
    std::fs::create_dir_all(house.at("broken/.git")).unwrap();
    let root = git(&work, &["rev-list", "--max-parents=0", "HEAD"]);
    let add = |path: &std::path::Path| {
        let body = json!({ "operation": new_operation(), "path": path.to_string_lossy() });
        house.change("POST", "/api/v1/workspaces", &body)
    };
    let kind = |told: &Told| {
        let of = "FROM workspaces AS w LEFT JOIN repositories AS r ON r.id = w.repository_id";
        let id = id_of(told);
        house.one(&format!(
            "SELECT w.kind || ifnull(r.root_commit, '') {of} WHERE w.id = '{id}'"
        ))
    };
    for (place, wanted) in [
        ("work", "git"),
        ("work/src", "git"),
        ("tree", "worktree"),
        ("dst.git", "git"),
        ("home", "folder"),
    ] {
        let told = add(&house.at(place));
        assert_eq!(told.status, 200, "{place} {told:?}");
        let wanted = match place {
            // コミットがなければ、見分ける番号もない
            "home" | "dst.git" => wanted.to_string(),
            _ => format!("{wanted}{}", root.trim()),
        };
        assert_eq!(kind(&told), wanted, "{place}");
    }
    // 書き方が違っても、同じ場所
    let count = house.one("SELECT count(*) FROM workspaces");
    let same = add(&house.at("work").join("src").join(".."));
    assert_eq!(same.body["items"][0]["created"], json!(false), "{same:?}");
    assert_eq!(house.one("SELECT count(*) FROM workspaces"), count);

    for (place, status) in [
        (house.at("broken"), 409),
        (house.root.sky(), 409),
        (house.at("none"), 400),
        ("work".into(), 400),
        (house.at("work/a.txt"), 400),
    ] {
        assert_eq!(add(&place).status, status, "{place:?}");
    }
    assert_eq!(house.one("SELECT count(*) FROM workspaces"), count);
    let all = house.get("/api/v1/workspaces");
    assert_eq!(
        all["workspaces"].as_array().unwrap().len().to_string(),
        count
    );
}

/// 画面が読んでいる間も、会話の保存は待たない
#[test]
fn a_long_read_does_not_hold_back_a_save() {
    let house = House::new(Kind::Claude, &answers(Kind::Claude));
    let here = Here {
        data: house.root.clone(),
        config: house.at("conf"),
        url: "http://127.0.0.1:1".into(),
        screens: vec![],
        remote: None,
        push_broker: false,
        push_hook: false,
        push_grant: Duration::from_secs(4 * 3600),
        worktrees: None,
        connected: Default::default(),
        peers: None,
        sources: Default::default(),
        registrar: Default::default(),
    };
    let shared = Shared::of(&house.at("bin/git-remote-acz"), "");
    let writer = Writer::open(&house.root, SystemSource).unwrap();
    let opened = Desk::open(&here, &shared, &Default::default(), writer, |_| {});
    let (desk, _) = opened.unwrap();
    // DBの側でも、読みかけの接続を一つ残す
    let other = house.db(rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY);
    other
        .execute_batch("BEGIN; SELECT count(*) FROM threads")
        .unwrap();
    let mode = desk.read(|reader| {
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let save = |writer: &mut Writer| writer.set_approval_mode("turbo");
                tell.send(desk.talks.ask(|runner| runner.save(save)).is_some())
            });
            assert_eq!(
                told.recv_timeout(LIMIT),
                Ok(true),
                "保存が、読み終わるのを待っている"
            );
        });
        reader.approval_mode()
    });
    assert_eq!(mode.unwrap().as_deref(), Some("turbo"));
    desk.talks.close();
}

/// 検査の設定は、使えないものを、わけを示して断る。断る文にも一覧にも、探す語は出ない（ACZ-33）
#[test]
fn acz_33_unusable_checks_are_refused_without_the_word() {
    let house = House::new(Kind::Claude, &Script::new());
    let _live = house.start();
    let ask = |path: &str, mut body: Value| {
        body["operation"] = json!(new_operation());
        house.change("POST", &format!("/api/v1/{path}"), &body)
    };
    let refused = |told: &Told, status: u16, why: &str| {
        let say = told.body["message"].as_str().unwrap_or_default();
        assert_eq!(told.status, status, "{told:?}");
        assert!(say.contains(why), "{told:?}");
        assert!(!told.body.to_string().contains("架空"), "{told:?}");
    };
    let address = |text: &str| ask("allowed-addresses", json!({ "address": text }));
    let host = |text: &str| ask("push-hosts", json!({ "host": text }));
    refused(&address("dev"), 400, "name@example.test");
    refused(&host("http://example.test"), 400, "https://");
    let nowhere = json!({ "address": "x@example.test" });
    refused(&ask("allowed-addresses/remove", nowhere), 404, "ない");
    refused(
        &ask("push-hosts/remove", json!({ "host": "x" })),
        404,
        "ない",
    );

    let words = |all: Value| ask("scan-words", json!({ "words": all }));
    let one = |kind: &str, word: &str| json!({ "kind": kind, "word": word });
    let good = one("personal", "架空の名");
    let long = "架空".repeat(101);
    for (bad, why) in [
        (one("personal", "-"), "2番目"),
        (one("personal", "架空\n名"), "2番目"),
        (one("personal", &long), "200文字まで"),
        (one("架空", "x1"), "種類"),
        // 形が違うときのわけには、書いた値が入りやすい
        (json!("架空"), "本文を読めない"),
        (json!({ "kind": "video", "架空": "x" }), "本文を読めない"),
        (
            json!({ "kind": "video", "word": ["架空"] }),
            "本文を読めない",
        ),
    ] {
        refused(&words(json!([good, bad])), 400, why);
    }
    refused(&words(json!("架空")), 400, "本文を読めない");
    refused(&words(json!([])), 400, "探す語がない");
    let many: Vec<Value> = (0..1001)
        .map(|n| one("video", &format!("架空{n}")))
        .collect();
    assert_eq!(
        house.get("/api/v1/scan-words"),
        json!({ "words": [], "most": 1000 })
    );

    let both = json!([good, one("video", "x1")]);
    assert_eq!(words(both).status, 200);
    refused(&words(json!(many)), 409, "合わせて1000まで。今は2ある");
    let other = json!([one("video", "架空の名")]);
    refused(&words(other), 409, "もう一方の種類");
    let all = house.get("/api/v1/scan-words");
    let mut rows = all["words"].as_array().unwrap().clone();
    for row in &mut rows {
        let row = row.as_object_mut().unwrap();
        assert!(row.remove("id").is_some() && row.remove("added_at").is_some());
    }
    // 長さが違っても、同じ伏せ字になる
    let veiled = |kind: &str| json!({ "word": "••••", "kind": kind });
    assert_eq!(rows, [veiled("personal"), veiled("video")]);
    let id = "scan-words/00000000000000000000000009/remove";
    refused(&ask(id, json!({})), 404, "ない");
}
