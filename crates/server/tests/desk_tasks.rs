//! Taskを付けた依頼（5章）と、WMHとKBPから渡す材料（8章）。本物のサーバーと `acz`、偽の `wmh`・`kbp`・CLIで動かす。

mod common;

use std::time::{Duration, Instant};

use acz_fake_provider::harness::{Records, Script};
use acz_fake_provider::peer::{calls, script};
use acz_fake_provider::{SCRIPT_FILE, binary};
use acz_store::{NewThread, NewWorkspace, SystemSource, Writer};
use serde_json::{Value, json};

use common::live::*;
use common::wmh::{LEAD, USER};
use common::{made, operation};

const TASK: &str = "wmh:task/01QAP4GF20BQB7YZXSRMMWPA14";
const WORKER: &str = "wmh:actor/00000000000000000000000003";

fn acz_run(args: &[&str]) -> Value {
    let argv: Vec<&str> = ["acz"].iter().chain(args).copied().collect();
    json!({ "do": "run", "argv": argv })
}

fn wait(file: &str) -> Value {
    json!({ "do": "wait", "file": file })
}

fn data(data: Value) -> Value {
    json!({ "data": data })
}

fn refuse(code: &str) -> Value {
    json!({ "error": [code, "架空のわけ"] })
}

/// `version` 版のTaskを、`ai` で返す。`missing` は足りない項目
fn wmh(version: u64, ai: &Value, missing: &[&str]) -> Value {
    let text = |text: &str| json!({ "bytes": 1, "text": text });
    let items = |items: Value| json!({ "bytes": 1, "items": items });
    let missing: Vec<_> = missing
        .iter()
        .map(|one| json!({ "field": "x", "message": one }))
        .collect();
    json!({
        "resolve": data(json!({ "items": [{ "ref": TASK, "status": "ok", "title": "架空の仕事",
            "version": version, "current_version": version, "ai": ai }] })),
        "task check": data(json!({ "ref": TASK, "can_ready": missing.is_empty(), "missing": missing, "notes": [] })),
        "brief": data(json!({ "ref": format!("{TASK}@{version}"), "state": "in_progress", "rev": 1,
            "changed": false, "ai": ai, "external": "none", "hidden": ["related"], "sections": {
                "title": text("架空の仕事"), "purpose": text("写真を並べる"), "scope": text("一覧の画面"),
                "out_of_scope": text("本文は直さない"),
                "conditions": items(json!([{ "id": "1", "text": "順が残る" }])),
                "open_questions": items(json!([{ "ref": "wmh:question/1@1", "title": "どこに置くか", "state": "open" }])),
                "related": items(json!([])) } })),
    })
}

fn open() -> Value {
    json!({ "all": "allow", "except": {} })
}

fn no_codex() -> Value {
    json!({ "all": "allow", "except": { "codex": "deny" } })
}

fn kbp() -> Value {
    let known = |id: &str, title: &str, impact: &str, ai: Value| json!({ "ref": format!("kbp:knowledge/{id}@1"), "title": title, "summary": "要点", "impact": impact, "ai": ai });
    let items = [
        known("K1", "書き換えない", "high", open()),
        known("K2", "送れない知識", "high", json!({ "all": "deny" })),
    ];
    let more = json!({ "limited": 3, "withheld": null, "next": null });
    json!({ "match": { "data": { "picked": {}, "items": items }, "more": more } })
}

/// 頼む会話（`House` のもの。担当あり）と、頼まれる会話
struct Pair {
    house: House,
    peer: String,
    theirs: Records,
}

impl Pair {
    fn new(
        seated: bool,
        provider: Kind,
        mine: impl FnOnce(&str) -> Script,
        theirs: &Script,
    ) -> Self {
        let house = House::new(Kind::Claude, &Script::new());
        let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
        let programs = ["wmh", "kbp"].map(|name| {
            let program = binary(&format!("fake-{name}"));
            format!("{name} = '{program}'\n")
        });
        let rest = rest.replace(
            "[programs]\n",
            &format!("[programs]\n{}", programs.concat()),
        );
        // 混んだPCでも、準備の間に読み終えられるように
        let rest = rest.replace("[intervals]\n", "[intervals]\nprepare_wait_seconds = 30\n");
        std::fs::write(house.at("conf/rest.toml"), rest).unwrap();
        script(&house.at("conf"), "kbp", &kbp());
        let place = house.at("peer");
        std::fs::create_dir_all(&place).unwrap();
        git(&place, &["init", "-q", "-b", "main"]);
        std::fs::write(place.join(SCRIPT_FILE), theirs.to_string()).unwrap();
        let mut writer = Writer::open(&house.root, SystemSource).unwrap();
        let workspace = NewWorkspace {
            name: "相手の場所".into(),
            path: place.to_string_lossy().into_owned(),
            git: None,
        };
        let talk = NewThread {
            title: Some("相手の題".into()),
            workspace: made(writer.add_workspace(&operation(11), &workspace).unwrap()),
            profile: None,
            provider: Some(provider.name().into()),
            model: None,
            effort: None,
        };
        let peer = made(writer.add_thread(&operation(12), &talk).unwrap()).to_string();
        drop(writer);
        let seat = match seated {
            true => format!(
                "INSERT INTO thread_actors (thread_id, actor, attached_at) VALUES ('{peer}', '{WORKER}', 'x');"
            ),
            false => String::new(),
        };
        house.sql(&format!(
            r#"INSERT INTO settings VALUES ('user_actor', '"{USER}"', 'x'), ('linked_products', '["kbp","wmh"]', 'x');
            INSERT INTO workspace_projects SELECT id, 'wmh:project/1' FROM workspaces;
            INSERT INTO profile_versions SELECT profile_id, version + 1, '', '', '{{}}',
                '{{"instruct":["same_project"],"contact":["same_project"]}}', '[]', '{{}}', 'x' FROM profile_versions;
            INSERT INTO thread_actors (thread_id, actor, attached_at) SELECT id, '{LEAD}', 'x' FROM threads WHERE id <> '{peer}';
            {seat}"#
        ));
        house.set_script(&mine(&peer));
        let theirs = Records::new(place.join(format!("{SCRIPT_FILE}.records")));
        Self {
            house,
            peer,
            theirs,
        }
    }

    fn wmh(&self, says: &Value) {
        script(&self.house.at("conf"), "wmh", says);
    }

    fn states(&self, peer: bool) -> String {
        let is = if peer { "=" } else { "<>" };
        format!(
            "SELECT group_concat(state, ' ') FROM (SELECT state FROM turns
             WHERE thread_id {is} '{}' ORDER BY number)",
            self.peer
        )
    }

    fn go(&self, place: &str, file: &str) {
        std::fs::write(self.house.at(place).join(file), "").unwrap();
    }
}

fn arrived(records: &Records) -> String {
    let all = records.of("stdin");
    let all: String = all.iter().map(Value::to_string).collect();
    all.replace("\\n", "\n")
}

/// 渡った文の `acz reply <番号>` から、メッセージの番号を取る
fn message(got: &str) -> &str {
    let mut all = got.split("acz reply ").skip(1);
    all.find_map(|rest| rest.get(..26).filter(|id| id.is_ascii()))
        .unwrap()
}

fn commands(records: &Records) -> Vec<Value> {
    let all = records.of("command");
    let read = |one: &Value| serde_json::from_str(one["stdout"].as_str().unwrap()).unwrap();
    all.iter().map(read).collect()
}

fn idle(script: Script) -> Script {
    (0..6).fold(script, |script, _| {
        Kind::Claude.begin(script).then("complete")
    })
}

/// 参照と補足だけを送ると、受け手に、Taskの今の内容と、当てはまる知識が渡る。値も、受け手のTurnまで伝わる。結果には、
/// 依頼したときの版と、今の版が添えられる
#[test]
fn acz_24_a_task_is_handed_to_the_receiver_with_its_value() {
    let kind = Kind::Claude;
    let mine = |peer: &str| {
        let send = [
            "send",
            "--to",
            peer,
            "--kind",
            "request",
            "--task",
            TASK,
            "--body",
            "急がない",
            "--json",
        ];
        let script = kind.begin(Script::new()).with(wait("1.go"));
        idle(script.with(acz_run(&send)).then("complete"))
    };
    let reply = |how, body| acz_run(&["reply", "<id.txt", "--as", how, "--body", body, "--json"]);
    let theirs = kind.begin(Script::new()).with(wait("1.go"));
    let theirs = theirs.with(reply("accept", "始めます")).with(wait("2.go"));
    let theirs = idle(theirs.with(reply("result", "できました")).then("complete"));
    let pair = Pair::new(true, kind, mine, &theirs);
    pair.wmh(&wmh(2, &no_codex(), &[]));
    let house = &pair.house;
    let _live = house.start();
    house.say("頼んで");
    house.until(&pair.states(false), "sent");
    pair.go("work", "1.go");
    house.until(&pair.states(true), "sent");
    pair.theirs.wait_do("wait");

    let got = arrived(&pair.theirs);
    for words in [
        "架空の仕事",
        &format!("{TASK}@2"),
        "対象外：本文は直さない",
        "- 順が残る",
        "- どこに置くか",
        "目的：写真を並べる",
        "関係する対象：（伏せられている）",
        "急がない",
        "書き換えない：要点",
        "ほかに3件",
    ] {
        assert!(got.contains(words), "{words} がない\n{got}");
    }
    assert!(
        !got.contains("送れない知識") && !got.contains("足りない項目"),
        "{got}"
    );
    let kept = "SELECT task_ref || task_version || enforced_ai || (source_ai = enforced_ai) FROM messages WHERE kind = 'request'";
    assert_eq!(
        house.one(kept),
        format!(r#"{TASK}2{{"all":"allow","except":{{"codex":"deny"}}}}1"#)
    );
    let value = format!(
        "SELECT ai ->> '$.except.codex' FROM turns WHERE thread_id = '{}'",
        pair.peer
    );
    assert_eq!(house.one(&value), "deny");
    let given = format!(
        "SELECT group_concat(section || ref) FROM (SELECT * FROM given_items WHERE thread_id = '{}'
        AND how = 'given' AND section IN ('task', 'knowledge') ORDER BY position)",
        pair.peer
    );
    assert_eq!(
        house.one(&given),
        format!("task{TASK}@2,knowledgekbp:knowledge/K1@1")
    );

    // 受け手の担当として、受け手のプロバイダで読んでいる。知識は、Taskの文で探す
    let conf = house.at("conf");
    let brief = calls(&conf, "wmh")
        .into_iter()
        .find(|call| call["operation"] == "brief")
        .unwrap();
    let argv = brief["argv"].to_string();
    assert!(
        argv.contains(WORKER) && argv.contains("ai:claude"),
        "{argv}"
    );
    let peer_match = calls(&conf, "kbp")
        .into_iter()
        .rfind(|call| call["operation"] == "match")
        .unwrap();
    assert_eq!(peer_match["input"]["title"], "架空の仕事");
    assert_eq!(peer_match["input"]["purpose"], "写真を並べる");
    // 発端は、受け手の今のTurn
    let env = &pair.theirs.of("start")[0]["env"];
    assert_eq!(env["WMH_SOURCE"], env["KBP_SOURCE"]);
    let source = env["WMH_SOURCE"]
        .as_str()
        .unwrap()
        .strip_prefix('@')
        .unwrap();
    let source = std::fs::read_to_string(source).unwrap();
    assert_eq!(source, format!("acz:thread/{}#turn=1", pair.peer));

    std::fs::write(house.at("peer/id.txt"), message(&got)).unwrap();
    pair.go("peer", "1.go");
    house.until(
        "SELECT count(*) FROM messages WHERE reply_as = 'accept'",
        "1",
    );
    pair.wmh(&wmh(3, &no_codex(), &[]));
    pair.go("peer", "2.go");
    house.until(
        "SELECT count(*) FROM messages WHERE reply_as = 'result'",
        "1",
    );
    house.until(
        &format!(
            "SELECT count(*) FROM turns WHERE thread_id <> '{}' AND state = 'completed'
        AND number = (SELECT max(turn) FROM turn_inputs WHERE kind = 'reply')",
            pair.peer
        ),
        "1",
    );
    for out in commands(&pair.theirs) {
        assert_eq!(out["ok"], true, "{out}");
    }
    let back = arrived(&house.records);
    assert!(
        back.contains(&format!("Task：{TASK}（依頼したときは2版、今も同じ）")),
        "{back}"
    );
    assert!(
        back.contains(&format!("Task：{TASK}（依頼したときは2版、今は3版）")),
        "{back}"
    );
}

/// 送れないものがあると分かる言い方をせずに断る。読めないTaskと、ないTaskは、同じ文
#[test]
fn a_task_that_cannot_be_attached_is_refused() {
    let kind = Kind::Claude;
    let long = "長".repeat(1500);
    let old = format!("{TASK}@1");
    let new = format!("{TASK}@9");
    let mine = |peer: &str| {
        let send = |task: &str, kind: &str, body: &str| {
            acz_run(&[
                "send", "--to", peer, "--kind", kind, "--task", task, "--body", body, "--json",
            ])
        };
        let op = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        let again = acz_run(&[
            "send",
            "--to",
            peer,
            "--kind",
            "request",
            "--task",
            &old,
            "--body",
            "前の版",
            "--op",
            op,
            "--json",
        ]);
        let all = [
            send(TASK, "request", "読めない"),
            send(TASK, "request", "ない"),
            send(TASK, "request", "混んでいる"),
            send(&new, "request", "まだない版"),
            send(
                "wmh:goal/01QAP4GF20BQB7YZXSRMMWPA14",
                "request",
                "Taskでない",
            ),
            send(TASK, "question", "依頼でない"),
            send(TASK, "request", &long),
            again.clone(),
            again,
        ];
        let script = all
            .into_iter()
            .fold(kind.begin(Script::new()), Script::with);
        idle(script.then("complete"))
    };
    let pair = Pair::new(true, kind, mine, &idle(Script::new()));
    let mut says = wmh(2, &open(), &[]);
    let found = says["resolve"].clone();
    says["resolve"] = json!([
        refuse("withheld"),
        refuse("not_found"),
        refuse("busy"),
        found,
        found,
        refuse("busy")
    ]);
    pair.wmh(&says);
    let _live = pair.house.start();
    pair.house.say("頼んで");
    pair.house.until("SELECT count(*) FROM messages", "1");
    pair.house.until("SELECT state FROM turns WHERE number = 1 AND thread_id = (SELECT from_thread FROM messages)", "completed");
    let all = commands(&pair.house.records);
    let codes: Vec<_> = all
        .iter()
        .map(|one| one["error"]["code"].as_str().unwrap_or("ok"))
        .collect();
    let want = [
        "not_found",
        "not_found",
        "unavailable",
        "not_found",
        "invalid_input",
        "invalid_input",
        "invalid_input",
        "ok",
        // 同じ操作IDの送り直しには、WMHが答えなくても、前の結果を返す
        "ok",
    ];
    assert_eq!(codes, want);
    assert_eq!(all[0]["error"]["message"], all[1]["error"]["message"]);
    assert_eq!(all[7]["warnings"][0]["code"], "older_version");
    assert_eq!(all[8]["data"]["items"], all[7]["data"]["items"]);
    assert_eq!(pair.house.one("SELECT count(*) FROM messages"), "1");
    assert_eq!(pair.house.one("SELECT task_version FROM messages"), "1");
}

/// 担当のない会話は、Taskの依頼を受けられない。何も届けない
#[test]
fn a_talk_without_an_actor_cannot_take_a_task() {
    let kind = Kind::Claude;
    let mine = |peer: &str| {
        let send = [
            "send", "--to", peer, "--kind", "request", "--task", TASK, "--body", "頼む", "--json",
        ];
        idle(
            kind.begin(Script::new())
                .with(acz_run(&send))
                .then("complete"),
        )
    };
    let pair = Pair::new(false, kind, mine, &Script::new());
    pair.wmh(&wmh(2, &open(), &[]));
    let _live = pair.house.start();
    pair.house.say("頼んで");
    pair.house.until(&pair.states(false), "completed");
    let out = &commands(&pair.house.records)[0];
    assert_eq!(out["error"]["code"], "blocked", "{out}");
    assert!(
        out["error"]["message"]
            .as_str()
            .unwrap()
            .contains("担当がない"),
        "{out}"
    );
    assert_eq!(pair.house.one("SELECT count(*) FROM messages"), "0");
}

/// 足りない項目のあるTaskは、相談として届く。引き受けも結果も受け付けず、質問は返せる。補われたら引き受けられる
#[test]
fn a_task_with_missing_parts_arrives_as_a_consultation() {
    let kind = Kind::Claude;
    let mine = |peer: &str| {
        let send = [
            "send", "--to", peer, "--kind", "request", "--task", TASK, "--body", "頼む", "--json",
        ];
        let script = kind
            .begin(Script::new())
            .with(acz_run(&send))
            .then("complete");
        let answer = [
            "reply",
            "<id.txt",
            "--as",
            "answer",
            "--body",
            "足した",
            "--json",
        ];
        let script = kind.begin(script).with(wait("2.go")).with(acz_run(&answer));
        idle(script.then("complete"))
    };
    let reply = |how| acz_run(&["reply", "<id.txt", "--as", how, "--body", "返す", "--json"]);
    let theirs = kind.begin(Script::new()).with(wait("1.go"));
    let theirs = theirs
        .with(reply("accept"))
        .with(reply("result"))
        .with(reply("question"));
    let theirs = kind
        .begin(theirs.then("complete"))
        .with(reply("accept"))
        .with(wait("2.go"))
        .with(reply("accept"))
        .then("complete");
    let pair = Pair::new(true, kind, mine, &idle(theirs));
    pair.wmh(&wmh(2, &open(), &["受入条件がない"]));
    let house = &pair.house;
    let _live = house.start();
    house.say("頼んで");
    house.until(&pair.states(true), "sent");
    pair.theirs.wait_do("wait");
    let got = arrived(&pair.theirs);
    assert!(
        got.contains("足りない項目") && got.contains("- 受入条件がない"),
        "{got}"
    );
    for place in ["work", "peer"] {
        std::fs::write(house.at(place).join("id.txt"), message(&got)).unwrap();
    }
    // 実行の記録は、メッセージが届いた後に書かれる
    house.until(&pair.states(false), "completed");
    let sent = &commands(&house.records)[0];
    assert_eq!(sent["warnings"][0]["code"], "task_lacking", "{sent}");
    pair.go("peer", "1.go");
    house.until(
        "SELECT count(*) FROM messages WHERE reply_as = 'question'",
        "1",
    );
    // WMHが答えない間、答えは届くが、引き受けは断る
    let busy = refuse("busy");
    pair.wmh(&json!({ "resolve": busy, "brief": busy, "task check": busy }));
    pair.go("work", "2.go");
    let tried = Instant::now() + LIMIT;
    while commands(&pair.theirs).len() < 4 {
        assert!(Instant::now() < tried, "{}", house.picture());
        std::thread::sleep(Duration::from_millis(20));
    }
    pair.wmh(&wmh(3, &open(), &[]));
    pair.go("peer", "2.go");
    let second = format!(
        "SELECT group_concat(state) FROM turns WHERE thread_id = '{}' AND number = 2",
        pair.peer
    );
    house.until(&second, "completed");
    let codes: Vec<_> = commands(&pair.theirs)
        .iter()
        .take(5)
        .map(|one| one["error"]["code"].as_str().unwrap_or("ok").to_owned())
        .collect();
    assert_eq!(codes, ["blocked", "blocked", "ok", "unavailable", "ok"]);
    let second = arrived(&pair.theirs);
    for words in ["今の版は、確かめていない", "今は確かめられない"] {
        assert!(second.contains(words), "{words} がない\n{second}");
    }
}

/// 相手のプロバイダに送れないTaskは、渡さずに止め、利用者に示す。送り手には言わない
#[test]
fn acz_24_a_task_the_receiver_may_not_read_is_held() {
    let kind = Kind::Claude;
    let mine = |peer: &str| {
        let send = [
            "send", "--to", peer, "--kind", "request", "--task", TASK, "--body", "頼む", "--json",
        ];
        idle(
            kind.begin(Script::new())
                .with(acz_run(&send))
                .then("complete"),
        )
    };
    let pair = Pair::new(true, Kind::Codex, mine, &Script::new());
    pair.wmh(&wmh(2, &no_codex(), &[]));
    let house = &pair.house;
    let _live = house.start();
    house.say("頼んで");
    let holds = format!(
        "SELECT group_concat(reason) FROM thread_holds WHERE thread_id = '{}'",
        pair.peer
    );
    house.until(&holds, "confirm_send");
    house.until("SELECT state FROM turns WHERE number = 1 AND thread_id = (SELECT from_thread FROM messages)", "completed");
    assert!(pair.theirs.of("start").is_empty(), "CLIも開かない");
    let out = &commands(&house.records)[0];
    assert_eq!(
        (&out["ok"], &out["warnings"]),
        (&json!(true), &json!([])),
        "{out}"
    );
}
