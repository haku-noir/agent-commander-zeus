//! 操作と、プロバイダの振る舞いと、落とす所を無作為に並べ、落として起動し直すことを繰り返す。
//!
//! 失敗したら、並びをJSONで出し、短く縮めたものも出す。同じ並びは、次のように流す（種の数でもよい）。
//!
//! ```sh
//! ACZ_TEST_STORM='<JSONか種>' cargo test -p acz-runner --test storm -- --ignored --exact replay
//! ```
//!
//! スレッドの進み方までは決まらないので、一度で落ちなければ、繰り返す。`ACZ_TEST_STORM_KEEP` にフォルダを渡すと、
//! 失敗したときのDBと記録を、そこに残す。

mod common;

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use acz_provider_traits::TurnInput;
use acz_rules::{MessageOp, Op, Source, Stopper, ThreadId};
use acz_runner::{Request, Runner};
use acz_store::{Content, Operation, Redacted, Secrets, Ulid, Wish, With, Writer};
use serde_json::{Value, json};

use common::actor::{ACTS, Actor, STEERS};
use common::check::{after_the_kill, check, resumable};
use common::halt::{self, Halt, Log, crash_at};
use common::play::{Clock, decide_all, halting};
use common::*;

const T0: i64 = 1_900_000_000_000;
const MINUTE: i64 = 60_000;
const TALKS: u64 = 3;
/// 落とす所。同じ名前の何回目かは、別に決める。
const POINTS: [&str; 39] = [
    "prepare",
    "before_write",
    "open:before",
    "open:after",
    "send:before",
    "send:after",
    "steer:before",
    "steer:after",
    "answer:before",
    "answer:after",
    "interrupt:before",
    "interrupt:after",
    "close:before",
    "close:after",
    "quota",
    "asked",
    "leaving",
    "left",
    "redact:done",
    "saved:waiting",
    "saved:sent",
    "saved:completed",
    "saved:interrupted",
    "saved:unknown",
    "signal:opened",
    "signal:began",
    "signal:self_began",
    "signal:text",
    "signal:tool_call",
    "signal:output",
    "signal:ask",
    "signal:steer",
    "signal:completed",
    "signal:broken",
    "signal:exited",
    "signal:other",
    "save:talk",
    "save:look",
    "save:main",
];

/// 行えたことを残す操作。
const DONE: [&str; 3] = ["stopped", "erased", "redacted"];

// ── 並びを作る ──

/// 種から決まる数の列（splitmix64）。
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % sides as u64) as usize
    }

    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.roll(of.len())]
    }
}

fn plan(seed: u64) -> Value {
    let mut dice = Dice(seed);
    let (mut n, mut at) = (0, T0);
    let rounds: Vec<Value> = (0..1 + dice.roll(4))
        .map(|_| {
            // 10分のうちに続けて落ちることも、上限が解けるほど空くこともある
            at += [1, 40, 200][dice.roll(3)] * MINUTE;
            let steps: Vec<Value> = (0..3 + dice.roll(14))
                .map(|_| {
                    n += 1;
                    let (talk, half) = (1 + dice.roll(TALKS as usize), dice.roll(2) == 0);
                    match dice.roll(48) {
                        0..14 => json!(["say", talk, n]),
                        14..20 => json!(["steer", talk, n]),
                        20..24 => json!(["stop", talk, n]),
                        24..30 => json!(["answer", half]),
                        30..35 => json!(["finish", talk]),
                        35..37 => json!(["close", talk, n]),
                        37..39 => json!(["tick", 20 + 35 * dice.roll(3)]),
                        39..41 => json!(["decide", half]),
                        41 => json!(["redact", 1 + dice.roll(n), n]),
                        42 => match half {
                            true => json!(["erase", talk, n]),
                            false => json!(["archive", talk]),
                        },
                        43..46 => json!(["nap", 5 + dice.roll(120)]),
                        _ => json!(["quiet"]),
                    }
                })
                .collect();
            let mut acts = |of: &[&str]| -> Value {
                let each = (1..=TALKS).map(|talk| {
                    let some: Vec<_> = (0..dice.roll(6)).map(|_| dice.pick(of)).collect();
                    (talk.to_string(), json!(some))
                });
                Value::Object(each.collect())
            };
            let (acts, steers) = (acts(&ACTS), acts(&STEERS));
            let leave = (dice.roll(4) == 0).then(|| 60 * dice.roll(4));
            let mut round = json!({ "at": at, "steps": steps, "acts": acts, "steers": steers,
                                    "leave": leave });
            let halt = match dice.roll(10) {
                0..3 => format!("save:talk#{}", 1 + dice.roll(50)),
                3 => format!("save:look#{}", 1 + dice.roll(20)),
                4 => format!("save:main#{}", 1 + dice.roll(20)),
                _ => {
                    let point = dice.pick(&POINTS);
                    n += 3;
                    aim(&mut round, point, 1 + dice.roll(TALKS as usize), n);
                    format!("{point}#{}", [1, 1, 1, 2, 3][dice.roll(5)])
                }
            };
            round["halt"] = json!(halt);
            round
        })
        .collect();
    json!({ "seed": seed, "rounds": rounds })
}

/// 落とす所に着きやすいように、そこへ向かう操作と振る舞いを、終わりに足す。
fn aim(round: &mut Value, point: &str, talk: usize, n: usize) {
    let (act, steer, last) = match point {
        "steer:before" | "steer:after" => ("hold", "read", json!(["steer", talk, n])),
        "signal:steer" => ("hold", "refuse", json!(["steer", talk, n])),
        "interrupt:before" | "interrupt:after" => ("hold", "read", json!(["stop", talk, n])),
        "asked" | "answer:before" | "answer:after" | "signal:tool_call" | "signal:ask"
        | "signal:output" => ("ask", "read", json!(["answer", true])),
        "signal:self_began" => ("behind", "read", json!(["quiet"])),
        "saved:unknown" => ("unclear", "read", json!(["quiet"])),
        "signal:broken" => ("fail", "read", json!(["quiet"])),
        "quota" => ("limit_vague", "read", json!(["tick", 90])),
        "redact:done" => ("quick", "read", json!(["redact", n - 1, n])),
        "leaving" | "left" => {
            round["leave"] = json!(60);
            ("hold", "read", json!(["finish", talk]))
        }
        _ => ("quick", "read", json!(["quiet"])),
    };
    let key = talk.to_string();
    let first = |all: &mut Value, one: &str| all.as_array_mut().unwrap().insert(0, json!(one));
    first(&mut round["acts"][&key], act);
    first(&mut round["steers"][&key], steer);
    let steps = round["steps"].as_array_mut().unwrap();
    // 前の回で止まっていても、始められるようにする
    steps.insert(0, json!(["decide", true]));
    steps.insert(1, json!(["say", talk, n - 1]));
    steps.insert(2, json!(["nap", 80]));
    steps.insert(3, last);
    steps.push(json!(["quiet"]));
}

// ── 一つの回 ──

fn id(n: u64) -> Ulid {
    Ulid::from_number(1 << 100 | u128::from(n))
}

fn request(n: u64, name: &str) -> Request {
    Request {
        id: id(n),
        name: name.into(),
        caller: "wmh:actor/1".into(),
        input: json!({ "n": n }),
    }
}

/// `n` 番目の入力。二語目が、消すかもしれない秘密。
fn words(n: u64) -> String {
    format!("x{n} {}", secret(n))
}

fn secret(n: u64) -> String {
    format!("架空の秘密の{n:06}番")
}

struct Round {
    runner: Runner,
    actor: Actor,
    clock: Clock,
    halt: Halt,
    // `place` が持つフォルダは、DBを開いている実行係より後に捨てる
    place: Place,
}

impl Round {
    fn start(place: Place, halt: Halt, at: i64) -> Self {
        let actor = Actor::new(halt.log(), at);
        let clock = Clock::halting(at, &halt);
        let scene = Plain::new(open_as("actor", &place, vec![]));
        let mut setup = Setup::new("actor", std::sync::Arc::new(actor.clone()), scene);
        setup.clock = Some(clock.clone());
        // 閉じることも、停止に応じないことも、短い間に起きるようにする
        setup.waits.unused = Duration::from_millis(150);
        setup.waits.stop = Duration::from_millis(200);
        halting(&mut setup, &halt, true);
        let runner = setup.start(&place).0;
        Self {
            place,
            runner,
            actor,
            clock,
            halt,
        }
    }

    /// 操作IDの付いた頼み。返事の前に落ちたら、次に始めたときに、同じ操作IDで送り直す。
    fn ask(&self, what: &str, talk: u64, n: u64) {
        let log = self.halt.log();
        let said = words(n);
        let talk_name = talk.to_string();
        log.add(&json!({ "asking": said, "how": what, "talk": talk_name, "n": n }));
        let who = ThreadId(talk.into());
        let content = Content {
            body: Some(said.clone()),
            ..Content::default()
        };
        let took = match what {
            "say" => {
                let input = Some(content);
                let with = With {
                    input,
                    ..With::default()
                };
                let input = json!({ "n": n });
                let operation = Operation {
                    id: id(n),
                    name: "say",
                    caller: "wmh:actor/1",
                    input: &input,
                };
                let arrive = |new: &mut acz_store::Fresh<'_, '_>| Op::Arrive {
                    input: new.input(Source::User),
                    duplicate: false,
                };
                let save = |w: &mut Writer| w.turn_once(&operation, who, arrive, &with);
                self.runner.save(save).unwrap().is_ok()
            }
            _ => {
                let input = TurnInput::text(said.clone());
                let asked = request(n, "steer");
                let steered = self.runner.steer(who, Source::User, content, input, asked);
                steered.unwrap().is_ok()
            }
        };
        // 片付けた会話では、断られる
        let done = match took {
            true => json!({ "said": said, "talk": talk_name, "n": n }),
            false => json!({ "refused": n }),
        };
        log.add(&done);
    }

    fn redact(&self, target: u64, n: u64) {
        let log = self.halt.log();
        log.add(&json!({ "redacting": target, "n": n }));
        let wish = Wish {
            op: id(n),
            secrets: Secrets::new([secret(target)]).unwrap(),
            reason: None,
            by: Some("wmh:actor/1".into()),
            continues: None,
            accept_unreachable: false,
            shown: None,
            attachments: vec![],
        };
        let done = self.runner.save(|w| w.redact(wish)).unwrap().unwrap();
        if let Redacted::Done(erased) = &done {
            assert!(erased.left.is_empty(), "{erased:?}");
        }
        log.add(&json!({ "redacted": target, "n": n }));
        self.halt.at("redact:done");
    }

    /// 前の回で返事のなかった頼みを、送り直す。
    fn ask_again(&self) {
        let all = self.halt.log().read();
        let answered = |n: &Value, kinds: &[&str]| {
            let mut all = all.iter();
            all.any(|one| one["n"] == *n && kinds.iter().any(|k| one.get(k).is_some()))
        };
        for one in &all {
            let n = &one["n"];
            let refused = all.iter().any(|other| other["refused"] == *n);
            if let (Some(how), false) = (one["how"].as_str(), refused || answered(n, &["said"])) {
                let talk = one["talk"].as_str().unwrap().parse().unwrap();
                self.ask(how, talk, n.as_u64().unwrap());
            }
            if let (Some(target), false) = (one["redacting"].as_u64(), answered(n, &["redacted"])) {
                self.redact(target, n.as_u64().unwrap());
            }
        }
    }

    fn step(&self, step: &Value) {
        let number = |at: usize| step[at].as_u64().unwrap();
        let who = || ThreadId(number(1).into());
        let (runner, log) = (&self.runner, self.halt.log());
        match step[0].as_str().unwrap() {
            how @ ("say" | "steer") => self.ask(how, number(1), number(2)),
            "stop" => {
                let stop = request(number(2), "stop");
                if runner.stop(who(), Stopper::User, stop).unwrap().is_ok() {
                    let talk = number(1).to_string();
                    let (turns, resumes) = resumable(&self.place, &talk);
                    log.add(&json!({ "stopped": talk, "turns": turns, "resumes": resumes }));
                }
            }
            "answer" => {
                let first = "SELECT ifnull(min(id || '/' || CAST(thread_id AS INTEGER)), '')
                             FROM approvals WHERE state = 'waiting'";
                if let Some((id, who)) = self.place.one(first).split_once('/') {
                    let who = ThreadId(who.parse().unwrap());
                    let allow = step[1] == true;
                    runner
                        .answer(who, id.parse().unwrap(), allow, None)
                        .unwrap();
                }
            }
            "finish" => self.actor.finish(&number(1).to_string()),
            "close" => drop(
                runner
                    .close_link(who(), request(number(2), "close"))
                    .unwrap(),
            ),
            "tick" => {
                let now = acz_store::Source::now_ms(&mut self.clock.clone().quiet());
                let now = now.cast_signed() + step[1].as_i64().unwrap() * MINUTE;
                self.actor.set_time(now);
                self.clock.set(now);
            }
            "decide" => self.decide(step[1] == true),
            "archive" => {
                let thread = who();
                let remove = |_: &mut acz_store::Fresh<'_, '_>| MessageOp::Remove { thread };
                // 応答中なら断られる
                let _ = runner
                    .save(|w| w.message(remove, &With::default()))
                    .unwrap();
            }
            "erase" => {
                let input = json!({});
                let operation = Operation {
                    id: id(number(2)),
                    name: "erase_talk",
                    caller: "wmh:actor/1",
                    input: &input,
                };
                let erase = |w: &mut Writer| w.erase_talk(&operation, who(), None, false);
                if runner.save(erase).unwrap().is_ok() {
                    log.add(&json!({ "erased": number(1).to_string() }));
                }
            }
            "redact" => self.redact(number(1), number(2)),
            "nap" => std::thread::sleep(Duration::from_millis(number(1))),
            // 閉じるほどの間、何もしない
            "quiet" => std::thread::sleep(Duration::from_millis(300)),
            other => panic!("知らない操作: {other}"),
        }
    }

    /// 今ある「不明」と、止めている理由だけを決める。
    fn decide(&self, resend: bool) {
        common::play::decide_once(&self.place, &self.runner, &mut || resend);
    }
}

/// 落とすために、子プロセスとして動かす。
#[test]
fn child() {
    halt::child(|round, place, halt| {
        let round: Value = serde_json::from_str(round).unwrap();
        let now = Round::start(place, halt, round["at"].as_i64().unwrap());
        for (of, to) in [("acts", &now.actor.acts), ("steers", &now.actor.steers)] {
            for (talk, all) in round[of].as_object().unwrap() {
                let all = all.as_array().unwrap().iter();
                let all = all.map(|one| one.as_str().unwrap().to_string()).collect();
                to.lock().unwrap().insert(talk.clone(), all);
            }
        }
        now.ask_again();
        for step in round["steps"].as_array().unwrap() {
            now.step(step);
        }
        if let Some(wait) = round["leave"].as_u64() {
            std::thread::scope(|all| {
                all.spawn(|| now.runner.wind_down(Duration::from_millis(wait)));
                std::thread::sleep(Duration::from_millis(30));
                now.halt.at("leaving");
            });
            now.halt.at("left");
        }
        assert_eq!(now.runner.failure(), None);
        // 半分は、落とさずに終える
        if round["leave"].is_null() {
            now.halt.log().add(&json!({ "halted": "end" }));
            loop {
                std::thread::park();
            }
        }
        now.runner.close();
    });
}

/// CLIの代わりに残るプロセス。
#[test]
fn body() {
    halt::body();
}

// ── 流して、確かめる ──

/// 失敗したら、DBと記録を残す。
struct Keep(std::path::PathBuf);

impl Drop for Keep {
    fn drop(&mut self) {
        let Some(to) = std::env::var_os("ACZ_TEST_STORM_KEEP") else {
            return;
        };
        if std::thread::panicking() {
            let to = Path::new(&to).join(self.0.file_name().unwrap());
            std::fs::create_dir_all(&to).unwrap();
            for from in [self.0.clone(), self.0.join("cosmos/main/sky")] {
                for file in std::fs::read_dir(from).unwrap().flatten() {
                    let _ = std::fs::copy(file.path(), to.join(file.file_name()));
                }
            }
        }
    }
}

/// 着いた落とす所と、行えた操作を返す。
fn storm(plan: &Value) -> Vec<String> {
    let home = Place::new();
    let _keep = Keep(home.dir.path().into());
    let place = Place::at(home.dir.path());
    let mut at = T0;
    let (mut halts, mut seen) = (vec![], 0);
    for round in plan["rounds"].as_array().unwrap() {
        at = round["at"].as_i64().unwrap();
        crash_at(&place, &round.to_string(), round["halt"].as_str().unwrap());
        // 終わりまで進んでから落とすまでの間に、別のスレッドが着くこともある
        let halted = Log::of(&place).all("halted");
        if let Some(one) = halted.get(seen) {
            halts.push(one["halted"].as_str().unwrap().into());
        }
        seen = halted.len();
        after_the_kill(&place);
    }
    let halt = Halt::never(&place);
    // 上限も、続けて落ちたとみなす間も、過ぎた後
    let last = Round::start(place, halt, at + 6000 * MINUTE);
    last.ask_again();
    let mut dice = Dice(plan["seed"].as_u64().unwrap());
    decide_all(&last.place, &last.runner, || dice.roll(2) == 0);
    assert_eq!(last.runner.failure(), None);
    let Round { place, runner, .. } = last;
    runner.close();
    check(&place);
    for one in Log::of(&place).all("redacted") {
        let secrets = Secrets::new([secret(one["redacted"].as_u64().unwrap())]).unwrap();
        let look = place.writer().redactor().look(&secrets).unwrap();
        let left = (look.total, look.elsewhere.len(), look.unread.len());
        assert_eq!(left, (0, 0, 0), "消した秘密が戻っている: {one} {look:?}");
    }
    // 断られることの多い操作が、行われないまま通らないように、数える
    for done in DONE {
        let count = Log::of(&place).all(done).len();
        halts.extend(vec![done.to_string(); count]);
    }
    halts
}

fn try_storm(plan: &Value) -> Result<Vec<String>, String> {
    catch_unwind(AssertUnwindSafe(|| storm(plan))).map_err(|why| {
        let text = why.downcast_ref::<String>().cloned();
        text.or(why.downcast_ref::<&str>().map(ToString::to_string))
            .unwrap_or_default()
    })
}

/// 失敗する並びを、回か操作を一つずつ除いて縮める。
fn shorter(plan: &Value) -> Value {
    let end = Instant::now() + Duration::from_secs(30);
    let mut best = plan.clone();
    let fails = |plan: &Value| (0..2).any(|_| try_storm(plan).is_err());
    'again: loop {
        let rounds = best["rounds"].as_array().unwrap().len();
        for round in (0..rounds).rev() {
            let steps = best["rounds"][round]["steps"].as_array().unwrap().len();
            for step in std::iter::once(None).chain((0..steps).rev().map(Some)) {
                if Instant::now() > end {
                    return best;
                }
                let mut less = best.clone();
                match step {
                    None => drop(less["rounds"].as_array_mut().unwrap().remove(round)),
                    Some(step) => {
                        let steps = less["rounds"][round]["steps"].as_array_mut();
                        steps.unwrap().remove(step);
                    }
                }
                if fails(&less) {
                    best = less;
                    continue 'again;
                }
            }
        }
        return best;
    }
}

/// `time` の間、種を替えて流す。返すのは、流した数と、着いた落とす所の数。
fn many(first: u64, time: Duration, side_by_side: usize) -> (u64, BTreeMap<String, u64>) {
    let (seed, reached) = (AtomicU64::new(first), Mutex::new(BTreeMap::new()));
    let (end, failed) = (Instant::now() + time, Mutex::new(None));
    std::thread::scope(|all| {
        for _ in 0..side_by_side {
            all.spawn(|| {
                while Instant::now() < end && failed.lock().unwrap().is_none() {
                    let plan = plan(seed.fetch_add(1, Ordering::SeqCst));
                    match try_storm(&plan) {
                        Ok(halts) => {
                            let mut reached = reached.lock().unwrap();
                            for halt in halts {
                                let name = halt.split('#').next().unwrap().to_string();
                                *reached.entry(name).or_default() += 1;
                            }
                        }
                        Err(why) => *failed.lock().unwrap() = Some((plan, why)),
                    }
                }
            });
        }
    });
    if let Some((plan, why)) = failed.into_inner().unwrap() {
        let short = shorter(&plan);
        panic!("{why}\n\n並び:\n{plan}\n\n縮めた並び:\n{short}");
    }
    let done = seed.load(Ordering::SeqCst) - first;
    (done, reached.into_inner().unwrap())
}

#[test]
fn a_storm_of_kills_breaks_nothing() {
    let (done, reached) = many(1, Duration::from_secs(40), 6);
    println!("{done} 回 {reached:?}");
    assert!(!reached.is_empty());
}

/// 長い版。`ACZ_TEST_STORM_SECONDS` の間流し、どの落とす所にも着いたことを確かめる。
#[test]
#[ignore = "長い。初めは10分"]
fn a_long_storm_reaches_every_point() {
    let number = |name: &str| std::env::var(name).ok()?.parse().ok();
    let seconds = number("ACZ_TEST_STORM_SECONDS").unwrap_or(600);
    let first = number("ACZ_TEST_STORM_FIRST").unwrap_or(1_000_000);
    let (done, reached) = many(first, Duration::from_secs(seconds), 8);
    println!("{done} 回 {reached:#?}");
    let never: Vec<_> = POINTS
        .iter()
        .chain(&DONE)
        .filter(|p| !reached.contains_key(**p))
        .collect();
    assert!(never.is_empty(), "一度も着いていない: {never:?}");
}

#[test]
#[ignore = "失敗した並びを、もう一度流す"]
fn replay() {
    let given = std::env::var("ACZ_TEST_STORM").expect("ACZ_TEST_STORM に、並びか種を渡す");
    let plan = match given.parse() {
        Ok(seed) => plan(seed),
        Err(_) => serde_json::from_str(&given).unwrap(),
    };
    println!("{plan:#}\n着いた所: {:?}", storm(&plan));
}
