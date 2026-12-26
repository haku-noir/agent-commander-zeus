//! 落とす試験。実行係を子プロセスで動かし、決めた所で強制終了し、起動し直して、決まりが守られることを見る。
//!
//! 落とす所の名前は `common/halt.rs`、`common/watched.rs`、`play::halting` にある。確かめる決まりは
//! `common/check.rs`。

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acz_fake_provider::harness::{Records, Script};
use acz_provider_traits::link::{Break, Signal, Token};
use acz_provider_traits::{ProviderQuotaSnapshot, QuotaStatus, QuotaWindow, TurnInput};
use acz_rules::{Source, Stopper};
use acz_runner::{NotClosed, Request, Runner, Steered};
use acz_store::{Content, Ulid};
use serde_json::{Value, json};

use common::check::{after_the_kill, check};
use common::cli::{ALL, Kind, text};
use common::halt::{self, Halt, Log, crash_at};
use common::play::*;
use common::puppet::{Did, Stage, exited};
use common::watched::all_ended;
use common::*;

const T0: i64 = 1_900_000_000_000;
const HOUR: i64 = 3_600_000;

/// 落とすために、子プロセスとして動かす。
#[test]
fn child() {
    halt::child(|act, place, halt| {
        if let Some((name, what)) = act.split_once('/') {
            let kind = ALL.into_iter().find(|kind| kind.name() == name);
            return with_cli(kind.unwrap(), what, place, &halt);
        }
        if act == "again" {
            return again(place, &halt);
        }
        let clock = Clock::halting(T0, &halt);
        if act == "guarded" {
            let play = play_in(place, |setup| {
                setup.clock = Some(clock.clone());
                setup.gate = Arc::new(Guarding);
                halting(setup, &halt, false);
            });
            return guarded(play, &halt);
        }
        let play = play_halting(place, &halt, &clock, None);
        let log = Log::of(&play.place);
        match act {
            "talk" => talk(&play, &log),
            "stop" => stop(&play, &log),
            "steer" => steer(&play, &log),
            "behind" => behind(&play, &log),
            "limit" => limit(&play, &log, &clock),
            "resend" => resend(&play, &log),
            "leave" => return leave(play, &log, &halt, Duration::from_millis(400)),
            // 待つ上限までは、進まない
            "wait" => return leave(play, &log, &halt, Duration::from_secs(60)),
            "close" => close(&play, &log),
            other => panic!("知らない場面: {other}"),
        }
        play.finish();
    });
}

/// CLIの代わりに残るプロセス。
#[test]
fn body() {
    halt::body();
}

// ── 場面 ──

/// 入力し、受け付けられたことを残す。
fn tell(play: &Play, log: &Log, words: &str) {
    say(&play.runner, A, words);
    log.add(&json!({ "said": words, "talk": "1" }));
}

fn request(n: u128) -> Request {
    Request {
        id: Ulid::from_number(1 << 100 | n),
        name: "x".into(),
        caller: "wmh:actor/1".into(),
        input: json!({ "n": n.to_string() }),
    }
}

/// 最初の入力の応答を始める。
fn begin(play: &Play, log: &Log) -> (Stage, Token) {
    tell(play, log, "一");
    let stage = play.stage();
    let token = stage.sent("一");
    stage.named("n1");
    stage.began(token);
    play.place
        .until("SELECT count(received_at) FROM turns", "1");
    tell(play, log, "二");
    (stage, token)
}

/// 応答し、許可を尋ね、許されて、終える。その間に届いた入力を、次に送る。
fn talk(play: &Play, log: &Log) {
    let (stage, token) = begin(play, log);
    stage.text(token, "途中 ");
    stage.ask("q1", Some(token));
    let id = waiting_approval(&play.place);
    play.runner.answer(A, id, true, None).unwrap();
    assert_eq!(stage.did(), Did::Answered("q1".into(), true));
    stage.text(token, "最後の文章");
    stage.completed(token);
    let token = stage.sent("二");
    stage.began(token);
    stage.completed(token);
    play.until_states("completed completed");
}

/// 許可を尋ねている間に止める。
fn stop(play: &Play, log: &Log) {
    let (stage, token) = begin(play, log);
    stage.text(token, "途中 ");
    stage.ask("q1", Some(token));
    waiting_approval(&play.place);
    let stopped = play.runner.stop(A, Stopper::User, request(1));
    stopped.unwrap().unwrap();
    assert_eq!(stage.did(), Did::Interrupted);
    assert_eq!(stage.did(), Did::Answered("q1".into(), false));
    stage.broken(token, Break::Interrupted);
    stage.assert_quiet();
}

/// 差し込みが読まれ、終わる。
fn steer(play: &Play, log: &Log) {
    let (stage, token) = begin(play, log);
    let content = Content {
        body: Some("差".into()),
        ..Content::default()
    };
    let input = TurnInput::text("差");
    let steered = play
        .runner
        .steer(A, Source::User, content, input, request(1));
    log.add(&json!({ "said": "差", "talk": "1" }));
    assert!(matches!(steered, Ok(Ok(Steered::Written(_)))));
    let more = stage.steered("差");
    stage.tell(Signal::Began { token: more });
    // 読まれたと保存されてから進める。間で落ちた分は、`signal:began#2` で試す
    let read = "SELECT group_concat(steer_state) FROM turn_inputs";
    play.place.until(read, "read");
    stage.completed_with(vec![token, more], None);
    stage.completed(stage.sent("二"));
    play.until_states("completed completed");
}

/// 完了した後に、裏の処理が許可を尋ねる。
fn behind(play: &Play, log: &Log) {
    tell(play, log, "一");
    let stage = play.stage();
    let token = stage.sent("一");
    stage.named("n1");
    stage.completed(token);
    play.until_states("completed");
    stage.ask("q1", None);
    let id = waiting_approval(&play.place);
    play.runner.answer(A, id, true, None).unwrap();
}

/// 送らない場所を読む道具を、規則が許し、利用者も許す。
fn guarded(play: Play, halt: &Halt) {
    let (stage, token) = play.answering();
    for id in ["yes", "q1"] {
        stage.ask(id, Some(token));
        if id == "q1" {
            let approval = waiting_approval(&play.place);
            play.runner.answer(A, approval, true, None).unwrap();
        }
        assert_eq!(stage.did(), Did::Answered(id.into(), true));
        halt.log().add(&json!({ "allowed": id }));
        halt.at("allowed");
    }
    stage.completed(token);
    play.until_states("completed");
    play.finish();
}

/// 届いたか分からないものを送り直す。先に待っていたものより、先に届く。
fn resend(play: &Play, log: &Log) {
    tell(play, log, "一");
    let stage = play.stage();
    let token = stage.sent("一");
    tell(play, log, "二");
    stage.tell(exited(Some(token), false));
    play.until_states("unknown waiting");
    play.resolve(1, true);
    let stage = play.stage();
    for words in ["一", "二"] {
        let token = stage.sent(words);
        stage.began(token);
        stage.completed(token);
    }
    play.until_states("interrupted:decided completed completed");
}

/// 5時間の枠が戻る時刻。続けるのは、余裕を足したその後。
const RESET: i64 = T0 + HOUR / 2;

/// 5時間の枠は戻り、週の枠は `week`。
fn windows(at: i64, week: QuotaStatus) -> ProviderQuotaSnapshot {
    let one = |label: &str, status, resets_at_ms| QuotaWindow {
        status,
        resets_at_ms: Some(resets_at_ms),
        ..QuotaWindow::unknown(label, None)
    };
    ProviderQuotaSnapshot {
        provider: "puppet".into(),
        windows: vec![
            one("5h", QuotaStatus::Ok, at + 5 * HOUR),
            one("weekly", week, at + 50 * HOUR),
        ],
        observed_at_ms: at,
        source: "x".into(),
    }
}

/// 上限で終わり、解除の時刻に枠を読みに行き、「再開」を作って続ける。
fn limit(play: &Play, log: &Log, clock: &Clock) {
    let (stage, token) = begin(play, log);
    let snapshot = windows(T0, QuotaStatus::Unknown);
    let fresh = vec!["5h".into()];
    stage.tell(Signal::Quota { snapshot, fresh });
    let (until, message) = (Some(RESET), None);
    stage.broken(token, Break::Limit { until, message });
    play.until_states("interrupted:usage_limit waiting");
    play.puppet.quota_is(windows(RESET, QuotaStatus::Ok));
    clock.set(T0 + HOUR);
    let token = stage.sent("二\n\n[resume]");
    stage.began(token);
    stage.completed(token);
    play.until_states("interrupted:usage_limit completed");
}

/// 応答が終わるのを待ってから、計画した停止で止める。
fn leave(play: Play, log: &Log, halt: &Halt, limit: Duration) {
    let (stage, token) = begin(&play, log);
    stage.ask("q1", Some(token));
    waiting_approval(&play.place);
    std::thread::scope(|all| {
        let down = all.spawn(|| play.runner.wind_down(limit));
        std::thread::sleep(Duration::from_millis(100));
        halt.at("leaving");
        assert_eq!(stage.did(), Did::Interrupted);
        stage.broken(token, Break::Interrupted);
        assert_eq!(down.join().unwrap(), 0);
    });
    halt.at("left");
    play.runner.close();
    halt.at("over");
}

/// 使い終えたCLIを閉じる間に、次の入力が届く。
fn close(play: &Play, log: &Log) {
    tell(play, log, "一");
    let stage = play.stage();
    let token = stage.sent("一");
    stage.named("n1");
    stage.completed(token);
    play.until_states("completed");
    // 完了を保存した直後は、まだ応答中とみなされることがある
    while matches!(
        play.runner.close_link(A, request(1)).unwrap(),
        Err(NotClosed::Busy)
    ) {
        std::thread::sleep(Duration::from_millis(5));
    }
    tell(play, log, "二");
    let stage = play.stage();
    stage.completed(stage.sent("二"));
    play.until_states("completed completed");
}

/// 起動し直して、残ったものを終わりまで進める。
fn again(place: Place, halt: &Halt) {
    let at = T0 + HOUR;
    let quota = Some(windows(at, QuotaStatus::Ok));
    let play = play_halting(place, halt, &Clock::halting(at, halt), quota);
    answer_all(play.stages);
    play.place.until_limits_are_over();
    play.runner.close();
}

// ── 起動し直す ──

/// 起動し直した直後の状態。どの入力にも、すぐ答えるプロバイダで動かす。
struct Again {
    /// 利用者が何も決めないまま、落ち着いたときの状態。
    settled: String,
    place: Place,
}

/// 落とした後に起動し直し、落ち着くまで待つ。その後、利用者がすべて決めて、最後まで進める。
///
/// 「不明」は、`resend` なら送り直し、でなければ届いたものとする。
#[track_caller]
fn go_on(place: Place, at: i64, resend: bool) -> Again {
    after_the_kill(&place);
    let halt = Halt::never(&place);
    let quota = Some(windows(at, QuotaStatus::Ok));
    let play = play_halting(place, &halt, &Clock::new(at), quota);
    let Play {
        place,
        puppet: _puppet,
        stages,
        runner,
        ..
    } = play;
    answer_all(stages);
    place.until_limits_are_over();
    // 次の入力が間に合ったかは、落とす所によって決まらないので、最初のTurnだけを見る
    let settled = place.one(
        "SELECT (SELECT state || ifnull(':' || why, '') FROM turns WHERE number = 1)
         || ifnull(' / ' || (SELECT group_concat(DISTINCT reason) FROM thread_holds), '')
         || ifnull(' / ' || (SELECT group_concat(body || ':' || steer_state) FROM turn_inputs
                             WHERE steer_state NOTNULL), '')
         || ifnull(' / ' || (SELECT group_concat(state || ifnull(':' || handed, ''))
                             FROM approvals), '')
         || (SELECT iif(count(*) = 0, '', ' / 再開' || count(*)) FROM turn_inputs
             WHERE kind = 'resume')",
    );
    decide_all(&place, &runner, || resend);
    check(&place);
    assert_eq!(runner.failure(), None);
    runner.close();
    Again { settled, place }
}

/// 6つずつ並べて試す。
fn each<T: Sync>(cases: &[T], test: impl Fn(&T) + Sync) {
    let next = AtomicU32::new(0);
    std::thread::scope(|all| {
        for _ in 0..6 {
            all.spawn(|| {
                while let Some(case) = cases.get(next.fetch_add(1, Ordering::SeqCst) as usize) {
                    test(case);
                }
            });
        }
    });
}

/// 決めた所で落とし、起動し直した後の、最初のTurnの行き先を確かめる。
fn table(act: &str, cases: &[(&str, &str)]) {
    let wrong = Mutex::new(vec![]);
    each(cases, |(point, want)| {
        // 決めることがあるときだけ、送り直しと、届いたものとするのと、両方を試す
        let undecided = want.starts_with("unknown") || want.contains("差:unknown");
        for resend in [true, false].into_iter().take(1 + usize::from(undecided)) {
            let place = Place::new();
            assert!(crash_at(&place, act, point), "{act} {point} に着かない");
            let again = go_on(place, T0 + HOUR, resend);
            if again.settled != *want {
                let (got, all) = (&again.settled, again.place.picture());
                let one = format!("{act} {point}\n  ほしい: {want}\n  今: {got}\n{all}");
                wrong.lock().unwrap().push(one);
            }
        }
    });
    let wrong = wrong.into_inner().unwrap();
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// 入力から完了まで。送る前なら送り直し、受領の前なら「不明」、後なら中断
#[test]
fn acz_1_2_3_7_a_kill_on_the_way_of_an_answer() {
    table(
        "talk",
        &[
            ("save:talk", "completed"),
            ("prepare", "completed"),
            ("open:before", "completed"),
            ("open:after", "completed"),
            ("before_write", "unknown"),
            ("send:before", "unknown"),
            ("send:after", "unknown"),
            ("signal:began", "unknown"),
            ("saved:sent#2", "interrupted:server_crash"),
            ("signal:tool_call", "interrupted:server_crash"),
            ("asked", "interrupted:server_crash / withdrawn"),
            (
                "answer:before",
                "interrupted:server_crash / allowed:unknown",
            ),
            ("answer:after", "interrupted:server_crash / allowed:unknown"),
            ("signal:completed", "interrupted:server_crash / allowed:yes"),
            ("saved:completed", "completed / allowed:yes"),
        ],
    );
}

/// 止める途中。止めた会話は、起動し直しても続けない
#[test]
fn a_kill_on_the_way_of_a_stop() {
    table(
        "stop",
        &[
            (
                "saved:interrupted",
                "interrupted:stopped / stopped / withdrawn",
            ),
            (
                "interrupt:before",
                "interrupted:stopped / stopped / withdrawn",
            ),
            (
                "interrupt:after",
                "interrupted:stopped / stopped / withdrawn",
            ),
            ("answer:after", "interrupted:stopped / stopped / withdrawn"),
            ("signal:broken", "interrupted:stopped / stopped / withdrawn"),
        ],
    );
}

/// 上限の後。「再開」は、枠を読む間に落ちても、作った後に落ちても、一度だけ
#[test]
fn a_kill_after_a_limit() {
    table(
        "limit",
        &[
            ("signal:broken", "interrupted:server_crash"),
            ("saved:interrupted", "interrupted:usage_limit / 再開1"),
            ("quota", "interrupted:usage_limit / 再開1"),
            ("prepare#2", "interrupted:usage_limit / 再開1"),
            ("send:before#2", "interrupted:usage_limit / 再開1"),
            ("signal:began#2", "interrupted:usage_limit / 再開1"),
            ("saved:completed", "interrupted:usage_limit / 再開1"),
        ],
    );
}

/// 計画した停止の途中。止めたと保存した後なら「再開」で続け、前なら、ふつうに落ちたのと同じ
#[test]
fn a_kill_on_the_way_of_a_planned_stop() {
    const RESUMED: &str = "interrupted:planned_stop / withdrawn / 再開1";
    table(
        "wait",
        &[("leaving", "interrupted:server_crash / withdrawn")],
    );
    table(
        "leave",
        &[
            ("saved:interrupted", RESUMED),
            ("interrupt:before", RESUMED),
            ("interrupt:after", RESUMED),
            ("signal:broken", RESUMED),
            ("close:before", RESUMED),
            ("close:after", RESUMED),
            ("left", RESUMED),
            ("over", RESUMED),
        ],
    );
}

/// 閉じている途中。届いていた入力は、一度だけ送る
#[test]
fn a_kill_while_closing() {
    table(
        "close",
        &[
            ("close:before", "completed"),
            ("signal:exited", "completed"),
            ("close:after", "completed"),
        ],
    );
}

/// 完了したTurnに残った、裏の処理の許可も、落ちたら取り下げる。待っていたプロセスがないため
#[test]
fn a_kill_while_a_finished_turn_still_asks() {
    table(
        "behind",
        &[
            ("asked", "completed / withdrawn"),
            ("answer:before", "completed / allowed:unknown"),
            ("answer:after", "completed / allowed:unknown"),
        ],
    );
}

/// 差し込みの途中。書いたか分からないので「不明」になり、送り直さない
#[test]
fn acz_2_a_kill_on_the_way_of_a_steer() {
    table(
        "steer",
        &[
            ("steer:before", "interrupted:server_crash / 差:unknown"),
            ("steer:after", "interrupted:server_crash / 差:unknown"),
            ("signal:began#2", "interrupted:server_crash / 差:unknown"),
            ("signal:completed", "interrupted:server_crash / 差:read"),
        ],
    );
}

/// 送り直しの途中で落ちても、送り直したものが先、待っていたものが後の順は変わらない
#[test]
fn acz_2_a_resent_input_stays_first_after_a_kill() {
    let points = [
        "prepare#2",
        "open:after#2",
        "before_write#2",
        "send:before#2",
        "send:after#2",
        "signal:began",
        "saved:completed",
    ];
    each(&points, |point| {
        let place = Place::new();
        assert!(crash_at(&place, "resend", point), "{point} に着かない");
        let again = go_on(place, T0 + HOUR, true);
        let sent =
            "SELECT group_concat(body, '') FROM (SELECT body FROM turn_inputs AS i JOIN turns AS t
                    ON (t.thread_id, t.number) = (i.thread_id, i.turn) ORDER BY t.answer_order)";
        let sent = again.place.one(sent);
        assert!(
            sent.starts_with("一一") && sent.ends_with("一二"),
            "{point}: {sent}"
        );
    });
}

/// 持ち主が保存するたびに、その直前で落とす。`step` は、何回ごとに試すか。
fn between_saves(step: usize) {
    for act in [
        "talk", "stop", "steer", "behind", "limit", "resend", "leave", "close",
    ] {
        let all: Vec<u32> = (1..200).step_by(step).collect();
        let last = Mutex::new(u32::MAX);
        each(&all, |k| {
            if *k > *last.lock().unwrap() {
                return;
            }
            let place = Place::new();
            if crash_at(&place, act, &format!("save:talk#{k}")) {
                go_on(place, T0 + HOUR, k % 2 == 0);
            } else {
                let mut last = last.lock().unwrap();
                *last = (*last).min(*k);
            }
        });
        // 名前を変えたスレッドで、一度も落とせないまま通らないように
        assert!(last.into_inner().unwrap() > 10, "{act}");
    }
}

/// 保存と保存の間の、どこで落ちても決まりが守られる
#[test]
fn a_kill_between_some_saves() {
    between_saves(4);
}

#[test]
#[ignore = "1分ほどかかる。`a_kill_between_some_saves` の、間を空けない版"]
fn a_kill_between_any_two_saves() {
    between_saves(1);
}

/// 送らない場所を読む道具を許す前後の、どの保存で落としても、許していれば、値が残っている
#[test]
fn acz_24_a_kill_around_an_allowed_read_keeps_its_value() {
    let all: Vec<String> = (1..60).map(|k| format!("save:talk#{k}")).collect();
    let points = ["allowed", "allowed#2"].map(String::from).into_iter();
    let all: Vec<String> = points.chain(all).collect();
    let reached = Mutex::new((0, 0));
    each(&all, |point| {
        let place = Place::new();
        if !crash_at(&place, "guarded", point) {
            return;
        }
        let allowed = Log::of(&place).all("allowed").len();
        if allowed > 0 {
            assert_eq!(place.one(GUARDED), "1", "{point}");
            assert_eq!(place.one(NOT_TO_CODEX), "deny", "{point}");
        }
        let mut reached = reached.lock().unwrap();
        reached.0 += 1;
        reached.1 += usize::from(allowed > 0);
    });
    let (all, allowed) = reached.into_inner().unwrap();
    assert!(all >= 20 && allowed >= 2, "{all} {allowed}");
}

/// 起動し直しの途中で、もう一度落とす。後始末は何度でもやり直せ、残ったプロセスは止まる
#[test]
fn acz_7_a_kill_on_the_way_of_starting_again() {
    let mut cases = vec![];
    for (act, first) in [
        ("talk", "send:after"),
        ("talk", "asked"),
        ("stop", "interrupt:after"),
        ("steer", "steer:after"),
        // 「再開」を作る前と後
        ("limit", "quota"),
        ("limit", "prepare#2"),
        ("leave", "interrupt:after"),
        ("leave", "over"),
    ] {
        // 鍵を取って開くところから、後始末を保存して、探す係が動き出すまで
        let main = (1..=5).map(|k| format!("save:main#{k}"));
        let look = (1..=3).map(|k| format!("save:look#{k}"));
        cases.extend(main.chain(look).map(|second| (act, first, second)));
    }
    each(&cases, |(act, first, second)| {
        let place = Place::new();
        assert!(crash_at(&place, act, first), "{act} {first} に着かない");
        // 待っているものがなければ、探す係は、3回も保存しない
        let reached = crash_at(&place, "again", second);
        assert!(
            reached || second.starts_with("save:look"),
            "{second} に着かない"
        );
        let again = go_on(place, T0 + 2 * HOUR, true);
        let resumed = again.settled.contains("再開1");
        let want = ["limit", "leave"].contains(act);
        assert_eq!(resumed, want, "{act} {first} {second}: {}", again.settled);
    });
}

/// 10分のうちに二度落ちたら、利用者が確かめるまで、どの会話も始めない
#[test]
fn two_kills_in_a_row_wait_for_the_person() {
    let place = Place::new();
    assert!(crash_at(&place, "talk", "asked"));
    // 始め直したことを保存した後で落とす
    assert!(crash_at(&place, "again", "prepare"));
    let again = go_on(place, T0 + HOUR + 60_000, true);
    assert_eq!(
        again.settled,
        "interrupted:server_crash / recovery / withdrawn"
    );
}

// ── 本物の子プロセス ──

/// `what` は、一度目に開いたときの場面。二度目からは、どの入力にもすぐ答える。
fn cli_script(kind: Kind, what: &str) -> Script {
    let me = std::env::current_exe().unwrap();
    let script = kind
        .begin(Script::new().with(json!({ "do": "launch", "n": 1 })))
        .with(text("途中"));
    let script = match what {
        "tool" | "stop" => script
            .with(json!({ "do": "ask", "command": "body" }))
            .with(json!({ "do": "run", "argv": [me, "--exact", "body"] })),
        // 台本が読んでから、完了する
        "steer" => script.then("await_input").then("ack").then("complete"),
        "end" => script
            .with(json!({ "do": "wait", "file": "go" }))
            .with(text("最後の文章"))
            .then("complete"),
        other => panic!("知らない場面: {other}"),
    };
    let script = script.then("hold").with(json!({ "do": "launch", "n": 2 }));
    (0..3).fold(script, |script, _| kind.begin(script).then("complete"))
}

/// 本物の接続と、偽のCLIで始める。
fn start_cli(kind: Kind, what: &str, place: &Place, halt: &Halt, at: i64) -> (Runner, Records) {
    let (mut env, records) = cli_script(kind, what).write(place.dir.path());
    env.push((halt::BODY.into(), place.dir.path().to_str().unwrap().into()));
    let scene = Plain::new(open_as(kind.name(), place, env));
    let mut setup = Setup::new(kind.name(), kind.connector(), scene);
    setup.clock = Some(Clock::halting(at, halt));
    halting(&mut setup, halt, false);
    (setup.start(place).0, records)
}

fn with_cli(kind: Kind, what: &str, place: Place, halt: &Halt) {
    let (runner, _) = start_cli(kind, what, &place, halt, T0);
    let log = halt.log();
    let told = |words: &str| log.add(&json!({ "said": words, "talk": "1" }));
    say(&runner, A, "一");
    told("一");
    place.until("SELECT count(received_at) FROM turns", "1");
    say(&runner, A, "二");
    told("二");
    match what {
        // 許可された道具が、CLIの子プロセスとして動いているところまで
        "tool" => {
            let id = waiting_approval(&place);
            runner.answer(A, id, true, None).unwrap();
            while log.all("ran").is_empty() {
                std::thread::sleep(Duration::from_millis(5));
            }
            halt.at("running");
        }
        "stop" => {
            waiting_approval(&place);
            let stopped = runner.stop(A, Stopper::User, request(1));
            stopped.unwrap().unwrap();
        }
        "steer" => {
            let content = Content {
                body: Some("差".into()),
                ..Content::default()
            };
            let input = TurnInput::text("差");
            let steered = runner.steer(A, Source::User, content, input, request(1));
            steered.unwrap().unwrap();
            told("差");
        }
        _ => std::fs::write(place.dir.path().join("go"), "").unwrap(),
    }
    // 落とす所には、待っている間に着く
    std::thread::sleep(2 * LIMIT);
}

/// 落とした後、CLIも、CLIが動かした道具も残らないことを見てから、起動し直して、最後まで進める。
#[track_caller]
fn crash_cli(kind: Kind, what: &str, point: &str, want: &str) {
    let case = format!("{}/{what}", kind.name());
    let place = Place::new();
    assert!(crash_at(&place, &case, point), "{case} {point} に着かない");
    let log = Log::of(&place);
    let end = Instant::now() + LIMIT;
    while !all_ended(&log) {
        assert!(Instant::now() < end, "{case} {point}\n{:#?}", log.read());
        std::thread::sleep(Duration::from_millis(5));
    }
    let ran = log.all("ran").len();
    assert_eq!(ran, usize::from(point == "running"), "{case} {point}");

    let halt = Halt::never(&place);
    let (runner, records) = start_cli(kind, what, &place, &halt, T0 + HOUR);
    place.assert_nothing_is_stuck();
    let first = "SELECT state || ifnull(':' || why, '') FROM turns WHERE number = 1";
    assert_eq!(place.one(first), want, "{case} {point}");
    decide_all(&place, &runner, || false);
    check(&place);
    // CLIの側で見た、届いた回数と、動いた道具
    let stdin: String = records.of("stdin").iter().map(Value::to_string).collect();
    for word in ["一", "二", "差"] {
        assert!(stdin.matches(word).count() <= 1, "{case} {point} {word}");
    }
    assert_eq!(log.all("ran").len(), ran, "道具が、もう一度動いた");
    runner.close();
}

const CRASHED: &str = "interrupted:server_crash";

/// ACZ-10。実行係だけを強制終了しても、CLIも、CLIが動かした道具も残らない。起動し直すと、一度だけ続ける
#[test]
fn acz_10_a_killed_runner_leaves_no_cli_and_no_tool() {
    let points = [
        ("send:before", "unknown"),
        ("send:after", "unknown"),
        ("asked", CRASHED),
        ("answer:before", CRASHED),
        ("running", CRASHED),
    ];
    let all = ALL.map(|kind| points.map(|point| (kind, point)));
    each(all.as_flattened(), |(kind, (point, want))| {
        crash_cli(*kind, "tool", point, want);
    });
}

/// 停止、差し込み、完了の前後。どのプロバイダでも、行き先は同じ
#[test]
fn each_provider_is_killed_around_the_end_of_an_answer() {
    const STOPPED: &str = "interrupted:stopped";
    let points = [
        ("stop", "interrupt:before", STOPPED),
        ("stop", "interrupt:after", STOPPED),
        ("stop", "signal:broken", STOPPED),
        ("steer", "steer:before", CRASHED),
        ("steer", "steer:after", CRASHED),
        ("steer", "signal:completed", CRASHED),
        ("steer", "saved:completed", "completed"),
        ("end", "signal:completed", CRASHED),
        ("end", "saved:completed", "completed"),
    ];
    let all = ALL.map(|kind| points.map(|point| (kind, point)));
    let all: Vec<_> = all.as_flattened().iter().collect();
    // agyには、差し込みの口がない
    let all: Vec<_> = all
        .into_iter()
        .filter(|(kind, (what, ..))| (*kind, *what) != (Kind::Agy, "steer"))
        .collect();
    each(&all, |(kind, (what, point, want))| {
        crash_cli(*kind, what, point, want);
    });
}
