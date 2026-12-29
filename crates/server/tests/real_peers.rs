//! 本物の `wmh` と `kbp` をつないで動かす。どちらもデータも設定も、一時フォルダに置く。
//!
//! 場所を渡したときだけ動く：
//! `ACZ_TEST_WMH=<wmh> ACZ_TEST_KBP=<kbp> cargo test -p acz-server --test real_peers -- --ignored`
//!
//! `kbp_alone_` で始まる試験は、`kbp` だけで動く。

mod common;
// ここでは、ブラウザの操作の一部だけを使う
#[allow(dead_code)]
#[path = "common/edge.rs"]
mod edge;

use std::time::{Duration, Instant};

use acz_fake_provider::SCRIPT_FILE;
use acz_fake_provider::harness::{Records, Script};
use acz_os_platform::end_children_with_me;
use acz_rules::{ThreadId, Wants};
use acz_server::desk::actors::{Answer, Registry};
use acz_server::desk::materials::FromPeers;
use acz_server::desk::peers::{Peers, Product, Setup, Version};
use acz_server::desk::sources::{Ask, LIMIT as LIMIT_OF_ONE, Sources};
use acz_store::{NewWorkspace, Registration, SystemSource, Ulid, Writer};
use serde_json::{Value, json};

use common::live::*;
use common::real::Real;

const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;

/// 版の答えと、担当の登録。同じ操作IDの送り直しでは、一人だけ増える
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn the_real_wmh_registers_one_actor_for_one_operation() {
    let real = Real::new();
    let admin = real.init_wmh();
    let setup = Setup {
        data: real.house.root.clone(),
        config: real.house.at("conf"),
        programs: real.programs.clone(),
        path: std::env::var_os("PATH").unwrap(),
        limit: Duration::from_secs(10),
    };
    end_children_with_me().unwrap();
    let peers = Peers::start(setup, &Product::ALL).unwrap();
    for product in Product::ALL {
        let state = peers.state(product);
        assert!(matches!(state.version, Version::Fits(_)), "{state:?}");
    }
    let mut ask = Registration {
        op: new_operation().parse().unwrap(),
        name: "担当1".into(),
        by: admin,
    };
    let before = real.actors().len();
    let began = Instant::now();
    let first = peers.add(&ask);
    eprintln!("登録にかかった時間：{:?}", began.elapsed());
    assert!(matches!(first, Answer::Made(_)), "{first:?}");
    assert_eq!(peers.add(&ask), first);
    assert_eq!(real.actors().len(), before + 1);
    ask.name = "別の名前".into();
    let other = peers.add(&ask);
    assert!(matches!(other, Answer::Refused { code, .. } if code == "op_mismatch"));
    (ask.op, ask.by) = (
        Ulid::from_number(5),
        format!("wmh:actor/{}", Ulid::from_number(6)),
    );
    let nobody = peers.add(&ask);
    assert!(matches!(nobody, Answer::Refused { code, .. } if code == "not_found"));
}

/// 真ん中と、いちばん遅いもの。
fn times(mut all: Vec<Duration>) -> String {
    all.sort();
    format!(
        "真ん中 {:?}、いちばん遅いもの {:?}（{}回）",
        all[all.len() / 2],
        all[all.len() - 1],
        all.len()
    )
}

/// Taskを付けた依頼で、受け手に、本物のTaskと知識が2秒以内に渡る。受け手が書いた記録には、そのTurnが発端として付く
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn a_task_and_knowledge_reach_the_receiver_and_its_records_say_where() {
    let real = Real::new();
    let admin = real.init_wmh();
    let house = &real.house;
    let run = |argv: &[&str]| json!({ "do": "run", "argv": argv });
    let wait = |file: &str| json!({ "do": "wait", "file": file });
    let send = [
        "acz",
        "send",
        "--to",
        "<peer.txt",
        "--kind",
        "request",
        "--task",
        "<task.txt",
        "--body",
        "急がない",
        "--json",
    ];
    let mine = Kind::Claude.begin(Script::new()).with(wait("1.go"));
    let mine = mine.with(run(&send)).then("complete");
    let mine = (0..4).fold(mine, |script, _| {
        Kind::Claude.begin(script).then("complete")
    });
    house.set_script(&mine);
    let capture = |body: &str| run(&["kbp", "capture", "--body", body, "--json"]);
    let theirs = Kind::Claude.begin(Script::new());
    let theirs = theirs
        .with(run(&["wmh", "task", "take", "<task.txt", "--json"]))
        .with(capture("初めの気づき"))
        .then("complete");
    let theirs = Kind::Claude.begin(theirs).with(capture("次の気づき"));
    let place = house.at("peer");
    std::fs::create_dir_all(&place).unwrap();
    git(&place, &["init", "-q", "-b", "main"]);
    std::fs::write(place.join(SCRIPT_FILE), theirs.then("complete").to_string()).unwrap();
    let records = Records::new(place.join(format!("{SCRIPT_FILE}.records")));
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let workspace = NewWorkspace {
        name: "相手の場所".into(),
        path: place.to_string_lossy().into_owned(),
        git: None,
    };
    let there = common::made(
        writer
            .add_workspace(&common::operation(11), &workspace)
            .unwrap(),
    );
    drop(writer);
    let here = house.one(&format!("SELECT id FROM workspaces WHERE id <> '{there}'"));
    house.sql(
        r#"INSERT INTO workspace_projects SELECT id, 'wmh:project/1' FROM workspaces;
        INSERT INTO profile_versions SELECT profile_id, version + 1, '', '', '{}',
            '{"instruct":["same_project"],"contact":["same_project"]}', '[]', '{}', 'x' FROM profile_versions;"#,
    );

    let live = house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let index = json!({ "name": "索引作り", "kind": "automation" });
    let index = real.made("wmh", &["actor", "add", "--as", &admin], index);
    let data = house.root.path().to_string_lossy().into_owned();
    let people = json!({ "admin": admin, "automation": index });
    real.run("kbp", &["init", "--data", &data], people);
    real.post("/api/v1/products/kbp/link", json!({}));
    let shared = ["--as", &admin, "--for", "human"];
    let knowledge = |title: &str| {
        let new = json!({ "action": "new", "about": "変更", "reason": "理由", "kind": "知見", "support": "仮説",
            "impact": "通常", "title": title, "summary": format!("{title}の要点"), "applies_when": "写真の一覧を作る",
            "exceptions": ["架空の例外"], "checked_scope": "架空の範囲", "body": "架空の本文",
            "topics": ["写真"], "cues": ["写真"] });
        let args = [&["proposal", "add", "--accept"], &shared[..]].concat();
        let made = real.run("kbp", &args, new);
        made["items"][1]["ref"].as_str().unwrap().to_owned()
    };
    knowledge("写真は名前順に並べる");
    let hidden = knowledge("渡せない知識");
    let hide = [
        "visibility",
        &hidden,
        "--ai",
        "allow,claude=deny",
        "--reason",
        "架空のわけ",
    ];
    real.run("kbp", &[&hide[..], &shared].concat(), Value::Null);

    let talk = |workspace: &str, name: &str| {
        let new = json!({ "workspace": workspace, "actor": "new", "actor_name": name, "provider": "claude" });
        let made = real.post("/api/v1/threads", new);
        let thread = made["items"][0]["ref"].as_str().unwrap().to_owned();
        let thread = thread.rsplit('/').next().unwrap().to_owned();
        let seated = format!("SELECT count(*) FROM thread_actors WHERE thread_id = '{thread}'");
        house.until(&seated, "1");
        thread
    };
    let (lead, peer) = (talk(&here, "担当1"), talk(&there.to_string(), "担当2"));
    let actor = house.one(&format!(
        "SELECT actor FROM thread_actors WHERE thread_id = '{peer}'"
    ));
    let no_codex: Value = serde_json::from_str(NO_CODEX).unwrap();
    let task = json!({ "title": "写真の一覧を作る", "purpose": "探しやすくする", "scope": "一覧の画面",
        "out_of_scope": "本文は直さない", "conditions": ["順が残る"], "assignee": actor,
        "ai": no_codex, "ready": true });
    let task = real.made("wmh", &["task", "add", "--as", &admin], task);
    let base = task.split('@').next().unwrap();
    for folder in ["work", "peer"] {
        std::fs::write(house.at(folder).join("peer.txt"), &peer).unwrap();
        std::fs::write(house.at(folder).join("task.txt"), base).unwrap();
    }

    let words = json!({ "text": "頼んで" });
    real.post(&format!("/api/v1/threads/{lead}/inputs"), words);
    house.go("1.go");
    let state = |number: u32| {
        format!(
            "SELECT group_concat(state) FROM turns WHERE thread_id = '{peer}' AND number = {number}"
        )
    };
    house.until(&state(1), "completed");
    let words = json!({ "text": "続けて" });
    real.post(&format!("/api/v1/threads/{peer}/inputs"), words);
    house.until(&state(2), "completed");

    let got = records.of("stdin");
    let got: String = got.iter().map(Value::to_string).collect();
    for words in [
        "写真の一覧を作る",
        base,
        "本文は直さない",
        "順が残る",
        "急がない",
    ] {
        assert!(got.contains(words), "{words} がない\n{got}");
    }
    assert!(!got.contains("渡せない知識"), "{got}");
    // 混んで間に合わなければ、「ない」とは書かずに、読めなかったと書く
    let known = got.contains("写真は名前順に並べる");
    assert!(known || got.contains("取得できなかった"), "{got}");
    let value = format!("SELECT ai FROM turns WHERE thread_id = '{peer}' AND number = 1");
    assert_eq!(house.one(&value), NO_CODEX);

    let ran = records.of("command");
    let ran: Vec<Value> = ran
        .iter()
        .map(|one| serde_json::from_str(one["stdout"].as_str().unwrap()).unwrap())
        .collect();
    assert!(ran.iter().all(|one| one["ok"] == true), "{ran:?}");
    let history = real.run(
        "wmh",
        &[&["history", base], &shared[..]].concat(),
        Value::Null,
    );
    let first = format!("acz:thread/{peer}#turn=1");
    assert!(history.to_string().contains(&first), "{history}");
    for (made, turn) in [(&ran[1], 1), (&ran[2], 2)] {
        let entry = made["data"]["items"][0]["ref"].as_str().unwrap();
        let shown = real.run(
            "kbp",
            &[&["show", entry], &shared[..]].concat(),
            Value::Null,
        );
        let source = &shown["items"][0]["detail"]["source"];
        assert_eq!(source, &json!(format!("acz:thread/{peer}#turn={turn}")));
    }
    drop(live);

    // 一回の準備にかかる時間
    let setup = Setup {
        data: house.root.clone(),
        config: house.at("conf"),
        programs: real.programs.clone(),
        path: std::env::var_os("PATH").unwrap(),
        limit: Duration::from_secs(10),
    };
    end_children_with_me().unwrap();
    let peers = Peers::start(setup, &Product::ALL).unwrap();
    let sources = Sources::new(FromPeers::new(peers, house.root.clone()));
    let (mut took, mut read) = (vec![], 0);
    // 混んだPCでは、2秒で両方を読める回が少ない。20回でなければ、読めるまで続ける
    let end = Instant::now() + LIMIT;
    while took.len() < 20 || read == 0 && Instant::now() < end {
        let began = Instant::now();
        let ask = Ask {
            thread: ThreadId(peer.parse::<Ulid>().unwrap().number()),
            provider: "claude",
            wants: Wants::All,
            session: None,
            until: began + LIMIT_OF_ONE,
            task: None,
        };
        let both = sources.read(&ask, true);
        took.push(began.elapsed());
        assert!(began.elapsed() < LIMIT_OF_ONE, "{took:?}");
        let task = both.task.expect("Taskがあるのに、ないと言う").is_ok();
        let known = both.known.expect("つないでいるのに、ないと言う");
        read += u32::from(task && known.is_ok());
        assert!(known.is_err() || known.unwrap().all.len() == 1);
    }
    eprintln!("{}回のうち、両方を読めた数：{read}", took.len());
    assert!(read > 0);
    eprintln!("Taskと知識を読む時間：{}", times(took));
}

/// 会話が読んで引いた文書と知識を、利用者が後からCodexに送れなくする。替える前に見つかり、抜いて替えれば、中身は渡らない。
/// 元が多いときの時間も測る
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn acz_22_what_was_closed_later_does_not_reach_codex() {
    let real = Real::new();
    let admin = real.init_wmh();
    let house = &real.house;
    let run = |argv: &[&str]| json!({ "do": "run", "argv": argv });
    let kind = Kind::Claude;
    let script = kind.begin(Script::new().with(launch(1)));
    let script = kind.begin(script.with(text("一番の返答")).then("complete"));
    let script = script
        .with(run(&["wmh", "show", "<doc.txt", "--json"]))
        .with(run(&["kbp", "open", "<known.txt", "--json"]))
        .with(text("秘密を引いた返答"))
        .then("complete");
    let script = Kind::Codex.begin(script.with(launch(2)));
    house.set_script(&script.with(text("三番の返答")).then("complete"));
    let _live = house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let index = json!({ "name": "索引作り", "kind": "automation" });
    let index = real.made("wmh", &["actor", "add", "--as", &admin], index);
    let data = house.root.path().to_string_lossy().into_owned();
    let people = json!({ "admin": admin, "automation": index });
    real.run("kbp", &["init", "--data", &data], people);
    real.post("/api/v1/products/kbp/link", json!({}));
    let shared = ["--as", &admin, "--for", "human"];
    let doc = |n: u32| {
        let new =
            json!({ "title": format!("架空の文書{n}"), "body": "架空の本文", "state": "current" });
        real.made("wmh", &[&["doc", "add"], &shared[..]].concat(), new)
    };
    let secret = doc(0);
    let new = json!({ "action": "new", "about": "変更", "reason": "理由", "kind": "知見", "support": "仮説",
        "impact": "通常", "title": "架空の知識", "summary": "要点", "applies_when": "架空の場面",
        "exceptions": ["架空の例外"], "checked_scope": "架空の範囲", "body": "架空の本文",
        "topics": ["写真"], "cues": ["写真"] });
    let known = real.run(
        "kbp",
        &[&["proposal", "add", "--accept"], &shared[..]].concat(),
        new,
    );
    let known = known["items"][1]["ref"].as_str().unwrap().to_owned();
    std::fs::write(house.at("work/doc.txt"), &secret).unwrap();
    std::fs::write(house.at("work/known.txt"), &known).unwrap();

    let new = json!({ "workspace": house.one("SELECT id FROM workspaces"), "actor": "new",
        "actor_name": "担当1", "provider": "claude" });
    let made = real.post("/api/v1/threads", new);
    let thread = made["items"][0]["ref"].as_str().unwrap();
    let thread = thread.rsplit('/').next().unwrap();
    house.until("SELECT count(*) FROM thread_actors", "1");
    let say = |words: &str, turn: u32| {
        let path = format!("/api/v1/threads/{thread}/inputs");
        real.post(&path, json!({ "text": words }));
        let state = format!("SELECT group_concat(state) FROM turns WHERE number = {turn}");
        house.until(&state, "completed");
    };
    say("一番の依頼", 1);
    say("二番の依頼", 2);
    let opened = "SELECT group_concat(ref) FROM given_items WHERE how = 'opened'";
    let opened = house.one(opened);
    assert!(
        opened.contains(&secret) && opened.contains(&known),
        "{opened}"
    );
    house.until("SELECT count(*) > 0 FROM turn_files WHERE turn = 2", "1");
    let path = format!("/api/v1/threads/{thread}/switch");
    let check = || house.get(&format!("{path}?provider=codex"));
    let fine = check();
    assert_eq!(
        (&fine["blocked"], &fine["unconfirmed"]),
        (&json!([]), &json!([])),
        "{fine}"
    );

    let close =
        json!({ "ai": serde_json::from_str::<Value>(NO_CODEX).unwrap(), "reason": "架空のわけ" });
    real.run(
        "wmh",
        &[&["visibility", &secret, "--expect", "1"], &shared[..]].concat(),
        close,
    );
    let only = |seen: &Value| seen["blocked"] == json!([2]) && seen["unconfirmed"] == json!([]);
    let seen = check();
    assert!(only(&seen), "{seen}");
    let answer = |seen: &Value, answer: &str| {
        house.change(
            "POST",
            &path,
            &json!({ "operation": new_operation(), "provider": "codex",
            "check": seen["check"], "answer": answer }),
        )
    };
    assert_eq!(answer(&fine, "go").status, 409);
    assert_eq!(answer(&seen, "go").status, 409);
    // 知識も、同じように見つかる
    let hide = [
        "visibility",
        &known,
        "--ai",
        "allow,codex=deny",
        "--reason",
        "架空のわけ",
    ];
    real.run("kbp", &[&hide[..], &shared].concat(), Value::Null);
    let row =
        |reference: &str| format!("SELECT enforced_ai FROM given_items WHERE ref = '{reference}'");
    let seen = check();
    assert!(only(&seen), "{seen}");
    assert_eq!(
        (house.one(&row(&secret)), house.one(&row(&known))),
        (NO_CODEX.into(), NO_CODEX.into())
    );
    let told = answer(&seen, "cut");
    assert_eq!(told.status, 200, "{told:?}");
    let before = house.records.of("stdin").len();
    say("三番の依頼", 3);
    let got: String = house.records.of("stdin")[before..]
        .iter()
        .map(Value::to_string)
        .collect();
    assert!(
        got.contains("一番の返答") && !got.contains("秘密を引いた返答"),
        "{got}"
    );

    // 控えから戻した後の様子にする。値も、控えの時の緩いものに戻っている。どちらも、全部を開き直して読み終える
    house.sql(&format!(
        "DROP TRIGGER IF EXISTS given_items_value_moved;
         UPDATE given_items SET enforced_ai = '{{\"all\":\"allow\"}}', source_ai = '{{\"all\":\"allow\"}}' WHERE ref IN ('{secret}', '{known}');
         UPDATE feed_positions SET generation = NULL WHERE purpose = 'visibility'"
    ));
    let read = "SELECT group_concat(product || (generation IS (SELECT generation FROM meta)) || (position IS NULL), ' ')
                FROM (SELECT * FROM feed_positions WHERE purpose = 'visibility' ORDER BY product)";
    house.until(read, "kbp10 wmh10");
    assert_eq!(
        (house.one(&row(&secret)), house.one(&row(&known))),
        (NO_CODEX.into(), NO_CODEX.into())
    );

    // 元が多いとき。半分ずつ、WMHの文書とKBPの投入にする
    let mut count = 0;
    for most in [100, 500] {
        while count < most {
            count += 2;
            let entry = json!({ "body": format!("架空の気づき{count}") });
            let entry = real.made("kbp", &[&["capture"], &shared[..]].concat(), entry);
            for reference in [doc(count), entry] {
                house.sql(&format!(
                    "INSERT INTO given_items (thread_id, turn, position, how, ref, source_ai, source_checked_at, enforced_ai)
                     SELECT '{thread}', 1, max(position) + 1, 'opened', '{reference}', '{{\"all\":\"allow\"}}', 'x', '{{\"all\":\"allow\"}}'
                     FROM given_items WHERE turn = 1"
                ));
            }
        }
        let took = (0..10).map(|_| {
            let began = Instant::now();
            let seen = check();
            assert_eq!(seen["unconfirmed"], json!([]), "{seen}");
            began.elapsed()
        });
        eprintln!(
            "元が{most}件の会話を確かめる時間：{}",
            times(took.collect())
        );
    }
}

/// 会話が本物のWMHに問いを出し、利用者が端末で答えると、その会話に、中身が一度だけ届く。質問返しと確定も、それぞれ届く
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn acz_30_what_the_user_decides_in_wmh_reaches_the_talk_that_asked() {
    let real = Real::new();
    let admin = real.init_wmh();
    let house = &real.house;
    let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
    assert!(rest.contains("[intervals]\n"));
    let quick = "[intervals]\nchanges_viewing_seconds = 0.2\nchanges_waiting_seconds = 0.2\n";
    let quick = rest.replace("[intervals]\n", quick);
    std::fs::write(house.at("conf/rest.toml"), quick).unwrap();
    let ask = ["wmh", "question", "ask", "--input", "ask.json", "--json"];
    let script = Kind::Claude.begin(Script::new());
    let script = script
        .with(json!({ "do": "run", "argv": ask }))
        .then("complete");
    let script = (0..5).fold(script, |script, _| {
        Kind::Claude.begin(script).then("complete")
    });
    house.set_script(&script);
    let live = house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let new = json!({ "workspace": house.one("SELECT id FROM workspaces"), "actor": "new",
        "actor_name": "担当1", "provider": "claude" });
    let made = real.post("/api/v1/threads", new);
    let thread = made["items"][0]["ref"].as_str().unwrap();
    let thread = thread.rsplit('/').next().unwrap();
    house.until("SELECT count(*) FROM thread_actors", "1");
    let question = json!({ "kind": "decide", "to": admin, "title": "架空の問い", "text": "どちらにするか",
        "options": [{ "label": "甲" }, { "label": "乙" }],
        "ai": serde_json::from_str::<Value>(NO_CODEX).unwrap() });
    std::fs::write(house.at("work/ask.json"), question.to_string()).unwrap();
    real.post(
        &format!("/api/v1/threads/{thread}/inputs"),
        json!({ "text": "尋ねて" }),
    );
    let asked = "SELECT count(*) FROM awaited WHERE ended_at IS NULL";
    house.until(asked, "1");
    let target = house.one("SELECT target_ref FROM awaited");
    let shared = ["--as", &admin, "--for", "human"];
    let rev = || {
        let shown = real.run(
            "wmh",
            &[&["show", &target], &shared[..]].concat(),
            Value::Null,
        );
        shown["items"][0]["rev"].to_string()
    };
    let decide = |operation: &str, input: Value| {
        let rev = rev();
        let args = ["question", operation, &target, "--expect", &rev];
        real.run("wmh", &[&args, &shared[..]].concat(), input);
    };
    let state =
        |number: u32| format!("SELECT group_concat(state) FROM turns WHERE number = {number}");
    decide("answer", json!({ "kind": "counter", "text": "急ぎますか" }));
    house.until(&state(2), "completed");
    assert_eq!(house.one(asked), "1", "質問返しでは、まだ待っている");
    let create = ["backup", "create", "--as", &admin];
    let backup = real.run("wmh", &create, Value::Null);
    let began = Instant::now();
    decide("conclude", json!({ "choice": 1, "text": "甲で進める" }));
    house.until(&state(3), "completed");
    eprintln!("確定から、会話が応答を終えるまで：{:?}", began.elapsed());
    house.until(asked, "0");

    let got = house.records.of("stdin");
    let got: Vec<String> = got.iter().map(Value::to_string).collect();
    let having = |words: &str| got.iter().filter(|one| one.contains(words)).count();
    assert_eq!(
        (having("質問：急ぎますか"), having("選んだもの：甲")),
        (1, 1),
        "{got:?}"
    );
    assert_eq!(
        house.one(
            "SELECT count(*) || group_concat(DISTINCT kind) FROM turn_inputs WHERE kind <> 'user'"
        ),
        "2wmh"
    );
    let value = "SELECT ai FROM turns WHERE number = 3";
    assert_eq!(house.one(value), NO_CODEX);
    let position = house.one("SELECT position FROM feed_positions WHERE product = 'wmh'");
    let now = real.run("wmh", &[&["changes"], &shared[..]].concat(), Value::Null);
    assert_eq!(now["position"], position.as_str());

    // WMHを、確定の前に戻す。だれも待っていなくても、次のTurnの準備で気付く。残っている質問返しは届かず、消えた確定を一度だけ
    // 示し、確定し直すと、また届く
    let restore = ["backup", "restore", "--as", &admin];
    let number = &backup["backup"]["id"];
    real.run("wmh", &restore, json!({ "backup": number }));
    let path = format!("/api/v1/threads/{thread}/inputs");
    real.post(&path, json!({ "text": "続けて" }));
    house.until(&state(5), "completed");
    assert_eq!(house.one(asked), "1", "また待っている");
    decide("conclude", json!({ "choice": 2, "text": "乙で進める" }));
    house.until(&state(6), "completed");
    house.until(asked, "0");
    let got = house.records.of("stdin");
    let got: Vec<String> = got.iter().map(Value::to_string).collect();
    let having = |words: &str| got.iter().filter(|one| one.contains(words)).count();
    let all = [
        "質問：急ぎますか",
        "選んだもの：甲",
        "残っていない",
        "選んだもの：乙",
    ];
    assert_eq!(all.map(having), [1; 4], "{got:?}");
    let told = "SELECT count(*) FROM notifications WHERE kind = 'ruling_vanished'";
    assert_eq!(house.one(told), "1");
    drop(live);
}

/// WMHの控えの後に作った作業を、会話が読んでから、WMHで消し、送れなくし、控えに戻す。作業はどれもなくなるが、消した題は伏せ、送れ
/// なくしたものは、どのAIにも送らない。失われただけのものは、そのまま
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn acz_46_what_the_real_wmh_did_after_its_backup_reaches_the_copies() {
    let real = Real::new();
    let admin = real.init_wmh();
    let house = &real.house;
    let live = house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let create = ["backup", "create", "--as", &admin];
    let backup = real.run("wmh", &create, Value::Null);
    let word = "架空の合言葉71";
    let open = json!({ "all": "allow" });
    let tasks = [word, "送れなくする作業", "失われる作業"].map(|title| {
        let task =
            json!({ "title": title, "purpose": "並べる", "conditions": ["並ぶ"], "ai": open });
        let made = real.made("wmh", &["task", "add", "--as", &admin], task);
        made.split('@').next().unwrap().to_owned()
    });
    let script = tasks
        .iter()
        .fold(Kind::Claude.begin(Script::new()), |script, task| {
            script.with(json!({ "do": "run", "argv": ["wmh", "show", task, "--json"] }))
        });
    let script = Kind::Claude.begin(script.then("complete")).then("complete");
    house.set_script(&script);
    let new = json!({ "workspace": house.one("SELECT id FROM workspaces"), "actor": "new",
        "actor_name": "担当1", "provider": "claude" });
    let made = real.post("/api/v1/threads", new);
    let thread = made["items"][0]["ref"].as_str().unwrap();
    let thread = thread.rsplit('/').next().unwrap();
    house.until("SELECT count(*) FROM thread_actors", "1");
    let say = |words: &str| {
        let path = format!("/api/v1/threads/{thread}/inputs");
        real.post(&path, json!({ "text": words }));
    };
    say("読んで");
    house.until("SELECT state FROM turns WHERE number = 1", "completed");
    let opened = "SELECT count(*) FROM given_items WHERE how = 'opened'";
    assert_eq!(house.one(opened), "3");
    // 開いたものには、題を残さない。渡したものの題と同じ所に置いて、伏せられるかを見る
    for (task, title) in tasks.iter().zip([word, "題2", "題3"]) {
        house.sql(&format!(
            "UPDATE given_items SET title = '{title}' WHERE ref GLOB '{task}*'"
        ));
    }

    let shared = ["--as", &admin, "--for", "human"];
    let erase = ["redact", "--match", "-", "--reason", "架空のわけ"];
    real.run_with("wmh", &[&erase, &shared[..]].concat(), word);
    let shut = ["visibility", &tasks[1], "--expect", "1"];
    real.run(
        "wmh",
        &[&shut, &shared[..]].concat(),
        json!({ "ai": { "all": "allow", "except": { "codex": "deny" } } }),
    );
    let restore = ["backup", "restore", "--as", &admin];
    real.run("wmh", &restore, json!({ "backup": backup["backup"]["id"] }));
    say("続けて");
    house.until(
        "SELECT count(*) FROM notifications WHERE kind = 'outside_lost'",
        "1",
    );
    let read = |what: &str| {
        let all = tasks.iter().map(|task| {
            house.one(&format!(
                "SELECT {what} FROM given_items WHERE how = 'opened' AND ref GLOB '{task}*'"
            ))
        });
        all.collect::<Vec<_>>()
    };
    assert_eq!(read("title"), ["［消去］", "題2", "題3"]);
    assert_eq!(read("enforced_ai ->> '$.all'"), ["allow", "deny", "allow"]);
    // 送れないものが入ったので、次は送らずに、利用者に確かめる
    house.until(
        "SELECT group_concat(reason) FROM thread_holds",
        "confirm_send",
    );
    assert_eq!(house.arrivals("続けて"), 0);
    drop(live);
}

/// つないでから、担当のある会話を作り、エージェントが本物の `wmh` と `kbp` で制限のあるものを読む。読んだ値が、Turnに
/// 残る
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn what_an_agent_reads_with_the_real_products_tightens_its_turn() {
    let real = Real::new();
    let admin = real.init_wmh();
    let house = &real.house;
    let live = house.start();
    let people = house.get("/api/v1/products/wmh/people");
    assert_eq!(people["people"][0]["ref"], admin.as_str());
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let index = json!({ "name": "索引作り", "kind": "automation" });
    let index = real.made("wmh", &["actor", "add", "--as", &admin], index);
    let data = house.root.path().to_string_lossy().into_owned();
    real.run(
        "kbp",
        &["init", "--data", &data],
        json!({ "admin": admin, "automation": index }),
    );
    real.post("/api/v1/products/kbp/link", json!({}));

    let no_codex: Value = serde_json::from_str(NO_CODEX).unwrap();
    let task = json!({ "title": "架空の仕事", "purpose": "並べる", "conditions": ["並ぶ"], "ai": no_codex });
    let task = real.made("wmh", &["task", "add", "--as", &admin], task);
    let task = task.split('@').next().unwrap();
    let entry =
        json!({ "body": "架空の気づき", "ai": { "all": "allow", "except": { "agy": "deny" } } });
    let entry = real.made("kbp", &["capture", "--as", &admin], entry);

    let run = |argv: &[&str]| json!({ "do": "run", "argv": argv });
    let wait = |file: &str| json!({ "do": "wait", "file": file });
    let script = Kind::Claude.begin(Script::new());
    let script = script
        .with(run(&["wmh", "show", task, "--json"]))
        .with(wait("1.go"));
    let script = script.with(run(&["kbp", "show", &entry, "--json"]));
    house.set_script(&script.then("complete"));

    let new = json!({ "workspace": house.one("SELECT id FROM workspaces"), "actor": "new",
        "actor_name": "担当1", "provider": "claude" });
    let made = real.post("/api/v1/threads", new);
    let thread = made["items"][0]["ref"].as_str().unwrap();
    let thread = thread.rsplit('/').next().unwrap();
    let actor = format!("SELECT actor FROM thread_actors WHERE thread_id = '{thread}'");
    let end = Instant::now() + LIMIT;
    while house.one(&format!("SELECT count(*) FROM ({actor})")) == "0" {
        assert!(Instant::now() < end, "{}", house.picture());
        std::thread::sleep(Duration::from_millis(20));
    }
    let actor = house.one(&actor);
    let found: Vec<_> = real.actors();
    let found = found
        .iter()
        .find(|one| one["ref"] == actor.as_str())
        .unwrap();
    assert_eq!(
        (&found["title"], &found["actor_kind"]),
        (&json!("担当1"), &json!("agent"))
    );

    let words = json!({ "text": "読んで" });
    real.post(&format!("/api/v1/threads/{thread}/inputs"), words);
    let value = format!("SELECT ai FROM turns WHERE thread_id = '{thread}'");
    house.until(&value, NO_CODEX);
    house.go("1.go");
    let state = format!("SELECT state FROM turns WHERE thread_id = '{thread}'");
    house.until(&state, "completed");
    for one in house.records.of("command") {
        assert_eq!(one["code"], 0, "{one}");
        assert!(one["stdout"].as_str().unwrap().contains("架空の"), "{one}");
    }
    let both = r#"{"all":"allow","except":{"agy":"deny","codex":"deny"}}"#;
    assert_eq!(house.one(&value), both);
    let opened = "SELECT group_concat(ref) FROM (SELECT * FROM given_items WHERE how = 'opened' ORDER BY position)";
    let opened = house.one(opened);
    assert!(opened.contains(task) && opened.contains(&entry), "{opened}");
    drop(live);
    // 渡し忘れて、決まった場所に作ったものがない
    for (name, place) in &house.env {
        assert_eq!(std::fs::read_dir(place).unwrap().count(), 0, "{name}");
    }
}

/// 本物の「あなたの番」を利用者として読む。Codexに送れない問いも省かれず、代理の記録から、発端のTurnにたどり着く
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn the_persons_turn_is_read_whole_from_the_real_products() {
    let real = Real::new();
    let admin = real.init_wmh();
    let _live = real.house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let actor = |name: &str, kind: &str| {
        let new = json!({ "name": name, "kind": kind });
        real.made("wmh", &["actor", "add", "--as", &admin], new)
    };
    let (agent, index) = (actor("担当", "agent"), actor("索引", "automation"));
    let data = real.house.root.path().to_string_lossy().into_owned();
    let people = json!({ "admin": admin, "automation": index });
    real.run("kbp", &["init", "--data", &data], people);
    real.post("/api/v1/products/kbp/link", json!({}));
    let ask = |title: &str| {
        let new = json!({ "kind": "decide", "to": admin, "title": title, "text": "どちらにするか",
            "options": [{ "label": "甲" }, { "label": "乙" }], "ai": serde_json::from_str::<Value>(NO_CODEX).unwrap() });
        let made = real.made(
            "wmh",
            &["question", "ask", "--as", &agent, "--for", "ai:claude"],
            new,
        );
        made.split('@').next().unwrap().to_owned()
    };
    let (open, ended) = (ask("まだの問い"), ask("代わりに決めた問い"));
    let source = "acz:thread/00000000000000000000000021#turn=3";
    let proxy = [
        "--decided-by",
        &admin,
        "--source",
        source,
        "--as",
        &agent,
        "--for",
        "ai:claude",
    ];
    let conclude = ["question", "conclude", &ended, "--expect", "1"];
    real.run(
        "wmh",
        &[&conclude[..], &proxy].concat(),
        json!({ "choice": 1 }),
    );
    let all = real.house.get("/api/v1/inbox")["products"].clone();
    assert_eq!(
        (&all[0]["state"], &all[1]["state"]),
        (&json!("read"), &json!("read")),
        "{all}"
    );
    assert_eq!(all[1]["items"], json!([]));
    let items = all[0]["items"].as_array().unwrap();
    let kind = |kind: &str| {
        items
            .iter()
            .find(|one| one["kind"] == kind)
            .unwrap_or_else(|| panic!("{all}"))
    };
    assert!(
        kind("question_decide")["ref"]
            .as_str()
            .unwrap()
            .starts_with(&open)
    );
    let record = kind("proxy_review")["record"].as_str().unwrap();
    // 行の参照を、そのまま渡す。版が付いている
    let seen = kind("proxy_review")["ref"].as_str().unwrap();
    assert!(seen.starts_with(&ended) && seen.contains('@'), "{seen}");
    let told = real
        .house
        .get(&format!("/api/v1/outside?ref={seen}&record={record}"));
    assert_eq!(
        (&told["record"]["source"], &told["record"]["by"]),
        (&json!(source), &json!(agent)),
        "{told}"
    );
    let shown = real.house.get(&format!("/api/v1/outside?ref={open}"));
    assert_eq!(
        (&shown["item"]["title"], &shown["item"]["rev"]),
        (&json!("まだの問い"), &json!(1)),
        "{shown}"
    );
    // 会話を発端にした記録。送れない制限のあるものも数え、番号から後だけも引ける
    let own = format!("acz:thread/{}", real.house.one("SELECT id FROM threads"));
    let from = |turn: u32| format!("{own}#turn={turn}");
    for turn in [2, 5] {
        let new = json!({ "kind": "decide", "to": admin, "title": "発端のある問い", "text": "どちら",
            "options": [{ "label": "甲" }, { "label": "乙" }], "ai": serde_json::from_str::<Value>(NO_CODEX).unwrap() });
        let ask = [
            "question",
            "ask",
            "--as",
            &agent,
            "--source",
            &from(turn),
            "--for",
            "ai:claude",
        ];
        real.made("wmh", &ask, new);
    }
    let note = json!({ "body": "架空の気づき" });
    real.made(
        "kbp",
        &["capture", "--as", &agent, "--source", &from(5)],
        note,
    );
    let path = real.house.thread("wrote");
    let count = |path: &str| {
        let all = real.house.get(path)["products"].clone();
        (all[0]["count"].clone(), all[1]["count"].clone())
    };
    assert_eq!(count(&path), (json!(2), json!(1)));
    assert_eq!(count(&format!("{path}?from=3")), (json!(1), json!(1)));
    assert_eq!(count(&format!("{path}?from=6")), (json!(0), json!(0)));
    let erase = real.house.thread("erase");
    let shown = real.house.get(&erase);
    assert_eq!(shown["wrote"][0]["count"], json!(2), "{shown}");
    let none = real
        .house
        .get("/api/v1/outside?ref=kbp:proposal/00000000000000000000000071");
    assert_eq!(
        (&none["state"], &none["item"]),
        (&json!("read"), &Value::Null),
        "{none}"
    );

    // 消しても、書いたものは残る。会話の方は、失われたと答える
    real.post(&erase, json!({ "seen": shown["seen"] }));
    let links = ["links", &own, "--as", &admin, "--for", "human"];
    let left = real.run("wmh", &links, Value::Null);
    assert_eq!(left["items"].as_array().map(Vec::len), Some(2), "{left}");
    let (_, told, _) = real
        .house
        .acz(&["resolve", &own, "--for", "human", "--json"], &[]);
    let told: Value = serde_json::from_str(&told).unwrap();
    let item = &told["data"]["items"][0];
    assert_eq!(item["status"], json!("lost"), "{told}");
    let value = (&item["ai"]["all"], &item["external"]);
    assert_eq!(value, (&json!("allow"), &json!("none")), "{told}");
}

/// 代理の記録で何を記録したかを、本物の製品の返事から読む。後で決め直していても、行の記録は、そのときの版の答えを出す
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn what_was_recorded_in_my_name_is_read_from_the_real_products() {
    let real = Real::new();
    let admin = real.init_wmh();
    let _live = real.house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let actor = |name: &str, kind: &str| {
        let new = json!({ "name": name, "kind": kind });
        real.made("wmh", &["actor", "add", "--as", &admin], new)
    };
    let (agent, index) = (actor("担当", "agent"), actor("索引", "automation"));
    let other = actor("別の担当", "agent");
    let data = real.house.root.path().to_string_lossy().into_owned();
    let people = json!({ "admin": admin, "automation": index });
    real.run("kbp", &["init", "--data", &data], people);
    real.post("/api/v1/products/kbp/link", json!({}));
    let base = |made: String| made.split('@').next().unwrap().to_owned();
    let source = "acz:thread/00000000000000000000000021#turn=3";
    let proxy = ["--decided-by", &admin, "--source", source, "--as", &agent];
    let by_proxy =
        |words: &[&str], input: Value| real.run("wmh", &[words, &proxy[..]].concat(), input);
    let show = |reference: &str| {
        let words = ["show", reference, "--as", &admin, "--for", "human"];
        real.run("wmh", &words, Value::Null)["items"][0].clone()
    };
    let rev = |reference: &str| show(reference)["rev"].to_string();
    let ask = |title: &str| {
        let new = json!({ "kind": "decide", "to": admin, "title": title, "text": "どちらにするか",
            "options": [{ "label": "甲" }, { "label": "乙" }] });
        base(real.made("wmh", &["question", "ask", "--as", &agent], new))
    };

    let decided = ask("決め直した問い");
    let conclude = ["question", "conclude", &decided, "--expect"];
    by_proxy(
        &[&conclude[..], &[&rev(&decided)]].concat(),
        json!({ "choice": 2 }),
    );
    by_proxy(
        &["question", "reopen", &decided],
        json!({ "reason": "決め直す" }),
    );
    by_proxy(
        &[&conclude[..], &[&rev(&decided)]].concat(),
        json!({ "choice": 1 }),
    );

    let answered = ask("聞き返した問い");
    by_proxy(
        &["question", "answer", &answered],
        json!({ "kind": "counter", "text": "何枚ありますか" }),
    );
    let later = ask("先送りした問い");
    by_proxy(
        &["question", "defer", &later],
        json!({ "condition": "撮影が終わったら" }),
    );

    let reported = |title: &str| {
        let new = json!({ "title": title, "purpose": "目的", "scope": "範囲", "conditions": ["動く"],
            "assignee": agent, "ready": true });
        let task = base(real.made("wmh", &["task", "add", "--as", &admin], new));
        for words in [["task", "take"], ["run", "start"]] {
            real.run(
                "wmh",
                &[&words[..], &[&task, "--as", &agent]].concat(),
                Value::Null,
            );
        }
        let report = json!({ "result": "succeeded", "summary": format!("{title}の報告"), "body": "本文", "checked": "動かした" });
        real.run("wmh", &["run", "report", &task, "--as", &agent], report);
        task
    };
    let waiting = |task: &str| show(task)["detail"]["report_in_review"].clone();
    let taken = reported("受け入れる作業");
    let new = json!({ "title": "目標", "requester": admin, "assignee": agent, "criteria": [{ "text": "写真が出る" }] });
    let goal = base(
        by_proxy(&["goal", "add"], new)["items"][0]["ref"]
            .as_str()
            .unwrap()
            .into(),
    );
    by_proxy(&["goal", "start", &goal], json!({}));
    let criterion = show(&goal)["detail"]["criteria"][0]["id"].clone();
    let assessed = json!({ "criterion": criterion, "result": "unmet", "evidence": [waiting(&taken)], "note": "見た" });
    by_proxy(&["goal", "assess", &goal], assessed);
    by_proxy(&["goal", "edit", &goal], json!({ "title": "直した目標" }));

    let input = json!({ "report": waiting(&taken) });
    by_proxy(&["task", "accept", &taken, "--expect", &rev(&taken)], input);
    by_proxy(
        &["task", "correct", &taken],
        json!({ "reason": "表示が崩れる" }),
    );
    let back = reported("差し戻す作業");
    by_proxy(
        &["task", "return", &back, "--expect", &rev(&back)],
        json!({ "reason": "確かめていない" }),
    );

    let right = json!({ "right": "plan", "to": other, "may_delegate": false });
    by_proxy(&["grant", "give", &back], right);
    let held = [
        "grant", "list", "--to", &other, "--as", &admin, "--for", "human",
    ];
    let held = real.run("wmh", &held, Value::Null)["grants"][0]["id"].clone();
    by_proxy(
        &["grant", "revoke"],
        json!({ "grant": held, "reason": "替える" }),
    );

    let new = json!({ "action": "new", "about": "変更", "reason": "理由", "kind": "知見", "support": "仮説",
        "impact": "通常", "title": "架空の知識", "summary": "要点", "applies_when": "架空の場面",
        "exceptions": ["架空の例外"], "checked_scope": "架空の範囲", "body": "架空の本文",
        "topics": ["写真"], "cues": ["写真"] });
    let proposal = real.made("kbp", &["proposal", "add", "--as", &agent], new);
    let accept = ["proposal", "accept", &proposal, "--expect", "1"];
    real.run("kbp", &[&accept[..], &proxy[..]].concat(), Value::Null);

    let all = real.house.get("/api/v1/inbox")["products"].clone();
    let rows = all.as_array().unwrap().iter();
    let mut told: Vec<(String, String, Value)> = vec![];
    for turn in rows.flat_map(|one| one["items"].as_array().unwrap()) {
        if turn["kind"] != "proxy_review" {
            continue;
        }
        let text = |name: &str| turn[name].as_str().unwrap().to_owned();
        let (reference, record) = (text("ref"), text("record"));
        let path = format!("/api/v1/outside?ref={reference}&record={record}");
        let content = real.house.get(&path)["record"]["content"].clone();
        told.push((text("judgment"), base(reference), content));
    }
    let of = |judgment: &str, reference: &str| {
        let mut all = told
            .iter()
            .filter(|one| one.0 == judgment && one.1 == base(reference.into()));
        let found = all.next().unwrap_or_else(|| panic!("{judgment} {told:?}"));
        found.2.clone()
    };
    // 同じ問いの、前と後の確定。前のものは、前の版の選択肢で出す
    let both = told.iter().filter(|one| one.1 == decided);
    let conclusions: Vec<&Value> = both
        .filter(|one| one.0 == "question conclude")
        .map(|one| &one.2)
        .collect();
    let chosen = |old: bool| {
        let found = conclusions.iter().find(|one| one["old"] == old);
        let found = found.unwrap_or_else(|| panic!("{conclusions:?}"));
        found["choice"]["label"].clone()
    };
    assert_eq!((chosen(true), chosen(false)), (json!("乙"), json!("甲")));
    assert_eq!(of("question reopen", &decided)["kind"], "events");
    assert_eq!(
        of("question answer", &answered)["answers"][0]["text"],
        "何枚ありますか"
    );
    assert_eq!(
        of("question defer", &later)["condition"],
        "撮影が終わったら"
    );
    let made = of("goal add", &goal)["made"].clone();
    assert_eq!(
        made["detail"]["criteria"][0]["text"], "写真が出る",
        "{made}"
    );
    assert_eq!(
        made["detail"]["criteria"][0]["result"],
        Value::Null,
        "{made}"
    );
    assert_eq!(of("goal start", &goal)["kind"], "events");
    assert_eq!(of("goal assess", &goal)["criteria"][0]["result"], "unmet");
    assert_eq!(of("goal edit", &goal)["events"][0]["to"], "直した目標");
    // 受入は、後で訂正しても、受け入れた報告が分かる
    let accepted = of("task accept", &taken);
    assert_eq!(accepted["title"], "受け入れる作業（1回目）", "{accepted}");
    assert_eq!(of("task correct", &taken)["withdrawn"], true);
    assert_eq!(of("task return", &back)["reason"], "確かめていない");
    // 0.9-r16 の WMH は history の権利に grant を返すので、取り消した権利も中身を読める
    for judgment in ["grant give", "grant revoke"] {
        let shown = of(judgment, &back);
        assert_eq!(shown["kind"], "grant", "{judgment}: {shown}");
        assert!(
            shown["grants"]
                .as_array()
                .is_some_and(|grants| !grants.is_empty()),
            "{judgment}: {shown}"
        );
    }
    assert_eq!(of("proposal accept", &proposal)["result"], "accepted");
}

/// 秘密らしい文字列で断ったときに画面が出す形は、本物の製品で、端末からそのまま通る
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn the_shown_way_past_a_secret_like_refusal_works_in_the_real_product() {
    let real = Real::new();
    let admin = real.init_wmh();
    let _live = real.house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let new =
        json!({ "title": "作業", "purpose": "目的", "scope": "範囲", "conditions": ["動く"] });
    let made = real.made("wmh", &["task", "add", "--as", &admin], new);
    let task = made.split('@').next().unwrap();
    let input = json!({ "title": format!("鍵 ghp_{}", "a1".repeat(18)) });
    let position = real.position(task);
    let body = json!({ "what": "task.edit", "ref": task, "expect": 1, "position": position, "input": input });
    let told = real.post("/api/v1/decisions", body);
    assert_eq!(told["state"], json!("refused"), "{told}");
    let said = told["message"].as_str().unwrap();
    let shown = said.split('`').nth(1).unwrap_or_else(|| panic!("{said}"));
    // 利用者がする通り、中身をファイルに書いて、出した形で打つ
    let file = real.house.at("input.json");
    std::fs::write(&file, input.to_string()).unwrap();
    let file = file.to_string_lossy();
    let words = shown.split(' ').skip(1);
    let words: Vec<&str> = words
        .map(|word| if word == "input.json" { &*file } else { word })
        .collect();
    real.run("wmh", &words, Value::Null);
    let after = real.house.get(&format!("/api/v1/outside?ref={task}"));
    assert_eq!(after["item"]["rev"], json!(2), "{after}");
}

/// 画面からの判断が、本物の製品で一度だけ行われる。返事を失って送り直しても増えず、見た後に変わったものには当たらない
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn acz_29_decisions_from_the_screen_are_made_once_in_the_real_products() {
    let real = Real::new();
    let admin = real.init_wmh();
    let live = real.house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let actor = |name: &str, kind: &str| {
        let new = json!({ "name": name, "kind": kind });
        real.made("wmh", &["actor", "add", "--as", &admin], new)
    };
    let (agent, index) = (actor("担当", "agent"), actor("索引", "automation"));
    // 画面の担当を選ぶ欄は、一覧の種類で、自動処理を外す
    let listed = real
        .house
        .get("/api/v1/outside/list?kind=actor&state=active");
    let kind_of = |who: &str| {
        let all = listed["page"]["items"].as_array().unwrap();
        let one = all
            .iter()
            .find(|one| who.starts_with(one["ref"].as_str().unwrap()));
        one.map(|one| one["actor_kind"].clone())
    };
    assert_eq!(
        (kind_of(&agent), kind_of(&index)),
        (Some(json!("agent")), Some(json!("automation"))),
        "{listed}"
    );
    let data = real.house.root.path().to_string_lossy().into_owned();
    let people = json!({ "admin": admin, "automation": index });
    real.run("kbp", &["init", "--data", &data], people);
    real.post("/api/v1/products/kbp/link", json!({}));
    let base = |made: String| made.split('@').next().unwrap().to_owned();
    let ask = |title: &str| {
        let new = json!({ "kind": "decide", "to": admin, "title": title, "text": "どちらにするか",
            "options": [{ "label": "甲" }, { "label": "乙" }] });
        base(real.made("wmh", &["question", "ask", "--as", &agent], new))
    };
    let person = ["--as", &admin, "--for", "human"];
    let state = |reference: &str| {
        let shown = real.run(
            "wmh",
            &[&["show", reference], &person[..]].concat(),
            Value::Null,
        );
        shown["items"][0]["state"].as_str().unwrap().to_owned()
    };
    let decide = |what: &str, reference: &str, expect: Value, input: Value| {
        let position = real.position(reference);
        let body = json!({ "what": what, "ref": reference, "expect": expect, "position": position, "input": input });
        real.post("/api/v1/decisions", body)
    };
    let (first, second, third) = (ask("一つ目"), ask("二つ目"), ask("三つ目"));
    let done = decide(
        "question.conclude",
        &first,
        json!(1),
        json!({ "choice": 2 }),
    );
    assert_eq!(
        (&done["state"], &*state(&first)),
        (&json!("done"), "resolved"),
        "{done}"
    );
    let backup = |product: &str| {
        let made = real.run(product, &["backup", "create", "--as", &admin], Value::Null);
        made["backup"]["id"].clone()
    };
    let backups = ["wmh", "kbp"].map(|one| (one, backup(one)));
    // 返事を保存する前に落ちたのと同じ様子にする。次の判断で係が起き、同じ操作IDで送り直す
    let op = done["op"].as_str().unwrap();
    real.house.sql(&format!(
        "DROP TRIGGER outbox_stay_done; UPDATE outbox SET state = 'pending', result = NULL, finished_at = NULL WHERE op_id = '{op}'"
    ));
    let stale = decide(
        "question.conclude",
        &second,
        json!(9),
        json!({ "choice": 1 }),
    );
    assert_eq!(
        (&stale["state"], &*state(&second)),
        (&json!("conflict"), "open"),
        "{stale}"
    );
    let again = format!("SELECT state FROM outbox WHERE op_id = '{op}'");
    real.house.until(&again, "done");
    let past = real.run(
        "wmh",
        &[&["history", &first], &person[..]].concat(),
        Value::Null,
    );
    let events = past["events"].as_array().unwrap();
    let ends = events.iter().filter(|one| one["to"] == "resolved");
    assert_eq!(
        ends.map(|one| one["op"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [op]
    );

    let source = "acz:thread/00000000000000000000000021#turn=3";
    let proxy = [
        "--expect",
        "1",
        "--decided-by",
        &admin,
        "--source",
        source,
        "--as",
        &agent,
    ];
    let conclude = [&["question", "conclude", &third], &proxy[..]].concat();
    real.run("wmh", &conclude, json!({ "choice": 1 }));
    let turns = real.house.get("/api/v1/inbox?product=wmh")["products"][0]["items"].clone();
    let review = turns
        .as_array()
        .unwrap()
        .iter()
        .find(|one| one["kind"] == "proxy_review");
    let input = json!({ "record": review.unwrap()["record"], "reason": "まだ決めていない" });
    let done = decide("review.cancel", &third, Value::Null, input);
    assert_eq!(
        (&done["state"], &*state(&third)),
        (&json!("done"), "open"),
        "{done}"
    );

    let new = json!({ "title": "作業", "purpose": "目的", "scope": "範囲", "conditions": ["動く"],
        "assignee": agent, "ready": true });
    let task = base(real.made("wmh", &["task", "add", "--as", &admin], new));
    for words in [["task", "take"], ["run", "start"]] {
        let words = [&words[..], &[&task, "--as", &agent]].concat();
        real.run("wmh", &words, Value::Null);
    }
    let report = json!({ "result": "succeeded", "summary": "終えた", "body": "本文", "checked": "動かした" });
    real.run("wmh", &["run", "report", &task, "--as", &agent], report);
    let shown = real.house.get(&format!("/api/v1/outside?ref={task}"))["item"].clone();
    let input = json!({ "report": shown["detail"]["report_in_review"] });
    let done = decide("task.accept", &task, shown["rev"].clone(), input);
    assert_eq!(
        (&done["state"], &*state(&task)),
        (&json!("done"), "done"),
        "{done}"
    );

    let new = json!({ "action": "new", "about": "変更", "reason": "理由", "kind": "知見", "support": "仮説",
        "impact": "通常", "title": "架空の知識", "summary": "要点", "applies_when": "架空の場面",
        "exceptions": ["架空の例外"], "checked_scope": "架空の範囲", "body": "架空の本文",
        "topics": ["写真"], "cues": ["写真"] });
    let proposal = real.made("kbp", &["proposal", "add", "--as", &agent], new);
    let done = decide("proposal.accept", &proposal, json!(1), json!({}));
    assert_eq!(done["state"], json!("done"), "{done}");
    let shown = real.house.get(&format!("/api/v1/outside?ref={proposal}"));
    assert_eq!(shown["item"]["state"], json!("accepted"), "{shown}");

    // 保管と一緒に、担当を「活動の終わり」にする
    real.house.sql(&format!(
        "INSERT INTO thread_actors (thread_id, actor, attached_at) SELECT id, '{agent}', 'x' FROM threads"
    ));
    let body = json!({ "letters": [], "inputs": [], "unrecorded": 0, "retire": true });
    real.post(&real.house.thread("archive"), body);
    let sent = "SELECT state FROM outbox WHERE command = 'actor edit'";
    real.house.until(sent, "done");
    let all = real.actors();
    let ended = all.iter().find(|one| one["ref"] == agent.as_str());
    assert_eq!(ended.unwrap()["state"], json!("retired"), "{all:?}");

    // 両方を、一つ目の確定の直後の控えに戻す。残っている一つ目はそのままで、後の三つが消えたと分かる。自動では送り直さず、選べば
    // 同じ操作IDで行われる
    live.kill();
    for (product, number) in backups {
        let restore = ["backup", "restore", "--as", &admin];
        real.run(product, &restore, json!({ "backup": number }));
    }
    real.house.sql("UPDATE meta SET crashed_at = NULL");
    let _live = real.house.start();
    let lost = "SELECT group_concat(what, ' ') FROM (SELECT input ->> '$.what' AS what FROM outbox WHERE state = 'missing' ORDER BY 1)";
    real.house
        .until(lost, "actor.retire proposal.accept task.accept");
    assert_eq!(real.house.one(&again), "done");
    let retired = || {
        let all = real.actors();
        let one = all.iter().find(|one| one["ref"] == agent.as_str());
        one.unwrap()["state"] == "retired"
    };
    assert!(!retired());
    let op = real
        .house
        .one("SELECT op_id FROM outbox WHERE command = 'actor edit'");
    let sent = real.post(
        &format!("/api/v1/decisions/{op}/resend"),
        json!({ "position": real.position(&agent) }),
    );
    assert!(sent["state"] == "done" && retired(), "{sent}");
}

/// 本物のKBPの変化を読み、画面で差し戻した変更案の判断が、待っている会話に一度だけ届く
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn a_ruling_in_the_real_kbp_reaches_the_waiting_talk() {
    let real = Real::new();
    let admin = real.init_wmh();
    let house = &real.house;
    let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
    let quick = "[intervals]\nchanges_viewing_seconds = 0.5\nchanges_waiting_seconds = 0.5\n";
    std::fs::write(
        house.at("conf/rest.toml"),
        rest.replace("[intervals]\n", quick),
    )
    .unwrap();
    let _live = house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let actor = |name: &str, kind: &str| {
        let new = json!({ "name": name, "kind": kind });
        real.made("wmh", &["actor", "add", "--as", &admin], new)
    };
    let (agent, index) = (actor("担当", "agent"), actor("索引", "automation"));
    let data = house.root.path().to_string_lossy().into_owned();
    real.run(
        "kbp",
        &["init", "--data", &data],
        json!({ "admin": admin, "automation": index }),
    );
    real.post("/api/v1/products/kbp/link", json!({}));
    house.until(
        "SELECT count(*) FROM feed_positions WHERE purpose = 'inputs'",
        "2",
    );
    let new = json!({ "action": "new", "about": "変更", "reason": "理由", "kind": "知見", "support": "仮説",
        "impact": "通常", "title": "架空の知識", "summary": "要点", "applies_when": "架空の場面",
        "exceptions": ["架空の例外"], "checked_scope": "架空の範囲", "body": "架空の本文",
        "topics": ["写真"], "cues": ["写真"] });
    let proposal = real.made("kbp", &["proposal", "add", "--as", &agent], new);
    let target = proposal.split('@').next().unwrap();
    house.sql(&format!(
        "INSERT INTO thread_holds (thread_id, reason, at) SELECT id, 'stopped', 'x' FROM threads;
         INSERT INTO awaited (id, thread_id, target_ref, asked_at) SELECT printf('%026d', 1), id, '{target}', 'x' FROM threads"
    ));
    let body = json!({ "what": "proposal.return", "ref": proposal, "expect": 1, "position": real.position(&proposal), "input": { "reason": "例が足りない" } });
    assert_eq!(real.post("/api/v1/decisions", body)["state"], json!("done"));
    let arrived = "SELECT count(*) || max(body LIKE '%差し戻された%例が足りない%') FROM turn_inputs WHERE kind = 'kbp'";
    house.until(arrived, "11");
}

/// WMHなしでも、KBPで厳しくしたものは、次のTurnでcodexに渡らない。ACZを控えから戻した後も、KBPを読み直し終えて、
/// 止まっている間に厳しくしたものを拾う
#[test]
#[ignore = "本物の kbp の場所が要る"]
fn kbp_alone_what_was_closed_does_not_reach_codex() {
    const NAME: &str = "架空の利用者";
    let real = Real::kbp_alone();
    let house = &real.house;
    let run = |argv: &[&str]| json!({ "do": "run", "argv": argv });
    let kind = Kind::Claude;
    let script = kind.begin(Script::new().with(launch(1)));
    let script = script
        .with(run(&["kbp", "open", "<known.txt", "--json"]))
        .with(text("秘密を引いた返答"))
        .then("complete");
    let script = Kind::Codex.begin(script.with(launch(2)));
    house.set_script(&script.with(text("二番の返答")).then("complete"));
    let live = house.start();
    real.post("/api/v1/products/kbp/init", json!({ "user_name": NAME }));
    real.post("/api/v1/products/kbp/link", json!({ "user_name": NAME }));

    let person = format!("name:{NAME}");
    let shared = ["--as", &person, "--for", "human"];
    let new = json!({ "action": "new", "about": "変更", "reason": "理由", "kind": "知見", "support": "仮説",
        "impact": "通常", "title": "渡せなくなる知識", "summary": "架空の要点", "applies_when": "架空の場面",
        "exceptions": ["架空の例外"], "checked_scope": "架空の範囲", "body": "架空の本文",
        "topics": ["写真"], "cues": ["写真"] });
    let known = real.run(
        "kbp",
        &[&["proposal", "add", "--accept"], &shared[..]].concat(),
        new,
    );
    let known = known["items"][1]["ref"].as_str().unwrap().to_owned();
    std::fs::write(house.at("work/known.txt"), &known).unwrap();

    let new = json!({ "workspace": house.one("SELECT id FROM workspaces"), "provider": "claude" });
    let made = real.post("/api/v1/threads", new);
    let thread = made["items"][0]["ref"].as_str().unwrap();
    let thread = thread.rsplit('/').next().unwrap();
    let inputs = format!("/api/v1/threads/{thread}/inputs");
    real.post(&inputs, json!({ "text": "一番の依頼" }));
    house.until(STATES, "completed");
    let opened = house.one("SELECT group_concat(ref) FROM given_items WHERE how = 'opened'");
    assert!(opened.contains(&known), "{opened}");
    let own = [("ACZ_FOR", "human")];
    let acz = |args: &[&str]| {
        let args = [args, &["--json"]].concat();
        let (code, out, err) = house.acz(&args, &own);
        assert_eq!(code, Some(0), "{out}{err}");
        serde_json::from_str::<Value>(&out).unwrap()["data"].clone()
    };
    let made = acz(&["backup", "create", "--op", &new_operation()]);

    let hide = |ai: &str| {
        let args = ["visibility", &known, "--ai", ai, "--reason", "架空のわけ"];
        real.run("kbp", &[&args[..], &shared].concat(), Value::Null);
    };
    hide("allow,codex=deny");
    let path = format!("/api/v1/threads/{thread}/switch");
    let check = || house.get(&format!("{path}?provider=codex"));
    let only = |seen: &Value| seen["blocked"] == json!([1]) && seen["unconfirmed"] == json!([]);
    let seen = check();
    assert!(only(&seen), "{seen}");
    let value = format!("SELECT enforced_ai FROM given_items WHERE ref = '{known}'");
    assert_eq!(house.one(&value), NO_CODEX);

    live.kill();
    house.sql("UPDATE meta SET crashed_at = NULL");
    // ACZが知らないうちに、もっと厳しくする
    hide("allow,codex=deny,agy=deny");
    acz(&[
        "backup",
        "restore",
        made["backup"]["id"].as_str().unwrap(),
        "--only",
        "acz",
    ]);
    let _live = house.start();
    let read =
        "SELECT group_concat((generation IS (SELECT generation FROM meta)) || (position IS NULL))
                FROM feed_positions WHERE product = 'kbp' AND purpose = 'visibility'";
    house.until(read, "10");
    let neither = r#"{"all":"allow","except":{"agy":"deny","codex":"deny"}}"#;
    house.until(&value, neither);

    let seen = check();
    assert!(only(&seen), "{seen}");
    let body = json!({ "operation": new_operation(), "provider": "codex", "check": seen["check"],
                       "answer": "cut" });
    let told = house.change("POST", &path, &body);
    assert_eq!(told.status, 200, "{told:?}");
    let before = house.records.of("stdin").len();
    real.post(&inputs, json!({ "text": "二番の依頼" }));
    // 控えから戻した会話は、利用者が再開するまで止まる
    let release = json!({ "reason": "recovery", "peer": null });
    real.post(&format!("/api/v1/threads/{thread}/release"), release);
    house.until(STATES, "completed completed");
    let got: String = house.records.of("stdin")[before..]
        .iter()
        .map(Value::to_string)
        .collect();
    assert!(got.contains("二番の依頼"), "{got}");
    for words in ["秘密を引いた返答", "渡せなくなる知識", "架空の要点"] {
        assert!(!got.contains(words), "{words}\n{got}");
    }
}

/// 名前に `part` の入ったファイルを、読めるが、置き換えられないように持つ
#[cfg(windows)]
fn hold(folder: &std::path::Path, part: &str) -> Vec<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut held = vec![];
    for file in std::fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        if path.is_dir() {
            held.extend(hold(&path, part));
        } else if path.to_string_lossy().contains(part) {
            let file = std::fs::File::options()
                .read(true)
                .share_mode(1)
                .open(&path);
            held.extend(file);
        }
    }
    held
}

/// 本物のWMHとKBPと、ACZの会話から、同じ文字列を一度の操作で消す。使用中の控えがあれば残りとして示し、文字列を入れ直すと、
/// 同じ操作IDで続きを終える
#[cfg(windows)]
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn acz_46_a_word_is_erased_from_the_real_products() {
    const KEY: &str = "hidden-word-77";
    let real = Real::new();
    let admin = real.init_wmh();
    let house = &real.house;
    let said = Kind::Claude
        .begin(Script::new())
        .with(text(&format!("鍵は {KEY} です")));
    house.set_script(&said.then("complete"));
    let live = house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let shared = ["--as", &admin];
    let new = json!({ "name": "索引", "kind": "automation" });
    let index = real.made("wmh", &[&["actor", "add"], &shared[..]].concat(), new);
    let data = house.root.path().to_string_lossy().into_owned();
    let people = json!({ "admin": admin, "automation": index });
    real.run("kbp", &["init", "--data", &data], people);
    real.post("/api/v1/products/kbp/link", json!({}));
    let doc = json!({ "title": "架空の文書", "summary": "要点", "body": format!("本文 {KEY}") });
    real.made("wmh", &[&["doc", "add"], &shared[..]].concat(), doc);
    let entry = json!({ "body": format!("投入 {KEY}") });
    real.made("kbp", &[&["capture"], &shared[..]].concat(), entry);
    for product in ["wmh", "kbp"] {
        real.run(
            product,
            &[&["backup", "create"], &shared[..]].concat(),
            Value::Null,
        );
    }
    house.say("一番");
    house.until(STATES, "completed");

    let look = |of: Option<&str>| {
        let told = house.change(
            "POST",
            "/api/v1/erasures/look",
            &json!({ "word": KEY, "of": of }),
        );
        assert_eq!(told.status, 200, "{told:?}");
        told.body
    };
    let seen = look(None);
    let counts: Vec<_> = seen["products"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one["count"].as_u64())
        .collect();
    assert_eq!(
        (counts, &seen["whole"]),
        (vec![Some(1); 3], &json!(true)),
        "{seen}"
    );
    let states = "SELECT group_concat(product || ':' || state, ' ') FROM (SELECT * FROM erasures_elsewhere ORDER BY product = 'acz', product = 'kbp')";
    let idle = || {
        let end = Instant::now() + LIMIT;
        while !house.get("/api/v1/erasures")["erasures"][0]["now"].is_null() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(20));
        }
        house.get("/api/v1/erasures")["erasures"][0].clone()
    };
    let held = hold(&house.root.path().join("main/ocean/backups"), ".sqlite3");
    assert!(!held.is_empty());
    let body = json!({ "word": KEY, "seen": seen["seen"], "reason": "架空の鍵を貼った" });
    let op = real.post("/api/v1/erasures", body)["op"]
        .as_str()
        .unwrap()
        .to_owned();
    let one = idle();
    assert_eq!(
        house.one(states),
        "wmh:done kbp:pending acz:done",
        "{one:#}"
    );
    let left = &one["products"][1]["result"]["remaining"];
    assert!(left.to_string().contains(".sqlite3"), "{one:#}");
    drop(held);
    let seen = look(Some(&op));
    assert_eq!(seen["whole"], json!(false), "{seen:#}");
    let body = json!({ "word": KEY, "seen": seen["seen"] });
    let told = house.change("POST", &format!("/api/v1/erasures/{op}/resume"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    let one = idle();
    assert_eq!(house.one(states), "wmh:done kbp:done acz:done", "{one:#}");
    let seen = look(None);
    let all = seen["products"].as_array().unwrap();
    assert!(all.iter().all(|one| one["count"] == json!(0)), "{seen}");

    // サーバーを止めて、端末から。途中で止まったら、同じ操作IDで終える
    const OTHER: &str = "another-word-88";
    live.kill();
    let doc = json!({ "title": "架空の文書", "summary": "要点", "body": format!("本文 {OTHER}") });
    real.made("wmh", &[&["doc", "add"], &shared[..]].concat(), doc);
    let entry = json!({ "body": format!("投入 {OTHER}") });
    real.made("kbp", &[&["capture"], &shared[..]].concat(), entry);
    let backup = [&["backup", "create"], &shared[..]].concat();
    real.run("kbp", &backup, Value::Null);
    let base = ["redact", "--everywhere", "--match", "-", "--as", &admin];
    let ask = |more: &[&str]| -> Value {
        let args = [&base[..], more, &["--json"]].concat();
        let (_, out, err) = house.acz_with(&args, &[("ACZ_FOR", "human")], OTHER);
        assert!(!out.contains(OTHER) && !err.contains(OTHER), "{out}{err}");
        serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}{err}"))
    };
    let brief = |told: &Value| {
        let all = told["data"]["products"].as_array();
        let all = all.unwrap_or_else(|| panic!("{told:#}")).iter();
        all.map(|one| one["state"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let seen = ask(&["--dry-run"]);
    assert_eq!(brief(&seen), "read read read");
    let held = hold(&house.root.path().join("main/ocean/backups"), ".sqlite3");
    let op = new_operation();
    let first = ask(&["--reason", "架空の鍵を貼った", "--op", &op]);
    assert_eq!(brief(&first), "done pending done", "{first:#}");
    assert_eq!(first["data"]["pending"], true);
    drop(held);
    let mut last = ask(&["--op", &op]);
    if last["ok"] == false {
        // 残りは控えの中だけなので、初めの件数と違うことがある。示された件数を確かめて渡す
        let say = last["error"]["message"].as_str().unwrap().to_owned();
        let count = say
            .split("--count ")
            .nth(1)
            .unwrap_or_else(|| panic!("{last:#}"));
        let count = count.split('`').next().unwrap();
        last = ask(&["--op", &op, "--count", count]);
    }
    assert_eq!(brief(&last), "done done done", "{last:#}");
    let seen = ask(&["--dry-run"]);
    let all = seen["data"]["products"].as_array().unwrap();
    assert!(all.iter().all(|one| one["count"] == json!(0)), "{seen:#}");

    // WMHだけが断った後に、違う文字列で続けても、WMHの操作IDを使わない。正しい文字列で続ければ消える
    const THIRD: &str = "third-word-99";
    let doc = json!({ "title": "架空の文書", "summary": "要点", "body": format!("本文 {THIRD}") });
    real.made("wmh", &[&["doc", "add"], &shared[..]].concat(), doc);
    let rest = std::fs::read_to_string(house.at("conf/acz.toml")).unwrap();
    let away = rest.replace("wmh.exe", "no-wmh.exe");
    assert_ne!(away, rest);
    std::fs::write(house.at("conf/acz.toml"), away).unwrap();
    let ask = |word: &str, more: &[&str]| -> Value {
        let args = [&base[..], more, &["--json"]].concat();
        let (_, out, err) = house.acz_with(&args, &[("ACZ_FOR", "human")], word);
        serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}{err}"))
    };
    let op = new_operation();
    let why = ["--reason", "架空の鍵を貼った", "--accept-unread", "wmh"];
    let first = ask(THIRD, &[&why[..], &["--op", &op]].concat());
    assert_eq!(brief(&first), "waiting done done", "{first:#}");
    std::fs::write(house.at("conf/acz.toml"), rest).unwrap();
    let wrong = ask("fourth-word-00", &["--op", &op, "--count", "wmh=0"]);
    assert_eq!(brief(&wrong), "waiting done done", "{wrong:#}");
    assert_eq!(wrong["data"]["products"][0]["unsure"], true, "{wrong:#}");
    let done = ask(THIRD, &["--op", &op, "--count", "wmh=1"]);
    assert_eq!(brief(&done), "done done done", "{done:#}");
    let seen = ask(THIRD, &["--dry-run"]);
    assert_eq!(seen["data"]["products"][0]["count"], 0, "{seen:#}");
}

/// 本物のWMHで、画面から起票し、直し、任せ、取り消し、公開範囲を緩め、止まった実行を「不明」にする
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn the_work_of_the_real_wmh_is_made_and_delegated_from_the_screen() {
    let real = Real::new();
    let admin = real.init_wmh();
    let _live = real.house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let agent = json!({ "name": "担当", "kind": "agent" });
    let agent = real.made("wmh", &["actor", "add", "--as", &admin], agent);
    let list = |query: &str| {
        let told = real.house.get(&format!("/api/v1/outside/list?{query}"));
        assert_eq!(told["state"], json!("read"), "{told}");
        told
    };
    let make = |what: &str, input: Value| {
        let position = list("kind=goal")["position"].clone();
        let done = real.post(
            "/api/v1/decisions",
            json!({ "what": what, "position": position, "input": input }),
        );
        assert_eq!(done["state"], json!("done"), "{done}");
        let made = done["items"][0]["ref"].as_str().unwrap();
        made.split('@').next().unwrap().to_owned()
    };
    // 見た更新番号で、送る
    let act = |what: &str, target: &str, input: Value, seen: Value| {
        let shown = real.house.get(&format!("/api/v1/outside?ref={target}"));
        let done = real.post(
            "/api/v1/decisions",
            json!({ "what": what, "ref": target, "expect": shown["item"]["rev"],
            "position": shown["position"], "input": input, "seen": seen }),
        );
        assert_eq!(done["state"], json!("done"), "{what} {done}");
    };
    let none = Value::Null;
    let goal = make(
        "goal.add",
        json!({ "title": "架空の目標", "summary": "要点", "assignee": agent, "criteria": [{ "text": "条件" }] }),
    );
    let task = make(
        "task.add",
        json!({ "title": "架空の作業", "purpose": "目的", "conditions": ["条件"], "goals": [goal],
        "requester": admin, "assignee": agent, "ready": true }),
    );
    let question = make(
        "question.ask",
        json!({ "kind": "decide", "to": admin, "title": "架空の問い", "text": "どちら", "options": [{ "label": "甲" }, { "label": "乙" }], "links": [task] }),
    );
    act("goal.edit", &goal, json!({ "summary": "" }), none.clone());
    act("goal.start", &goal, json!({}), none.clone());
    act(
        "task.edit",
        &task,
        json!({ "title": "直した作業" }),
        none.clone(),
    );
    act(
        "question.edit",
        &question,
        json!({ "recommended": 2 }),
        none.clone(),
    );
    let found = list(&format!("kind=task&goal={goal}&depth=direct&state=ready"));
    assert_eq!(
        found["page"]["items"][0]["title"],
        json!("直した作業"),
        "{found}"
    );

    // 任せる、見る、取り消す
    let give = json!({ "right": "accept", "to": agent });
    act("grant.give", &task, give.clone(), none.clone());
    let grants = || {
        real.house
            .get(&format!("/api/v1/outside/grants?target={task}"))["grants"]
            .clone()
    };
    let given = grants();
    assert_eq!(
        (given[0]["right"].clone(), given.as_array().unwrap().len()),
        (json!("accept"), 1),
        "{given}"
    );
    act(
        "grant.revoke",
        &task,
        json!({ "grant": given[0]["id"], "reason": "わけ" }),
        none.clone(),
    );
    assert_eq!(grants(), json!([]));

    // 厳しくするのはすぐ。緩めるのは、何が緩むかを見てから
    let closed = json!({ "ai": { "all": "allow", "except": { "codex": "deny" } } });
    act("visibility", &goal, closed, none.clone());
    let open = json!({ "ai": { "all": "allow", "except": {} }, "linked": true });
    let rev = real.house.get(&format!("/api/v1/outside?ref={goal}"))["item"]["rev"].clone();
    let look = |rev: &Value| {
        let ask = json!({ "what": "visibility", "ref": goal, "expect": rev, "input": open });
        let told = real.house.change("POST", "/api/v1/decisions/try", &ask);
        told.body["changes"].clone()
    };
    assert_eq!(look(&json!(99))["refused"]["code"], json!("conflict"));
    let shown = look(&rev);
    let items = shown["items"].as_array().unwrap();
    assert!(
        items.len() >= 2 && items.iter().all(|one| one["opens"] == json!(["codex"])),
        "{shown}"
    );
    act("visibility", &goal, open.clone(), shown["seen"].clone());
    assert_eq!(
        real.house.get(&format!("/api/v1/outside?ref={task}"))["item"]["ai"]["except"],
        json!({})
    );

    // 担当が止まって、実行中のまま残った
    let own = ["--as", &agent, "--for", "ai:claude"];
    real.run(
        "wmh",
        &[&["task", "take", &task], &own[..]].concat(),
        Value::Null,
    );
    let start = [&["run", "start", &task], &own[..]].concat();
    real.run("wmh", &start, Value::Null);
    let runs = list("kind=run&state=running");
    let run = runs["page"]["items"][0]["ref"]
        .as_str()
        .unwrap_or_else(|| panic!("{runs}"))
        .to_owned();
    act(
        "run.settle",
        &run,
        json!({ "to": "unknown", "reason": "会話が止まった" }),
        none,
    );
    assert_eq!(list("kind=run&state=running")["page"]["items"], json!([]));
    // どの操作も、対象の履歴に、操作IDで残る。相手が控えから戻った後に、消えたかを確かめられる
    let ops = real.house.one("SELECT group_concat(op_id || ' ' || CASE WHEN input ->> '$.ref' LIKE '%/%' THEN input ->> '$.ref' ELSE result ->> '$.items[0].ref' END) FROM outbox");
    for one in ops.split(',') {
        let (op, target) = one.split_once(' ').unwrap();
        let target = target.split('@').next().unwrap();
        let person = ["--as", &admin, "--for", "human", "--limit", "200"];
        let past = real.run(
            "wmh",
            &[&["history", target], &person[..]].concat(),
            Value::Null,
        );
        assert!(past.to_string().contains(op), "{one} {past}");
    }
}

/// 本物のWMHとKBPを相手に、画面だけで、同じ文字列を消し、残った製品を続ける。文字列は、画面に残らない
#[cfg(windows)]
#[test]
#[ignore = "本物の wmh と kbp の場所と、組み立てた画面と Edge が要る"]
fn acz_46_a_word_is_erased_from_the_real_products_on_the_screen() {
    const KEY: &str = "hidden-word-77";
    let web = edge::web().expect("`apps/web` で `npm run build` を行い、Edgeを使えるようにする");
    let mut real = Real::new();
    real.house.web = Some(web);
    let admin = real.init_wmh();
    let house = &real.house;
    let said = Kind::Claude
        .begin(Script::new())
        .with(text(&format!("鍵は {KEY} です")));
    house.set_script(&said.then("complete"));
    let _live = house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let shared = ["--as", &admin];
    let new = json!({ "name": "索引", "kind": "automation" });
    let index = real.made("wmh", &[&["actor", "add"], &shared[..]].concat(), new);
    let data = house.root.path().to_string_lossy().into_owned();
    let people = json!({ "admin": admin, "automation": index });
    real.run("kbp", &["init", "--data", &data], people);
    real.post("/api/v1/products/kbp/link", json!({}));
    let doc = json!({ "title": "架空の文書", "summary": "要点", "body": format!("本文 {KEY}") });
    real.made("wmh", &[&["doc", "add"], &shared[..]].concat(), doc);
    let entry = json!({ "body": format!("投入 {KEY}") });
    real.made("kbp", &[&["capture"], &shared[..]].concat(), entry);
    for product in ["wmh", "kbp"] {
        let words = [&["backup", "create"], &shared[..]].concat();
        real.run(product, &words, Value::Null);
    }
    house.say("一番");
    house.until(STATES, "completed");

    let (code, link, told) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{told}");
    let mut edge = edge::Edge::open();
    edge.width(1280);
    edge.go(link.trim());
    edge.see("つながっている");
    let gone = format!(
        "(() => [document.documentElement.outerHTML, ...[...document.querySelectorAll('input, textarea')].map((one) => one.value),
            JSON.stringify(localStorage), location.href, document.title].every((one) => !one.includes('{KEY}')))()"
    );
    let held = hold(&house.root.path().join("main/ocean/backups"), ".sqlite3");
    assert!(!held.is_empty());
    edge.press("設定");
    edge.press("秘密を消す…");
    edge.fill("消す文字列", KEY);
    edge.press("探す");
    for words in [
        "WMH：1件",
        "KBP：1件",
        "ACZ：1件",
        "3製品の中には、ここに出ているほかにはありません",
        "消えずに残るもの",
    ] {
        edge.see(words);
    }
    edge.fill("わけ", "架空の鍵を貼った");
    edge.press("消す");
    edge.see("済んでいない製品があります");
    for words in [
        "WMH：消しました",
        "KBP：終わっていません",
        ".sqlite3",
        "ACZ：消しました",
    ] {
        edge.see(words);
    }
    edge.wait(&gone);
    edge.press("閉じる");
    drop(held);
    edge.press("続きを消す…");
    edge.fill("消す文字列", KEY);
    edge.press("探す");
    edge.see("初めに見せた件数：1件");
    edge.press("続きを消す");
    edge.see("消し終えました");
    edge.wait(&gone);
    edge.press("閉じる");
    edge.miss("終わっていない消去");
    let found = house.change("POST", "/api/v1/erasures/look", &json!({ "word": KEY }));
    let all = found.body["products"].as_array().unwrap().clone();
    assert!(all.iter().all(|one| one["count"] == json!(0)), "{found:?}");
    assert!(edge.wrong.is_empty(), "{:?}", edge.wrong);
}

/// 本物のWMHを相手に、「仕事」の画面で、一覧を続きまで読み、目標で絞り、詳細で条件、報告、つながり、任せたものを読む
#[cfg(windows)]
#[test]
#[ignore = "本物の wmh と kbp の場所と、組み立てた画面と Edge が要る"]
fn the_work_of_the_real_wmh_is_read_on_the_screen() {
    let web = edge::web().expect("`apps/web` で `npm run build` を行い、Edgeを使えるようにする");
    let mut real = Real::new();
    real.house.web = Some(web);
    let admin = real.init_wmh();
    let house = &real.house;
    let _live = house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let base = |made: String| made.split('@').next().unwrap().to_owned();
    let make = |words: &[&str], by: &str, input: Value| {
        base(real.made("wmh", &[words, &["--as", by]].concat(), input))
    };
    let agent = make(
        &["actor", "add"],
        &admin,
        json!({ "name": "架空のリード", "kind": "agent" }),
    );
    let goal = make(
        &["goal", "add"],
        &admin,
        json!({ "title": "架空の目標", "outcome": "架空の状態", "criteria": [{ "text": "架空の達成の条件" }] }),
    );
    let new = |title: &str| json!({ "title": title, "purpose": "目的", "scope": "範囲", "conditions": ["架空の条件が満ちる"], "goals": [goal], "assignee": agent, "ready": true });
    // 初めの1ページは50件まで。いちばん初めと終わりに作ったものが、どちらも読めること
    for number in 0..51 {
        make(
            &["task", "add"],
            &admin,
            new(&format!("架空の作業{number:02}")),
        );
    }
    let task = make(&["task", "add"], &admin, new("架空の報告ずみの作業"));
    for words in [["task", "take"], ["run", "start"]] {
        let words = [&words[..], &[&task, "--as", &agent]].concat();
        real.run("wmh", &words, Value::Null);
    }
    let report = json!({ "result": "succeeded", "summary": "終えた", "body": "架空の報告の本文", "checked": "動かした" });
    real.run("wmh", &["run", "report", &task, "--as", &agent], report);
    let ask = json!({ "kind": "decide", "to": admin, "title": "架空の問い", "text": "どちらにするか",
        "options": [{ "label": "甲" }, { "label": "乙" }], "links": [goal] });
    make(&["question", "ask"], &agent, ask);
    real.run(
        "wmh",
        &["grant", "give", &goal, "--as", &admin],
        json!({ "right": "plan", "to": agent }),
    );
    real.run(
        "wmh",
        &["grant", "give", &task, "--as", &admin],
        json!({ "right": "accept", "to": agent }),
    );

    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    let mut edge = edge::Edge::open();
    edge.width(1280);
    edge.go(link.trim());
    edge.see("つながっている");
    edge.press("仕事");
    edge.see("ここまで50件");
    edge.press("もっと読む");
    edge.miss("ここまで50件");
    edge.wait("document.querySelectorAll('.record').length === 52");
    edge.fill("状態で絞る", "in_review");
    edge.wait("document.querySelectorAll('.record').length === 1");
    edge.press("架空の報告ずみの作業");
    for words in [
        "架空の条件が満ちる",
        "受入を待っている報告",
        "架空の報告の本文",
        "架空のリード",
        "結果を受け入れる、差し戻す。",
    ] {
        edge.see(words);
    }
    edge.miss("名前を取得できない");
    edge.press("架空の目標");
    edge.see("架空の達成の条件");
    edge.see("作業を起票して目標に結ぶ");
    edge.press("問い");
    edge.see("架空の問い");
    edge.press("架空の問い");
    edge.see("甲");
    edge.see("結んだもの");
    edge.press("作業");
    edge.wait("document.querySelectorAll('.record').length === 50");
    edge.press("任せたもの");
    edge.see("架空のリード");
    edge.see("架空の報告ずみの作業");
    edge.see("作業を起票して目標に結ぶ");
    edge.miss("取得できない");
}

/// 直す欄の、送るボタンが押せる。待たずに「直す」を押すと、開け閉めの「直す…」に当たって欄が閉じる
#[cfg(windows)]
const SENDABLE: &str =
    "!!document.querySelector('form[aria-label=直す] button.main:not(:disabled)')";

/// 本物のWMHを相手に、「仕事」の画面から、起票、直し、任せる、取り消し、公開範囲、中止、やり直し、実行の締めを一度ずつ行う
#[cfg(windows)]
#[test]
#[ignore = "本物の wmh と kbp の場所と、組み立てた画面と Edge が要る"]
fn the_work_of_the_real_wmh_is_changed_on_the_screen() {
    let web = edge::web().expect("`apps/web` で `npm run build` を行い、Edgeを使えるようにする");
    let mut real = Real::new();
    real.house.web = Some(web);
    let admin = real.init_wmh();
    let house = &real.house;
    let _live = house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let base = |made: String| made.split('@').next().unwrap().to_owned();
    let make = |words: &[&str], by: &str, input: Value| {
        base(real.made("wmh", &[words, &["--as", by]].concat(), input))
    };
    let agent = make(
        &["actor", "add"],
        &admin,
        json!({ "name": "架空のリード", "kind": "agent" }),
    );
    let stuck = make(
        &["task", "add"],
        &admin,
        json!({ "title": "架空の止まった作業", "purpose": "目的", "conditions": ["架空の条件"], "assignee": agent, "ready": true }),
    );
    for words in [["task", "take"], ["run", "start"]] {
        let words = [&words[..], &[&stuck, "--as", &agent]].concat();
        real.run("wmh", &words, Value::Null);
    }
    let showed = |reference: &str| {
        let told = real.run("wmh", &["show", reference, "--as", &admin], Value::Null);
        told["items"][0].clone()
    };

    let (code, link, said) = house.acz(&["open", "--print"], &[]);
    assert_eq!(code, Some(0), "{said}");
    let mut edge = edge::Edge::open();
    edge.width(1280);
    edge.go(link.trim());
    edge.see("つながっている");
    let offered = |label: &str| {
        format!("document.querySelector('[aria-label={label}] option[value=\"{agent}\"]')")
    };
    edge.press("仕事");

    // 目標：起票し、始め、条件を足し、取り下げる
    edge.press("目標");
    edge.press("目標を起票する…");
    edge.fill("題", "架空の画面の目標");
    edge.fill("達成の条件（1行に一つ）", "一つ目の条件");
    // 担当がないと、始められない
    edge.wait(&offered("担当"));
    edge.fill("担当", &agent);
    edge.press("目標を起票する");
    edge.see("目標を起票する：行われた");
    edge.press("始める…");
    edge.press("始める");
    edge.see("始める：行われた");
    edge.press("直す…");
    edge.fill("達成の条件（1行に一つ）", "一つ目の条件\n二つ目の条件");
    edge.wait(SENDABLE);
    edge.press("直す");
    edge.see("直す：行われた");
    edge.see("二つ目の条件");

    // 条件に子の目標を結んでから、文を直す。結びは残る
    let found = |kind: &str, title: &str| {
        let listed = real.run("wmh", &["list", kind, "--as", &admin], Value::Null);
        let all = listed["items"].as_array().unwrap();
        let one = all.iter().find(|one| one["title"] == json!(title));
        base(
            one.expect("起票したものがある")["ref"]
                .as_str()
                .unwrap()
                .into(),
        )
    };
    let screen_goal = found("goal", "架空の画面の目標");
    let child = make(
        &["goal", "add"],
        &admin,
        json!({ "title": "架空の子の目標", "outcome": "架空の状態" }),
    );
    let first = showed(&screen_goal)["detail"]["criteria"][0]["id"].clone();
    real.run(
        "wmh",
        &["goal", "require", &screen_goal, "--as", &admin],
        json!({ "criterion": first, "child": child }),
    );
    // 画面の外で変えたので、開き直して読む
    edge.press("問い");
    edge.press("目標");
    edge.press("架空の画面の目標");
    edge.press("直す…");
    // 消すなら、送る前に、外れる目標の数と名前が出る
    edge.fill("達成の条件（1行に一つ）", "二つ目の条件");
    edge.see("この条件に結んだ目標1件も外れる：架空の子の目標");
    edge.fill(
        "達成の条件（1行に一つ）",
        "一つ目の条件を直した\n二つ目の条件",
    );
    edge.see("結んだ目標1件は、そのまま付く：架空の子の目標");
    edge.wait(SENDABLE);
    edge.press("直す");
    edge.see("直す：行われた");
    let criteria = showed(&screen_goal)["detail"]["criteria"].clone();
    assert_eq!(criteria[0]["text"], json!("一つ目の条件を直した"));
    assert_eq!(criteria[0]["id"], first);
    assert_eq!(criteria[0]["requires"], json!([child]));
    // 取り組み中の目標の担当は外せない。WMHのわけが、そのまま出る
    edge.press("直す…");
    edge.fill("担当", "");
    edge.wait(SENDABLE);
    edge.press("直す");
    edge.see("直す：断られた（");
    assert_eq!(showed(&screen_goal)["detail"]["assignee"], json!(agent));

    // 条件の評価。根拠は、結んだ作業の受け入れた報告から選ぶ
    let proof = make(
        &["task", "add"],
        &admin,
        json!({ "title": "架空の根拠の作業", "purpose": "目的", "conditions": ["架空の条件"], "goals": [screen_goal], "assignee": agent, "ready": true }),
    );
    for words in [["task", "take"], ["run", "start"]] {
        let words = [&words[..], &[&proof, "--as", &agent]].concat();
        real.run("wmh", &words, Value::Null);
    }
    let done = json!({ "result": "succeeded", "summary": "終えた", "body": "架空の根拠の本文", "checked": "動かした" });
    real.run("wmh", &["run", "report", &proof, "--as", &agent], done);
    let waiting = showed(&proof);
    let report = waiting["detail"]["report_in_review"].clone();
    let rev = waiting["rev"].to_string();
    real.run(
        "wmh",
        &["task", "accept", &proof, "--as", &admin, "--expect", &rev],
        json!({ "report": report }),
    );
    edge.press("問い");
    edge.press("目標");
    edge.press("架空の画面の目標");
    let second = showed(&screen_goal)["detail"]["criteria"][1]["id"].clone();
    let second = second.as_str().unwrap();
    let tick = "document.querySelector('form[aria-label=条件を評価する] input[type=checkbox]')";
    let judged = || showed(&screen_goal)["detail"]["criteria"][1].clone();
    edge.press("条件を評価する…");
    edge.fill("条件", second);
    edge.fill("評価", "met");
    edge.see("「架空の根拠の作業」の受け入れた報告");
    edge.wait(&format!("{tick} && ({tick}.click(), true)"));
    edge.press("評価を記録する");
    edge.see("条件を評価する：行われた");
    assert_eq!(judged()["result"], json!("met"));
    assert_eq!(judged()["evidence"], json!([report]));
    // 前の値を出して、評価し直す。前の根拠は残る
    edge.press("条件を評価する…");
    edge.fill("条件", second);
    edge.see("前の評価（");
    edge.fill("評価", "unmet");
    edge.press("評価を記録する");
    edge.see("条件を評価する：行われた");
    assert_eq!(judged()["result"], json!("unmet"));
    assert_eq!(judged()["evidence"], json!([report]));
    // 子の目標が達成していない条件は、「満たした」にできない。WMHのわけが出る
    edge.press("条件を評価する…");
    edge.fill("条件", first.as_str().unwrap());
    edge.fill("評価", "met");
    edge.press("評価を記録する");
    edge.see("条件を評価する：断られた（");

    edge.press("取り下げる…");
    edge.fill("わけ", "架空のわけ");
    edge.press("内容を確かめる…");
    edge.press("取り下げる");
    edge.see("取り下げる：行われた");

    // 問い：選択肢と推奨つきで起票する
    edge.press("問い");
    edge.press("問いを起票する…");
    edge.fill("題", "架空の画面の問い");
    edge.fill("本文", "どちらにするか");
    edge.fill("選択肢（1行に一つ）", "甲\n乙");
    edge.fill("推奨の番号（なくてもよい）", "2");
    edge.wait(&offered("宛先"));
    edge.fill("宛先", &agent);
    edge.press("問いを起票する");
    edge.see("問いを起票する：行われた");
    edge.see("甲");
    edge.press("直す…");
    edge.fill("本文", "どちらかを選ぶ");
    edge.wait(SENDABLE);
    edge.press("直す");
    edge.see("直す：行われた");
    // 選択肢を減らすと、推奨は、同じ選択肢の今の番号になる
    edge.press("直す…");
    edge.fill("選択肢（1行に一つ）", "乙");
    edge.see("推奨する選択肢：「乙」");
    edge.wait(SENDABLE);
    edge.press("直す");
    let asked = found("question", "架空の画面の問い");
    edge.see("直す：行われた");
    let detail = showed(&asked)["detail"].clone();
    assert_eq!(detail["options"].as_array().unwrap().len(), 1);
    assert_eq!(detail["recommended"], json!(1));
    edge.press("取り下げる…");
    edge.fill("わけ", "架空のわけ");
    edge.press("内容を確かめる…");
    edge.press("取り下げる");
    edge.see("取り下げる：行われた");
    edge.press("開き直す…");
    edge.fill("わけ", "架空のわけ");
    edge.press("開き直す");
    edge.see("開き直す：行われた");

    // 作業：起票、直し、任せる、取り消し、公開範囲、中止、やり直し
    edge.press("作業");
    edge.press("作業を起票する…");
    edge.fill("題", "架空の画面の作業");
    edge.fill("受入の条件（1行に一つ）", "架空の受入の条件");
    edge.wait(&offered("担当"));
    edge.fill("担当", &agent);
    edge.press("作業を起票する");
    edge.see("作業を起票する：行われた");
    edge.see("架空の受入の条件");
    let listed = real.run("wmh", &["list", "task", "--as", &admin], Value::Null);
    let task = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|one| one["title"] == json!("架空の画面の作業"))
        .expect("起票した作業がある")["ref"]
        .as_str()
        .unwrap()
        .to_owned();
    let task = base(task);
    edge.press("直す…");
    edge.fill("目的", "架空の新しい目的");
    edge.wait(SENDABLE);
    edge.press("直す");
    edge.see("直す：行われた");
    assert_eq!(
        showed(&task)["detail"]["purpose"],
        json!("架空の新しい目的")
    );
    // 担当を外して、戻す
    for (to, now) in [("", Value::Null), (agent.as_str(), json!(agent))] {
        edge.press("直す…");
        edge.wait(&offered("担当"));
        edge.fill("担当", to);
        edge.wait(SENDABLE);
        edge.press("直す");
        edge.see("直す：行われた");
        assert_eq!(showed(&task)["detail"]["assignee"], now);
    }

    let grants = || {
        let told = real.run("wmh", &["grant", "list", "--to", &agent], Value::Null);
        let all = told["grants"].as_array().unwrap().iter();
        all.filter(|one| one["target"] == json!(task)).count()
    };
    edge.press("任せる…");
    edge.wait(&offered("相手"));
    edge.fill("相手", &agent);
    edge.press("進め方と受入を任せる");
    edge.press("内容を確かめる…");
    edge.see("もう任せてあるもの");
    edge.press("任せる");
    edge.wait("document.querySelectorAll('.given button').length === 2");
    assert_eq!(grants(), 2);
    edge.press("取り消す…");
    edge.press("取り消す");
    edge.wait("document.querySelectorAll('.given button').length === 1");
    assert_eq!(grants(), 1);

    let codex = "(() => { const box = [...document.querySelectorAll('form[aria-label=公開範囲] label')].find(one => one.innerText.startsWith('Codex'))?.querySelector('input'); return box })()";
    let turn = |on: bool| {
        format!(
            "(() => {{ const box = {codex}; if (!box) return false; if (box.checked !== {on}) box.click(); return box.checked === {on} }})()"
        )
    };
    // 厳しくするのは、確かめずに行う。緩めるのは、確かめてから
    edge.press("公開範囲…");
    edge.wait(&turn(false));
    edge.press("公開範囲を変える");
    edge.see("公開範囲を変える：行われた");
    edge.see("Codexに送らない");
    edge.press("公開範囲…");
    edge.wait(&turn(true));
    edge.press("公開範囲を変える");
    edge.see("新しく送れるようになる先：Codex");
    edge.press("緩める");
    edge.miss("Codexに送らない");

    edge.press("中止する…");
    edge.fill("わけ", "架空のわけ");
    edge.press("内容を確かめる…");
    edge.press("中止する");
    edge.see("中止する：行われた");
    assert_eq!(showed(&task)["state"], json!("cancelled"));
    edge.press("やり直す…");
    edge.fill("わけ", "架空のわけ");
    edge.press("やり直す");
    edge.see("やり直す：行われた");
    assert_eq!(showed(&task)["state"], json!("draft"));
    edge.press("依頼できるようにする…");
    edge.press("依頼できるようにする");
    edge.see("依頼できるようにする：行われた");
    assert_eq!(showed(&task)["state"], json!("ready"));

    // 実行中のまま残った実行を締める
    edge.press("架空の止まった作業");
    edge.press("不明にする…");
    edge.fill("わけ", "動いていない");
    edge.press("不明にする");
    edge.see("試行を「不明」にする：行われた");
    edge.miss("実行中のまま残っている実行がある");
    assert!(edge.wrong.is_empty(), "{:?}", edge.wrong);
}

/// 本物の3製品の控えを、一つの組にする。送り直しても、どの製品にも二つ目はできない。どれも壊れていない
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn the_backups_of_the_real_products_are_one_set() {
    let real = Real::new();
    let admin = real.init_wmh();
    let live = real.house.start();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let index = json!({ "name": "索引", "kind": "automation" });
    let index = real.made("wmh", &["actor", "add", "--as", &admin], index);
    let data = real.house.root.path().to_string_lossy().into_owned();
    let people = json!({ "admin": admin, "automation": index });
    real.run("kbp", &["init", "--data", &data], people);
    real.post("/api/v1/products/kbp/link", json!({}));
    let ids = |product: &str| -> Vec<Value> {
        let all = real.run(product, &["backup", "list"], Value::Null);
        let all = all["backups"].as_array().unwrap().iter();
        all.map(|one| one["id"].clone()).collect()
    };
    let before = [ids("wmh").len(), ids("kbp").len()];
    let body = json!({ "operation": new_operation() });
    for _ in 0..2 {
        let told = real.house.change("POST", "/api/v1/backups", &body);
        assert_eq!(told.status, 200, "{told:?}");
        let products = told.body["products"].as_array().unwrap();
        assert!(
            products
                .iter()
                .all(|one| one["last"].is_string() && one["failed"].is_null()),
            "{told:?}"
        );
    }
    assert_eq!(
        [ids("wmh").len(), ids("kbp").len()],
        [before[0] + 1, before[1] + 1]
    );
    let sets = acz_store::backups(&real.house.root).unwrap();
    let [set] = &sets[..] else {
        panic!("{sets:?}");
    };
    let set = set.info.as_ref().unwrap();
    assert_eq!(set.together.len(), 2);
    for one in &set.together {
        let backup = one.backup.as_ref().unwrap();
        assert!(
            ids(&one.product).contains(&json!(backup.id)) && !backup.version.is_empty(),
            "{one:?}"
        );
        let checked = real.run(&one.product, &["backup", "verify", &backup.id], Value::Null);
        assert_eq!(
            (&checked["good"], &checked["backup"]["position"]),
            (&json!(true), &json!(backup.position))
        );
    }

    // 後で足した担当と、送れなくしたものを持って、組へ戻す。3製品とも戻り、送り直しても、二度は戻さない
    let new = json!({ "name": "後の担当", "kind": "agent" });
    let later = real.made("wmh", &["actor", "add", "--as", &admin], new);
    let holds = |who: &str| real.actors().iter().any(|one| one["ref"] == who);
    assert!(holds(&later));
    live.kill();
    let ask = |more: &[&str]| -> Value {
        let base = ["backup", more[0], &set.id];
        let args = [&base[..], &more[1..], &["--json"]].concat();
        let (_, out, err) = real.house.acz(&args, &[("ACZ_FOR", "human")]);
        serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}{err}"))
    };
    let checked = ask(&["verify"])["data"]["products"].clone();
    assert!((0..2).all(|at| checked[at]["good"] == true), "{checked}");
    let told = ask(&["restore", "--as", &admin]);
    assert_eq!(told["error"]["code"], "invalid_input", "{told}");
    let every = ["restore", "--as", &admin, "--only", "wmh,kbp,acz"];
    let tried = ask(&[&every[..], &["--dry-run"]].concat());
    assert_eq!(tried["ok"], true, "{tried}");
    let parts = tried["data"]["products"].clone();
    assert!(
        (0..2).all(|at| parts[at]["in_set"] == true && parts[at]["accept_loss"] == false),
        "{parts}"
    );
    assert!(holds(&later), "試しでは、何も変えない");
    let before = [ids("wmh").len(), ids("kbp").len()];
    let op = new_operation();
    let done = ask(&[&every[..], &["--op", &op]].concat());
    assert_eq!(done["ok"], true, "{done}");
    assert!(!holds(&later) && holds(&index));
    let again = ask(&[&every[..], &["--op", &op]].concat());
    assert_eq!(again["data"], done["data"]);
    let after = [ids("wmh").len(), ids("kbp").len()];
    assert_eq!(
        after,
        before.map(|count| count + 1),
        "戻す前の控えは、一度だけ"
    );

    // WMHだけか、WMHとKBPを戻し終えた操作の続き。試しで、どちらまで済んだかが分かる
    for (first, states) in [
        ("wmh", ["restored", "tried"]),
        ("wmh,kbp", ["restored", "restored"]),
    ] {
        let op = new_operation();
        let part = ask(&["restore", "--as", &admin, "--only", first, "--op", &op]);
        assert_eq!(part["ok"], true, "{part}");
        let tried = ask(&[&every[..], &["--op", &op, "--dry-run"]].concat());
        let parts = &tried["data"]["products"];
        assert_eq!([&parts[0]["state"], &parts[1]["state"]], states, "{tried}");
        for (at, one) in part["data"]["products"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            assert_eq!(parts[at]["position"], one["position"], "{tried}");
        }
        let done = ask(&[&every[..], &["--op", &op]].concat());
        assert_eq!(done["ok"], true, "{done}");
    }

    // 始め直すと、値を読み直し終え、また組を取れる
    let _live = real.house.start();
    let unread = "SELECT count(*) FROM feed_positions WHERE purpose = 'visibility'
                  AND generation IS NOT (SELECT generation FROM meta)";
    real.house.until(unread, "0");
    let body = json!({ "operation": new_operation() });
    let told = real.house.change("POST", "/api/v1/backups", &body);
    let products = told.body["products"].as_array().unwrap();
    assert!(
        products.iter().all(|one| one["failed"].is_null()),
        "{told:?}"
    );
}

/// WMHを、自動処理の担当ができる前の控えに戻すと、ACZとKBPの担当がいなくなる。製品の様子で知らせ、WMHはつなぎ直すと
/// 読める。KBPの担当は戻らない
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn a_wmh_restored_to_before_the_automation_actors_is_told_and_relinked() {
    let real = Real::new();
    let admin = real.init_wmh();
    let house = &real.house;
    let by = ["--as", &admin];
    // WMHの失敗の報告。KBPは索引に入れるので、直した後は、検索に出る。戻しても残るように、控えの前に作る
    let new = json!({ "title": "架空の撮影の作業", "purpose": "目的", "scope": "範囲", "conditions": ["動く"],
        "assignee": admin, "ready": true });
    let made = real.made("wmh", &[&["task", "add"], &by[..]].concat(), new);
    let task = made.split('@').next().unwrap();
    for words in [["task", "take"], ["run", "start"]] {
        real.run("wmh", &[&words[..], &[task], &by[..]].concat(), Value::Null);
    }
    let failed = json!({ "result": "failed", "summary": "架空の撮影の失敗", "body": "架空の本文", "checked": "見た" });
    real.run("wmh", &[&["run", "report", task], &by[..]].concat(), failed);
    let create = [&["backup", "create"], &by[..]].concat();
    let backup = real.run("wmh", &create, Value::Null);
    let live = house.start();
    let user = json!({ "user_actor": admin });
    real.post("/api/v1/products/wmh/link", user.clone());
    real.post("/api/v1/products/kbp/init", user.clone());
    real.post("/api/v1/products/kbp/link", json!({}));
    let lost = || {
        let all = house.get("/api/v1/products");
        [0, 1].map(|at| all["products"][at]["automation_lost"].clone())
    };
    let read = |product: &str| {
        let all = house.get(&format!("/api/v1/inbox?product={product}"));
        all["products"][0].clone()
    };
    assert_eq!(lost(), [json!(false), json!(false)]);
    assert_eq!(read("wmh")["state"], "read");
    // WMHの報告は、KBPの検索に出る。控えに戻したWMHは世代が変わるので、直した後は、KBPが読み直すまで出ない
    let searched = |when: &str| {
        let words = [&["search", "架空の撮影"], &by[..], &["--for", "human"]].concat();
        let found = real.run("kbp", &words, Value::Null);
        let documents = found["documents"]["items"].as_array();
        assert!(
            documents.is_some_and(|all| !all.is_empty()),
            "{when} {found}"
        );
    };
    let index = [&["sync", "WMH"], &by[..], &["--for", "human"]].concat();
    real.run("kbp", &index, Value::Null);
    searched("戻す前");

    let restore = [&["backup", "restore"], &by[..]].concat();
    let number = &backup["backup"]["id"];
    real.run("wmh", &restore, json!({ "backup": number }));
    assert_eq!(lost(), [json!(true), json!(true)]);
    let shown = read("wmh");
    eprintln!("戻した後のWMHの分：{shown}");
    assert_eq!(shown["state"], "unavailable", "{shown}");
    let shown = read("kbp");
    eprintln!("戻した後のKBPの分：{shown}");
    assert_eq!(shown["state"], "unavailable", "{shown}");

    real.post("/api/v1/products/wmh/link", user.clone());
    assert_eq!(lost(), [json!(false), json!(true)]);
    let shown = read("wmh");
    assert_eq!(shown["state"], "read", "{shown}");
    // KBPは、つなぎ直しても、担当が戻らない
    real.post("/api/v1/products/kbp/link", json!({}));
    assert_eq!(lost(), [json!(false), json!(true)]);

    // 担当の付け替え。管理者でない人を利用者にしていれば、KBPを呼ばずに断る
    let replace = |who: &str| {
        let body = json!({ "operation": new_operation(), "user_actor": who });
        let told = house.change("POST", "/api/v1/products/kbp/automation", &body);
        let said = told.body["message"].as_str().unwrap_or_default().to_owned();
        (told.status, said)
    };
    let new = json!({ "name": "架空の管理者でない人", "kind": "person" });
    let made = real.made("wmh", &[&["actor", "add"], &by[..]].concat(), new);
    let other = made.split('@').next().unwrap();
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": other }));
    let (status, said) = replace(other);
    assert!(status == 409 && said.contains("管理者ではない"), "{said}");
    real.post("/api/v1/products/wmh/link", user);
    let (status, said) = replace(&admin);
    if status != 200 {
        // 付け替える操作を知らないKBPは、新しくすれば直せると言う
        assert!(
            status == 409 && said.contains("KBPを新しくすれば直せる"),
            "{said}"
        );
        assert_eq!(lost(), [json!(false), json!(true)]);
        eprintln!("このKBPは、担当を付け替えられない");
        drop(live);
        return;
    }
    let fixed = |when: &str| {
        assert_eq!(lost(), [json!(false), json!(false)], "{when}");
        let shown = read("kbp");
        assert_eq!(shown["state"], "read", "{when} {shown}");
        searched(when);
    };
    fixed("付け替えた後");
    // 同じ控えにもう一度戻すと、作った担当もいなくなる。同じ流れで直る
    real.run("wmh", &restore, json!({ "backup": number }));
    assert_eq!(lost(), [json!(true), json!(true)]);
    real.post("/api/v1/products/wmh/link", json!({ "user_actor": admin }));
    let (status, said) = replace(&admin);
    assert_eq!(status, 200, "{said}");
    fixed("もう一度戻して、付け替えた後");
    eprintln!("このKBPで、2回とも付け替えられた");
    drop(live);
}

/// WMHを控えに戻してつなぎ直した後は、WMHで厳しくしたことが、KBPに伝わる。戻す前にKBPが読んだ記録で確かめる
#[test]
#[ignore = "本物の wmh と kbp の場所が要る"]
fn a_relinked_kbp_hears_what_the_restored_wmh_tightens() {
    let real = Real::new();
    let admin = real.init_wmh();
    let house = &real.house;
    let by = ["--as", &admin];
    let shared = ["--as", &admin, "--for", "human"];
    let new = json!({ "title": "架空の撮影の手順", "body": "架空の本文", "state": "current" });
    let doc = real.made("wmh", &[&["doc", "add"], &shared[..]].concat(), new);
    let doc = doc.split('@').next().unwrap();
    let create = [&["backup", "create"], &by[..]].concat();
    let backup = real.run("wmh", &create, Value::Null);
    let live = house.start();
    let user = json!({ "user_actor": admin });
    real.post("/api/v1/products/wmh/link", user.clone());
    real.post("/api/v1/products/kbp/init", user.clone());
    real.post("/api/v1/products/kbp/link", json!({}));
    let lost = || {
        let all = house.get("/api/v1/products");
        [0, 1].map(|at| all["products"][at]["automation_lost"].clone())
    };
    let index = [&["sync", "WMH"], &shared[..]].concat();
    let reread = || real.run("kbp", &index, Value::Null)["items"][0]["result"].clone();
    // そのAIに、KBPから記録が出るか
    let shown_to = |ai: &str| {
        let reader = format!("ai:{ai}");
        let words = [
            "search",
            "架空の撮影の手順",
            "--as",
            &admin,
            "--for",
            &reader,
        ];
        let found = real.run("kbp", &words, Value::Null);
        let documents = found["documents"]["items"].as_array().unwrap();
        !documents.is_empty()
    };
    assert_eq!(reread(), "read");
    assert!(shown_to("codex"));

    let restore = [&["backup", "restore"], &by[..]].concat();
    real.run("wmh", &restore, json!({ "backup": backup["backup"]["id"] }));
    assert_eq!(lost(), [json!(true), json!(true)]);
    // つなぎ直す前は、KBPがWMHに尋ねられない
    assert_eq!(reread(), "unreadable");

    real.post("/api/v1/products/wmh/link", user);
    let body = json!({ "operation": new_operation(), "user_actor": admin });
    let told = house.change("POST", "/api/v1/products/kbp/automation", &body);
    if told.status != 200 {
        let said = told.body["message"].as_str().unwrap_or_default();
        assert!(said.contains("KBPを新しくすれば直せる"), "{told:?}");
        eprintln!("このKBPは、担当を付け替えられない");
        drop(live);
        return;
    }
    assert_eq!(told.body["unsearched"], false, "{told:?}");
    assert_eq!(lost(), [json!(false), json!(false)]);
    // つなぎ直した直後に、KBPの検索にWMHの文書が出る
    assert!(shown_to("codex") && shown_to("claude"));
    // 今と同じ担当で、もう一度つなぎ直しても通る（読み直しを続けるときに使う）
    let body = json!({ "operation": new_operation(), "user_actor": admin });
    let told = house.change("POST", "/api/v1/products/kbp/automation", &body);
    assert_eq!(
        (told.status, &told.body["unsearched"]),
        (200, &json!(false)),
        "{told:?}"
    );
    assert_eq!(house.get("/api/v1/state")["kbp_unsearched"], false);
    assert!(shown_to("codex") && shown_to("claude"));

    let close =
        json!({ "ai": serde_json::from_str::<Value>(NO_CODEX).unwrap(), "reason": "架空のわけ" });
    let hide = [&["visibility", doc, "--expect", "1"], &shared[..]].concat();
    real.run("wmh", &hide, close);
    assert!(!shown_to("codex"), "厳しくした相手に出る");
    assert!(shown_to("claude"), "厳しくしていない相手に出ない");
}
