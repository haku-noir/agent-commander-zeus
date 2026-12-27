//! 会話の間のやり取り（5章）。本物の `acz` を、偽のCLIの中から動かし、本物のサーバーを通して、相手の偽のCLIまで届ける。

mod common;

use acz_fake_provider::SCRIPT_FILE;
use acz_fake_provider::harness::{Records, Script};
use acz_store::{NewThread, NewWorkspace, SystemSource, Writer};
use serde_json::{Value, json};

use common::live::*;
use common::{made, operation};

/// 二つの会話。`House` の会話が、同じProjectの別の作業場所にいる相手とやり取りする。
struct Pair {
    house: House,
    peer: String,
    /// 相手のCLIの記録
    theirs: Records,
}

/// 台本の一行：`acz` を動かす。
fn acz_run(args: &[&str]) -> Value {
    let argv: Vec<&str> = ["acz"].iter().chain(args).copied().collect();
    json!({ "do": "run", "argv": argv })
}

fn wait(file: &str) -> Value {
    json!({ "do": "wait", "file": file })
}

/// 読むだけで終える応答を、余分に足す。返さずに終えると、催促などの知らせが届いて、応答が増えるため。
fn idle(kind: Kind, script: Script) -> Script {
    (0..6).fold(script, |script, _| kind.begin(script).then("complete"))
}

impl Pair {
    /// `script` は、相手の番号から、こちらの台本を作る。
    fn new(kind: Kind, script: impl FnOnce(&str) -> Script, theirs: &Script) -> Self {
        Self::across(kind, kind, script, theirs)
    }

    /// 相手が、ほかのプロバイダのこともある。
    fn across(
        kind: Kind,
        other: Kind,
        script: impl FnOnce(&str) -> Script,
        theirs: &Script,
    ) -> Self {
        let house = House::new(kind, &Script::new());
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
        let workspace = made(writer.add_workspace(&operation(11), &workspace).unwrap());
        let talk = NewThread {
            title: Some("相手の題".into()),
            workspace,
            profile: None,
            provider: Some(other.name().into()),
            model: None,
            effort: None,
        };
        let peer = made(writer.add_thread(&operation(12), &talk).unwrap()).to_string();
        drop(writer);
        house.sql(
            r#"INSERT INTO workspace_projects SELECT id, 'wmh:project/1' FROM workspaces;
            INSERT INTO profile_versions SELECT profile_id, version + 1, '', '', '{}',
                '{"instruct":["same_project"],"contact":["same_project"]}', '[]', '{}', 'x' FROM profile_versions"#,
        );
        house.set_script(&script(&peer));
        let theirs = Records::new(place.join(format!("{SCRIPT_FILE}.records")));
        Self {
            house,
            peer,
            theirs,
        }
    }

    /// 会話の、Turnごとの状態。
    fn states(&self, peer: bool) -> String {
        let is = if peer { "=" } else { "<>" };
        format!(
            "SELECT group_concat(state, ' ') FROM (SELECT state FROM turns
             WHERE thread_id {is} '{}' ORDER BY number)",
            self.peer
        )
    }

    /// 応答が始まるまで待ってから、台本を先へ進める。
    fn go(&self, peer: bool, states: &str, file: &str) {
        self.house.until(&self.states(peer), states);
        let place = if peer { "peer" } else { "work" };
        std::fs::write(self.house.at(place).join(file), "").unwrap();
    }

    /// 相手の会話の、止めている理由。
    fn holds(&self) -> String {
        format!(
            "SELECT group_concat(reason) FROM thread_holds WHERE thread_id = '{}'",
            self.peer
        )
    }

    fn talk(&self, what: &str) -> String {
        format!("/api/v1/threads/{}/{what}", self.peer)
    }
}

/// CLIに届いた入力の全部。
fn arrived(records: &Records) -> String {
    let all = records.of("stdin");
    all.iter().map(Value::to_string).collect()
}

/// 届いた文に書いてある、返す先の番号。エージェントも、ここから知る。
fn asked(records: &Records) -> String {
    let all = arrived(records);
    let at = all.find("acz reply ").expect("返し方がない") + "acz reply ".len();
    all[at..at + 26].into()
}

/// 動かした `acz` の、終了コード、`--json` の答え、標準エラー。
fn commands(records: &Records) -> Vec<(i64, Value, String)> {
    let all = records.of("command");
    let all = all.iter().map(|one| {
        let out = one["stdout"].as_str().unwrap();
        let said = one["stderr"].as_str().unwrap();
        let out = serde_json::from_str(out).unwrap_or(Value::Null);
        (one["code"].as_i64().unwrap_or(-1), out, said.to_string())
    });
    all.collect()
}

/// 依頼 → 質問 → 答え → 結果。どれも、一度だけ届き、待つ側は、届くまで何もしなくてよい
#[test]
fn acz_11_12_a_request_a_question_an_answer_and_a_result_each_arrive_once() {
    each(|kind| {
        let mine = |peer: &str| {
            let send = [
                "send",
                "--to",
                peer,
                "--kind",
                "request",
                "--body",
                "一つ目の依頼",
                "--json",
            ];
            let answer = [
                "reply",
                "<id.txt",
                "--as",
                "answer",
                "--body",
                "三つ目の答え",
                "--json",
            ];
            let script = kind.begin(Script::new()).with(wait("1.go"));
            let script = script.with(acz_run(&send)).then("complete");
            let script = kind.begin(script).with(wait("2.go"));
            let script = script.with(acz_run(&answer)).then("complete");
            kind.begin(script).then("complete")
        };
        let question = [
            "reply",
            "<id.txt",
            "--as",
            "question",
            "--body",
            "二つ目の質問",
            "--json",
        ];
        let result = [
            "reply",
            "<id.txt",
            "--as",
            "result",
            "--body",
            "四つ目の結果",
            "--json",
        ];
        let theirs = kind.begin(Script::new()).with(wait("1.go"));
        let theirs = theirs.with(acz_run(&question)).then("complete");
        let theirs = kind.begin(theirs).with(wait("2.go"));
        let theirs = theirs.with(acz_run(&result)).then("complete");
        let pair = Pair::new(kind, mine, &theirs);
        let _live = pair.house.start();
        pair.house.say("始めて");
        pair.go(false, "sent", "1.go");

        pair.house.until(&pair.states(true), "sent");
        pair.theirs.wait_do("wait");
        let id = asked(&pair.theirs);
        for place in ["work", "peer"] {
            std::fs::write(pair.house.at(place).join("id.txt"), &id).unwrap();
        }
        pair.go(true, "sent", "1.go");
        pair.go(false, "completed sent", "2.go");
        pair.go(true, "completed sent", "2.go");
        pair.house
            .until(&pair.states(false), "completed completed completed");
        pair.house.until(&pair.states(true), "completed completed");

        let (ours, theirs) = (arrived(&pair.house.records), arrived(&pair.theirs));
        for (to, body) in [
            (&theirs, "一つ目の依頼"),
            (&ours, "二つ目の質問"),
            (&theirs, "三つ目の答え"),
            (&ours, "四つ目の結果"),
        ] {
            assert_eq!(to.matches(body).count(), 1, "{kind:?} {body}");
        }
        assert!(!format!("{ours}{theirs}").contains("相手の題"));
        let closed = "SELECT group_concat(stage || ending) FROM messages WHERE kind = 'request'";
        assert_eq!(pair.house.one(closed), "closedresult");
        for (code, out, said) in commands(&pair.house.records)
            .into_iter()
            .chain(commands(&pair.theirs))
        {
            assert_eq!(
                (code, &out["ok"]),
                (0, &json!(true)),
                "{kind:?} {out} {said}"
            );
            assert_eq!(
                said.trim_end(),
                format!("op: {}", out["op"].as_str().unwrap())
            );
            assert_eq!(out["warnings"], json!([]), "{kind:?}");
        }
        pair.house.check();
    });
}

/// 頼んだ後にサーバーが落ちても、同じ操作IDの送り直しでは、二度は届かない。依頼も消えない
#[test]
fn acz_11_a_request_sent_again_after_a_crash_arrives_once() {
    let kind = Kind::Claude;
    let op = new_operation();
    let mine = |peer: &str| {
        let send = [
            "send",
            "--to",
            peer,
            "--kind",
            "request",
            "--body",
            "一度だけの依頼",
            "--op",
            &op,
            "--json",
        ];
        let script = Script::new().with(launch(1));
        let script = kind.begin(script).with(wait("1.go")).with(acz_run(&send));
        let script = kind.begin(script.then("hold").with(launch(2)));
        idle(kind, script.with(acz_run(&send)).then("complete"))
    };
    // 届く前に落ちるように、相手は、初めの応答を終えない
    let theirs = kind.begin(Script::new().with(launch(1))).then("hold");
    let theirs = idle(kind, theirs.with(launch(2)));
    let pair = Pair::new(kind, mine, &theirs);
    let live = pair.house.start();
    let body = json!({ "operation": new_operation(), "text": "手を離さない" });
    pair.house.change("POST", &pair.talk("inputs"), &body);
    pair.theirs.wait_do("hold");
    pair.house.say("始めて");
    pair.go(false, "sent", "1.go");
    pair.house.wait_do("hold");
    pair.house.until(&pair.states(true), "sent waiting");
    live.kill();

    let _live = pair.house.start();
    // 相手が読み終える。返さないので、その後で催促が届くこともある
    let read = "SELECT count(*) FROM turn_inputs AS i JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
                WHERE i.kind = 'request' AND t.state = 'completed'";
    pair.house.until(read, "1");
    pair.house.say("続けて");
    let second = pair.house.records.launch(2);
    second.wait("送り直し", |one| one["kind"] == "command");
    let all = commands(&pair.house.records);
    let again: Vec<_> = all.iter().map(|one| &one.1["data"]["again"]).collect();
    assert_eq!(again, [&json!(false), &json!(true)]);
    assert_eq!(all[0].1["data"]["items"], all[1].1["data"]["items"]);
    assert_eq!(all[1].1["op"], json!(op));
    assert_eq!(pair.house.one("SELECT count(*) FROM messages"), "1");
    assert_eq!(arrived(&pair.theirs).matches("一度だけの依頼").count(), 1);
}

/// 受け手が応答を終えるのと、返信が届くのが重なっても、返信は失われず、次の応答で一度だけ読まれる
#[test]
fn acz_12_a_reply_that_meets_the_end_of_an_answer_is_not_lost() {
    let kind = Kind::Claude;
    let mine = |peer: &str| {
        let send = [
            "send",
            "--to",
            peer,
            "--kind",
            "question",
            "--body",
            "どちらですか",
        ];
        let script = kind
            .begin(Script::new())
            .with(wait("1.go"))
            .with(acz_run(&send));
        let script = script.with(wait("2.go")).then("complete");
        kind.begin(script).then("complete")
    };
    let answer = ["reply", "<id.txt", "--as", "answer", "--body", "右です"];
    let theirs = kind.begin(Script::new()).with(wait("1.go"));
    let theirs = theirs.with(acz_run(&answer)).then("complete");
    let pair = Pair::new(kind, mine, &theirs);
    let _live = pair.house.start();
    pair.house.say("始めて");
    pair.go(false, "sent", "1.go");
    pair.house.until(&pair.states(true), "sent");
    pair.theirs.wait_do("wait");
    std::fs::write(pair.house.at("peer/id.txt"), asked(&pair.theirs)).unwrap();
    pair.go(true, "sent", "1.go");
    pair.house.go("2.go");
    pair.house.until(&pair.states(false), "completed completed");
    assert_eq!(arrived(&pair.house.records).matches("右です").count(), 1);
    pair.house.check();
}

/// 取り下げが、相手が受け取る途中と重なっても、相手は、何も知らないか、取り下げまで知るかの、どちらか
#[test]
fn acz_2_a_withdrawal_that_meets_the_delivery_leaves_nothing_half_known() {
    let kind = Kind::Claude;
    let mine = |peer: &str| {
        let send = [
            "send",
            "--to",
            peer,
            "--kind",
            "request",
            "--body",
            "やめる依頼",
        ];
        let script = kind
            .begin(Script::new())
            .with(wait("1.go"))
            .with(acz_run(&send));
        let script = script.with(wait("id.txt"));
        let withdraw = acz_run(&["withdraw", "<id.txt", "--json"]);
        idle(kind, script.with(withdraw).then("complete"))
    };
    let pair = Pair::new(kind, mine, &idle(kind, Script::new()));
    let _live = pair.house.start();
    pair.house.say("始めて");
    pair.go(false, "sent", "1.go");
    pair.house.until("SELECT count(*) FROM messages", "1");
    let id = pair.house.one("SELECT id FROM messages");
    // 書いている途中のファイルを読ませない
    std::fs::write(pair.house.at("work/id.tmp"), id).unwrap();
    std::fs::rename(pair.house.at("work/id.tmp"), pair.house.at("work/id.txt")).unwrap();
    // 相手が返さずに終えていれば、催促と、返信がない知らせで、どちらの応答も増えることがある
    pair.house
        .until("SELECT count(*) FROM messages WHERE stage = 'closed'", "1");
    pair.house.settle();
    assert_eq!(
        pair.house.one("SELECT stage || ending FROM messages"),
        "closedwithdrawn"
    );
    let theirs = arrived(&pair.theirs);
    let known = (
        theirs.matches("やめる依頼").count(),
        theirs.matches("送り手が取り下げた").count(),
    );
    assert!(
        matches!(known, (0, 0) | (1, 1)),
        "{known:?}\n{}",
        pair.house.picture()
    );
    let (code, out, _) = commands(&pair.house.records).pop().unwrap();
    assert_eq!((code, &out["ok"]), (0, &json!(true)), "{out}");
}

/// 相手のプロバイダに送れない依頼は、相手に渡さずに止め、利用者に示す。送り手には、送れないものがあることを言わない
#[test]
fn acz_23_24_what_cannot_be_given_is_not_handed_over() {
    let kind = Kind::Claude;
    let mine = |peer: &str| {
        let send = |body| {
            acz_run(&[
                "send", "--to", peer, "--kind", "request", "--body", body, "--json",
            ])
        };
        let script = kind.begin(Script::new()).with(wait("1.go"));
        let script = script.with(send("送れない依頼")).with(wait("2.go"));
        let script = script.with(send("二つ目")).then("complete");
        // 二つの知らせは、一つの応答にまとまることも、分かれることもある
        let script = kind.begin(script).then("complete");
        kind.begin(script).then("complete")
    };
    let other = Kind::Codex;
    let theirs = other.begin(Script::new()).then("complete");
    let pair = Pair::across(kind, other, mine, &theirs);
    let _live = pair.house.start();
    // 相手のプロバイダに送れない会話から頼む
    pair.house.sql(&format!(
        r#"UPDATE threads SET ai = '{{"all":"allow","except":{{"codex":"deny"}}}}' WHERE id <> '{}'"#,
        pair.peer
    ));
    pair.house.say("始めて");
    pair.house.until(&pair.states(false), "sent");
    pair.house.go("1.go");
    pair.house.until(&pair.holds(), "confirm_send");
    let told = "SELECT count(*) FROM notifications WHERE kind = 'confirm_send'";
    pair.house.until(told, "1");
    // 送れないと分かって止めた
    let known = "SELECT body ->> 'known' FROM notifications WHERE kind = 'confirm_send'";
    assert_eq!(pair.house.one(known), "1");

    // 外しても、確かめ直して、また止まる。同じことは、もう知らせない
    let body = json!({ "operation": new_operation(), "reason": "confirm_send" });
    assert_eq!(
        pair.house
            .change("POST", &pair.talk("release"), &body)
            .status,
        200
    );
    pair.house.until(&pair.holds(), "confirm_send");
    assert_eq!(pair.house.one(told), "1");
    assert!(pair.theirs.of("start").is_empty(), "CLIも開かない");

    // 止まっている相手へ送ると、止まっていることだけが分かる
    pair.house.go("2.go");
    pair.house.until("SELECT count(*) FROM messages", "2");
    pair.house.until(&pair.states(false), "completed");
    let (code, out, _) = commands(&pair.house.records).pop().unwrap();
    assert_eq!(
        (code, &out["warnings"][0]["code"]),
        (0, &json!("receiver_held"))
    );
    let say = out["warnings"][0]["message"].as_str().unwrap();
    assert!(
        say.contains("利用者の操作を待っている") && !say.contains("確かめ"),
        "{say}"
    );

    // 利用者が、どちらも届けないと決める。送り手には、断りとして届く
    for _ in 0..2 {
        let next = format!(
            "SELECT id FROM turn_inputs WHERE thread_id = '{}' AND withdrawn_at IS NULL LIMIT 1",
            pair.peer
        );
        let path = pair.talk(&format!("inputs/{}/withhold", pair.house.one(&next)));
        let body = json!({ "operation": new_operation() });
        let told = pair.house.change("POST", &path, &body);
        assert_eq!(told.status, 200, "{told:?}");
        let again = pair.house.change("POST", &path, &body);
        assert_eq!((again.status, &again.body["again"]), (200, &json!(true)));
    }
    let ended = "SELECT group_concat(ending) FROM messages";
    assert_eq!(pair.house.one(ended), "user_dropped,user_dropped");
    pair.house.settle();
    assert_eq!(pair.house.one(&pair.holds()), "");
    assert!(pair.theirs.of("start").is_empty());
    let ours = arrived(&pair.house.records);
    assert!(
        ours.contains("利用者が取り下げた") && !ours.contains("送ってよいか"),
        "{ours}"
    );
    assert!(
        ours.contains("断られた扱い") && !ours.contains("返すこともできない"),
        "{ours}"
    );
}

/// 送れない依頼を、送り手が取り下げたら、受け手は、利用者を待たずに動ける
#[test]
fn acz_23_a_withdrawn_request_lets_the_receiver_go_on() {
    let kind = Kind::Claude;
    let mine = |peer: &str| {
        let send = [
            "send",
            "--to",
            peer,
            "--kind",
            "request",
            "--body",
            "送れない依頼",
        ];
        let script = kind.begin(Script::new()).with(acz_run(&send));
        let withdraw = acz_run(&["withdraw", "<id.txt"]);
        idle(
            kind,
            script.with(wait("1.go")).with(withdraw).then("complete"),
        )
    };
    let other = Kind::Codex;
    let pair = Pair::across(kind, other, mine, &idle(other, Script::new()));
    let _live = pair.house.start();
    pair.house.sql(&format!(
        r#"UPDATE threads SET ai = '{{"all":"allow","except":{{"codex":"deny"}}}}' WHERE id <> '{}'"#,
        pair.peer
    ));
    pair.house.say("始めて");
    pair.house.until(&pair.holds(), "confirm_send");
    let body = json!({ "operation": new_operation(), "text": "待っていた入力" });
    pair.house.change("POST", &pair.talk("inputs"), &body);
    let id = pair.house.one("SELECT id FROM messages");
    std::fs::write(pair.house.at("work/id.txt"), id).unwrap();
    pair.house.go("1.go");
    pair.theirs.wait_do("complete");
    let theirs = arrived(&pair.theirs);
    assert_eq!(theirs.matches("待っていた入力").count(), 1);
    assert!(
        !theirs.contains("送れない依頼") && !theirs.contains("取り下げ"),
        "{theirs}"
    );
    assert_eq!(pair.house.one(&pair.holds()), "");
}

/// 断る答えの記号、終了コード、決まりの番号。断った操作は、何も残さない
#[test]
fn what_the_server_refuses_comes_back_in_the_words_of_the_contract() {
    let kind = Kind::Claude;
    let missing = "00000000000000000000000009";
    let mine = |peer: &str| {
        let calls: [&[&str]; 6] = [
            &["send", "--to", missing, "--kind", "notice", "--body", "x"],
            &["reply", missing, "--as", "result", "--body", "x"],
            &["withdraw", missing],
            &[
                "send",
                "--to",
                peer,
                "--kind",
                "notice",
                "--body",
                "x",
                "--as",
                "wmh:actor/1",
            ],
            &[
                "send",
                "--to",
                "読めない",
                "--kind",
                "notice",
                "--body",
                "x",
            ],
            &[
                "send", "--to", peer, "--kind", "notice", "--body", "x", "--for", "ai",
            ],
        ];
        let script = calls
            .iter()
            .fold(kind.begin(Script::new()), |script, call| {
                script.with(acz_run(&[call, &["--json"][..]].concat()))
            });
        script.then("complete")
    };
    let pair = Pair::new(kind, mine, &kind.begin(Script::new()).then("complete"));
    let _live = pair.house.start();
    pair.house.say("始めて");
    pair.house.until(&pair.states(false), "completed");
    let all = commands(&pair.house.records);
    let got: Vec<_> = all
        .iter()
        .map(|(code, out, _)| (*code, out["error"]["code"].as_str().unwrap_or("ok")))
        .collect();
    assert_eq!(
        got,
        [
            (1, "not_found"),
            (1, "not_found"),
            (1, "not_found"),
            // 実行の規則より先に、サーバーが断る
            (1, "not_permitted"),
            (2, "invalid_input"),
            (0, "ok")
        ],
        "{all:?}"
    );
    assert_eq!(all[1].1["error"]["rule"], json!("M2"));
    assert_eq!(pair.house.one("SELECT count(*) FROM messages"), "1");
    let kept = "SELECT count(*) FROM requests WHERE operation IN ('send', 'reply', 'withdraw')";
    assert_eq!(pair.house.one(kept), "1");
}

/// 起動した相手の、作業場所の中だけの台本に替える権限と、二つの会話が同じ場所にいる形。相手はこれから起動する。
fn leader(kind: Kind, script: &Script) -> House {
    let house = House::new(kind, script);
    house.sql(
        r#"INSERT INTO profiles (id, name, created_at) VALUES ('00000000000000000000000050', '担当', 'x');
        INSERT INTO profile_versions SELECT '00000000000000000000000050', 1, '', '', '{}', '{"contact":["starter"]}', '[]', '{}', 'x';
        INSERT INTO profile_versions SELECT profile_id, version + 1, '', '', '{}',
            '{"start":["same_workspace"],"instruct":["started"],"stop":["started"],"contact":["starter","started"]}', '[]', '{}', 'x'
            FROM profile_versions WHERE profile_id <> '00000000000000000000000050'"#,
    );
    house
}

/// 会話ごとの、Turnの状態。`started` なら、起動した相手のもの。
fn turns_of(started: bool) -> String {
    let is = if started { "NOT" } else { "" };
    format!(
        "SELECT group_concat(state, ' ') FROM (SELECT state FROM turns JOIN threads AS t ON t.id = thread_id
         WHERE started_by IS {is} NULL ORDER BY number)"
    )
}

/// 起動して依頼し、様子を見て、止める。止まったことは、起動した側に届く
#[test]
fn acz_51_a_started_talk_is_seen_stopped_and_told_of() {
    each(|kind| {
        let start = [
            "thread",
            "start",
            "--profile",
            "担当",
            "--body",
            "並べ替えを頼む\n二行目",
            "--json",
        ];
        let list = ["thread", "status", "--json"];
        let one = ["thread", "status", "<id.txt", "--json"];
        let stop = ["thread", "stop", "<id.txt", "--json"];
        // 同じ作業場所なので、台本も同じ。初めに開くのが起動する側、次が相手
        let script = kind.begin(Script::new().with(launch(1))).with(wait("1.go"));
        let script = script.with(acz_run(&start)).with(wait("2.go"));
        let script = script
            .with(acz_run(&list))
            .with(acz_run(&one))
            .with(acz_run(&stop));
        let script = idle(kind, script.then("complete"));
        let script = kind.begin(script.with(launch(2))).then("hold");
        let house = leader(kind, &script);
        let _live = house.start();
        house.say("始めて");
        house.until(&turns_of(false), "sent");
        house.go("1.go");
        house.until(&turns_of(true), "sent");
        house.records.wait_do("hold");
        let id = house.one("SELECT id FROM threads WHERE started_by IS NOT NULL");
        std::fs::write(house.at("work/id.txt"), &id).unwrap();
        house.until(&turns_of(true), "sent");
        house.go("2.go");
        house.until(&turns_of(true), "interrupted");
        // 止まったことが、待っている側に届く
        house.until(
            "SELECT count(*) FROM turn_inputs WHERE kind = 'halted'",
            "1",
        );
        house.records.wait("知らせ", |one| {
            one["kind"] == "stdin" && one.to_string().contains("途中で止まった")
        });

        let all = commands(&house.records);
        for (code, out, said) in &all {
            assert_eq!(
                (*code, &out["ok"]),
                (0, &json!(true)),
                "{kind:?} {out} {said}"
            );
        }
        let reference = json!(format!("acz:thread/{id}"));
        assert_eq!(all[0].1["data"]["items"][0]["ref"], reference);
        for (_, out, said) in &all[1..3] {
            let item = &out["data"]["items"][0];
            assert_eq!(
                (
                    &item["ref"],
                    &item["title"],
                    &item["now"],
                    &item["provider"]
                ),
                (
                    &reference,
                    &json!("並べ替えを頼む"),
                    &json!("answering"),
                    &json!(kind.name())
                ),
                "{kind:?} {out}"
            );
            assert_eq!(item["relations"], json!(["started", "same_workspace"]));
            assert_eq!((said.as_str(), &out["op"]), ("", &Value::Null));
        }
        assert_eq!(arrived(&house.records).matches("並べ替えを頼む").count(), 1);
        let held = "SELECT reason || (peer <> thread_id) FROM thread_holds";
        assert_eq!(house.one(held), "stopped1");
    });
}

/// 応答が途中で終わったら、その間に送ったものを、次の入力に添える。もう一度送らせないため
#[test]
fn what_a_cut_answer_had_sent_is_told_with_the_next_input() {
    let kind = Kind::Claude;
    let mine = |peer: &str| {
        let send = [
            "send",
            "--to",
            peer,
            "--kind",
            "request",
            "--body",
            "本文は添えない",
        ];
        let script = kind
            .begin(Script::new().with(launch(1)))
            .with(acz_run(&send));
        idle(kind, script.then("hold").with(launch(2)))
    };
    let pair = Pair::new(kind, mine, &idle(kind, Script::new()));
    let live = pair.house.start();
    pair.house.say("始めて");
    pair.house.wait_do("hold");
    let id = pair.house.one("SELECT id FROM messages");
    live.kill();
    let _live = pair.house.start();
    pair.house.say("続けて");
    let second = pair.house.records.launch(2);
    second.wait("続きの入力", |one| {
        one["kind"] == "stdin" && one.to_string().contains("続けて")
    });
    let told: String = second.of("stdin").iter().map(Value::to_string).collect();
    assert!(told.contains("もう一度送らない"), "{told}");
    assert!(
        told.contains(&format!("依頼 {id}（送り先：acz:thread/{}）", pair.peer)),
        "{told}"
    );
    assert!(!told.contains("本文は添えない"));
}

/// 送れない元が、届いた依頼や返信なら、切り替えの確かめは、書いた会話の題と種類を示す（9章）
#[test]
fn the_switch_check_names_the_talk_a_letter_came_from() {
    let kind = Kind::Claude;
    let mine = |peer: &str| {
        let send = ["send", "--to", peer, "--kind", "request", "--body", "頼む"];
        let script = kind.begin(Script::new()).with(acz_run(&send));
        idle(kind, script.then("complete"))
    };
    let result = ["reply", "<id.txt", "--as", "result", "--body", "できた"];
    let theirs = kind.begin(Script::new()).with(wait("1.go"));
    let theirs = theirs.with(acz_run(&result)).then("complete");
    let pair = Pair::new(kind, mine, &idle(kind, theirs));
    let _live = pair.house.start();
    pair.house.say("始めて");
    pair.house.until(&pair.states(true), "sent");
    pair.theirs.wait_do("wait");
    let id = asked(&pair.theirs);
    std::fs::write(pair.house.at("peer").join("id.txt"), id).unwrap();
    pair.go(true, "sent", "1.go");
    pair.house.until(&pair.states(false), "completed completed");
    pair.house.until(&pair.states(true), "completed");

    let mine = pair.house.one(&format!(
        "SELECT id FROM threads WHERE id <> '{}'",
        pair.peer
    ));
    let sources = |thread: &str| {
        let path = format!("/api/v1/threads/{thread}/switch?provider=codex");
        pair.house.get(&path)["sources"].take()
    };
    // 応答が別のわけで送れなくても、送れる返信は、元に挙げない。題のない、開いたものは、参照で示す
    let deny = r#"{"all":"allow","except":{"codex":"deny"}}"#;
    pair.house.sql(&format!(
        "UPDATE threads SET title = 'こちらの題' WHERE id = '{mine}';
         INSERT INTO given_items (thread_id, turn, position, how, ref, enforced_ai)
         SELECT '{mine}', 2, ifnull(max(position), 0) + 1, 'opened', 'wmh:task/1', '{deny}'
         FROM given_items WHERE thread_id = '{mine}' AND turn = 2"
    ));
    let opened = json!({ "turn": 2, "title": "wmh:task/1", "opened": true });
    assert_eq!(sources(&mine), json!([opened]));

    // こちらの最初の応答が、codexに送れないものを読んでいた
    pair.house.sql(&format!(
        "UPDATE turns SET ai_start = '{deny}', ai = '{deny}' WHERE number = 1 AND thread_id = '{mine}'"
    ));
    let request = json!([{ "turn": 1, "title": "こちらの題", "kind": "request" }]);
    assert_eq!(sources(&pair.peer), request);
    let reply = json!({ "turn": 2, "title": "相手の題", "kind": "reply" });
    assert_eq!(sources(&mine), json!([reply, opened]));
}
