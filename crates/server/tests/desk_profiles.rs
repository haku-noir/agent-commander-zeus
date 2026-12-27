//! Profile、共通の指示、「守ること」（7章、8章）。本物のサーバーと、偽のCLIで確かめる。

mod common;

use acz_fake_provider::harness::Script;
use acz_rules::ThreadId;
use acz_store::Ulid;
use serde_json::{Value, json};

use common::live::*;

/// 一回の起動で、`n` 回答える。
fn answers(kind: Kind, n: usize) -> Script {
    (0..n).fold(Script::new(), |script, _| {
        kind.begin(script).with(text("返事")).then("complete")
    })
}

#[track_caller]
fn done(house: &House, method: &str, path: &str, mut body: Value) -> Value {
    body["operation"] = json!(new_operation());
    let told = house.change(method, path, &body);
    assert_eq!(told.status, 200, "{path} {told:?}");
    told.body
}

/// 断られた記号。
#[track_caller]
fn refused(house: &House, method: &str, path: &str, mut body: Value) -> (u16, String) {
    body["operation"] = json!(new_operation());
    let told = house.change(method, path, &body);
    let error = told.body["error"].as_str().unwrap_or_default();
    (told.status, error.into())
}

fn made(done: &Value) -> String {
    let reference = done["items"][0]["ref"].as_str().unwrap();
    reference.rsplit('/').next().unwrap().into()
}

/// DBの世代
fn form(house: &House) -> Value {
    house.get("/api/v1/state")["generation"].clone()
}

/// 会話のProfileを、書いたところだけ直す。
#[track_caller]
fn edit(house: &House, mut change: Value) -> Value {
    let path = format!("/api/v1/profiles/{}", profile(house));
    change["rev"] = house.get(&path)["rev"].clone();
    change["generation"] = form(house);
    done(house, "PATCH", &path, change)
}

fn profile(house: &House) -> String {
    house.get(&house.thread(""))["profile"]
        .as_str()
        .unwrap()
        .into()
}

/// 入力し、`n` 回目の応答が終わるのを待つ。
#[track_caller]
fn talk(house: &House, words: &str, n: usize) {
    house.say(words);
    let ended = "SELECT count(*) FROM turns WHERE state = 'completed'";
    house.until(ended, &n.to_string());
}

/// 偽のCLIが受けた入力のうち、`words` を含む行。
#[track_caller]
fn heard(house: &House, words: &str) -> String {
    let all = house.records.of("stdin");
    let mut all = all.iter().map(Value::to_string);
    all.find(|line| line.contains(words))
        .unwrap_or_else(|| panic!("{words} が届いていない"))
}

const NEWS: &str = "守ることが変わった";

/// 新しいデータには、初めの4つと、全体の指示が入る。選ばなければディレクターになり、指示は会話の初めに一度だけ渡る
#[test]
fn new_data_begins_with_four_roles() {
    each(|kind| {
        let mut house = House::empty(kind, &answers(kind, 3), "");
        let data = house.root.path().to_string_lossy().into_owned();
        let (made_it, said) = house
            .spawn_with(&["--create", "--data", &data], &[])
            .ended();
        assert!(made_it.success(), "{said}");
        let live = house.start();
        let (_, link, _) = house.acz(&["open", "--print"], &[]);
        let code = link.trim().rsplit_once("#open=").unwrap().1;
        let body = json!({ "code": code, "name": "試験の画面" });
        let told = house.post(None, "/api/v1/browsers", &body).unwrap();
        house.key = told.body["key"].as_str().unwrap().into();

        let all = house.get("/api/v1/profiles");
        let all = all["profiles"].as_array().unwrap();
        let names: Vec<_> = all
            .iter()
            .map(|one| one["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["ディレクター", "リード", "実装担当", "確認担当"]);
        assert_eq!(all[3]["permissions"], json!({ "contact": ["starter"] }));

        let place = json!({ "path": house.at("work").to_string_lossy() });
        let place = made(&done(&house, "POST", "/api/v1/workspaces", place));
        let nothing = json!({ "workspace": place });
        assert_eq!(
            refused(&house, "POST", "/api/v1/threads", nothing),
            (409, "blocked".into()),
            "Profileにも、プロバイダを書いていない"
        );
        let new = json!({ "workspace": place, "provider": kind.name() });
        let id = made(&done(&house, "POST", "/api/v1/threads", new));
        house.who = ThreadId(id.parse::<Ulid>().unwrap().number());
        assert_eq!(profile(&house), all[0]["id"]);

        talk(&house, "一番", 1);
        talk(&house, "二番", 2);
        for turn in house.records.of("turn") {
            let told = turn["instructions"].as_str().unwrap();
            for words in [
                "あなたはディレクター",
                "小さなコミットのたびには",
                "ACZ_SCRATCH_DIR",
            ] {
                assert_eq!(told.matches(words).count(), 1, "{words}: {told}");
            }
            assert!(!told.contains("kbp match"), "KBPにつないでいない");
            // 一時フォルダは、この会話だけの、実際の場所を伝える
            let scratch = house.root.sky().join("scratch").join(&id);
            let scratch = scratch.to_string_lossy();
            assert!(told.contains(&format!("`{scratch}`")), "{scratch}: {told}");
        }
        for words in ["一番", "二番"] {
            assert!(!heard(&house, words).contains("守ること"));
        }
        // 会話に使った版と、指示欄に入れた版が残る
        assert_eq!(
            house.one("SELECT group_concat(profile_version) FROM turns"),
            "1,1"
        );
        let session =
            "SELECT profile_version || shared_version || (workspace_version IS NULL) FROM sessions";
        assert_eq!(house.one(session), "111");
        let given = "SELECT group_concat(turn || section || ifnull(range, '') || reason, ' ') FROM given_items";
        assert_eq!(
            house.one(given),
            "1rules:sharedv1field 1rules:rolev1field 1rules:operationsfield"
        );

        // 始め直しても、もう一度は入らない
        live.kill();
        let _live = house.start();
        assert_eq!(house.one("SELECT count(*) FROM profiles"), "4");
        house.check();
    });
}

/// 指示を直すと、次の入力に、変わった部分だけを一度添える。欄に新しい版を入れて、同じ会話の続きから開き直す
#[test]
fn a_change_of_the_rules_is_told_once_with_the_next_input() {
    each(|kind| {
        let script = kind
            .begin(answers(kind, 1))
            .with(text("二"))
            .then("complete");
        let script = script.with(launch(2));
        let script = (0..3).fold(script, |script, _| {
            kind.begin(script).with(text("返事")).then("complete")
        });
        let house = House::new(kind, &script);
        let _live = house.start();
        talk(&house, "一番", 1);
        edit(&house, json!({ "instructions": "新しい役割" }));
        talk(&house, "二番", 2);
        talk(&house, "三番", 3);
        assert!(!heard(&house, "一番").contains(NEWS));
        let second = heard(&house, "二番");
        assert!(
            second.contains(NEWS) && second.contains("新しい役割"),
            "{second}"
        );
        assert!(
            !second.contains("ACZ_SCRATCH_DIR"),
            "変わらない部分は添えない"
        );
        assert!(!heard(&house, "三番").contains(NEWS));
        assert_eq!(
            house.one("SELECT group_concat(profile_version) FROM turns"),
            "1,2,2"
        );
        // 添えた文は、利用者の入力とは分けて残る
        let turns = house.get(&house.thread("turns"));
        let second = &turns["turns"][1];
        assert_eq!(second["inputs"][0]["body"], json!("二番"));
        assert_eq!(second["added"].as_array().unwrap().len(), 1, "{second}");
        assert!(second["added"][0].as_str().unwrap().contains("新しい役割"));
        assert_eq!(
            turns["turns"][0]["added"],
            json!([]),
            "欄に入れたものは出さない"
        );

        // 作業場所の指示も同じ。空にしたら、なくなったと伝える
        let mine = house.get(&house.thread(""))["workspace"].clone();
        let seen = house.get("/api/v1/instructions")["unwritten"].clone();
        let put = json!({ "workspace": mine, "seen": seen, "generation": form(&house),
                          "text": "ここの決まり" });
        done(&house, "PUT", "/api/v1/instructions", put);
        house.set_script(&(0..2).fold(answers(kind, 0), |script, _| {
            kind.begin(script).with(text("返事")).then("complete")
        }));
        talk(&house, "四番", 4);
        assert!(heard(&house, "四番").contains("ここの決まり"));
        let seen = house.get("/api/v1/instructions")["instructions"][1]["seen"].clone();
        let put =
            json!({ "workspace": mine, "seen": seen, "generation": form(&house), "text": "" });
        done(&house, "PUT", "/api/v1/instructions", put);
        talk(&house, "五番", 5);
        assert!(heard(&house, "五番").contains("なくなった"));
        house.check();
    });
}

/// 自分から始まった応答にも、渡してある版が残る
#[test]
fn an_answer_nobody_asked_for_keeps_the_version_in_use() {
    let kind = Kind::Claude;
    let script = answers(kind, 1)
        .with(json!({ "do": "wait", "file": "go" }))
        .then("self_start")
        .with(text("裏の作業が終わった"))
        .then("complete");
    let house = House::new(kind, &script);
    let _live = house.start();
    talk(&house, "一番", 1);
    house.go("go");
    let ended = "SELECT group_concat(state || ifnull(profile_version, '?')) FROM turns";
    house.until(ended, "completed1,completed1");
}

/// 添えたものが受領されなければ、読まれたか分からないので、次の入力にも添える
#[test]
fn a_change_that_may_not_have_been_read_is_told_again() {
    let kind = Kind::Claude;
    let house = House::new(kind, &answers(kind, 1));
    let live = house.start();
    talk(&house, "一番", 1);
    edit(&house, json!({ "instructions": "新しい役割" }));
    house.set_script(&Script::new().then("await_input").then("hold"));
    house.say("二番");
    house.wait_do("hold");
    live.kill();
    let _live = house.start();
    house.until("SELECT group_concat(state) FROM turns", "completed,unknown");
    house.set_script(&answers(kind, 2));
    let settle = json!({ "turn": 2, "resend": false });
    done(&house, "POST", &house.thread("resolve"), settle);
    talk(&house, "三番", 2);
    talk(&house, "四番", 3);
    for (words, told) in [("二番", true), ("三番", true), ("四番", false)] {
        assert_eq!(heard(&house, words).contains("新しい役割"), told, "{words}");
    }
    house.check();
}

/// モデル、努力度、環境変数、検索は、Profileから決まる。会話だけの値があれば、そちらを使う
#[test]
fn a_talk_runs_as_its_profile_says() {
    each(|kind| {
        let house = House::new(kind, &answers(kind, 2));
        let _live = house.start();
        let others = [Kind::Claude, Kind::Codex, Kind::Agy].map(|one| {
            json!({ "provider": one.name(), "model": format!("for-{}", one.name()), "effort": "high" })
        });
        let run = json!({ "others": others, "env": ["SOME_SECRET_TOKEN"], "web_search": true });
        edit(&house, json!({ "run": run }));
        talk(&house, "一番", 1);
        house.set_script(&answers(kind, 2));
        done(
            &house,
            "PATCH",
            &house.thread(""),
            json!({ "model": "mine" }),
        );
        talk(&house, "二番", 2);
        let used = "SELECT group_concat(model || ':' || effort) FROM turns";
        let name = kind.name();
        assert_eq!(house.one(used), format!("for-{name}:high,mine:high"));
        let starts = house.records.of("start");
        for start in &starts {
            let names = start["env_names"].as_array().unwrap();
            assert!(names.contains(&json!("SOME_SECRET_TOKEN")), "{names:?}");
        }
        if kind == Kind::Codex {
            let args = starts.last().unwrap()["args"].to_string();
            assert!(
                args.contains("web_search") && !args.contains("disabled"),
                "{args}"
            );
        }
        house.check();
    });
}

/// 渡す鍵の名前は、設定で足しても、続いている会話に、次の応答から渡る（画面とREADMEにそう出す）
#[test]
fn acz_27_a_passed_name_reaches_a_running_talk_from_the_next_response() {
    each(|kind| {
        let house = House::new(kind, &answers(kind, 1));
        let _live = house.start();
        talk(&house, "一番", 1);
        let given = || -> Vec<bool> {
            let starts = house.records.of("start");
            let names = starts.iter().map(|start| start["env_names"].to_string());
            names
                .map(|names| names.contains("SOME_SECRET_TOKEN"))
                .collect()
        };
        let before = given().len();
        house.set_script(&answers(kind, 1));
        let body = json!({ "pass_names": ["SOME_SECRET_TOKEN"], "seen": { "pass_names": [] } });
        done(&house, "PATCH", "/api/v1/settings", body);
        talk(&house, "二番", 2);
        // 変える前に開いたCLIには渡らず、次の応答のために開き直したCLIに渡る
        let all = given();
        let (old, new) = all.split_at(before);
        assert!(
            !old.contains(&true) && !new.is_empty() && !new.contains(&false),
            "{all:?}"
        );
        house.check();
    });
}

#[test]
fn profiles_are_checked_and_edited_from_the_screen() {
    let kind = Kind::Claude;
    let house = House::new(kind, &answers(kind, 1));
    let _live = house.start();
    let all = "/api/v1/profiles";
    let bad = (400, "invalid_input".to_string());
    for wrong in [
        json!({}),
        json!({ "name": " " }),
        json!({ "name": "x", "what": 1 }),
        json!({ "name": "x", "rev": 1 }),
        json!({ "name": "x", "instructions": "あ".repeat(2731) }),
        json!({ "name": "x", "instructions": "a\u{0}b" }),
        json!({ "name": "x", "run": { "provider": "other" } }),
        json!({ "name": "x", "run": { "model": "m" } }),
        json!({ "name": "x", "run": { "env": ["ACZ_TOKEN"] } }),
        json!({ "name": "x", "permissions": { "stop": ["everyone"] } }),
        json!({ "name": "x", "permissions": { "push": [] } }),
        json!({ "name": "x", "skills": [""] }),
        json!({ "name": "x", "context": { "limits": { "all": 4096 } } }),
        json!({ "name": "x", "context": { "limits": { "total": 1 } } }),
        // 「守ること」は、CLIの引数に入るので、ほかより小さい
        json!({ "name": "x", "context": { "limits": { "rules": 24 * 1024 + 1 } } }),
    ] {
        assert_eq!(refused(&house, "POST", all, wrong.clone()), bad, "{wrong}");
    }
    let new = json!({
        "name": "調査", "instructions": "調べる\r\n書く\n", "with_kbp": "探す",
        "run": { "provider": "codex", "model": "m", "env": ["B", "A", "A"] },
        "permissions": { "contact": ["starter", "started"] },
        "skills": ["search"],
        "context": { "knowledge": false, "limits": { "rules": 2048 } },
    });
    let me = made(&done(&house, "POST", all, new.clone()));
    assert_eq!(refused(&house, "POST", all, new), (409, "blocked".into()));
    let mine = format!("{all}/{me}");
    let shown = house.get(&mine);
    assert_eq!(shown["instructions"], json!("調べる\n書く"));
    assert_eq!(shown["run"]["env"], json!(["A", "B"]));
    assert_eq!(
        shown["permissions"],
        json!({ "contact": ["starter", "started"] })
    );
    assert_eq!(shown["context"]["limits"], json!({ "rules": 2048 }));

    // 書いたところだけが変わる。古いものを見て直すと断る。同じ操作IDでは一度だけ
    let edit = json!({ "operation": new_operation(), "rev": 1, "generation": form(&house),
                       "skills": [] });
    let told = house.change("PATCH", &mine, &edit);
    assert_eq!((told.status, &told.body["again"]), (200, &json!(false)));
    let told = house.change("PATCH", &mine, &edit);
    assert_eq!((told.status, &told.body["again"]), (200, &json!(true)));
    let old = json!({ "rev": 1, "generation": form(&house), "instructions": "古い画面" });
    assert_eq!(
        refused(&house, "PATCH", &mine, old),
        (409, "conflict".into())
    );
    assert_eq!(
        refused(&house, "PATCH", &mine, json!({ "skills": [] })),
        bad
    );
    let shown = house.get(&mine);
    assert_eq!(
        (&shown["version"], &shown["skills"]),
        (&json!(2), &json!([]))
    );
    assert_eq!(shown["instructions"], json!("調べる\n書く"));
    assert_eq!(
        house.get(&format!("{mine}?version=1"))["skills"],
        json!(["search"])
    );

    // 「守ること」の分量。文は、会話に渡すものと同じ
    let place = house.get(&house.thread(""))["workspace"]
        .as_str()
        .unwrap()
        .to_string();
    let ask = format!("/api/v1/rules?profile={me}&workspace={place}");
    let rules = house.get(&ask);
    let parts = rules["parts"].as_array().unwrap();
    let names: Vec<_> = parts
        .iter()
        .map(|one| one["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["role", "operations"]);
    assert!(
        parts[1]["text"].as_str().unwrap().contains("囲い"),
        "Codex向けの案内"
    );
    let sizes: Vec<_> = parts
        .iter()
        .map(|one| one["bytes"].as_u64().unwrap())
        .collect();
    assert_eq!(rules["bytes"], json!(sizes.iter().sum::<u64>() + 2));
    assert_eq!(rules["limit"], json!(2048));

    done(&house, "POST", &format!("{mine}/archive"), json!({}));
    assert_eq!(house.get(all)["profiles"].as_array().unwrap().len(), 1);
    let every = house.get(&format!("{all}?archived=true"));
    assert_eq!(every["profiles"].as_array().unwrap().len(), 2);
    let new = json!({ "workspace": place, "profile": me });
    let told = refused(&house, "POST", "/api/v1/threads", new);
    assert_eq!(told, (404, "not_found".into()), "片付けたものでは始めない");
}
