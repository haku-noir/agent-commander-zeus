//! 上限の後の再開、CLIを閉じる時期、計画した停止。

mod common;

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use acz_provider_traits::link::{Break, How, Leftover, Signal, Token};
use acz_provider_traits::{ProviderQuotaSnapshot, QuotaStatus, QuotaWindow, TurnInput};
use acz_rules::{Hold, MessageOp, Op, ReleasedBy, Source, Stopper};
use acz_runner::{Kept, Linked, NotClosed, NotSteered, Request, Runner, Steered, Waits};
use acz_store::{Applied, Content, Settings, Ulid, With};
use serde_json::json;

use common::play::*;
use common::puppet::{Did, Stage, exited};
use common::*;

const HOUR: i64 = 3_600_000;
/// 上限になる時刻。
const T0: i64 = 1_900_000_000_000;
/// 5時間の枠が戻る時刻と、実際に続ける時刻（余裕を足す）。
const RESET: i64 = T0 + 2 * HOUR;
const DUE: i64 = RESET + 30_000;
const WEEK: i64 = T0 + 50 * HOUR;

fn window(label: &str, status: QuotaStatus, resets_at_ms: i64) -> QuotaWindow {
    QuotaWindow {
        status,
        resets_at_ms: Some(resets_at_ms),
        ..QuotaWindow::unknown(label, None)
    }
}

/// 5時間の枠は使い切り、週の枠は `week`。
fn quota(stage: &Stage, at: i64, week: QuotaWindow, fresh: &[&str]) {
    let snapshot = ProviderQuotaSnapshot {
        provider: "puppet".into(),
        windows: vec![window("5h", QuotaStatus::Exhausted, RESET), week],
        observed_at_ms: at,
        source: "x".into(),
    };
    let fresh = fresh.iter().map(ToString::to_string).collect();
    stage.tell(Signal::Quota { snapshot, fresh });
}

fn open_week() -> QuotaWindow {
    window("weekly", QuotaStatus::Ok, WEEK)
}

const BOTH: &[&str] = &["5h", "weekly"];
const INPUTS: &str =
    "SELECT group_concat(turn || kind, ' ') FROM (SELECT * FROM turn_inputs ORDER BY id)";
const WHY: &str = "SELECT group_concat(body ->> 'why') FROM notifications
                   WHERE kind = 'limit_not_resumed'";
const UNTIL: &str =
    "SELECT CAST(round((julianday(until) - 2440587.5) * 86400000) AS INTEGER) FROM thread_holds";
const RESUME: &str = "[resume]";

struct Limited {
    play: Play,
    clock: Clock,
}

impl Limited {
    fn new() -> Self {
        Self::on(Place::new(), T0)
    }

    fn on(place: Place, at: i64) -> Self {
        let clock = Clock::new(at);
        let play = play_in(place, |setup| setup.clock = Some(clock.clone()));
        Self { play, clock }
    }

    /// 最初の入力の応答を、上限で終わらせる。
    #[track_caller]
    fn limited(&self, week: QuotaWindow, fresh: &[&str]) -> Stage {
        let (stage, token) = self.play.answering();
        quota(&stage, T0, week, fresh);
        self.limit(&stage, token);
        self.play.until_states("interrupted:usage_limit");
        stage
    }

    fn limit(&self, stage: &Stage, token: Token) {
        let (until, message) = (Some(RESET), None);
        stage.broken(token, Break::Limit { until, message });
    }

    /// 少し待っても、続かない。
    #[track_caller]
    fn assert_still(&self, stage: &Stage) {
        stage.assert_quiet();
        assert_eq!(self.play.place.one(INPUTS), "1user");
    }
}

// ── 上限の後の再開 ──

/// 解除の時刻まで待ち、続きを一度だけ作る。眠っていて時刻を飛び越えても、起きれば動く。時計が戻っても二度動かない
#[test]
fn a_limited_talk_goes_on_once_after_its_time() {
    let case = Limited::new();
    let stage = case.limited(open_week(), BOTH);
    case.clock.set(DUE - 1);
    case.assert_still(&stage);
    case.clock.set(DUE + 9 * HOUR);
    let again = stage.sent(RESUME);
    let inputs = "1user 2resume";
    assert_eq!(case.play.place.one(INPUTS), inputs);
    assert_eq!(case.play.place.one(HOLDS), "");
    case.clock.set(T0);
    stage.began(again);
    stage.completed(again);
    case.play.until_states("interrupted:usage_limit completed");
    stage.assert_quiet();
    case.clock.set(DUE + 10 * HOUR);
    stage.assert_quiet();
    assert_eq!(case.play.place.one(INPUTS), inputs);
    assert_eq!(case.play.place.one(WHY), "");
    case.play.finish();
}

/// その間に届いた入力と、同じTurnにまとめる。二つに分けない
#[test]
fn an_input_that_waited_goes_with_the_resumption() {
    let case = Limited::new();
    let stage = case.limited(open_week(), BOTH);
    say(&case.play.runner, A, "追加");
    stage.assert_quiet();
    case.clock.set(DUE);
    let again = stage.sent(&format!("追加\n\n{RESUME}"));
    stage.completed(again);
    case.play.until_states("interrupted:usage_limit completed");
    case.play.finish();
}

/// サーバーを始め直した後も、会話に残した値で決められる
#[test]
fn a_restart_during_the_limit_does_not_lose_the_resumption() {
    let case = Limited::new();
    case.limited(open_week(), BOTH);
    let place = case.play.finish();
    let case = Limited::on(place, DUE);
    let stage = case.play.stage();
    stage.completed(stage.sent(RESUME));
    case.play.until_states("interrupted:usage_limit completed");
    case.play.finish();
}

/// 週の枠も使い切っていれば、その枠が戻るまで延ばす
#[test]
fn a_spent_week_puts_the_resumption_off() {
    let case = Limited::new();
    let stage = case.limited(window("weekly", QuotaStatus::Exhausted, WEEK), BOTH);
    case.clock.set(DUE);
    // 時刻は、余裕を足して延びる
    case.play.place.until(UNTIL, &(WEEK + 30_000).to_string());
    case.clock.set(WEEK);
    case.assert_still(&stage);
    case.clock.set(WEEK + 30_000);
    stage.completed(stage.sent(RESUME));
    case.play.until_states("interrupted:usage_limit completed");
    case.play.finish();
}

/// 空いているか分からない枠があれば、続けずに一度だけ知らせる。後から分かれば続ける
#[test]
fn an_unknown_week_is_not_taken_for_an_open_one() {
    for vague in [false, true] {
        let case = Limited::new();
        let week = match vague {
            // 値がない
            true => QuotaWindow::unknown("weekly", None),
            // 前に見た低い値が、重ねた知らせに残っている
            false => open_week(),
        };
        let stage = case.limited(week, &["5h"]);
        case.clock.set(DUE);
        case.play.place.until(WHY, "unknown");
        case.assert_still(&stage);
        assert_eq!(case.play.place.one(WHY), "unknown", "一度だけ");
        quota(&stage, DUE, open_week(), BOTH);
        stage.completed(stage.sent(RESUME));
        case.play.until_states("interrupted:usage_limit completed");
        case.play.finish();
    }
}

/// 自動の再開を切ると、続きは作らない。待っている入力は、解除の時刻に送る
#[test]
fn a_talk_set_not_to_go_on_only_sends_what_waits() {
    let case = Limited::new();
    let stage = case.limited(open_week(), BOTH);
    let off = case.play.runner.save(|w| w.set_auto_resume(false));
    off.unwrap().unwrap();
    case.clock.set(DUE);
    case.assert_still(&stage);
    say(&case.play.runner, A, "次");
    stage.completed(stage.sent("次"));
    case.play.until_states("interrupted:usage_limit completed");
    case.play.finish();
}

/// 続けて3回上限になったら、もう自動では続けない
#[test]
fn three_limits_in_a_row_are_left_to_the_person() {
    let case = Limited::new();
    let stage = case.limited(open_week(), BOTH);
    case.clock.set(DUE);
    for _ in 2..=3 {
        let token = stage.sent(RESUME);
        stage.began(token);
        quota(&stage, DUE, open_week(), BOTH);
        case.limit(&stage, token);
    }
    let limit = "interrupted:usage_limit";
    case.play.until_states(&[limit; 3].join(" "));
    case.play.place.until(WHY, "in_a_row");
    stage.assert_quiet();
    // 利用者の入力では、続けられる
    say(&case.play.runner, A, "続けて");
    stage.completed(stage.sent("続けて"));
    case.play.finish();
}

/// 利用者が止めたら、解除されても続けない。ほかの理由なら、外れてから続ける
#[test]
fn another_reason_keeps_the_talk_from_going_on() {
    let case = Limited::new();
    let stage = case.limited(open_week(), BOTH);
    let stopped = case.play.runner.stop(A, Stopper::User, request(1));
    stopped.unwrap().unwrap();
    case.clock.set(DUE);
    case.assert_still(&stage);
    case.play.finish();

    let case = Limited::new();
    let stage = case.limited(open_week(), BOTH);
    let hold = Hold::ConfirmSend;
    let save = |op: Op| {
        let done = case
            .play
            .runner
            .save(|w| w.turn(A, |_| op, &With::default()));
        done.unwrap().unwrap();
    };
    save(Op::Hold(hold));
    case.clock.set(DUE);
    case.assert_still(&stage);
    let by = ReleasedBy::User;
    save(Op::Release { hold, by });
    stage.completed(stage.sent(RESUME));
    case.play.finish();
}

/// 解除の時刻が分からなければ、知らせて待つ。時刻が届けば、そこから数える
#[test]
fn a_limit_without_a_time_is_told_and_waits_for_one() {
    let case = Limited::new();
    let (stage, token) = case.play.answering();
    quota(&stage, T0, open_week(), BOTH);
    let (until, message) = (None, None);
    stage.broken(token, Break::Limit { until, message });
    case.play.place.until(WHY, "no_time");
    // 知らせが見えた時には、もう中断になっている
    assert_eq!(case.play.place.states(A), "interrupted:usage_limit");
    case.clock.set(DUE);
    case.assert_still(&stage);
    stage.tell(Signal::LimitMoved { until: RESET });
    stage.completed(stage.sent(RESUME));
    case.play.finish();
}

/// 5時間の枠は戻り、週の枠は `week` と読めた。
fn read_at_due(week: QuotaWindow) -> ProviderQuotaSnapshot {
    ProviderQuotaSnapshot {
        provider: "puppet".into(),
        windows: vec![window("5h", QuotaStatus::Ok, DUE + 5 * HOUR), week],
        observed_at_ms: DUE,
        source: "read".into(),
    }
}

/// 枠が分からなければ、一度だけ読みに行き、空いていれば続ける。読む間は、待っている入力を先に送らない
#[test]
fn an_unknown_window_is_read_before_giving_up() {
    let case = Limited::new();
    let (asked, give) = case.play.puppet.quota();
    let stage = case.limited(QuotaWindow::unknown("weekly", None), &["5h"]);
    say(&case.play.runner, A, "追加");
    stage.assert_quiet();
    assert!(asked.try_recv().is_err(), "解除の時刻までは読まない");
    case.clock.set(DUE);
    asked.recv_timeout(LIMIT).unwrap();
    stage.assert_quiet();
    give.send(Ok(read_at_due(open_week()))).unwrap();
    let token = stage.sent(&format!("追加\n\n{RESUME}"));
    assert_eq!(case.play.place.one(WHY), "");

    // すぐまた上限になっても、続けては読みに行かない。知らせもせず、間が空くのを待つ
    stage.began(token);
    let vague = QuotaWindow::unknown("weekly", None);
    quota(&stage, DUE + 3 * HOUR, vague, &["5h", "weekly"]);
    case.clock.set(DUE + 3 * HOUR);
    let (until, message) = (Some(DUE + 4 * HOUR), None);
    stage.broken(token, Break::Limit { until, message });
    case.play
        .until_states("interrupted:usage_limit interrupted:usage_limit");
    case.clock.set(DUE + 5 * HOUR);
    stage.assert_quiet();
    assert!(asked.try_recv().is_err());
    assert_eq!(case.play.place.one(WHY), "");
    case.play.finish();
}

/// 読めなければ、わけを添えて知らせ、待っている入力だけを送る
#[test]
fn a_window_that_cannot_be_read_is_told() {
    let case = Limited::new();
    let (asked, give) = case.play.puppet.quota();
    let stage = case.limited(QuotaWindow::unknown("weekly", None), &["5h"]);
    say(&case.play.runner, A, "追加");
    case.clock.set(DUE);
    asked.recv_timeout(LIMIT).unwrap();
    drop(give);
    stage.completed(stage.sent("追加"));
    case.play.until_states("interrupted:usage_limit completed");
    assert_eq!(case.play.place.one(WHY), "unknown");
    let failed = "SELECT body ->> 'failed' LIKE '%架空の誤り%' FROM notifications
                  WHERE kind = 'limit_not_resumed'";
    assert_eq!(case.play.place.one(failed), "1");
    assert!(asked.try_recv().is_err());
    case.play.finish();
}

/// 読んだら使い切っていた。その枠が戻るまで延ばす
#[test]
fn a_window_read_as_spent_puts_the_resumption_off() {
    let case = Limited::new();
    let (asked, give) = case.play.puppet.quota();
    let stage = case.limited(QuotaWindow::unknown("weekly", None), &["5h"]);
    case.clock.set(DUE);
    asked.recv_timeout(LIMIT).unwrap();
    let spent = window("weekly", QuotaStatus::Exhausted, WEEK);
    give.send(Ok(read_at_due(spent))).unwrap();
    case.play.place.until(UNTIL, &(WEEK + 30_000).to_string());
    assert_eq!(case.play.place.one(WHY), "");
    case.clock.set(WEEK + 30_000);
    stage.completed(stage.sent(RESUME));
    case.play.finish();
}

/// 読んでいる間に、止めた、設定を切った、片付けた。読めた値が空いていても、続けない
#[test]
fn what_changes_during_the_reading_decides() {
    for change in ["stop", "off", "archive"] {
        let case = Limited::new();
        let (asked, give) = case.play.puppet.quota();
        let stage = case.limited(QuotaWindow::unknown("weekly", None), &["5h"]);
        case.clock.set(DUE);
        asked.recv_timeout(LIMIT).unwrap();
        let runner = &case.play.runner;
        match change {
            "stop" => {
                let stopped = runner.stop(A, Stopper::User, request(1));
                stopped.unwrap().unwrap();
            }
            "off" => runner.save(|w| w.set_auto_resume(false)).unwrap().unwrap(),
            _ => {
                let remove = |_: &mut acz_store::Fresh<'_, '_>| MessageOp::Remove { thread: A };
                let done = runner.save(|w| w.message(remove, &With::default()));
                done.unwrap().unwrap();
            }
        }
        give.send(Ok(read_at_due(open_week()))).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(case.play.place.one(INPUTS), "1user", "{change}");
        assert_eq!(case.play.place.one(WHY), "", "{change}");
        drop(stage);
        case.play.finish();
    }
}

/// 読んでいる間でも止められ、DBをつかんだままにしない
#[test]
fn the_runner_ends_while_a_window_is_read() {
    let case = Limited::new();
    let (asked, give) = case.play.puppet.quota();
    case.limited(QuotaWindow::unknown("weekly", None), &["5h"]);
    case.clock.set(DUE);
    asked.recv_timeout(LIMIT).unwrap();
    let place = case.play.finish();
    let case = Limited::on(place, DUE);
    drop(give);
    case.play.place.until(WHY, "unknown");
    case.play.finish();
}

// ── CLIを閉じる時期 ──

fn waits(keep: u64, unused: u64) -> impl FnOnce(&mut Setup) {
    move |setup| {
        setup.waits.keep = Duration::from_millis(keep);
        setup.waits.unused = Duration::from_millis(unused);
    }
}

impl Play {
    fn kept(&self) -> Option<Kept> {
        self.runner.links().get(&A).and_then(|link| link.kept())
    }

    /// 閉じないわけが出て、そのまま変わらない。わけは、完了を保存した後の始末で出るので、混んでいると、決まった
    /// 時間には出ない。
    #[track_caller]
    fn stays_kept(&self, stage: &Stage, why: Kept) {
        let end = Instant::now() + LIMIT;
        while self.kept() != Some(why) {
            assert!(Instant::now() < end, "{why:?} のはず: {:?}", self.kept());
            std::thread::sleep(Duration::from_millis(5));
        }
        stage.assert_quiet();
        assert_eq!(self.kept(), Some(why));
    }

    #[track_caller]
    fn until_linked(&self, want: Option<Linked>) {
        let end = Instant::now() + LIMIT;
        let now = || self.runner.links().get(&A).map(|link| link.now);
        while now() != want {
            assert!(Instant::now() < end, "{want:?} のはず: {:?}", now());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[track_caller]
    fn answered(&self) -> Stage {
        let (stage, first) = self.answering();
        stage.completed(first);
        self.until_states("completed");
        stage
    }
}

fn request(n: u128) -> Request {
    Request {
        id: Ulid::from_number(1 << 100 | n),
        name: "x".into(),
        caller: "wmh:actor/1".into(),
        input: json!({}),
    }
}

/// 使わないCLIは、時間が経てば閉じる。次は、同じ会話の続きから開く
#[test]
fn an_unused_process_is_closed_and_opened_again() {
    let play = play_with(waits(0, 700));
    let begun = Instant::now();
    let stage = play.answered();
    assert_eq!(stage.did(), Did::Closed);
    assert!(begun.elapsed() >= Duration::from_millis(700));
    play.until_linked(None);
    assert_eq!(play.place.one("SELECT count(pid) FROM sessions"), "0");
    // 残っているものがないので、何も失われていない
    assert_eq!(play.place.one(EVENTS), "1completed");
    say(&play.runner, A, "二");
    let stage = play.stage();
    let native_id = "n1".into();
    assert_eq!(stage.how, How::Resume { native_id });
    stage.completed(stage.sent("二"));
    play.until_states("completed completed");
    play.finish();
}

/// 閉じ始めた後に届いた入力は、終わりを待って、一度だけ送る。差し込みも、停止の後の入力も同じ
#[test]
fn an_input_that_meets_the_closing_is_neither_lost_nor_doubled() {
    for by_steer in [false, true] {
        let play = play_with(waits(0, 300));
        play.puppet.hang();
        let stage = play.answered();
        assert_eq!(stage.did(), Did::Closed);
        play.until_linked(Some(Linked::Closing));
        if by_steer {
            let content = Content {
                body: Some("二".into()),
                ..Content::default()
            };
            let input = TurnInput::text("二");
            let done = play
                .runner
                .steer(A, Source::User, content, input, request(1));
            let why = NotSteered::NotAnswering;
            assert!(matches!(done, Ok(Ok(Steered::Waiting { why: w, .. })) if w == why));
        } else {
            say(&play.runner, A, "二");
        }
        // 閉じている途中の接続にも、新しい接続にも、まだ書かない
        stage.assert_quiet();
        assert!(play.stages.try_recv().is_err());
        assert_eq!(play.place.states(A), "completed waiting");
        stage.tell(exited(None, false));
        let next = play.stage();
        next.completed(next.sent("二"));
        play.until_states("completed completed");
        play.finish();
    }
}

/// 裏の処理、予約、分からないもの、答えを待つ許可があれば閉じず、そのわけを読める
#[test]
fn a_process_with_something_inside_is_kept_and_says_why() {
    let left = |running, booked| Leftover { running, booked };
    let play = play_with(waits(0, 300));
    let (stage, first) = play.answering();
    stage.left(left(Some(2), false));
    stage.completed(first);
    for (now, why) in [
        (left(Some(2), false), Kept::Working(2)),
        (left(Some(0), true), Kept::Booked),
        (left(None, false), Kept::Unknown),
    ] {
        stage.left(now);
        play.stays_kept(&stage, why);
    }
    // 裏の処理が、許可の答えを待っている
    stage.ask("q1", Some(first));
    let id = waiting_approval(&play.place);
    stage.left(Leftover::NOTHING);
    stage.assert_quiet();
    play.runner.answer(A, id, true, None).unwrap();
    assert_eq!(stage.did(), Did::Answered("q1".into(), true));
    assert_eq!(stage.did(), Did::Closed);
    play.finish();

    // 知らせない接続では、0件とみなさない
    let play = play_with(waits(0, 300));
    play.puppet.vague();
    let stage = play.answered();
    play.stays_kept(&stage, Kept::Unknown);
    play.finish();
}

/// 残っているか分からないものは、長い期限で閉じ、失われたかもしれないことを残す。残っていると分かるものは閉じない
#[test]
fn a_process_nobody_can_tell_about_is_closed_after_a_long_while() {
    let long = |setup: &mut Setup| {
        waits(0, 100)(setup);
        setup.waits.vague = Duration::from_millis(900);
    };
    let play = play_with(long);
    play.puppet.vague();
    let begun = Instant::now();
    let stage = play.answered();
    assert_eq!(stage.did(), Did::Closed);
    assert!(begun.elapsed() >= Duration::from_millis(900));
    play.until_linked(None);
    let lost = "SELECT count(*) FROM events WHERE kind = 'left_behind'";
    assert_eq!(play.place.one(lost), "1");
    assert_eq!(
        play.place.one(NOTICES),
        "",
        "あったと分かるときだけ知らせる"
    );
    play.finish();

    for left in [
        Leftover {
            running: Some(1),
            booked: false,
        },
        Leftover {
            running: None,
            booked: true,
        },
    ] {
        let play = play_with(long);
        let (stage, first) = play.answering();
        stage.left(left);
        stage.completed(first);
        std::thread::sleep(Duration::from_millis(1_200));
        stage.assert_quiet();
        play.finish();
    }
}

/// 利用者は、残っているものがあっても閉じられる。同じ頼みの送り直しで、開き直した後のものは閉じない
#[test]
fn a_person_can_close_what_is_kept() {
    let play = play_with(waits(700, 600_000));
    let close = |n| play.runner.close_link(A, request(n)).unwrap();
    // 開いていなければ、何もしない
    assert!(matches!(close(1), Ok(Applied::First(_))));
    let (stage, first) = play.answering();
    assert!(matches!(close(2), Err(NotClosed::Busy)));
    stage.left(Leftover {
        running: Some(1),
        booked: false,
    });
    let ended = Instant::now();
    stage.completed(first);
    play.until_linked(Some(Linked::Idle));
    // 断られた頼みは、同じ操作IDで、もう一度頼める
    assert!(matches!(close(2), Ok(Applied::First(_))));
    assert_eq!(play.runner.links()[&A].now, Linked::Closing);
    // 閉じるまでに届いた入力は、開き直してから送る
    say(&play.runner, A, "二");
    assert_eq!(stage.did(), Did::Closed);
    assert!(ended.elapsed() >= Duration::from_millis(700));
    let stage = play.stage();
    let native_id = "n1".into();
    assert_eq!(stage.how, How::Resume { native_id });
    stage.completed(stage.sent("二"));
    play.until_states("completed completed");
    assert_eq!(play.place.one(NOTICES), "left_behind");
    play.until_linked(Some(Linked::Idle));
    assert!(matches!(close(2), Ok(Applied::Again(_))));
    stage.assert_quiet();
    assert_eq!(play.runner.links()[&A].now, Linked::Idle);
    play.finish();
}

/// 閉じると頼んだ後に、自分から応答が始まったら、終わるのを待ってから閉じる
#[test]
fn a_close_waits_for_an_answer_that_began_by_itself() {
    // 応答の後、この間に次が始まらなければ閉じる。短いと、混んだPCでは、始まる前に閉じてしまう
    const KEEP: u64 = 2_000;
    let play = play_with(waits(KEEP, 600_000));
    let stage = play.answered();
    play.until_linked(Some(Linked::Idle));
    let closed = play.runner.close_link(A, request(1)).unwrap();
    assert!(matches!(closed, Ok(Applied::First(_))));
    let own = Token(77);
    stage.tell(Signal::SelfBegan { token: own });
    play.until_states("completed sent");
    std::thread::sleep(Duration::from_millis(KEEP));
    stage.assert_quiet();
    stage.completed(own);
    assert_eq!(stage.did(), Did::Closed);
    play.until_linked(None);
    play.until_states("completed completed");
    play.finish();
}

// ── 凍結 ──

fn a_holds() -> String {
    format!("{HOLDS} WHERE CAST(thread_id AS INTEGER) = 1")
}

const WORDS: &str = "作業場所を凍結したので、応答をやめさせた";

impl Play {
    /// 作業場所を、リポジトリ `r` のものにする。
    fn in_a_repository(&self) {
        self.place.raw(
            "INSERT INTO repositories (id) VALUES ('r');
             UPDATE workspaces SET kind = 'git', repository_id = 'r'",
        );
    }

    fn freeze(&self, n: u128) {
        let input = json!({});
        let operation = acz_store::Operation {
            id: Ulid::from_number(2 << 100 | n),
            name: "freeze",
            caller: "wmh:actor/1",
            input: &input,
        };
        let freeze = |w: &mut acz_store::Writer| w.freeze_repository(&operation, "r").map(drop);
        self.runner.save(freeze).unwrap().unwrap();
        self.runner.halt_frozen(&[A]);
    }

    fn thaw(&self) {
        let thaw = |w: &mut acz_store::Writer| w.thaw_repository("r");
        self.runner.save(thaw).unwrap().unwrap();
    }

    #[track_caller]
    fn until_gone(&self) {
        assert_eq!(self.runner.still_going(&[A], LIMIT), []);
        assert!(self.runner.links().is_empty());
    }
}

/// 凍結すると、応答をやめさせてCLIを閉じる。待っている入力は、解除すると、同じ会話の続きに届く
#[test]
fn acz_35_a_frozen_talk_ends_its_process_and_goes_on_after_the_thaw() {
    let play = play_with(waits(300, 600_000));
    play.in_a_repository();
    let (stage, token) = play.answering();
    say(&play.runner, A, "二");
    play.freeze(1);
    assert_eq!(stage.did(), Did::Interrupted);
    assert_eq!(play.place.one(&a_holds()), "frozen");
    assert_eq!(play.runner.still_going(&[A], Duration::ZERO), [A]);
    // 続けて頼んでも、やめるよう求めるのは一度だけ
    play.runner.halt_frozen(&[A]);
    stage.broken(token, Break::Interrupted);
    assert_eq!(stage.did(), Did::Closed);
    play.until_gone();
    play.until_states("interrupted:stopped waiting");
    assert_eq!(
        play.place
            .one("SELECT end_note FROM turns WHERE number = 1"),
        WORDS
    );
    assert!(play.stages.try_recv().is_err(), "凍結している間に開いた");
    play.thaw();
    let stage = play.stage();
    let native_id = "n1".into();
    assert_eq!(stage.how, How::Resume { native_id });
    stage.completed(stage.sent("二"));
    play.until_states("interrupted:stopped completed");
    play.finish();
}

/// 開いている途中のCLIも、使っていないCLIも閉じる。自分から始めた応答は、続けさせない
#[test]
fn acz_35_nothing_is_left_running_in_a_frozen_place() {
    // 開いている途中
    let play = play_with(waits(0, 600_000));
    play.in_a_repository();
    let gate = play.puppet.hold_opening();
    say(&play.runner, A, "一");
    gate.wait_opening();
    play.freeze(1);
    assert_eq!(
        play.runner.still_going(&[A], Duration::from_millis(200)),
        [A]
    );
    gate.open();
    let stage = play.stage();
    assert_eq!(stage.did(), Did::Closed, "入力を書かずに閉じる");
    play.until_gone();
    play.until_states("waiting");
    play.thaw();
    let stage = play.stage();
    stage.completed(stage.sent("一"));
    play.until_states("completed");
    play.finish();

    // 使っていないCLIが、閉じる前に、自分から応答を始める
    let play = play_with(waits(500, 600_000));
    play.in_a_repository();
    let stage = play.answered();
    play.freeze(1);
    let own = Token(77);
    stage.tell(Signal::SelfBegan { token: own });
    assert_eq!(stage.did(), Did::Interrupted);
    stage.broken(own, Break::Interrupted);
    assert_eq!(stage.did(), Did::Closed);
    play.until_gone();
    assert_eq!(play.place.one(&a_holds()), "frozen");
    play.finish();
}

/// 遅れて届いた見直しでは、解除した後の応答を止めない
#[test]
fn a_late_halt_does_not_touch_a_thawed_talk() {
    let play = play_with(waits(0, 600_000));
    play.in_a_repository();
    play.freeze(1);
    play.thaw();
    let (stage, token) = play.answering();
    play.runner.halt_frozen(&[A]);
    stage.assert_quiet();
    stage.completed(token);
    play.until_states("completed");
    play.finish();
}

/// 開き方が変わっても、応答の直後には閉じない。残っていたものが失われたら、そのことを知らせる
#[test]
fn a_changed_setting_waits_a_little_and_tells_what_it_cost() {
    let count = AtomicU32::new(0);
    let play = play_with(|setup| {
        waits(900, 600_000)(setup);
        setup.scene.prepare = Box::new(move |_, mut open| {
            open.stamp = count.fetch_add(1, Ordering::SeqCst).to_string();
            Ok(open)
        });
    });
    let (stage, first) = play.answering();
    stage.left(Leftover {
        running: Some(1),
        booked: false,
    });
    say(&play.runner, A, "二");
    let ended = Instant::now();
    stage.completed(first);
    assert_eq!(stage.did(), Did::Closed);
    let waited = ended.elapsed();
    assert!(waited >= Duration::from_millis(900), "{waited:?}");
    let next = play.stage();
    next.completed(next.sent("二"));
    play.until_states("completed completed");
    assert_eq!(play.place.one(NOTICES), "left_behind");
    let kept = "SELECT data ->> 'running' FROM events WHERE kind = 'left_behind'";
    assert_eq!(play.place.one(kept), "1");
    play.finish();
}

/// 開き直すのを待つ間に、自分から応答が始まったか、止めたら、開き直しをやめる
#[test]
fn a_reopening_is_dropped_when_something_comes_first() {
    for stopped in [false, true] {
        let count = AtomicU32::new(0);
        let play = play_with(|setup| {
            waits(1_500, 600_000)(setup);
            setup.scene.prepare = Box::new(move |_, mut open| {
                open.stamp = count.fetch_add(1, Ordering::SeqCst).to_string();
                Ok(open)
            });
        });
        let stage = play.answered();
        say(&play.runner, A, "二");
        play.place.until("SELECT count(prep_id) FROM turns", "1");
        std::thread::sleep(Duration::from_millis(200));
        if stopped {
            play.runner
                .stop(A, Stopper::User, request(1))
                .unwrap()
                .unwrap();
            std::thread::sleep(Duration::from_millis(1_600));
            stage.assert_quiet();
            assert_eq!(play.place.states(A), "completed waiting");
        } else {
            let own = Token(77);
            stage.tell(Signal::SelfBegan { token: own });
            play.until_states("completed waiting sent");
            std::thread::sleep(Duration::from_millis(1_600));
            stage.assert_quiet();
            stage.completed(own);
            assert_eq!(stage.did(), Did::Closed);
            let next = play.stage();
            next.completed(next.sent("二"));
            play.until_states("completed completed completed");
        }
        play.finish();
    }
}

// ── 計画した停止 ──

/// 応答が終わるのを待つ。その間に届いた入力は、始めずに残し、起動した後に送る
#[test]
fn a_planned_stop_waits_for_the_answer_and_starts_nothing() {
    let play = play();
    let (stage, first) = play.answering();
    say(&play.runner, A, "二");
    std::thread::scope(|all| {
        let down = all.spawn(|| play.runner.wind_down(Duration::from_secs(30)));
        // 始まったことは、差し込みの断られ方で分かる
        let mut n = 0;
        loop {
            n += 1;
            let content = Content {
                body: Some(format!("差{n}")),
                ..Content::default()
            };
            let input = TurnInput::text(format!("差{n}"));
            let done = play
                .runner
                .steer(A, Source::User, content, input, request(n));
            match done.unwrap().unwrap() {
                Steered::Waiting { why, .. } => {
                    assert_eq!(why, NotSteered::Leaving);
                    break;
                }
                Steered::Written(_) => drop(stage.did()),
                other => panic!("{other:?}"),
            }
        }
        say(&play.runner, B, "ほかの会話");
        stage.assert_quiet();
        assert!(play.stages.try_recv().is_err());
        assert!(!down.is_finished());
        stage.text(first, "最後まで");
        stage.completed(first);
        assert_eq!(stage.did(), Did::Closed);
        assert_eq!(down.join().unwrap(), 0);
    });
    assert!(play.place.states(A).starts_with("completed waiting"));
    assert_eq!(play.place.states(B), "waiting");
    play.runner.close();
    let ended = "SELECT run_ended_at IS NOT NULL FROM meta";
    assert_eq!(play.place.one(ended), "1");
    let play = play_in(play.place, |_| {});
    for _ in 0..2 {
        let stage = play.stage();
        let Did::Sent(token, _) = stage.did() else {
            panic!()
        };
        stage.completed(token);
    }
    play.place
        .until("SELECT count(*) FROM turns WHERE state <> 'completed'", "0");
    assert_eq!(
        play.place
            .one("SELECT count(*) FROM turn_inputs WHERE kind = 'resume'"),
        "0"
    );
    play.finish();
}

/// 上限を過ぎたら止める。許可は取り下げ、起動した後に「再開」を一度だけ作る。依頼した側にも利用者にも知らせない
#[test]
fn a_planned_stop_that_runs_out_is_taken_up_once() {
    let play = play();
    let (stage, first) = play.answering();
    stage.ask("q1", Some(first));
    waiting_approval(&play.place);
    std::thread::scope(|all| {
        let down = all.spawn(|| play.runner.wind_down(Duration::from_millis(300)));
        assert_eq!(stage.did(), Did::Interrupted);
        assert_eq!(stage.did(), Did::Answered("q1".into(), false));
        play.until_states("interrupted:planned_stop");
        stage.broken(first, Break::Interrupted);
        assert_eq!(stage.did(), Did::Closed);
        assert_eq!(down.join().unwrap(), 0);
    });
    assert_eq!(play.place.one("SELECT state FROM approvals"), "withdrawn");
    assert_eq!(play.place.one(NOTICES), "");
    play.runner.close();

    let play = play_in(play.place, |_| {});
    let stage = play.stage();
    let native_id = "n1".into();
    assert_eq!(stage.how, How::Resume { native_id });
    // 続きの途中で、もう一度始め直しても、二つ目は作らない
    stage.sent(RESUME);
    let once = "SELECT count(*) FROM turn_inputs WHERE kind = 'resume'";
    assert_eq!(play.place.one(once), "1");
    play.runner.close();
    let play = play_in(play.place, |_| {});
    play.until_states("interrupted:planned_stop unknown");
    assert_eq!(play.place.one(once), "1");
    play.finish();
}

/// 受領を確かめる前に上限を過ぎたら、読まれたか分からないので「不明」にする。閉じる間に受領が届けば、続けられる
#[test]
fn a_planned_stop_before_the_receipt_is_unknown() {
    for late in [false, true] {
        let play = play();
        play.puppet.hang();
        say(&play.runner, A, "一");
        let stage = play.stage();
        let first = stage.sent("一");
        std::thread::scope(|all| {
            let down = all.spawn(|| play.runner.wind_down(Duration::from_millis(200)));
            assert_eq!(stage.did(), Did::Closed);
            if late {
                stage.began(first);
            }
            stage.tell(exited(None, false));
            assert_eq!(down.join().unwrap(), 0);
        });
        play.until_states(match late {
            true => "interrupted:planned_stop",
            false => "unknown",
        });
        play.runner.close();
    }
}

/// 待つ間に自分から始まった応答は、続けさせずに止め、起動した後に続ける
#[test]
fn a_self_started_answer_during_a_planned_stop_is_put_off() {
    // 合図を届け終える前に、使っていないCLIとして閉じられないように、長く待たせる
    let play = play_with(waits(20_000, 600_000));
    let stage = play.answered();
    // 確かめに使う入力で、Turnが始まらないようにする
    let hold = Hold::ConfirmSend;
    let save = |runner: &Runner, op: Op| {
        let done = runner.save(|w| w.turn(A, |_| op, &With::default()));
        done.unwrap().unwrap();
    };
    save(&play.runner, Op::Hold(hold));
    std::thread::scope(|all| {
        let down = all.spawn(|| play.runner.wind_down(Duration::from_secs(90)));
        // 同じ受け箱に入れるので、断られ方が変わった時には、計画した停止がもう届いている
        for n in 1.. {
            let content = Content {
                body: Some("待ち".into()),
                ..Content::default()
            };
            let input = TurnInput::text("待ち");
            let done = play
                .runner
                .steer(A, Source::User, content, input, request(n));
            let why = NotSteered::Leaving;
            if matches!(done, Ok(Ok(Steered::Waiting { why: w, .. })) if w == why) {
                break;
            }
        }
        let own = Token(77);
        stage.tell(Signal::SelfBegan { token: own });
        assert_eq!(stage.did(), Did::Interrupted);
        play.until_states("completed waiting interrupted:planned_stop");
        stage.broken(own, Break::Interrupted);
        assert_eq!(stage.did(), Did::Closed);
        assert_eq!(down.join().unwrap(), 0);
    });
    play.runner.close();
    let play = play_in(play.place, |_| {});
    let by = ReleasedBy::User;
    save(&play.runner, Op::Release { hold, by });
    let stage = play.stage();
    let Did::Sent(token, words) = stage.did() else {
        panic!()
    };
    assert_eq!(words.matches(RESUME).count(), 1);
    stage.completed(token);
    play.until_states("completed completed interrupted:planned_stop");
    play.finish();
}

/// 準備の途中と、開いている途中のものは捨てる。入力は残り、CLIは残らない
#[test]
fn a_planned_stop_drops_what_is_being_prepared() {
    for opening in [false, true] {
        let (go, wait) = channel::<()>();
        let (begun, preparing) = channel();
        let wait = Mutex::new(wait);
        let play = play_with(|setup| {
            setup.scene.prepare = Box::new(move |_, open| {
                begun.send(()).unwrap();
                let _ = wait.lock().unwrap().recv();
                Ok(open)
            });
        });
        let gate = opening.then(|| play.puppet.hold_opening());
        say(&play.runner, A, "一");
        preparing.recv_timeout(LIMIT).unwrap();
        if let Some(gate) = &gate {
            go.send(()).unwrap();
            gate.wait_opening();
        }
        std::thread::scope(|all| {
            let down = all.spawn(|| play.runner.wind_down(Duration::from_secs(30)));
            play.place.until("SELECT count(prep_id) FROM turns", "0");
            match &gate {
                Some(gate) => {
                    gate.open();
                    assert_eq!(play.stage().did(), Did::Closed);
                }
                None => go.send(()).unwrap(),
            }
            assert_eq!(down.join().unwrap(), 0);
        });
        assert!(play.stages.try_recv().is_err());
        assert_eq!(play.place.states(A), "waiting");
        play.runner.close();
    }
}

// ── 設定 ──

#[test]
fn the_settings_file_decides_how_long_to_wait() {
    let mut settings = Settings::default();
    let first = Waits::from(&settings);
    assert_eq!(first.stop, Duration::from_secs(15));
    settings.process.close_unused = Duration::from_secs(77);
    settings.process.keep_after_answer = Duration::from_secs(7);
    settings.intervals.rescan = Duration::from_secs(3);
    let read = Waits::from(&settings);
    assert_eq!(
        [read.unused, read.keep, read.rescan].map(|d| d.as_secs()),
        [77, 7, 3]
    );
}
