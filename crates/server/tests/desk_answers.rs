//! 許可の答え、題、起動できないとき、開く口。本物のサーバーを、画面の口だけで動かす。

mod common;

use std::net::TcpStream;
use std::time::Duration;

use acz_fake_provider::harness::Script;
use acz_rules::ThreadId;
use serde_json::{Value, json};

use common::live::*;

/// 初めの承認モードでは尋ね、緩いモードでは尋ねないコマンド。
const RISKY: &str = "rm -rf build";
const WAITING: &str = "SELECT count(*) FROM approvals WHERE state = 'waiting'";

/// 尋ねて、許されたら動かす。
fn asks(script: Script, command: &str) -> Script {
    script
        .with(json!({ "do": "ask", "command": command }))
        .with(json!({ "do": "run", "argv": ["git", "--version"] }))
}

/// 答えを待っている、ただ一つの許可の口。
#[track_caller]
fn asked(house: &House) -> String {
    house.until(WAITING, "1");
    let id = house.one("SELECT id FROM approvals WHERE state = 'waiting'");
    format!("/api/v1/approvals/{id}/answer")
}

fn set(house: &House, what: Value) {
    let mut body = what;
    body["operation"] = json!(new_operation());
    let state = house.get("/api/v1/state");
    body["seen"] =
        json!({ "approval_mode": state["approval_mode"], "pass_names": state["pass_names"] });
    let told = house.change("PATCH", "/api/v1/settings", &body);
    assert_eq!(told.status, 200, "{told:?}");
}

/// 形の違う答えでは、待ったまま。断ると、道具は動かず、言葉がCLIに届く。CodexとagyのCLIには言葉を渡す欄がないので、
/// 次の入力に添える。どのプロバイダでも、一度だけ届く
#[test]
fn a_denial_reaches_the_cli_with_its_words() {
    each(|kind| {
        let script = asks(kind.begin(Script::new()), ASKED).then("complete");
        let script = (0..2).fold(script, |script, _| kind.begin(script).then("complete"));
        let house = House::new(kind, &script);
        let _live = house.start();
        house.say("一番");
        let to = asked(&house);
        for wrong in [
            json!({}),
            json!("allow"),
            json!({ "allow": "yes" }),
            json!({ "allow": true, "more": 1 }),
        ] {
            assert_eq!(house.change("POST", &to, &wrong).status, 400, "{wrong}");
        }
        assert_eq!(house.one(WAITING), "1", "{kind:?}");
        let deny = json!({ "allow": false, "text": "今は公開しない" });
        assert_eq!(house.change("POST", &to, &deny).status, 200);
        house.until(STATES, "completed");
        assert_eq!(house.records.of("command").len(), 0, "{kind:?}");
        // CodexとagyのCLIには、断る答えに言葉を渡す欄がない
        let words = usize::from(kind == Kind::Claude);
        assert_eq!(house.arrivals("今は公開しない"), words, "{kind:?}");

        for (next, states) in [
            ("二番", "completed completed"),
            ("三番", "completed completed completed"),
        ] {
            house.say(next);
            house.until(STATES, states);
            assert_eq!(house.arrivals("今は公開しない"), 1, "{kind:?} {next}");
        }
        house.check();
    });
}

/// 許すのと断るのが同時でも、効くのは一つだけで、CLIはそのとおりに動く
#[test]
fn only_one_of_the_answers_given_at_once_takes_effect() {
    const ROUNDS: usize = 6;
    let kind = Kind::Claude;
    let script = (0..ROUNDS).fold(kind.begin(Script::new()), |script, _| asks(script, ASKED));
    let house = House::new(kind, &script.then("complete"));
    let _live = house.start();
    house.say("一番");
    let mut allowed = 0;
    for round in 0..ROUNDS {
        let to = asked(&house);
        let told: Vec<(bool, Told)> = std::thread::scope(|scope| {
            let press = |allow: bool| {
                let (house, to) = (&house, &to);
                scope.spawn(move || {
                    let body = json!({ "allow": allow });
                    (allow, house.change("POST", to, &body))
                })
            };
            let each = [round % 2 == 0, round % 2 == 1].map(press);
            each.map(|one| one.join().unwrap()).into()
        });
        let won: Vec<bool> = told
            .iter()
            .filter(|(_, told)| told.status == 200)
            .map(|(allow, _)| *allow)
            .collect();
        assert_eq!(won.len(), 1, "{round} {told:?}");
        assert!(told.iter().any(|(_, told)| told.status == 409), "{told:?}");
        allowed += usize::from(won[0]);
        let decided = "SELECT count(*) FROM approvals WHERE state = 'allowed'";
        assert_eq!(house.one(decided), allowed.to_string(), "{round}");
    }
    house.until(STATES, "completed");
    assert_eq!(house.records.of("command").len(), allowed);
}

/// 作業フォルダの中に書くのは尋ねず、外に書くのは尋ねて、許されるまで書かない
#[test]
fn a_file_outside_the_place_is_written_only_when_allowed() {
    each(|kind| {
        let writes = |script: Script, path: &str| {
            script
                .with(json!({ "do": "ask", "path": path }))
                .with(json!({ "do": "run", "argv": ["git", "--version"] }))
        };
        let script = writes(kind.begin(Script::new()), "src/inside.txt");
        let script = writes(script, "../elsewhere/a.txt").then("complete");
        let house = House::new(kind, &script);
        let _live = house.start();
        house.say("一番");
        let to = asked(&house);
        assert_eq!(house.records.of("command").len(), 1, "{kind:?}");
        let subject = house.one("SELECT subject FROM approvals");
        let subject: Value = serde_json::from_str(&subject).unwrap();
        assert_eq!(subject["act"]["do"], "write", "{kind:?} {subject}");
        let path = subject["act"]["path"].as_str().unwrap();
        assert!(path.contains("elsewhere"), "{kind:?} {subject}");
        assert_ne!(subject["reasons"], json!([]), "{kind:?}");
        let allow = json!({ "allow": true });
        assert_eq!(house.change("POST", &to, &allow).status, 200);
        house.until(STATES, "completed");
        assert_eq!(house.records.of("command").len(), 2, "{kind:?}");
    });
}

/// モードを緩めても、もう尋ねているものは、利用者の答えを待つ。次からは尋ねない
#[test]
fn a_looser_mode_leaves_what_was_already_asked() {
    each(|kind| {
        for mode in ["turbo", "full_access"] {
            let script = asks(asks(kind.begin(Script::new()), RISKY), RISKY);
            let house = House::new(kind, &script.then("complete"));
            let _live = house.start();
            house.say("一番");
            let to = asked(&house);
            set(&house, json!({ "approval_mode": mode }));
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(house.one(WAITING), "1", "{kind:?} {mode}");
            assert_eq!(house.records.of("command").len(), 0, "{kind:?} {mode}");
            let allow = json!({ "allow": true });
            assert_eq!(house.change("POST", &to, &allow).status, 200);
            house.until(STATES, "completed");
            assert_eq!(house.records.of("command").len(), 2, "{kind:?} {mode}");
            let all = "SELECT count(*) FROM approvals";
            assert_eq!(house.one(all), "1", "{kind:?} {mode}");
        }
    });
}

/// Codexの囲いから書けるのは、作業フォルダのほかは、その会話の一時フォルダだけ
#[test]
fn codex_may_write_only_to_the_talks_own_scratch() {
    let kind = Kind::Codex;
    let script = kind.begin(Script::new()).then("complete");
    let house = House::new(kind, &kind.begin(script).then("complete"));
    let _live = house.start();
    house.say("一番");
    house.until(STATES, "completed");
    house.say("二番");
    house.until(STATES, "completed completed");
    let who = acz_store::Ulid::from_number(house.who.0).to_string();
    let scratch = house.root.sky().join("scratch").join(who);
    let started = house.records.of("start");
    let args = started.last().unwrap()["args"].clone();
    let args: Vec<&str> = args
        .as_array()
        .unwrap()
        .iter()
        .flat_map(Value::as_str)
        .collect();
    let of = |name: &str| -> Vec<String> {
        let name = format!("sandbox_workspace_write.{name}=");
        let mine = args.iter().filter_map(|arg| arg.strip_prefix(&name));
        mine.map(String::from).collect()
    };
    assert_eq!(of("writable_roots"), [json!([scratch]).to_string()]);
    assert_eq!(of("network_access"), ["false"]);
}

/// 口を開くのは、設定に書いたものだけ。CORSの問い合わせは断る。ほかのサイトからは、画面を開くことだけができる
#[test]
fn only_the_written_ports_are_open_and_only_for_the_screen() {
    let script = Script::new();
    let house = House::new(Kind::Claude, &script);
    let _live = house.start();
    assert_eq!(house.get("/api/v1/state")["remote"], Value::Null);
    let to = ("127.0.0.1", house.remote_port() as u16);
    assert!(TcpStream::connect(to).is_err(), "書いていない口");

    let settings = "[remote]\nport = REMOTE_PORT\norigin = 'https://zeus.example.test:8443'\n\
                    allowed_logins = ['dev@example.test']\n";
    let mut house = House::with(Kind::Claude, &script, settings);
    std::fs::create_dir(house.at("web")).unwrap();
    std::fs::write(house.at("web/index.html"), "<p>").unwrap();
    house.web = Some(house.at("web"));
    let live = house.start();
    live.until_said("Tailscaleの口: ", 1);
    let known = format!("Bearer {}", house.key);
    let remote = [
        ("Host", "zeus.example.test:8443"),
        ("Tailscale-User-Login", "dev@example.test"),
        ("Authorization", &known),
    ];
    let ask = |port: u32, method: &str, path: &str, more: &[(&str, &str)]| {
        let mine = if port == house.port() {
            &remote[2..]
        } else {
            &remote[..]
        };
        let told = call_at(port, method, &[mine, more].concat(), path, None).unwrap();
        let error = told.body["error"].as_str().unwrap_or_default().to_string();
        (told.status, error)
    };
    let cors = [
        ("Origin", "https://example.test"),
        ("Access-Control-Request-Method", "POST"),
    ];
    for port in [house.port(), house.remote_port()] {
        for path in ["/", "/api/v1/threads"] {
            let told = ask(port, "OPTIONS", path, &cors);
            assert_eq!(told, (403, "cors_disabled".into()), "{port} {path}");
        }
    }
    let from = |site, mode, to| {
        let site = ("Sec-Fetch-Site", site);
        [site, ("Sec-Fetch-Mode", mode), ("Sec-Fetch-Dest", to)]
    };
    let remote = |path: &str, from: [(&str, &str); 3]| ask(house.remote_port(), "GET", path, &from);
    for site in ["cross-site", "same-site"] {
        let told = remote("/", from(site, "navigate", "document"));
        assert_eq!(told, (200, String::new()), "{site}");
        let away = (403, "fetch_metadata_mismatch".to_string());
        let framed = from(site, "navigate", "iframe");
        assert_eq!(remote("/", framed), away, "{site}");
        for how in [
            from(site, "navigate", "document"),
            from(site, "cors", "empty"),
        ] {
            assert_eq!(remote("/api/v1/threads", how), away, "{site} {how:?}");
        }
    }
}

/// Tailscaleの口は、書き方が違えば開かず、どの項目かを示す
#[test]
fn wrong_remote_settings_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let read = |origin: &str, logins: &str, port: u16| {
        let text = format!(
            "port = 4420\n[remote]\nport = {port}\norigin = '{origin}'\nallowed_logins = [{logins}]\n"
        );
        std::fs::write(dir.path().join("acz.toml"), text).unwrap();
        acz_store::settings(dir.path()).map_err(|why| why.to_string())
    };
    let (good, login) = ("https://zeus.example.test:8443", "'dev@example.test'");
    let remote = read(good, login, 4421).unwrap().remote.unwrap();
    assert_eq!((remote.port, remote.origin.as_str()), (4421, good));
    for origin in [
        "http://zeus.example.test:8443",
        "https://",
        "https://zeus.example.test/",
        "https://x@zeus.example.test",
        "https://Zeus.example.test",
    ] {
        let why = read(origin, login, 4421).unwrap_err();
        assert!(why.contains("remote.origin"), "{origin}: {why}");
    }
    let twice = format!("{login}, 'Dev@example.test'");
    for logins in ["", "''", "' dev@example.test'", twice.as_str()] {
        let why = read(good, logins, 4421).unwrap_err();
        assert!(why.contains("remote.allowed_logins"), "{logins}: {why}");
    }
    let why = read(good, login, 4420).unwrap_err();
    assert!(why.contains("remote.port"), "{why}");
}

/// CLIがなければ「起動できない」で止まり、入力は残る。入れてから、利用者が外すと続く
#[test]
fn without_its_cli_a_talk_stops_and_keeps_its_input() {
    each(|kind| {
        let script = kind.begin(Script::new()).then("complete");
        let house = House::new(kind, &script);
        let rest = house.at("conf/rest.toml");
        let good = std::fs::read_to_string(&rest).unwrap();
        let name = format!("{} = '", kind.name());
        let none = format!("{name}{}", house.at("none").display());
        let (before, after) = good.split_once(&name).unwrap();
        let after = after.split_once('\'').unwrap().1;
        std::fs::write(&rest, format!("{before}{none}'{after}")).unwrap();
        let live = house.start();
        house.say("一番");
        let holds = "SELECT group_concat(reason) FROM thread_holds";
        house.until(holds, "cannot_start");
        assert_eq!(house.one(STATES), "waiting", "{kind:?}");
        let told = "SELECT group_concat(kind) FROM notifications";
        assert_eq!(house.one(told), "cannot_start", "{kind:?}");
        live.kill();

        std::fs::write(&rest, good).unwrap();
        let _live = house.start();
        let release = json!({ "operation": new_operation(), "reason": "cannot_start" });
        let told = house.change("POST", &house.thread("release"), &release);
        assert_eq!(told.status, 200, "{told:?}");
        house.until(STATES, "completed");
        house.check();
    });
}

/// 題を直すときに付ける、今の更新番号と世代。
fn seen(house: &House) -> (Value, Value) {
    let rev = house.get(&house.thread(""))["rev"].clone();
    (rev, house.get("/api/v1/state")["generation"].clone())
}

/// 手で付けた題は、最初の発言でも変わらない。付けられない題は断る
#[test]
fn a_title_given_by_hand_stays() {
    let kind = Kind::Claude;
    let mut house = House::new(kind, &kind.begin(Script::new()).then("complete"));
    let _live = house.start();
    let (rev, form) = seen(&house);
    let name = |house: &House, what: Value| {
        let mut body = what;
        body["operation"] = json!(new_operation());
        (body["rev"], body["generation"]) = (rev.clone(), form.clone());
        house.change("PATCH", &house.thread(""), &body).status
    };
    assert_eq!(name(&house, json!({ "title": "  手で付けた題  " })), 200);
    house.say("最初の発言");
    house.until(STATES, "completed");
    for wrong in ["", "   ", "一\n二", &"a".repeat(201)] {
        assert_eq!(name(&house, json!({ "title": wrong })), 400, "{wrong:?}");
    }
    let unknown = json!({ "title": "x", "path": "y" });
    assert_eq!(name(&house, unknown), 400);
    assert_eq!(house.get(&house.thread(""))["title"], "手で付けた題");
    let all = house.get("/api/v1/threads");
    assert_eq!(all["threads"][0]["title"], "手で付けた題");
    // 束縛し直すと、サーバーより先にフォルダを捨てる
    house.who = ThreadId(1);
    assert_eq!(name(&house, json!({ "title": "x" })), 404);
}

/// 作るときに付けた題も、発言で変わらない。空なら、付けていないのと同じ
#[test]
fn a_talk_is_made_with_or_without_a_title() {
    let kind = Kind::Claude;
    let mut house = House::new(kind, &kind.begin(Script::new()).then("complete"));
    let _live = house.start();
    let place = house.get("/api/v1/workspaces")["workspaces"][0]["id"].clone();
    let make = |house: &House, title: &str| {
        let body = json!({ "operation": new_operation(), "workspace": place,
                           "provider": "claude", "title": title });
        house.change("POST", "/api/v1/threads", &body)
    };
    assert_eq!(make(&house, &"a".repeat(201)).status, 400);
    for (title, shown) in [("決めた題", "決めた題"), ("  ", "最初の発言")] {
        let told = make(&house, title);
        assert_eq!(told.status, 200, "{told:?}");
        let id = told.body["items"][0]["ref"].as_str().unwrap();
        let id: acz_store::Ulid = id.rsplit('/').next().unwrap().parse().unwrap();
        house.who = ThreadId(id.number());
        house.say("最初の発言");
        house.until("SELECT count(*) FROM turns WHERE state <> 'completed'", "0");
        assert_eq!(house.get(&house.thread(""))["title"], shown);
    }
}

/// 保管した会話は、読めるが、入力も変更も受けない
#[test]
fn an_archived_talk_can_only_be_read() {
    let kind = Kind::Claude;
    let house = House::new(kind, &kind.begin(Script::new()).then("complete"));
    let _live = house.start();
    house.say("一番");
    house.until(STATES, "completed");
    house.sql("UPDATE threads SET archived_at = '2026-01-01T00:00:00.000Z'");
    let (rev, form) = seen(&house);
    let title = json!({ "title": "x", "rev": rev, "generation": form });
    for (method, path, mut body) in [
        ("POST", house.thread("inputs"), json!({ "text": "二番" })),
        ("PATCH", house.thread(""), title),
    ] {
        body["operation"] = json!(new_operation());
        let told = house.change(method, &path, &body);
        let told = (told.status, told.body["error"].as_str());
        assert_eq!(told, (409, Some("blocked")), "{path}");
    }
    let all = house.get("/api/v1/threads");
    assert!(all["threads"][0]["archived_at"].is_string());
    let turns = house.get(&house.thread("turns"));
    assert_eq!(turns["turns"].as_array().unwrap().len(), 1);
}
