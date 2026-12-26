//! 会話のプロバイダを替える（9章「プロバイダを替えるとき」）。本物のサーバーと偽のCLIで、替えて戻っても依頼が抜けず、
//! 送れない内容が替えた先に届かないことを見る。

mod common;

use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use acz_rules::TurnNo;
use acz_store::{GivenItem, How, Records, SystemSource, Writer};
use serde_json::{Value, json};

use common::live::*;

const SESSIONS: &str = "SELECT group_concat(provider || ':' || ifnull(end_reason, '-'), '|')
                        FROM (SELECT * FROM sessions ORDER BY id)";

/// `script` に、次に開くCLIの返答を足す。
fn answering(mut script: Script, kind: Kind, n: u32, all: &[&str]) -> Script {
    script = script.with(launch(n));
    for words in all {
        script = kind.begin(script).with(text(words)).then("complete");
    }
    script
}

/// CLIを開くたびに次の組へ進む。組ごとに、開くプロバイダと返答。
/// 偽のCLIは台本の全部を読むので、agyとほかのプロバイダは、一つの台本に混ぜられない。
fn answers(opens: &[(Kind, &[&str])]) -> Script {
    (1..)
        .zip(opens)
        .fold(Script::new(), |script, (n, (kind, all))| {
            answering(script, *kind, n, all)
        })
}

/// CLIに届いた、`words` を依頼にした入力の文。
#[track_caller]
fn input_with(house: &House, words: &str) -> String {
    let all = house.records.of("stdin");
    let found = all.iter().rev().map(Value::to_string);
    let found = found
        .map(|one| one.replace("\\n", "\n"))
        .find(|one| one.contains(words));
    found.unwrap_or_else(|| panic!("{words} が届いていない"))
}

#[track_caller]
fn done(house: &House, turns: usize) {
    house.until(STATES, &vec!["completed"; turns].join(" "));
}

fn check(house: &House, to: Kind) -> Value {
    let path = format!("{}?provider={}", house.thread("switch"), to.name());
    house.get(&path)
}

fn switch(house: &House, to: Kind, seen: &Value, answer: &str, operation: &str) -> Told {
    let body = json!({ "operation": operation, "provider": to.name(),
                       "check": seen["check"], "answer": answer });
    house.change("POST", &house.thread("switch"), &body)
}

/// 確かめて、そのまま替える。
#[track_caller]
fn go(house: &House, to: Kind) {
    let seen = check(house, to);
    assert_eq!(seen["blocked"], json!([]), "{seen}");
    let told = switch(house, to, &seen, "go", &new_operation());
    assert_eq!(told.status, 200, "{told:?}");
}

/// Turnに、`to` に送れないものを読んだことにする。
fn read_secret(house: &House, turn: u64, to: Kind) {
    let mut item = GivenItem::new(How::Opened);
    item.reference = Some("wmh:task/1".into());
    item.title = Some("秘密の見積り".into());
    let deny = format!(r#"{{"all":"allow","except":{{"{}":"deny"}}}}"#, to.name());
    item.value.enforced = Some(deny.parse().unwrap());
    let records = Records {
        given: vec![item],
        ..Records::default()
    };
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    writer.record(house.who, TurnNo(turn), &records).unwrap();
}

/// 開いているCLIがなくなるまで待つ。
#[track_caller]
fn closed(house: &House) {
    let end = Instant::now() + LIMIT;
    while !house.get(&house.thread(""))["link"]["now"].is_null() {
        assert!(Instant::now() < end, "CLIが開いたまま: {}", house.picture());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 替えてから戻ると、離れていた間の依頼と返答だけが、前の会話の続きに渡る
#[test]
fn coming_back_hands_over_only_what_happened_meanwhile() {
    each(|kind| {
        let other = match kind {
            Kind::Claude => Kind::Codex,
            Kind::Codex => Kind::Agy,
            Kind::Agy => Kind::Claude,
        };
        // 開くたびに、台本を開くプロバイダのものに差し替える
        let opening = |n, kind, all: &[&str]| answering(Script::new(), kind, n, all);
        let house = House::new(kind, &opening(1, kind, &["一番の返答"]));
        let _live = house.start();
        house.say("一番の依頼");
        done(&house, 1);

        // 送った後は、確かめる口を通らないと替えられない
        let body = json!({ "operation": new_operation(), "provider": other.name() });
        let told = house.change("PATCH", &house.thread(""), &body);
        assert_eq!(told.status, 409, "{told:?}");

        let arrived = house.records.of("stdin").len();
        house.set_script(&opening(2, other, &["二番の返答"]));
        go(&house, other);
        // 前のプロバイダのCLIは閉じる。替えただけでは送らない
        closed(&house);
        assert_eq!(house.records.of("stdin").len(), arrived);
        house.say("二番の依頼");
        done(&house, 2);
        let input = input_with(&house, "二番の依頼");
        assert!(
            input.contains("一番の依頼") && input.contains("一番の返答"),
            "{input}"
        );

        house.set_script(&opening(3, kind, &["三番の返答", "四番の返答"]));
        go(&house, kind);
        house.say("三番の依頼");
        done(&house, 3);
        let input = input_with(&house, "三番の依頼");
        assert!(
            input.contains("二番の依頼") && input.contains("二番の返答"),
            "{kind:?}\n{input}"
        );
        assert!(!input.contains("一番の"), "{kind:?}\n{input}");
        // 前の会話の続き。新しいSessionは作らない
        let open = format!("{}:-|{}:-", kind.name(), other.name());
        assert_eq!(house.one(SESSIONS), open);

        house.say("四番の依頼");
        done(&house, 4);
        let input = input_with(&house, "四番の依頼");
        assert!(!input.contains("二番の"), "二度は渡さない\n{input}");
    });
}

/// 送れないTurnがあれば、選ばずには替えられない。抜いて替えた後も、戻った先が覚えている分は、値に残る
#[test]
fn what_cannot_be_sent_is_left_out_only_when_chosen() {
    let (from, to) = (Kind::Claude, Kind::Codex);
    let script = answers(&[
        (from, &["一番の返答", "秘密の返答"]),
        (to, &["三番の返答"]),
        (from, &["四番の返答"]),
        (to, &["五番の返答"]),
    ]);
    let house = House::new(from, &script);
    let live = house.start();
    house.say("一番の依頼");
    done(&house, 1);
    house.say("秘密の依頼");
    done(&house, 2);
    live.kill();
    read_secret(&house, 2, to);
    house.sql("UPDATE meta SET crashed_at = NULL");
    let _live = house.start();

    let seen = check(&house, to);
    assert_eq!(seen["first_blocked"], json!(2), "{seen}");
    assert_eq!(seen["until"], json!(1));
    assert_eq!(seen["leave_out"], json!([[2, 2]]));
    assert_eq!(
        seen["sources"],
        json!([{ "turn": 2, "title": "秘密の見積り" }])
    );
    let refused = switch(&house, to, &seen, "go", &new_operation());
    assert_eq!(refused.status, 409, "{refused:?}");
    let mut old = seen.clone();
    old["check"] = json!("0".repeat(64));
    let refused = switch(&house, to, &old, "cut", &new_operation());
    assert_eq!(refused.status, 409, "{refused:?}");
    let provider = "SELECT provider || ' ' || ifnull(left_out, 'なし') FROM threads";
    assert_eq!(house.one(provider), "claude なし");

    let operation = new_operation();
    let told = switch(&house, to, &seen, "cut", &operation);
    assert_eq!(told.status, 200, "{told:?}");
    // 送り直しは、印が古くなっていても、前の結果を返す
    let again = switch(&house, to, &seen, "cut", &operation);
    assert_eq!(
        (again.status, &again.body["again"]),
        (200, &json!(true)),
        "{again:?}"
    );
    assert_eq!(house.one(provider), "codex [[2,2]]");

    let before = house.records.of("stdin").len();
    house.say("三番の依頼");
    done(&house, 3);
    let input = input_with(&house, "三番の依頼");
    assert!(
        input.contains("一番の依頼") && input.contains("（Turn 2 は、渡していない）"),
        "{input}"
    );
    // 読まれたら、抜くTurnは、送ったTurnの記録から分かる
    assert_eq!(house.one(provider), "codex なし");

    // 戻る先は Turn 2 を覚えているので、抜いたままにしない。値にも残る
    go(&house, from);
    house.say("四番の依頼");
    done(&house, 4);
    let kept = "SELECT included || ' ' || (ai LIKE '%deny%') FROM turns WHERE number = 4";
    assert_eq!(house.one(kept), "[[1,3]] 1");

    let seen = check(&house, to);
    assert_eq!(seen["blocked"], json!([2, 4]), "{seen}");
    let told = switch(&house, to, &seen, "cut", &new_operation());
    assert_eq!(told.status, 200, "{told:?}");
    house.say("五番の依頼");
    done(&house, 5);
    let input = input_with(&house, "五番の依頼");
    // 「ここまでで続ける」は、送れない最初のTurnより後をすべて抜く。Turn 3 を覚えている先のSessionは続けない
    assert!(input.contains("（Turn 2〜4 は、渡していない）"), "{input}");
    let sent: String = house.records.of("stdin")[before..]
        .iter()
        .map(Value::to_string)
        .filter(|one| !one.contains("四番の依頼"))
        .collect();
    assert!(!sent.contains("秘密") && !sent.contains("四番"), "{sent}");
}

/// 今のプロバイダで、覚えている分を抜くと選んだら、そのSessionは続けない
#[test]
fn a_session_that_remembers_what_is_left_out_is_not_continued() {
    let kind = Kind::Claude;
    let script = answers(&[
        (kind, &["一番の返答", "秘密の返答"]),
        (kind, &["三番の返答"]),
    ]);
    let house = House::new(kind, &script);
    let live = house.start();
    house.say("一番の依頼");
    done(&house, 1);
    house.say("秘密の依頼");
    done(&house, 2);
    live.kill();
    read_secret(&house, 2, kind);
    house.sql("UPDATE meta SET crashed_at = NULL");
    let _live = house.start();

    let seen = check(&house, kind);
    assert_eq!(seen["blocked"], json!([2]), "{seen}");
    let told = switch(&house, kind, &seen, "cut", &new_operation());
    assert_eq!(told.status, 200, "{told:?}");
    house.say("三番の依頼");
    done(&house, 3);
    let input = input_with(&house, "三番の依頼");
    assert!(
        input.contains("一番の依頼") && !input.contains("秘密"),
        "{input}"
    );
    let ends = house.one(SESSIONS);
    assert!(
        ends.starts_with("claude:渡さないと決めたTurn") && ends.ends_with("|claude:-"),
        "{ends}"
    );
}

/// 応答中は替えられない。最初に送る前は、`PATCH` でも、この口でも替えられる
#[test]
fn the_provider_is_not_switched_while_answering() {
    let kind = Kind::Claude;
    let script = Script::new().with(launch(1));
    let script = kind
        .begin(script)
        .with(json!({ "do": "wait", "file": "go" }))
        .then("complete");
    let house = House::new(kind, &script);
    let _live = house.start();
    let body = json!({ "operation": new_operation(), "provider": "codex" });
    let told = house.change("PATCH", &house.thread(""), &body);
    assert_eq!(told.status, 200, "{told:?}");
    go(&house, kind);
    house.say("一番の依頼");
    house.until(STATES, "sent");
    let seen = check(&house, Kind::Codex);
    let refused = switch(&house, Kind::Codex, &seen, "go", &new_operation());
    assert_eq!(refused.status, 409, "{refused:?}");
    assert_eq!(house.one("SELECT provider FROM threads"), "claude");
    // やめると決めたら、何も変えない
    let told = switch(&house, Kind::Codex, &seen, "stay", &new_operation());
    assert_eq!(told.status, 200, "{told:?}");
    assert_eq!(house.one("SELECT provider FROM threads"), "claude");
    house.go("go");
    done(&house, 1);
}
