//! 落とす試験。実行係を子プロセスで動かし、決めた所で強制終了し、起動し直して、決まりが守られることを見る。
//!
//! 落とす所の名前は `common/halt.rs`、`common/watched.rs`、`play::halting` にある。確かめる決まりは
//! `common/check.rs`。

mod common;

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use acz_fake_provider::harness::{Records, Script};
use acz_provider_traits::TurnInput;
use acz_provider_traits::link::{Break, Signal, Token};
use acz_rules::{Hold, InputId, Op, ReleasedBy, ResolveTarget, Source, Stopper, TurnNo};
use acz_runner::{Request, Runner, Steered};
use acz_store::{Content, Ulid, With};
use serde_json::{Value, json};

use common::check::{after_the_kill, check};
use common::cli::{ALL, Kind, text};
use common::halt::{self, Halt, Log, crash_at};
use common::play::*;
use common::puppet::{Did, Stage};
use common::watched::all_ended;
use common::*;

const T0: i64 = 1_900_000_000_000;
const HOUR: i64 = 3_600_000;

/// 落とすために、子プロセスとして動かす。
#[test]
fn child() {
    halt::child(|act, place, halt| {
        if let Some(kind) = ALL.into_iter().find(|kind| kind.name() == act) {
            return with_cli(kind, place, &halt);
        }
        if act == "again" {
            return again(place, &halt);
        }
        let play = play_halting(place, &halt, T0);
        let log = Log::of(&play.place);
        match act {
            "talk" => talk(&play, &log),
            "stop" => stop(&play, &log),
            "steer" => steer(&play, &log),
            "behind" => behind(&play, &log),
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
    log.add(&json!({ "said": words, "talk": A.0 as u64 }));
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
    log.add(&json!({ "said": "差", "talk": 1 }));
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

/// 起動し直して、残ったものを終わりまで進める。
fn again(place: Place, halt: &Halt) {
    let play = play_halting(place, halt, T0 + HOUR);
    answer_all(play.stages);
    play.place.assert_nothing_is_stuck();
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
    let Play {
        place,
        puppet: _puppet,
        stages,
        runner,
        ..
    } = play_halting(place, &halt, at);
    answer_all(stages);
    place.assert_nothing_is_stuck();
    // 次の入力が間に合ったかは、落とす所によって決まらないので、最初のTurnだけを見る
    let settled = place.one(
        "SELECT (SELECT state || ifnull(':' || why, '') FROM turns WHERE number = 1)
         || ifnull(' / ' || (SELECT group_concat(DISTINCT reason) FROM thread_holds), '')
         || ifnull(' / ' || (SELECT group_concat(body || ':' || steer_state) FROM turn_inputs
                             WHERE steer_state NOTNULL), '')
         || ifnull(' / ' || (SELECT group_concat(state || ifnull(':' || handed, ''))
                             FROM approvals), '')",
    );
    let act = |op: Op| {
        let done = runner.save(|w| w.turn(A, |_| op, &With::default()));
        done.unwrap().unwrap();
    };
    let unknown = place.one("SELECT ifnull(max(number), 0) FROM turns WHERE state = 'unknown'");
    if unknown != "0" {
        let target = ResolveTarget::Turn(TurnNo(unknown.parse().unwrap()));
        act(Op::Resolve { target, resend });
    }
    let steer =
        "SELECT ifnull(max(turn || '/' || id), '') FROM turn_inputs WHERE steer_state = 'unknown'";
    if let Some((turn, id)) = place.one(steer).split_once('/') {
        let id = InputId(id.parse::<Ulid>().unwrap().number());
        let target = ResolveTarget::Steer(TurnNo(turn.parse().unwrap()), id);
        act(Op::Resolve { target, resend });
    }
    let holds = "SELECT ifnull(group_concat(reason), '') FROM thread_holds
                 WHERE thread_id = printf('%026d', 1)";
    for (name, hold) in [
        ("recovery", Hold::Recovery),
        ("stopped", Hold::Stopped(Stopper::User)),
    ] {
        if place.one(holds).contains(name) {
            let by = ReleasedBy::User;
            act(Op::Release { hold, by });
        }
    }
    place.until(holds, "");
    place.until(
        "SELECT count(*) FROM turns WHERE state IN ('waiting', 'sent', 'unknown')",
        "0",
    );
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

/// 持ち主が保存するたびに、その直前で落とす。`step` は、何回ごとに試すか。
fn between_saves(step: usize) {
    for act in ["talk", "stop", "steer", "behind"] {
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

/// 起動し直しの途中で、もう一度落とす。後始末は何度でもやり直せ、残ったプロセスは止まる
#[test]
fn acz_7_a_kill_on_the_way_of_starting_again() {
    let mut cases = vec![];
    for (act, first) in [
        ("talk", "send:after"),
        ("talk", "asked"),
        ("stop", "interrupt:after"),
        ("steer", "steer:after"),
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
        go_on(place, T0 + 2 * HOUR, true);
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

fn cli_script(kind: Kind) -> Script {
    let me = std::env::current_exe().unwrap();
    let script = kind
        .begin(Script::new().with(json!({ "do": "launch", "n": 1 })))
        .with(text("途中"))
        .with(json!({ "do": "ask", "command": "body" }))
        .with(json!({ "do": "run", "argv": [me, "--exact", "body"] }))
        .then("hold")
        .with(json!({ "do": "launch", "n": 2 }));
    let script = kind.begin(script).with(text("続き")).then("complete");
    kind.begin(script).then("complete")
}

/// 本物の接続と、偽のCLIで始める。
fn start_cli(kind: Kind, place: &Place, halt: &Halt, at: i64) -> (Runner, Records) {
    let (mut env, records) = cli_script(kind).write(place.dir.path());
    env.push((halt::BODY.into(), place.dir.path().to_str().unwrap().into()));
    let scene = Plain::new(open_as(kind.name(), place, env));
    let mut setup = Setup::new(kind.name(), kind.connector(), scene);
    setup.clock = Some(Clock::halting(at, halt));
    halting(&mut setup, halt, false);
    (setup.start(place).0, records)
}

/// 許可された道具が、CLIの子プロセスとして動いているところまで進める。
fn with_cli(kind: Kind, place: Place, halt: &Halt) {
    let (runner, _) = start_cli(kind, &place, halt, T0);
    let log = halt.log();
    say(&runner, A, "一");
    log.add(&json!({ "said": "一", "talk": 1 }));
    place.until("SELECT count(received_at) FROM turns", "1");
    say(&runner, A, "二");
    log.add(&json!({ "said": "二", "talk": 1 }));
    let id = waiting_approval(&place);
    runner.answer(A, id, true, None).unwrap();
    while log.all("ran").is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    halt.at("running");
}

/// ACZ-10。実行係だけを強制終了しても、CLIも、CLIが動かした道具も残らない。起動し直すと、一度だけ続ける
#[test]
fn acz_10_a_killed_runner_leaves_no_cli_and_no_tool() {
    let points = [
        "send:before",
        "send:after",
        "asked",
        "answer:before",
        "running",
    ];
    let all = ALL.map(|kind| points.map(|point| (kind, point)));
    each(all.as_flattened(), |(kind, point)| {
        let place = Place::new();
        assert!(crash_at(&place, kind.name(), point), "{kind:?} {point}");
        let log = Log::of(&place);
        let end = Instant::now() + Duration::from_secs(10);
        while !all_ended(&log) {
            assert!(Instant::now() < end, "{kind:?} {point}\n{:#?}", log.read());
            std::thread::sleep(Duration::from_millis(5));
        }
        let ran = log.all("ran").len();
        assert_eq!(ran, usize::from(*point == "running"), "{kind:?} {point}");

        let halt = Halt::never(&place);
        let (runner, records) = start_cli(*kind, &place, &halt, T0 + HOUR);
        let first = "SELECT state || ifnull(':' || why, '') FROM turns WHERE number = 1";
        match point.starts_with("send") {
            true => {
                place.until(first, "unknown");
                let (target, resend) = (ResolveTarget::Turn(TurnNo(1)), false);
                let decide = Op::Resolve { target, resend };
                let done = runner.save(|w| w.turn(A, |_| decide, &With::default()));
                done.unwrap().unwrap();
            }
            false => place.until(first, "interrupted:server_crash"),
        }
        let left = "SELECT count(*) FROM turns WHERE state IN ('waiting', 'sent')";
        place.until(left, "0");
        check(&place);
        // CLIの側で見た、届いた回数と、動いた道具
        let stdin: String = records.of("stdin").iter().map(Value::to_string).collect();
        assert!(stdin.matches("一").count() <= 1, "{kind:?} {point}");
        assert_eq!(log.all("ran").len(), ran, "道具が、もう一度動いた");
        runner.close();
    });
}
