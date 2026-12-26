//! 会話の値のファイルと、実行係の保存の順（docs/DETAIL.md 9章、ACZ-40）。エージェントの側の書き足しは、試験が行う。

mod common;

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use acz_provider_traits::TurnInput;
use acz_provider_traits::link::{Signal, Token, Unwritten, Wrote};
use acz_rules::{Op, Source, ThreadId};
use acz_runner::{Request, Steered};
use acz_store::{AiValue, Checked, Content, DataRoot, Ulid, With, source_file, value_file};

use common::play::*;
use common::puppet::exited;
use common::*;

const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;
/// Turnごとの、`codex` に送れるか
const CODEX: &str = "SELECT group_concat(number || ifnull(ai ->> '$.except.codex', 'allow'), ' ')
    FROM (SELECT * FROM turns ORDER BY number)";
const OPENED: &str = "SELECT group_concat(turn || ref, ' ') FROM given_items WHERE how = 'opened'";

fn file(place: &Place, who: ThreadId) -> PathBuf {
    value_file(
        &DataRoot::new(place.dir.path().join("cosmos")).unwrap(),
        who,
    )
}

/// 発端のファイルが指すTurnの番号
fn origin(place: &Place) -> String {
    let root = DataRoot::new(place.dir.path().join("cosmos")).unwrap();
    let text = std::fs::read_to_string(source_file(&root, A)).unwrap_or_default();
    let own = format!("acz:thread/{:026}#turn=", A.0);
    text.strip_prefix(&own).unwrap_or(&text).to_owned()
}

fn open(place: &Place, name: &str) {
    let line = format!("{{\"ref\":\"wmh:report/{name}\",\"ai\":{NO_CODEX}}}\n");
    let file = std::fs::File::options().append(true).open(file(place, A));
    file.unwrap().write_all(line.as_bytes()).unwrap();
}

/// Codexに送れない、WMHの知らせが届く
#[track_caller]
fn restricted(play: &Play) {
    let with = With {
        input: Some(Content {
            body: Some("知らせ".into()),
            origin: Some("wmh:task/1".into()),
            value: Checked {
                source: None,
                enforced: Some(NO_CODEX.parse::<AiValue>().unwrap()),
            },
            ..Content::default()
        }),
        ..With::default()
    };
    let arrive = |new: &mut acz_store::Fresh<'_, '_>| Op::Arrive {
        input: new.input(Source::Wmh),
        duplicate: false,
    };
    let done = play.runner.save(|writer| writer.turn(A, arrive, &with));
    done.unwrap().unwrap();
}

/// 開いた後に書いた文章と、尋ねた内容が見えた時には、もう値が厳しくなっている
#[test]
fn acz_24_words_are_never_seen_before_the_value_of_what_they_come_from() {
    let play = play();
    let (stage, first) = play.answering();
    assert_eq!(play.place.one(CODEX), "1allow");
    open(&play.place, "1");
    stage.text(first, "読んだ内容。");
    play.place
        .until("SELECT count(*) FROM events WHERE kind = 'agent'", "1");
    assert_eq!(play.place.one(CODEX), "1deny");
    stage.completed(first);
    play.until_states("completed");

    say(&play.runner, A, "二");
    let second = stage.sent("二");
    let head = std::fs::read_to_string(file(&play.place, A)).unwrap();
    assert_eq!(
        head,
        format!("{{\"ai\":{NO_CODEX}}}\n"),
        "次のTurnの初めの値"
    );
    assert_eq!(origin(&play.place), "2", "書く前に、発端を替えてある");
    stage.began(second);
    stage.completed(second);
    play.until_states("completed completed");
    assert_eq!(play.place.one(OPENED), "1wmh:report/1");
    let place = play.finish();
    // CLIが閉じたら、ファイルも残らない
    let again = play_in(place, |_| {});
    assert!(!file(&again.place, A).exists());
    again.finish();
}

/// 応答の後に裏の処理が開いたものは、前のTurnに付く。自分から始まった応答は、それを引き継ぐ
#[test]
fn acz_40_what_the_background_opened_reaches_the_answer_it_begins() {
    let play = play();
    let (stage, first) = play.answering();
    stage.completed(first);
    play.until_states("completed");
    open(&play.place, "1");
    let own = Token(77);
    stage.tell(Signal::SelfBegan { token: own });
    play.until_states("completed sent");
    assert_eq!(play.place.one(CODEX), "1deny 2deny");
    // 発端も、始まったTurnに替わる。出力より先に替える
    stage.text(own, "始まり。");
    let words = "SELECT count(*) FROM events WHERE turn = 2 AND kind = 'agent'";
    play.place.until(words, "1");
    assert_eq!(origin(&play.place), "2");
    stage.text(own, "続き。");
    stage.completed(own);
    play.until_states("completed completed");
    assert_eq!(play.place.one(OPENED), "1wmh:report/1");
    play.finish();
}

/// 差し込んだ発言は、応答中のTurnのもの。読まれずに、続けて次の応答になれば、発端も値のファイルも、そのTurnに替わる
#[test]
fn a_steer_belongs_to_the_turn_that_reads_it() {
    for read in [true, false] {
        let play = play();
        let (stage, first) = play.answering();
        open(&play.place, "1");
        let content = Content {
            body: Some("差".into()),
            ..Content::default()
        };
        let request = Request {
            id: Ulid::from_number(1 << 100),
            name: "x".into(),
            caller: "wmh:actor/1".into(),
            input: serde_json::json!({}),
        };
        let input = TurnInput::text("差");
        let steered = play.runner.steer(A, Source::User, content, input, request);
        assert!(matches!(steered, Ok(Ok(Steered::Written(_)))));
        let more = stage.steered("差");
        assert_eq!(origin(&play.place), "1");
        let last = if read {
            stage.began(more);
            stage.completed_with(vec![first, more], None);
            play.until_states("completed");
            assert_eq!(origin(&play.place), "1");
            say(&play.runner, A, "二");
            stage.sent("二")
        } else {
            stage.unread(first, more);
            stage.began(more);
            more
        };
        stage.text(last, "次の返事。");
        let words = "SELECT count(*) FROM events WHERE turn = 2 AND kind = 'agent'";
        play.place.until(words, "1");
        assert_eq!(origin(&play.place), "2", "{read}");
        assert_eq!(play.place.one(CODEX), "1deny 2deny");
        open(&play.place, "2");
        stage.completed(last);
        play.until_states("completed completed");
        assert_eq!(play.place.one(OPENED), "1wmh:report/1 2wmh:report/2");
        play.finish();
    }
}

/// WMHの知らせを、応答の途中に差し込んだら、渡したものの値を、書く前に、Turnと値のファイルの両方に足す
#[test]
fn acz_40_a_notice_steered_in_is_told_like_what_was_given() {
    let play = play();
    let (stage, first) = play.answering();
    assert_eq!(play.place.one(CODEX), "1allow");
    let content = Content {
        body: Some("知らせ".into()),
        origin: Some("wmh:question/1".into()),
        value: Checked {
            source: None,
            enforced: Some(NO_CODEX.parse::<AiValue>().unwrap()),
        },
        ..Content::default()
    };
    let request = Request {
        id: Ulid::from_number(1 << 100),
        name: "x".into(),
        caller: "wmh:actor/1".into(),
        input: serde_json::json!({}),
    };
    let input = TurnInput::text("知らせ");
    let steered = play.runner.steer(A, Source::Wmh, content, input, request);
    assert!(matches!(steered, Ok(Ok(Steered::Written(_)))));
    let more = stage.steered("知らせ");
    assert_eq!(play.place.one(CODEX), "1deny");
    let told = std::fs::read_to_string(file(&play.place, A)).unwrap();
    let line: serde_json::Value = serde_json::from_str(told.lines().last().unwrap()).unwrap();
    let ai: serde_json::Value = serde_json::from_str(NO_CODEX).unwrap();
    assert_eq!(
        line,
        serde_json::json!({ "ref": "wmh:question/1", "ai": ai })
    );
    stage.began(more);
    stage.completed_with(vec![first, more], None);
    play.until_states("completed");
    // 渡したものなので、開いたものとしては残さない
    assert_eq!(play.place.one(OPENED), "");
    play.finish();
}

/// 送れずに待ちに戻したTurnの中身を、前のTurnで読んだことにしない
#[test]
fn what_was_not_sent_is_not_put_on_the_turn_before() {
    for silent in [false, true] {
        let play = play();
        let (stage, first) = play.answering();
        stage.completed(first);
        play.until_states("completed");
        if !silent {
            let closed = Unwritten::Closed("終わった".into());
            play.puppet.next_write(Wrote::NotWritten(closed));
        }
        restricted(&play);
        let token = stage.sent("知らせ");
        if silent {
            stage.tell(exited(Some(token), true));
        }
        let stage = play.stage();
        let token = stage.sent("知らせ");
        let told = std::fs::read_to_string(file(&play.place, A)).unwrap();
        assert!(
            told.contains("\"wmh:task/1\""),
            "渡したものも、同じ形で書く: {told}"
        );
        stage.began(token);
        stage.completed(token);
        play.until_states("completed completed");
        assert_eq!(play.place.one(CODEX), "1allow 2deny", "{silent}");
        assert_eq!(play.place.one(OPENED), "", "{silent}");
        play.finish();
    }
}

/// 書く前に戻し、CLIが開いたまま、サーバーが落ちた。起動し直して読んでも、渡していないものは、前のTurnに付かない
#[test]
fn what_was_put_back_is_not_read_as_opened_after_a_restart() {
    let refuse = Arc::new(AtomicBool::new(false));
    let asked = refuse.clone();
    let play = play_with(|setup| {
        setup.scene.before_write = Box::new(move || match asked.load(Ordering::SeqCst) {
            true => Err("架空の誤り".into()),
            false => Ok(()),
        });
    });
    let (stage, first) = play.answering();
    stage.completed(first);
    play.until_states("completed");
    refuse.store(true, Ordering::SeqCst);
    restricted(&play);
    play.place.until(HOLDS, "cannot_start");
    assert_eq!(play.place.states(A), "completed waiting");
    let end = Instant::now() + LIMIT;
    while origin(&play.place) != "1" {
        assert!(Instant::now() < end, "送らなかったTurnを指したまま");
        std::thread::sleep(Duration::from_millis(5));
    }
    play.runner.close();
    let place = play.place;
    assert!(file(&place, A).exists(), "CLIの終わりを待たずに止めた");

    let again = play_in(place, |_| {});
    assert!(!file(&again.place, A).exists(), "読み終えて、消した");
    assert_eq!(again.place.one(OPENED), "");
    let first = "SELECT ai ->> '$.except.codex' IS NULL FROM turns WHERE number = 1";
    assert_eq!(again.place.one(first), "1");
}
