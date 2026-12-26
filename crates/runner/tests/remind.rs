//! 応答中の圧縮の後の差し込み（docs/DETAIL.md 8章）。組み立てを待たせて、その間に起きることを一つずつ決める。

mod common;

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};

use acz_provider_traits::link::{Signal, SteerAnswer, SteerRefusal, Token, Unwritten, Wrote};
use acz_provider_traits::{CompactionPhase, TurnInput};
use acz_rules::{Source, Stopper, TurnNo};
use acz_runner::{Reminder, Request};
use acz_store::{Content, GivenItem, Secrets, Ulid, Wish};

use common::play::*;
use common::puppet::{Did, Stage, exited};
use common::*;

const NEEDS: &str = "SELECT needs_context FROM sessions WHERE ended_at IS NULL";
/// 差し込みについて、会話の記録に残したもの。
const NOTES: &str = "SELECT ifnull(group_concat(turn || ':' || text, ' | '), '') FROM (
    SELECT * FROM events WHERE kind = 'reinjected' ORDER BY seq)";
/// 差し込んで渡したものの数。
const GIVEN: &str = "SELECT count(*) FROM given_items";

/// 組み立てを頼まれたもの。`give` を呼ぶまで、組み立ては終わらない。
struct Asked {
    turn: TurnNo,
    reply: Sender<Result<Reminder, String>>,
}

impl Asked {
    fn give(self, words: &str) {
        let reminder = Reminder {
            input: Some(TurnInput::text(words)),
            given: vec![GivenItem::from_acz(words.into())],
            note: Some(format!("渡し直した：{words}")),
        };
        self.answer(Ok(reminder));
    }

    fn answer(self, with: Result<Reminder, String>) {
        self.reply.send(with).unwrap();
    }
}

fn reminding() -> (Play, Receiver<Asked>) {
    let (asked, asks) = channel();
    let asked = Mutex::new(asked);
    let play = play_with(|setup| {
        setup.scene.remind = Box::new(move |to| {
            let (reply, answer) = channel();
            let ask = Asked {
                turn: to.turn,
                reply,
            };
            asked.lock().unwrap().send(ask).unwrap();
            answer.recv().unwrap_or_else(|_| Ok(Reminder::default()))
        });
    });
    (play, asks)
}

#[track_caller]
fn asked(asks: &Receiver<Asked>) -> Asked {
    asks.recv_timeout(LIMIT).expect("組み立てを頼まれない")
}

fn request(number: u128) -> Request {
    Request {
        id: Ulid::from_number(number),
        name: "試験".into(),
        caller: "試験".into(),
        input: serde_json::Value::Null,
    }
}

fn squeeze(stage: &Stage) {
    for phase in [CompactionPhase::Started, CompactionPhase::Completed] {
        stage.tell(Signal::Compaction { phase });
    }
}

/// 圧縮の知らせが、`times` 回保存されるまで待つ。
#[track_caller]
fn squeezed(play: &Play, times: usize) {
    let sql = "SELECT count(*) FROM events WHERE kind = 'compaction'";
    play.place.until(sql, &(times * 2).to_string());
}

/// 応答中に一度だけ差し込む。読まれたら、印を外す。新しいTurnは作らない
#[test]
fn acz_10_what_was_lost_is_told_again_while_answering() {
    let (play, asks) = reminding();
    let (stage, token) = play.answering();
    squeeze(&stage);
    let ask = asked(&asks);
    assert_eq!(ask.turn, TurnNo(1));
    ask.give("渡し直し");
    let steered = stage.steered("渡し直し");
    assert_ne!(steered, token);
    // 渡したものは、書いた時に足してある。印は、読まれるまで残る
    assert_eq!(play.place.one(GIVEN), "1");
    assert_eq!(play.place.one(NEEDS), "1");
    stage.began(steered);
    play.place.until(NEEDS, "0");
    // 開いた時の版を残してある。圧縮の後は、これが指示欄の版になる
    let opened = "SELECT opened FROM sessions";
    assert_eq!(play.place.one(opened), "[null,null,null]");
    stage.completed_with(vec![token, steered], None);
    play.until_states("completed");
    stage.assert_quiet();
    assert!(asks.try_recv().is_err(), "二度は頼まない");
    assert_eq!(play.place.one(NOTES), "1:渡し直した：渡し直し");
    let odd = "SELECT count(*) FROM events WHERE kind = 'began_unknown'";
    assert_eq!(play.place.one(odd), "0");
    play.finish();
}

/// 断られたら、印を残す。次のTurnが読まれたら外れる
#[test]
fn acz_10_a_refused_reminder_leaves_the_mark() {
    let (play, asks) = reminding();
    let (stage, token) = play.answering();
    squeeze(&stage);
    asked(&asks).give("渡し直し");
    let steered = stage.steered("渡し直し");
    let answer = SteerAnswer::Refused(SteerRefusal::WrongTurn);
    stage.tell(Signal::Steer {
        token: steered,
        answer,
    });
    play.place
        .until("SELECT count(*) FROM events WHERE kind = 'reinjected'", "2");
    assert!(
        play.place
            .one(NOTES)
            .ends_with("次のTurnで渡す：プロバイダが断った"),
        "{}",
        play.place.one(NOTES)
    );
    // 断られた番号が読まれたと言われても、印は外さない
    stage.completed_with(vec![token, steered], None);
    play.until_states("completed");
    assert_eq!(play.place.one(NEEDS), "1");
    say(&play.runner, A, "二");
    let next = stage.sent("二");
    stage.began(next);
    play.place.until(NEEDS, "0");
    stage.completed(next);
    play.until_states("completed completed");
    play.finish();
}

/// 書けなかったときと、組み立てられなかったときも、次のTurnに任せる
#[test]
fn a_reminder_that_cannot_be_written_leaves_the_mark() {
    let (play, asks) = reminding();
    let (stage, token) = play.answering();
    squeeze(&stage);
    play.puppet
        .next_write(Wrote::NotWritten(Unwritten::NotAnswering));
    asked(&asks).give("渡し直し");
    stage.steered("渡し直し");
    play.place
        .until("SELECT count(*) FROM events WHERE kind = 'reinjected'", "2");
    squeeze(&stage);
    asked(&asks).answer(Err("架空の誤り".into()));
    play.place
        .until("SELECT count(*) FROM events WHERE kind = 'reinjected'", "3");
    assert!(play.place.one(NOTES).ends_with("架空の誤り"));
    // 渡すものがなければ、記録だけを残す
    squeeze(&stage);
    asked(&asks).answer(Ok(Reminder {
        note: Some("渡すものがなかった".into()),
        ..Reminder::default()
    }));
    play.place
        .until("SELECT count(*) FROM events WHERE kind = 'reinjected'", "4");
    stage.completed(token);
    play.until_states("completed");
    stage.assert_quiet();
    assert_eq!(play.place.one(NEEDS), "1");
    play.finish();
}

/// 作っている間に応答が終わったら、書かない
#[test]
fn nothing_is_written_after_the_answer_ended() {
    let (play, asks) = reminding();
    let (stage, token) = play.answering();
    squeeze(&stage);
    let ask = asked(&asks);
    stage.completed(token);
    play.until_states("completed");
    ask.give("渡し直し");
    stage.assert_quiet();
    assert_eq!(play.place.one(GIVEN), "0");
    assert_eq!(play.place.one(NEEDS), "1");
    play.finish();
}

/// 作っている間に、次の応答が始まったら、前の依頼を書かない
#[test]
fn nothing_is_written_into_the_next_answer() {
    let (play, asks) = reminding();
    let (stage, token) = play.answering();
    squeeze(&stage);
    let ask = asked(&asks);
    stage.completed(token);
    play.until_states("completed");
    say(&play.runner, A, "二");
    let next = stage.sent("二");
    stage.began(next);
    ask.give("渡し直し");
    stage.assert_quiet();
    stage.completed(next);
    play.until_states("completed completed");
    assert_eq!(play.place.one(GIVEN), "0");
    play.finish();
}

/// 作っている間に接続が替わったら、書かない
#[test]
fn nothing_is_written_to_another_connection() {
    let (play, asks) = reminding();
    let (stage, _) = play.answering();
    squeeze(&stage);
    let ask = asked(&asks);
    stage.tell(exited(None, false));
    play.until_states("interrupted:process_exit");
    say(&play.runner, A, "二");
    let next_stage = play.stage();
    let next = next_stage.sent("二");
    next_stage.began(next);
    ask.give("渡し直し");
    next_stage.assert_quiet();
    next_stage.completed(next);
    play.until_states("interrupted:process_exit completed");
    assert_eq!(play.place.one(GIVEN), "0");
    play.finish();
}

/// 作っている間に止めたら、書かない
#[test]
fn nothing_is_written_into_an_answer_being_stopped() {
    let (play, asks) = reminding();
    let (stage, _) = play.answering();
    squeeze(&stage);
    let ask = asked(&asks);
    let stopped = play.runner.stop(A, Stopper::User, request(9));
    stopped.unwrap().unwrap();
    assert_eq!(stage.did(), Did::Interrupted);
    ask.give("渡し直し");
    stage.assert_quiet();
    assert_eq!(play.place.one(GIVEN), "0");
    stage.tell(exited(None, false));
    play.place.until("SELECT count(pid) FROM sessions", "0");
    play.runner.close();
}

/// 作っている間に、計画した停止が始まったら、書かない
#[test]
fn nothing_is_written_while_leaving() {
    let (play, asks) = reminding();
    let (stage, token) = play.answering();
    squeeze(&stage);
    let ask = asked(&asks);
    play.runner.leave(LIMIT);
    ask.give("渡し直し");
    stage.assert_quiet();
    assert_eq!(play.place.one(GIVEN), "0");
    stage.completed(token);
    play.until_states("completed");
    play.runner.close();
}

/// 閉じると決めた接続には書かない
#[test]
fn nothing_is_written_to_a_connection_being_closed() {
    let (play, asks) = reminding();
    play.puppet.hang();
    let (stage, _) = play.answering();
    squeeze(&stage);
    let ask = asked(&asks);
    // 途中の差し込みが、書きかけで終わった
    play.puppet.next_write(Wrote::Unclear("架空の誤り".into()));
    let content = Content {
        body: Some("言い足し".into()),
        ..Content::default()
    };
    let steered = play.runner.steer(
        A,
        Source::User,
        content,
        TurnInput::text("言い足し"),
        request(8),
    );
    steered.unwrap().unwrap();
    assert!(matches!(stage.did(), Did::Steered(..)));
    assert_eq!(stage.did(), Did::Closed);
    ask.give("渡し直し");
    stage.assert_quiet();
    assert_eq!(play.place.one(GIVEN), "0");
    stage.tell(exited(None, false));
    play.until_states("interrupted:process_exit");
    play.runner.close();
}

/// 二回続けて圧縮したら、後で作ったものだけを書く。書いた後にまた圧縮されたら、もう一度書き、前のものが読まれても
/// 印は外さない
#[test]
fn a_second_compaction_replaces_what_was_being_built() {
    let (play, asks) = reminding();
    let (stage, token) = play.answering();
    squeeze(&stage);
    let old = asked(&asks);
    squeeze(&stage);
    let new = asked(&asks);
    old.give("古い");
    stage.assert_quiet();
    new.give("新しい");
    let first: Token = stage.steered("新しい");
    squeeze(&stage);
    asked(&asks).give("三度目");
    let second = stage.steered("三度目");
    stage.began(first);
    squeeze(&stage);
    squeezed(&play, 4);
    assert_eq!(play.place.one(NEEDS), "1");
    stage.began(second);
    let last = asked(&asks);
    last.give("四度目");
    let third = stage.steered("四度目");
    assert_eq!(play.place.one(NEEDS), "1", "四度目が読まれていない");
    stage.began(third);
    play.place.until(NEEDS, "0");
    stage.completed_with(vec![token, first, second, third], None);
    play.until_states("completed");
    let odd = "SELECT count(*) FROM events WHERE kind = 'began_unknown'";
    assert_eq!(play.place.one(odd), "0");
    play.finish();
}

/// 読まれないまま応答が終わり、プロバイダが続けて応答したら、自分から始まる応答にする（T14）
#[test]
fn an_unread_reminder_starts_an_answer_of_its_own() {
    let (play, asks) = reminding();
    let (stage, token) = play.answering();
    squeeze(&stage);
    asked(&asks).give("渡し直し");
    let steered = stage.steered("渡し直し");
    stage.unread(token, steered);
    play.until_states("completed");
    assert_eq!(play.place.one(NEEDS), "1");
    // 続きの応答が終わるまで、次の入力は送らない
    say(&play.runner, A, "二");
    stage.assert_quiet();
    stage.began(steered);
    play.place.until(NEEDS, "0");
    stage.text(steered, "続きの返事");
    stage.completed(steered);
    let next = stage.sent("二");
    stage.completed(next);
    play.until_states("completed completed completed");
    let said = "SELECT group_concat(turn || ':' || text) FROM events WHERE kind = 'agent'";
    // 「二」は、待っている間に、次の番号をもらっている
    assert_eq!(play.place.one(said), "3:続きの返事");
    play.finish();
}

/// 作っている間に秘密を消したら、消す前に作ったものは書かず、作り直す
#[test]
fn what_was_built_before_an_erasure_is_not_written() {
    let (play, asks) = reminding();
    let (stage, token) = play.answering();
    stage.text(token, "架空の hidden-word-77 。");
    squeeze(&stage);
    let old = asked(&asks);
    let wish = Wish {
        op: Ulid::from_number(1 << 100 | 1),
        secrets: Secrets::new(["hidden-word-77".to_string()]).unwrap(),
        reason: None,
        by: Some("wmh:actor/1".into()),
        continues: None,
        accept_unreachable: false,
        shown: None,
        attachments: vec![],
    };
    play.runner.redact(wish).unwrap().unwrap();
    old.give("消す前の hidden-word-77");
    let new = asked(&asks);
    stage.assert_quiet();
    new.give("消した後");
    let steered = stage.steered("消した後");
    stage.began(steered);
    stage.completed_with(vec![token, steered], None);
    play.until_states("completed");
    let kept = "SELECT count(*) FROM given_texts WHERE text LIKE '%hidden-word-77%'";
    assert_eq!(play.place.one(kept), "0");
    play.finish();
}

/// 差し込めないプロバイダでは、組み立てない
#[test]
fn a_provider_without_steering_is_not_reminded() {
    let (play, asks) = reminding();
    play.puppet
        .no_steer(Some(acz_provider_traits::link::NoSteer::Unsupported));
    let (stage, token) = play.answering();
    squeeze(&stage);
    squeezed(&play, 1);
    stage.completed(token);
    play.until_states("completed");
    assert!(asks.try_recv().is_err());
    assert_eq!(play.place.one(NEEDS), "1");
    play.finish();
}
