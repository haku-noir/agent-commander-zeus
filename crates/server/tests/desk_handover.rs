//! 新しいSessionへの引き継ぎ（8章）。本物のサーバーと、偽のCLI3つで、依頼、決まったこと、未決、最後の返答が渡り、
//! 送れないものが渡らないことを見る。

mod common;

use acz_fake_provider::harness::Script;
use acz_rules::{NoteEdit, NoteKind, NoteLine, TurnNo};
use acz_store::{
    BackupReason, GivenItem, How, NoteBy, Reader, Records, RestoreFrom, Restoring, SystemSource,
    Ulid, Writer, backups, restore,
};
use serde_json::{Value, json};

use common::live::*;
use common::operation;

/// 会話の記録に残した、新しいSessionで始めたわけ。
const WHY: &str =
    "SELECT group_concat(turn || ':' || text, '|') FROM events WHERE kind = 'new_session'";
/// 終わったSessionのわけ。続いているものは「-」。
const ENDS: &str =
    "SELECT group_concat(ifnull(end_reason, '-'), '|') FROM (SELECT * FROM sessions ORDER BY id)";

/// 返答を一つずつ決めた台本。CLIを開くたびに、次の組へ進む。断られた分は数えない。
fn answers(kind: Kind, opens: &[&[&str]]) -> Script {
    let mut script = Script::new();
    for (n, all) in (1..).zip(opens) {
        script = script.with(launch(n));
        for words in *all {
            script = kind.begin(script).with(text(words)).then("complete");
        }
    }
    script
}

fn line(kind: NoteKind, text: &str) -> NoteEdit {
    let (text, about) = (text.into(), None);
    NoteEdit::Add(NoteLine { kind, text, about })
}

/// サーバーが止まっている間に、エージェントが現在地に書いたことにする。
fn write_note(house: &House, number: u128, edit: &NoteEdit) {
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let seen = Reader::open(&house.root)
        .unwrap()
        .note(house.who)
        .unwrap()
        .seen;
    let by = NoteBy::Agent;
    let done = writer.change_note(&operation(number), house.who, by, &seen, edit, &|_| vec![]);
    done.unwrap();
}

/// CLIが覚えている会話を消す。続きを開こうとすると、断られる。
fn forget(house: &House) {
    let place = house
        .at("work")
        .join(format!("{}.records", acz_fake_provider::SCRIPT_FILE));
    let mut gone = 0;
    for file in std::fs::read_dir(place).unwrap() {
        let path = file.unwrap().path();
        if path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("session-")
        {
            std::fs::remove_file(path).unwrap();
            gone += 1;
        }
    }
    assert!(gone > 0, "消す会話がない");
}

/// CLIに届いた、最後の入力の文。
fn last_input(house: &House) -> String {
    let all = house.records.of("stdin");
    let said = all.iter().rev().map(Value::to_string);
    let mut said = said.filter(|one| one.contains("今回の依頼") || one.contains("番の"));
    said.next()
        .expect("入力が届いていない")
        .replace("\\n", "\n")
}

/// 一度応答し、現在地に決まったことと未決を書いて、サーバーを止めた会話。
fn talked(kind: Kind, later: &[&str]) -> House {
    let house = House::new(
        kind,
        &answers(kind, &[&["一番の返答。どちらにしますか"], later]),
    );
    let live = house.start();
    house.say("一番の依頼");
    house.until(STATES, "completed");
    live.kill();
    write_note(&house, 901, &line(NoteKind::Decided, "並びは新しい順"));
    write_note(&house, 902, &line(NoteKind::Open, "0件のときの文"));
    house
}

#[track_caller]
fn assert_carried(kind: Kind, house: &House) {
    let input = last_input(house);
    for words in [
        "## 今の仕事：現在地",
        "並びは新しい順（未記録）",
        "### 未決\n- [2] 0件のときの文",
        "[Turn 1 利用者]\n一番の依頼",
        "一番の返答。どちらにしますか",
        "ブランチ：main",
        "## 今回の依頼（指示）\n二番の依頼",
    ] {
        assert!(input.contains(words), "{kind:?} {words}がない\n{input}");
    }
}

/// 続きを開くのを断られたら、新しいSessionで始め、これまでのことを渡す。次からは、その続きになる
#[test]
fn a_refused_resume_goes_on_in_a_new_session() {
    each(|kind| {
        let house = talked(kind, &["二番の返答", "三番の返答"]);
        forget(&house);
        let _live = house.start();
        house.say("二番の依頼");
        house.until(STATES, "completed completed");
        assert_carried(kind, &house);
        let why = house.one(WHY);
        assert!(
            why.starts_with("2:AIの側の会話を、新しく始めた。わけ："),
            "{why}"
        );
        let ends = house.one(ENDS);
        assert!(
            ends.ends_with("|-") && ends.contains("終了コード"),
            "{ends}"
        );
        // 渡したものは、画面に、利用者の入力と分けて出る
        let turns = house.get(&house.thread("turns"));
        let added = turns["turns"][1]["added"].to_string();
        assert!(
            added.contains("一番の依頼") && !added.contains("二番の依頼"),
            "{added}"
        );
        assert_eq!(turns["turns"][1]["inputs"][0]["body"], json!("二番の依頼"));

        house.say("三番の依頼");
        house.until(STATES, "completed completed completed");
        assert!(
            !last_input(&house).contains("一番の依頼"),
            "続きでは渡し直さない"
        );
        assert_eq!(house.one("SELECT count(*) FROM sessions"), "2");
        assert_eq!(house.arrivals("今回の依頼（指示）"), 1);
    });
}

/// プロバイダ側の番号を保存する前に落ちた
#[test]
fn a_session_without_a_number_is_replaced() {
    each(|kind| {
        let house = talked(kind, &["二番の返答"]);
        house.sql("UPDATE sessions SET provider_session_id = NULL");
        let _live = house.start();
        house.say("二番の依頼");
        house.until(STATES, "completed completed");
        assert_carried(kind, &house);
        assert!(
            house.one(WHY).contains("番号を保存する前に"),
            "{}",
            house.one(WHY)
        );
        assert_eq!(house.arrivals("今回の依頼（指示）"), 1);
    });
}

/// 控えから戻した。Sessionはすべて終わりになり、利用者が外すまで、会話も止まる
#[test]
fn a_restored_talk_goes_on_in_a_new_session() {
    each(|kind| {
        let house = talked(kind, &["二番の返答"]);
        let mut writer = Writer::open(&house.root, SystemSource).unwrap();
        let backup = writer.start_backup(None, BackupReason::Daily).unwrap();
        backup.finish().unwrap();
        drop(writer);
        let kept = backups(&house.root).unwrap().pop().unwrap().id;
        let wish = Restoring {
            op: Ulid::from_number(77),
            from: &RestoreFrom::Here(kept),
            by: None,
            accept_loss: false,
        };
        restore(&house.root, SystemSource, &wish).unwrap();
        let _live = house.start();
        house.say("二番の依頼");
        house.until("SELECT group_concat(reason) FROM thread_holds", "recovery");
        let body = json!({ "operation": new_operation(), "reason": "recovery" });
        let told = house.change("POST", &house.thread("release"), &body);
        assert_eq!(told.status, 200, "{told:?}");
        house.until(STATES, "completed completed");
        assert_carried(kind, &house);
        assert!(
            house.one(WHY).contains("控えから戻した"),
            "{}",
            house.one(WHY)
        );
    });
}

/// 送れないものを読んだTurnと、その後の会話、その後に書いた現在地は、番号のほかは渡さない（ACZ-23、ACZ-24）
#[test]
fn what_cannot_be_sent_is_not_handed_over() {
    each(|kind| {
        let opens: [&[&str]; 3] = [
            &["一番の返答。どちらにしますか"],
            &["秘密の返答"],
            &["三番の返答", "四番の返答"],
        ];
        let script = answers(kind, &opens);
        let house = House::new(kind, &script);
        let live = house.start();
        house.say("一番の依頼");
        house.until(STATES, "completed");
        live.kill();
        write_note(&house, 901, &line(NoteKind::Decided, "並びは新しい順"));
        write_note(&house, 902, &line(NoteKind::Open, "0件のときの文"));
        house.sql("UPDATE meta SET crashed_at = NULL");
        let live = house.start();
        house.say("秘密の依頼");
        house.until(STATES, "completed completed");
        live.kill();
        let mut denied = GivenItem::new(How::Opened);
        denied.reference = Some("wmh:task/1".into());
        let deny = format!(r#"{{"all":"allow","except":{{"{}":"deny"}}}}"#, kind.name());
        denied.value.enforced = Some(deny.parse().unwrap());
        let records = Records {
            given: vec![denied],
            ..Records::default()
        };
        let mut writer = Writer::open(&house.root, SystemSource).unwrap();
        writer.record(house.who, TurnNo(2), &records).unwrap();
        drop(writer);
        write_note(&house, 903, &line(NoteKind::Decided, "秘密の決定"));
        // 新しいSessionで始める。続けるSessionがあると、抜かずに止めて、利用者に確かめる
        house.sql(
            "UPDATE sessions SET pid = NULL, pid_started = NULL, ended_at = 'x',
                 end_reason = '前のSessionを終えた' WHERE ended_at IS NULL",
        );
        house.sql("UPDATE meta SET crashed_at = NULL");
        let before = house.records.of("stdin").len();
        let _live = house.start();
        house.say("二番の依頼");
        house.until(STATES, "completed completed completed");
        assert_carried(kind, &house);
        let new: String = house.records.of("stdin")[before..]
            .iter()
            .map(Value::to_string)
            .collect();
        assert!(
            !new.contains("秘密"),
            "{kind:?} 渡してはいけないものが届いた\n{new}"
        );
        assert!(new.contains("（Turn 2 は、渡していない）"), "{new}");
        let why = "SELECT group_concat(reason || ref) FROM given_items WHERE how = 'omitted'";
        assert!(house.one(why).starts_with("unsendable") && house.one(why).ends_with("#turn=2-2"));
        // 利用者には、抜いたことも伝える
        let told = house.one(WHY);
        assert!(
            told.contains("Turn 2 は、送ってよいか確かめられないので"),
            "{told}"
        );
        // 抜いたTurnの制限は、新しい会話に付かない。その続きも、抜いたまま送る
        house.say("四番の依頼");
        house.until(STATES, "completed completed completed completed");
        let left = "SELECT group_concat(included, ' ') || ' ' || group_concat(ai LIKE '%deny%', '')
                    FROM turns WHERE number > 2";
        assert_eq!(house.one(left), "[[1,1]] [[1,1],[3,3]] 00", "{kind:?}");
    });
}

/// 圧縮の後と、利用者が直した後は、現在地だけを渡す。圧縮の印は、渡したTurnが読まれたら外れる
#[test]
fn the_note_is_told_again_after_a_compaction_and_after_a_change() {
    let kind = Kind::Claude;
    let house = talked(
        kind,
        &["二番の返答", "三番の返答", "四番の返答", "五番の返答"],
    );
    house.sql("UPDATE sessions SET needs_context = 1");
    let _live = house.start();
    house.say("二番の依頼");
    house.until(STATES, "completed completed");
    let input = last_input(&house);
    assert!(
        input.contains("0件のときの文") && !input.contains("一番の依頼"),
        "{input}"
    );
    assert_eq!(house.one("SELECT needs_context FROM sessions"), "0");
    assert_eq!(house.one(WHY), "");
    house.say("三番の依頼");
    house.until(STATES, "completed completed completed");
    assert_eq!(house.arrivals("0件のときの文"), 1, "二度は渡さない");

    let seen = house.get(&house.thread("note"))["seen"].clone();
    let body = json!({ "operation": new_operation(), "seen": seen, "kind": "avoid", "text": "表の列を消さない" });
    let told = house.change("POST", &house.thread("note/items"), &body);
    assert_eq!(told.status, 200, "{told:?}");
    house.say("四番の依頼");
    house.until(STATES, "completed completed completed completed");
    assert!(last_input(&house).contains("表の列を消さない"));
    house.say("五番の依頼");
    house.until(STATES, "completed completed completed completed completed");
    assert_eq!(house.arrivals("表の列を消さない"), 1, "二度は渡さない");
}

/// 作業場所を移ったら、前のSessionは続けず、同じ道で引き継ぐ
#[test]
fn a_moved_talk_starts_a_new_session_there() {
    let kind = Kind::Codex;
    let house = talked(kind, &[]);
    let place = house.at("moved");
    std::fs::create_dir_all(&place).unwrap();
    git(&place, &["init", "-q", "-b", "main"]);
    let script = answers(kind, &[&["二番の返答"]]);
    std::fs::write(
        place.join(acz_fake_provider::SCRIPT_FILE),
        script.to_string(),
    )
    .unwrap();
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let new = acz_store::NewWorkspace {
        name: "移る先".into(),
        path: place.to_string_lossy().into_owned(),
        git: None,
    };
    let to = common::made(writer.add_workspace(&operation(950), &new).unwrap());
    drop(writer);
    house.sql(&format!("UPDATE threads SET workspace_id = '{to}'"));
    let _live = house.start();
    house.say("二番の依頼");
    house.until(STATES, "completed completed");
    assert!(
        house.one(WHY).ends_with("わけ：作業場所を移った"),
        "{}",
        house.one(WHY)
    );
    let records = place.join(format!("{}.records", acz_fake_provider::SCRIPT_FILE));
    let theirs = acz_fake_provider::harness::Records::new(records);
    let input: String = theirs.of("stdin").iter().map(Value::to_string).collect();
    assert!(input.contains("一番の依頼") && input.contains("並びは新しい順"));
}

/// 上限を超えたら、送らずに止めて知らせる。縮めたら、一度だけ試し直す。まだ超えていれば、また止まる
#[test]
fn a_talk_over_the_limit_waits_until_something_is_made_smaller() {
    let kind = Kind::Claude;
    let house = House::new(kind, &answers(kind, &[&["一番の返答"]]));
    let _live = house.start();
    let holds = "SELECT group_concat(reason) FROM thread_holds";
    let told = "SELECT count(*) FROM notifications WHERE kind = 'too_large'";
    let write = |size: usize| {
        let seen = house.get("/api/v1/instructions")["instructions"][0]["seen"].clone();
        let generation = house.get("/api/v1/state")["generation"].clone();
        let body = json!({ "operation": new_operation(), "seen": seen, "generation": generation,
                           "text": "決".repeat(size) });
        let done = house.change("PUT", "/api/v1/instructions", &body);
        assert_eq!(done.status, 200, "{done:?}");
    };
    write(2700);
    house.say("一番の依頼");
    house.until(holds, "too_large");
    house.until(told, "1");
    let why = house.one("SELECT body FROM notifications WHERE kind = 'too_large'");
    assert!(
        why.contains("守ること") && why.contains("上限は8192バイト"),
        "{why}"
    );
    write(2650);
    house.until(told, "2");
    house.until(holds, "too_large");
    assert_eq!(house.arrivals("一番の依頼"), 0);
    write(100);
    house.until(STATES, "completed");
    assert_eq!(
        (house.one(holds), house.one(told)),
        (String::new(), "2".into())
    );
    house.check();
}

/// `acz now` は、今の現在地を返し、渡したものの一覧に残す
#[test]
fn acz_24_what_is_opened_again_is_listed() {
    each(|kind| {
        let run = json!({ "do": "run", "argv": ["acz", "now"] });
        let script = kind.begin(Script::new().with(launch(1)));
        let script = script
            .with(text("一番の返答。どちらにしますか"))
            .then("complete");
        let script = kind
            .begin(script.with(launch(2)))
            .with(run)
            .then("complete");
        let house = House::new(kind, &script);
        let live = house.start();
        house.say("一番の依頼");
        house.until(STATES, "completed");
        live.kill();
        write_note(&house, 901, &line(NoteKind::Decided, "並びは新しい順"));
        let _live = house.start();
        house.say("二番の依頼");
        house.until(STATES, "completed completed");
        let ran = house.records.of("command").pop().unwrap();
        let said = ran["stdout"].as_str().unwrap();
        assert!(
            said.contains("## 今の仕事：現在地") && said.contains("並びは新しい順"),
            "{ran}"
        );
        assert!(!said.contains("今回の依頼（"), "{said}");
        let listed = "SELECT group_concat(turn || how || section || range || (enforced_ai NOTNULL)) FROM given_items
                      WHERE section = 'note' AND range NOTNULL";
        assert_eq!(house.one(listed), "2openednotev11", "{kind:?}");
    });
}

/// 答えを待っている問いは、新しいSessionに替わっても答えられ、何への答えかが分かる。後の引き継ぎにも、問いと答えが
/// 一緒に渡る
#[test]
fn a_waiting_question_is_answered_in_a_new_session() {
    const QUESTION: &str = "どちらの案にする？";
    each(|kind| {
        let argv = ["acz", "ask", "--body", QUESTION, "--json"];
        let ask = json!({ "do": "run", "argv": argv });
        let first = kind.begin(Script::new().with(launch(1))).with(ask);
        let mut script = first.with(text("尋ねた。答えを待つ")).then("complete");
        for (n, words) in [(2, "二番の返答"), (3, "三番の返答")] {
            let next = kind.begin(script.with(launch(n)));
            script = next.with(text(words)).then("complete");
        }
        let house = House::new(kind, &script);
        let live = house.start();
        house.say("一番の依頼");
        house.until(STATES, "completed");
        live.kill();
        forget(&house);

        let live = house.start();
        let waiting = "SELECT id FROM approvals WHERE kind = 'ask' AND state = 'waiting'";
        let reply = format!("/api/v1/approvals/{}/reply", house.one(waiting));
        let told = house.change("POST", &reply, &json!({ "text": "乙の案" }));
        assert_eq!(told.status, 200, "{told:?}");
        house.until(STATES, "completed completed");
        assert!(house.one(WHY).starts_with("2:AIの側の会話を、新しく始めた"));
        let input = last_input(&house);
        for words in [
            "[Turn 1 利用者]\n一番の依頼",
            "## 今回の依頼（指示）\n[ACZからの知らせ",
            QUESTION,
            "[知らせの終わり]\n\n乙の案",
        ] {
            assert!(input.contains(words), "{kind:?} {words}がない\n{input}");
        }

        live.kill();
        forget(&house);
        house.sql("UPDATE meta SET crashed_at = NULL");
        let _live = house.start();
        house.say("三番の依頼");
        house.until(STATES, "completed completed completed");
        let input = last_input(&house);
        let told = format!("[Turn 2 利用者に尋ねたこと]\n{QUESTION}\n[Turn 2 利用者]\n乙の案");
        assert!(input.contains(&told), "{kind:?}\n{input}");
    });
}

/// 現在地に反映していない会話がたまったら、次の入力で、更新を一度だけ頼む
#[test]
fn a_note_is_asked_for_once_after_much_was_said() {
    const ASKED: &str = "現在地に反映していない会話が";
    each(|kind| {
        let long = "架".repeat(7000);
        let replies: &[&str] = &[&long, "二番の返答", "三番の返答"];
        let house = House::new(kind, &answers(kind, &[replies]));
        let _live = house.start();
        house.say("一番の依頼");
        house.until(STATES, "completed");
        assert_eq!(house.arrivals(ASKED), 0);
        house.say("二番の依頼");
        house.until(STATES, "completed completed");
        let input = last_input(&house);
        assert!(
            input.contains(ASKED) && input.contains("`acz note show`"),
            "{kind:?}\n{input}"
        );
        house.say("三番の依頼");
        house.until(STATES, "completed completed completed");
        assert_eq!(house.arrivals(ASKED), 1, "{kind:?} 二度は頼まない");
    });
}
