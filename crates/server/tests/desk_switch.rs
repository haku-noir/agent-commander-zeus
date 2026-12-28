//! 会話のプロバイダを替える（9章「プロバイダを替えるとき」）。本物のサーバーと偽のCLIで、替えて戻っても依頼が抜けず、
//! 送れない内容が替えた先に届かないことを見る。

mod common;

use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use acz_rules::TurnNo;
use acz_store::{GivenItem, How, Records, SystemSource, Ulid, Writer, stage_attachment};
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
    read_secret_as(house, turn, to, "wmh:task/1");
}

fn read_secret_as(house: &House, turn: u64, to: Kind, reference: &str) {
    let mut item = GivenItem::new(How::Opened);
    item.reference = Some(reference.into());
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
        json!([{ "turn": 2, "title": "秘密の見積り", "opened": true }])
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

/// 利用者が見て許したTurnは、替えた先に渡り、その続きも送れる。許した範囲の元が後から送れなくなったら、
/// 次は選ばずに替えられない
#[test]
fn what_the_user_saw_and_allowed_is_handed_over() {
    let (from, to) = (Kind::Claude, Kind::Codex);
    let script = answers(&[
        (from, &["一番の返答", "秘密の返答"]),
        (to, &["三番の返答", "四番の返答"]),
        (from, &["五番の返答"]),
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
    let live = house.start();

    let plain = check(&house, to);
    assert_eq!(plain["blocked"], json!([2]), "{plain}");
    let path = format!("{}?provider={}&allow=", house.thread("switch"), to.name());
    let seen = house.get(&format!("{path}2"));
    assert_eq!(
        (&seen["allow"], &seen["blocked"]),
        (&json!([2]), &json!([])),
        "{seen}"
    );
    assert_eq!(seen["leave_out"], json!([]));
    assert_ne!(seen["check"], plain["check"]);

    // 見た確かめと違う選び方では、替えられない
    let refused = switch(&house, to, &seen, "go", &new_operation());
    assert_eq!(refused.status, 409, "{refused:?}");
    let body = json!({ "operation": new_operation(), "provider": to.name(),
                       "check": seen["check"], "answer": "go", "allow": [2] });
    let told = house.change("POST", &house.thread("switch"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    let again = house.change("POST", &house.thread("switch"), &body);
    assert_eq!(
        (again.status, &again.body["again"]),
        (200, &json!(true)),
        "{again:?}"
    );
    let cleared = "SELECT count(*) FROM clearances WHERE ended_at IS NULL";
    assert_eq!(house.one(cleared), "1");

    house.say("三番の依頼");
    done(&house, 3);
    let input = input_with(&house, "三番の依頼");
    assert!(
        input.contains("秘密の依頼") && input.contains("秘密の返答"),
        "{input}"
    );
    assert!(!input.contains("渡していない"), "{input}");
    assert_eq!(check(&house, to)["blocked"], json!([]));
    house.say("四番の依頼");
    done(&house, 4);
    assert_eq!(check(&house, to)["blocked"], json!([]));

    go(&house, from);
    house.say("五番の依頼");
    done(&house, 5);
    assert_eq!(check(&house, to)["blocked"], json!([]));
    live.kill();
    // 許したTurnで、利用者の見ていない送れないものを読んでいた
    read_secret_as(&house, 2, to, "wmh:task/2");
    house.sql("UPDATE meta SET crashed_at = NULL");
    let _live = house.start();
    // 行は残るが、効かない
    assert_eq!(house.one(cleared), "1");
    let seen = check(&house, to);
    assert_eq!(seen["blocked"], json!([2, 3, 4, 5]), "{seen}");
    let refused = switch(&house, to, &seen, "go", &new_operation());
    assert_eq!(refused.status, 409, "{refused:?}");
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
        ends.starts_with("claude:渡さないと決めたやり取り") && ends.ends_with("|claude:-"),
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

fn git(at: &std::path::Path, args: &[&str]) {
    let done = std::process::Command::new("git")
        .arg("-C")
        .arg(at)
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}");
}

/// 道具が書いたファイルと、応答の間にGitの状態が変わったファイルが、Turnごとに残り、替える前に示される。
/// 作業場所の外は、名前を残さない
#[test]
fn files_changed_in_a_turn_are_kept_and_shown_before_switching() {
    each(|kind| {
        let tool = |path: &str| json!({ "do": "tool", "path": path, "output": "" });
        let house = House::new(kind, &Script::new());
        // 会話の一時フォルダは、作業場所の外で、確かめずに書ける
        let who = Ulid::from_number(house.who.0).to_string();
        let outside = house
            .root
            .sky()
            .join("scratch")
            .join(who)
            .join("秘密の置き場.txt");
        house.set_script(
            &kind
                .begin(Script::new())
                .with(tool("by-tool.txt"))
                .with(tool(&outside.to_string_lossy()))
                .with(json!({ "do": "wait", "file": "go" }))
                .then("complete"),
        );
        let live = house.start();
        house.say("一番の依頼");
        house.wait_do("wait");
        let work = house.at("work");
        std::fs::write(work.join("by-command.txt"), "x").unwrap();
        std::fs::write(work.join("committed.txt"), "x").unwrap();
        git(&work, &["add", "committed.txt"]);
        git(&work, &["commit", "-q", "-m", "during"]);
        house.go("go");
        done(&house, 1);
        // 偽のCLIの記録と合図のファイルも作業フォルダにあるので、除いて見る
        let kept = "SELECT group_concat(path, ' ') FROM (SELECT path FROM turn_files
                    WHERE path NOT LIKE 'fake-%' AND path <> 'go' ORDER BY path)";
        house.until(kept, ".. by-command.txt by-tool.txt committed.txt");

        let to = match kind {
            Kind::Claude => Kind::Codex,
            _ => Kind::Claude,
        };
        live.kill();
        read_secret(&house, 1, to);
        house.sql("UPDATE meta SET crashed_at = NULL");
        let _live = house.start();
        let seen = check(&house, to);
        assert_eq!(seen["leave_out"], json!([[1, 1]]), "{seen}");
        assert_eq!(seen["outside"], json!(true), "{seen}");
        let files = seen["files"].as_array().unwrap();
        for name in ["by-command.txt", "by-tool.txt", "committed.txt"] {
            assert!(files.contains(&json!(name)), "{seen}");
        }
        assert!(!seen.to_string().contains("秘密の置き場"), "{seen}");
    });
}

/// 今のプロバイダに送れなくなったら、次のTurnを始めずに止める。選び直すと、止めが外れて続く
#[test]
fn a_talk_that_can_no_longer_be_sent_stops_before_the_next_turn() {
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
    // 渡した後に、元が厳しくなった
    read_secret(&house, 2, kind);
    house.sql("UPDATE meta SET crashed_at = NULL");
    let _live = house.start();

    house.say("三番の依頼");
    let held = "SELECT group_concat(reason) FROM thread_holds";
    house.until(held, "confirm_send");
    assert_eq!(house.one(STATES), "completed completed waiting");
    let sent = json!(house.records.of("stdin")).to_string();
    assert!(!sent.contains("三番の依頼"), "{sent}");
    let why = "SELECT body ->> 'why' FROM notifications WHERE kind = 'confirm_send'";
    // 送れないと分かっていれば、「確かめられない」とは言わない
    let said = house.one(why);
    assert!(
        said.contains("Turn 2") && said.contains("送れない内容"),
        "{said}"
    );
    let known = "SELECT body ->> 'known' FROM notifications WHERE kind = 'confirm_send'";
    assert_eq!(house.one(known), "1");

    let seen = check(&house, kind);
    assert_eq!(seen["blocked"], json!([2]), "{seen}");
    // やめると選んだら、止めたまま
    let told = switch(&house, kind, &seen, "stay", &new_operation());
    assert_eq!(told.status, 200, "{told:?}");
    assert_eq!(house.one(held), "confirm_send");

    let told = switch(&house, kind, &seen, "cut", &new_operation());
    assert_eq!(told.status, 200, "{told:?}");
    done(&house, 3);
    let input = input_with(&house, "三番の依頼");
    assert!(
        input.contains("一番の依頼") && !input.contains("秘密"),
        "{input}"
    );
}

/// 見て許すと、同じSessionのまま続く
#[test]
fn allowing_what_stopped_the_talk_keeps_the_session() {
    let kind = Kind::Claude;
    let script = answers(&[(kind, &["一番の返答"]), (kind, &["二番の返答"])]);
    let house = House::new(kind, &script);
    let live = house.start();
    house.say("秘密の依頼");
    done(&house, 1);
    live.kill();
    read_secret(&house, 1, kind);
    house.sql("UPDATE meta SET crashed_at = NULL");
    let _live = house.start();

    house.say("二番の依頼");
    let held = "SELECT group_concat(reason) FROM thread_holds";
    house.until(held, "confirm_send");
    let path = format!(
        "{}?provider={}&allow=1",
        house.thread("switch"),
        kind.name()
    );
    let seen = house.get(&path);
    assert_eq!(seen["blocked"], json!([]), "{seen}");
    let body = json!({ "operation": new_operation(), "provider": kind.name(),
                       "check": seen["check"], "answer": "go", "allow": [1] });
    let told = house.change("POST", &house.thread("switch"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    done(&house, 2);
    assert_eq!(house.one("SELECT count(*) FROM sessions"), "1");
}

/// Profileに、代わりの候補を足す
fn others(house: &House, to: Kind) {
    set_others(house, &format!(r#"[{{"provider":"{}"}}]"#, to.name()));
}

fn set_others(house: &House, run: &str) {
    house.sql(&format!(
        "INSERT INTO profile_versions
         SELECT profile_id, version + 1, instructions, with_kbp,
                json_set(run, '$.others', json('{run}')), permissions, skills, context, at
         FROM profile_versions AS p
         WHERE version = (SELECT max(version) FROM profile_versions WHERE profile_id = p.profile_id)"
    ));
}

/// 上限の後の、解除までが遠い時刻（秒）
const FAR: i64 = 4_000_000_000;

const NOTICES: &str = "SELECT ifnull(group_concat(kind), '') FROM notifications
                       WHERE kind LIKE 'provider%'";

/// 利用上限で中断したら、代わりの候補で続ける
#[test]
fn a_usage_limit_moves_the_talk_to_the_next_provider() {
    let (from, to) = (Kind::Claude, Kind::Codex);
    let script = answering(Script::new(), from, 1, &["一番の返答"]);
    let script = from
        .begin(script)
        .with(json!({ "do": "limit", "resets_at": FAR }));
    let script = answering(script, to, 2, &["続きの返答"]);
    let house = House::new(from, &script);
    others(&house, to);
    let _live = house.start();
    house.say("一番の依頼");
    done(&house, 1);
    house.say("二番の依頼");

    house.until(STATES, "completed interrupted:usage_limit completed");
    assert_eq!(house.one("SELECT provider FROM threads"), to.name());
    assert_eq!(house.one(NOTICES), "provider_switched");
    let told = "SELECT body ->> 'from' || ' ' || (body ->> 'to') || ' ' || (body ->> 'why')
                FROM notifications WHERE kind = 'provider_switched'";
    assert_eq!(house.one(told), "claude codex usage_limit");
    let input = input_with(&house, "二番の依頼");
    assert!(input.contains("一番の依頼"), "{input}");
}

/// 候補に送れないものがあれば、替えずに知らせて、解除を待つ
#[test]
fn a_usage_limit_does_not_move_a_talk_with_something_unsendable() {
    let (from, to) = (Kind::Claude, Kind::Codex);
    let script = answering(Script::new(), from, 1, &["一番の返答"]);
    let script = script.with(launch(2));
    let script = from
        .begin(script)
        .with(json!({ "do": "limit", "resets_at": FAR }));
    let house = House::new(from, &script);
    others(&house, to);
    let live = house.start();
    house.say("秘密の依頼");
    done(&house, 1);
    live.kill();
    read_secret(&house, 1, to);
    house.sql("UPDATE meta SET crashed_at = NULL");
    let _live = house.start();
    house.say("二番の依頼");

    house.until(NOTICES, "provider_not_switched");
    assert_eq!(house.one(STATES), "completed interrupted:usage_limit");
    assert_eq!(house.one("SELECT provider FROM threads"), from.name());
    assert_eq!(
        house.one("SELECT group_concat(reason) FROM thread_holds"),
        "usage_limit"
    );
}

/// 替えた先も上限になったら、使い切っている元のプロバイダには戻さず、解除を待つ
#[test]
fn a_usage_limit_does_not_move_a_talk_back_to_a_spent_provider() {
    let (from, to) = (Kind::Claude, Kind::Codex);
    let limit = json!({ "do": "limit", "resets_at": FAR });
    let script = answering(Script::new(), from, 1, &["一番の返答"]);
    let script = from.begin(script).with(limit.clone());
    let script = to.begin(script.with(launch(2))).with(limit);
    let script = answering(script, from, 3, &["別の会話の返答"]);
    let house = House::new(from, &script);
    let run = format!(
        r#"[{{"provider":"{}"}},{{"provider":"{}"}}]"#,
        to.name(),
        from.name()
    );
    set_others(&house, &run);
    let _live = house.start();
    house.say("一番の依頼");
    done(&house, 1);
    house.say("二番の依頼");
    let states = "completed interrupted:usage_limit interrupted:usage_limit";
    house.until(STATES, states);

    // 別の会話の応答が終われば、上限の会話を見直す回も終わっている
    let place = house.get("/api/v1/workspaces")["workspaces"][0]["id"].clone();
    let new = json!({ "operation": new_operation(), "workspace": place, "provider": from.name() });
    let told = house.change("POST", "/api/v1/threads", &new);
    assert_eq!(told.status, 200, "{told:?}");
    let other = told.body["items"][0]["ref"].as_str().unwrap();
    let other = other.rsplit('/').next().unwrap();
    let body = json!({ "operation": new_operation(), "text": "別の依頼" });
    let told = house.change("POST", &format!("/api/v1/threads/{other}/inputs"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    let answered = format!("SELECT state FROM turns WHERE thread_id = '{other}'");
    house.until(&answered, "completed");

    assert_eq!(
        house.one(&format!(
            "SELECT provider FROM threads WHERE id = '{}'",
            Ulid::from_number(house.who.0)
        )),
        to.name()
    );
    assert_eq!(house.one(NOTICES), "provider_switched");
}

/// 応答 `turn` が、`to` に送れないものを読んだことにする。サーバーは動いたまま足す。
fn sees(house: &House, turn: u64, to: Kind, reference: &str) {
    let thread = "(SELECT id FROM threads ORDER BY id LIMIT 1)";
    let deny = format!(r#"{{"all":"allow","except":{{"{}":"deny"}}}}"#, to.name());
    house.sql(&format!(
        "INSERT INTO given_items (thread_id, turn, position, how, ref, enforced_ai)
         SELECT {thread}, {turn}, ifnull(max(position), 0) + 1, 'opened', '{reference}', '{deny}'
         FROM given_items WHERE thread_id = {thread} AND turn = {turn}"
    ));
}

/// 偽のCLIが動かした `acz` の答えを、動かした順に、`count` 件になるまで待つ。
#[track_caller]
fn answered(house: &House, count: usize) -> Vec<Value> {
    let limit = Instant::now() + LIMIT;
    loop {
        let mut all = house.records.of("command");
        if all.len() >= count {
            all.sort_by_key(|one| one["t"].as_u64());
            let read = |one: &Value| serde_json::from_str(one["stdout"].as_str().unwrap()).unwrap();
            return all.iter().map(read).collect();
        }
        assert!(Instant::now() < limit, "{}", house.picture());
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 利用者が見て許したTurnで書いた現在地は、替えた先でも、`acz note show` と `acz now` で読める（9章）。どのプロバイダ
/// にも送れるものだけを求めたとき、写した先の別の会話、許した後に送れないものが増えたときは、読めない
#[test]
fn acz_24_a_note_the_user_allowed_is_read_only_where_it_was_allowed() {
    let (from, to) = (Kind::Claude, Kind::Codex);
    let run = |args: &[&str]| {
        let argv = [&["acz"], args, &["--json"]].concat();
        json!({ "do": "run", "argv": argv })
    };
    let wait = |file: &str| json!({ "do": "wait", "file": file });
    let add = [
        "note",
        "add",
        "--kind",
        "goal",
        "--body",
        "架空の目的",
        "--expect",
        "<seen",
    ];
    let script = from.begin(Script::new().with(launch(1)));
    let script = script.with(wait("0.go")).with(run(&add)).then("complete");
    let script = to.begin(script.with(launch(2)));
    let script = script
        .with(run(&["note", "show"]))
        .with(run(&["now"]))
        .with(run(&["note", "show", "--for", "ai"]))
        .with(wait("1.go"))
        .with(run(&["note", "show"]))
        .with(run(&["now"]))
        .then("complete");
    let script = to.begin(script.with(launch(3)));
    let script = script.with(run(&["note", "show"])).then("complete");
    let house = House::new(from, &script);
    let _live = house.start();

    house.say("一番の依頼");
    house.until(STATES, "sent");
    sees(&house, 1, to, "wmh:task/1");
    let seen = house.get(&house.thread("note"))["seen"].clone();
    std::fs::write(house.at("work").join("seen"), seen.as_str().unwrap()).unwrap();
    house.go("0.go");
    done(&house, 1);

    let path = format!("{}?provider={}&allow=1", house.thread("switch"), to.name());
    let seen = house.get(&path);
    assert_eq!(seen["blocked"], json!([]), "{seen}");
    let body = json!({ "operation": new_operation(), "provider": to.name(),
                       "check": seen["check"], "answer": "go", "allow": [1] });
    let told = house.change("POST", &house.thread("switch"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    closed(&house);
    house.say("二番の依頼");
    let got = answered(&house, 4);
    let got = &got[1..];
    let goal = &got[0]["data"]["items"]["goal"][0]["text"];
    assert_eq!(goal, &json!("架空の目的"), "{}", got[0]);
    let now = &got[1]["data"];
    assert!(
        now["note"] == json!(1) && now["text"].as_str().unwrap().contains("架空の目的"),
        "{}",
        got[1]
    );
    assert_eq!(got[2]["error"]["code"], json!("blocked"), "{}", got[2]);

    // 許しは、その会話の中だけ。現在地を写した別の会話では、読めない
    let workspace = house.one("SELECT id FROM workspaces");
    let body =
        json!({ "operation": new_operation(), "workspace": workspace, "provider": to.name() });
    let told = house.change("POST", "/api/v1/threads", &body);
    assert_eq!(told.status, 200, "{told:?}");
    let other = told.body["items"][0]["ref"].as_str().unwrap();
    let other = other.rsplit('/').next().unwrap().to_owned();
    house.sql(&format!(
        "INSERT INTO notes (thread_id, version, content, author, written_thread, written_turn,
             written_reads, reflected, at)
         SELECT '{other}', 1, content, author, thread_id, written_turn, written_reads, reflected, at
         FROM notes"
    ));
    let body = json!({ "operation": new_operation(), "text": "別の会話の依頼" });
    let told = house.change("POST", &format!("/api/v1/threads/{other}/inputs"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    let got = answered(&house, 5);
    assert_eq!(got[4]["error"]["code"], json!("blocked"), "{}", got[4]);
    assert!(!got[4].to_string().contains("架空の目的"), "{}", got[4]);

    // 許した後に、見ていない送れないものが増えたら、許しは効かない
    sees(&house, 1, to, "wmh:task/2");
    house.go("1.go");
    let got = answered(&house, 7);
    assert_eq!(got[5]["error"]["code"], json!("blocked"), "{}", got[5]);
    assert_eq!(got[6]["data"]["note"], Value::Null, "{}", got[6]);
    for one in &got[5..] {
        assert!(!one.to_string().contains("架空の目的"), "{one}");
    }
}

/// 許して替えた会話が、自分の現在地、会話、様子、今の仕事を、替える前と後に読み返しても、次の応答は止まらない（9章）
#[test]
fn acz_24_an_allowed_talk_may_read_itself_again_and_go_on() {
    let (from, to) = (Kind::Claude, Kind::Codex);
    let talk = |calls: &[&str]| {
        let house = House::new(from, &Script::new());
        let own = Ulid::from_number(house.who.0).to_string();
        let run = |script: Script, call: &str| {
            let call = format!("acz {call} --json").replace("OWN", &format!("acz:thread/{own}"));
            script.with(json!({ "do": "run", "argv": call.split(' ').collect::<Vec<_>>() }))
        };
        let read = |script: Script| calls.iter().fold(script, |script, one| run(script, one));
        let secret = json!({ "do": "tool", "command": "cat closed/a.txt", "output": "x" });
        let script = from.begin(Script::new().with(launch(1))).with(secret);
        let script = script.with(json!({ "do": "wait", "file": "go" }));
        let script = run(
            script,
            "note add --kind goal --body 架空の目的 --expect <seen",
        );
        let script = read(from.begin(script.then("complete"))).then("complete");
        let script = read(to.begin(script.with(launch(2)))).then("complete");
        house.set_script(&to.begin(script).then("complete"));
        // 最初の応答は、Codexに送らない場所を読む
        let place = acz_os_platform::real_place(&house.at("work")).unwrap();
        let place = place.join("closed").to_string_lossy().into_owned();
        let key = acz_os_platform::workspace_path_key(&place);
        let deny = r#"{"all":"allow","except":{"codex":"deny"}}"#;
        house.sql(&format!(
            "INSERT INTO path_rules VALUES ('{key}', '{place}', '{deny}', 'x')"
        ));
        let _live = house.start();
        house.say("一番の依頼");
        house.wait_do("wait");
        let seen = house.get(&house.thread("note"))["seen"].clone();
        std::fs::write(house.at("work").join("seen"), seen.as_str().unwrap()).unwrap();
        house.go("go");
        done(&house, 1);
        house.say("二番の依頼");
        done(&house, 2);
        if calls.iter().all(|call| call.starts_with("no")) {
            // 現在地は、書いたTurnだけを読んだものとして残る
            let whole =
                "SELECT count(*) FROM given_items WHERE how = 'opened' AND ref NOT LIKE '%#turn=1'";
            assert_eq!(house.one(whole), "0", "{calls:?}");
        }
        let path = format!("{}?provider=codex&allow=1", house.thread("switch"));
        let seen = house.get(&path);
        assert_eq!(seen["blocked"], json!([]), "{calls:?} {seen}");
        let body = json!({ "operation": new_operation(), "provider": "codex",
                           "check": seen["check"], "answer": "go", "allow": [1] });
        let told = house.change("POST", &house.thread("switch"), &body);
        assert_eq!(told.status, 200, "{told:?}");
        for (turns, words) in [(3, "三番の依頼"), (4, "四番の依頼")] {
            house.say(words);
            done(&house, turns);
        }
    };
    let calls = [
        "note show",
        "now",
        "thread read OWN",
        "thread status OWN",
        "resolve OWN",
    ];
    std::thread::scope(|scope| {
        for calls in calls.chunks(1).chain([&calls[..]]) {
            scope.spawn(|| talk(calls));
        }
    });
}

/// 引き継ぎには、渡せるTurnの添付の名前と場所だけを書く。中身は送り直さない
#[test]
fn only_the_files_of_the_turns_handed_over_are_named() {
    let (from, to) = (Kind::Claude, Kind::Codex);
    let script = answers(&[(from, &["一番の返答", "秘密の返答"]), (to, &["三番の返答"])]);
    let house = House::new(from, &script);
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let [kept, secret] = ["given.txt", "secret.txt"].map(|name| {
        let body = format!("{name} の中身");
        let staged = stage_attachment(&house.root, body.as_bytes()).unwrap();
        let op = new_operation().parse().unwrap();
        let added = writer.add_attachment(op, "test", house.who, name, &staged.unwrap());
        added.unwrap().id.to_string()
    });
    drop(writer);
    let say = |words: &str, file: &str| {
        let body = json!({ "operation": new_operation(), "text": words,
                           "attachment_ids": [file] });
        let told = house.change("POST", &house.thread("inputs"), &body);
        assert_eq!(told.status, 200, "{told:?}");
    };
    let live = house.start();
    say("一番の依頼", &kept);
    done(&house, 1);
    say("秘密の依頼", &secret);
    done(&house, 2);
    live.kill();
    read_secret(&house, 2, to);
    house.sql("UPDATE meta SET crashed_at = NULL");
    let _live = house.start();

    let seen = check(&house, to);
    let told = switch(&house, to, &seen, "cut", &new_operation());
    assert_eq!(told.status, 200, "{told:?}");
    house.say("三番の依頼");
    done(&house, 3);
    let input = input_with(&house, "三番の依頼");
    assert!(
        input.contains("利用者が添えたファイル")
            && input.contains("[添付ファイル: given.txt (text/plain) パス: "),
        "{input}"
    );
    assert!(!input.contains("given.txt の中身"), "{input}");
    assert!(
        !input.contains("secret.txt") && !input.contains(&secret),
        "{input}"
    );
}

/// サーバーは、手元のリポジトリを読む `git` を、組に入れずに起動する。サーバーが落ちたら、待っていた `git` も止まる
/// のは、サーバーが起動の初めに、自分を子ごと止まる組に入れるため（ACZ-10）。
///
/// `git log` が読む mailmap を、何も書いてこないパイプに向けて、止まったままにする。
#[cfg(windows)]
#[test]
fn acz_10_a_git_the_server_waits_for_does_not_outlive_it() {
    use tokio::io::AsyncReadExt as _;
    use tokio::net::windows::named_pipe::ServerOptions;
    use tokio::time::timeout;

    let script = answers(&[(Kind::Claude, &["一つ目"]), (Kind::Codex, &["二つ目"])]);
    let house = House::new(Kind::Claude, &script);
    let live = house.start();
    house.say("一番");
    done(&house, 1);
    go(&house, Kind::Codex);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _inside = runtime.enter();
    let name = format!("acz10-{}", new_operation());
    let mut pipe = ServerOptions::new()
        .create(format!(r"\\.\pipe\{name}"))
        .unwrap();
    let mailmap = format!("//./pipe/{name}");
    git(&house.at("work"), &["config", "mailmap.file", &mailmap]);
    // 別のプロバイダに渡す材料を作るときに、作業フォルダの状態を読む
    house.say("二番");
    runtime.block_on(async {
        let asked = timeout(LIMIT, pipe.connect()).await;
        asked.expect("git が mailmap を開かない").unwrap();
    });
    live.kill();
    let left = runtime.block_on(async {
        let mut byte = [0];
        timeout(Duration::from_secs(10), pipe.read(&mut byte)).await
    });
    // 相手がいなくなると、読みが終わる。残っていれば、待ったままになる。この試験が終われば、パイプが閉じて終わる
    assert!(left.is_ok(), "サーバーを落としても、git が残る");
}
