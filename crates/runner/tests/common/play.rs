//! 操り人形の接続で動かす、一つの場面。

use std::sync::Arc;
use std::sync::mpsc::Receiver;

use acz_provider_traits::ProviderQuotaSnapshot;
use acz_provider_traits::link::{How, Item, Signal, Token};
use acz_rules::{Hold, InputId, ReleasedBy, ResolveTarget, Stopper};
use acz_runner::Runner;

use super::halt::Halt;
use super::puppet::{Did, Puppet, Stage, puppet};
use super::watched::{TALK, Watched};
use super::*;

pub const EVENTS: &str = "SELECT group_concat(turn || kind || ifnull(':' || trim(text), ''), ' ')
                      FROM (SELECT * FROM events ORDER BY seq)";
pub const HOLDS: &str = "SELECT group_concat(reason) FROM thread_holds";
pub const NOTICES: &str =
    "SELECT group_concat(kind) FROM (SELECT * FROM notifications ORDER BY id)";

pub struct Play {
    pub puppet: Puppet,
    pub stages: Receiver<Stage>,
    pub runner: Runner,
    pub seen: Seen,
    // `place` が持つフォルダは、DBを開いている実行係より後に捨てる
    pub place: Place,
}

pub fn play_with(change: impl FnOnce(&mut Setup)) -> Play {
    play_in(Place::new(), change)
}

pub fn play_in(place: Place, change: impl FnOnce(&mut Setup)) -> Play {
    play_as(place, |_| {}, change)
}

/// `ready` で、実行係を始める前に、接続の答え方を決める。始めた後に決めると、先に読まれることがある。
fn play_as(place: Place, ready: impl FnOnce(&Puppet), change: impl FnOnce(&mut Setup)) -> Play {
    let (puppet, stages) = puppet();
    ready(&puppet);
    let scene = Plain::new(open_as("puppet", &place, vec![]));
    let mut setup = Setup::new("puppet", Arc::new(puppet.clone()), scene);
    change(&mut setup);
    let (runner, seen) = setup.start(&place);
    Play {
        place,
        puppet,
        stages,
        runner,
        seen,
    }
}

pub fn play() -> Play {
    play_with(|_| {})
}

impl Play {
    #[track_caller]
    pub fn stage(&self) -> Stage {
        let got = self.stages.recv_timeout(LIMIT);
        got.unwrap_or_else(|_| panic!("接続が開かない\n{}", self.place.picture()))
    }

    /// 最初の入力を送り、受領まで進める。
    #[track_caller]
    pub fn answering(&self) -> (Stage, Token) {
        say(&self.runner, A, "一");
        let stage = self.stage();
        let token = stage.sent("一");
        stage.named("n1");
        stage.began(token);
        self.until_states("sent");
        self.place
            .until("SELECT count(received_at) FROM turns", "1");
        (stage, token)
    }

    #[track_caller]
    pub fn until_states(&self, want: &str) {
        self.place.until(&states(A), want);
    }

    /// 利用者が、不明のTurnを決める。
    #[track_caller]
    pub fn resolve(&self, turn: u64, resend: bool) {
        let target = ResolveTarget::Turn(TurnNo(turn));
        let op = Op::Resolve { target, resend };
        let done = self.runner.save(|w| w.turn(A, |_| op, &With::default()));
        done.unwrap().unwrap();
    }

    #[track_caller]
    pub fn finish(self) -> Place {
        self.place.assert_nothing_is_stuck();
        assert_eq!(self.runner.failure(), None);
        self.runner.close();
        self.place.assert_no_rescue();
        let ended = "SELECT run_ended_at IS NOT NULL FROM meta";
        assert_eq!(self.place.one(ended), "1", "落ちずに終えた");
        self.place
    }
}

/// 試験が進める時計。
#[derive(Clone)]
pub struct Clock(Arc<std::sync::atomic::AtomicU64>, Option<Halt>);

impl Clock {
    pub fn new(at: i64) -> Self {
        Self(Arc::new(at.cast_unsigned().into()), None)
    }

    /// 保存のたびに読まれるので、そこで待たせられる。保存と保存の間を、もれなく試せる。
    pub fn halting(at: i64, halt: &Halt) -> Self {
        Self(Self::new(at).0, Some(halt.clone()))
    }

    /// 同じ時刻の、待たせない写し。
    pub fn quiet(&self) -> Self {
        Self(self.0.clone(), None)
    }

    pub fn set(&self, at: i64) {
        let at = at.cast_unsigned();
        self.0.store(at, std::sync::atomic::Ordering::SeqCst);
    }
}

impl acz_store::Source for Clock {
    fn now_ms(&mut self) -> u64 {
        if let Some(halt) = &self.1 {
            halt.at_save();
        }
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn random(&mut self) -> Result<[u8; 10], acz_store::IdError> {
        acz_store::Source::random(&mut acz_store::SystemSource)
    }
}

/// 接続を記録で包み、決めた所で待たせられる場面。どのプロセスからでも、同じデータで始められる。
///
/// `quota` は、枠を読みに来たときの答え。なければ、読む手段がない。
pub fn play_halting(
    place: Place,
    halt: &Halt,
    clock: &Clock,
    quota: Option<ProviderQuotaSnapshot>,
) -> Play {
    let ready = |puppet: &Puppet| {
        if let Some(quota) = quota {
            puppet.quota_is(quota);
        }
    };
    play_as(place, ready, |setup| {
        setup.clock = Some(clock.clone());
        halting(setup, halt, true);
    })
}

/// 外から渡す口のすべてで、待たせられるようにする。`bodies` は [`Watched`] のとおり。
pub fn halting(setup: &mut Setup, halt: &Halt, bodies: bool) {
    for connector in setup.connectors.values_mut() {
        *connector = Arc::new(Watched::new(connector.clone(), halt, bodies));
    }
    let here = halt.clone();
    setup.scene.prepare = Box::new(move |turn, mut open| {
        here.at("prepare");
        let talk = (TALK.to_string(), turn.thread.0.to_string());
        let old = open.env.iter().map(|(n, v)| (n.into(), v.into()));
        open.env = EnvVars::new(old.chain([talk]).collect());
        Ok(open)
    });
    let here = halt.clone();
    setup.scene.before_write = Box::new(move || {
        here.at("before_write");
        Ok(())
    });
    let here = halt.clone();
    setup.on_news = Box::new(move |news| match news {
        News::Asked { .. } => here.at("asked"),
        News::Changed { items, .. } => {
            let turns = items.iter().filter(|i| i.reference.contains("#turn="));
            for state in turns.filter_map(|i| i.state.as_deref()) {
                here.at(&format!("saved:{state}"));
            }
        }
        _ => {}
    });
}

/// 開いた接続のすべてで、送られた入力に、すぐ最後まで答える。
pub fn answer_all(stages: Receiver<Stage>) {
    std::thread::spawn(move || {
        for stage in stages {
            std::thread::spawn(move || answer_one(&stage));
        }
    });
}

fn answer_one(stage: &Stage) {
    // 実行係が止まった後は、合図を渡す先がない
    let tell = |signal| drop(stage.signals.send(signal));
    while let Some(did) = stage.next() {
        let Did::Sent(token, _) = did else { continue };
        let native_id = match &stage.how {
            How::New => format!("auto-{:x}", token.0),
            How::Resume { native_id } | How::Fork { native_id, .. } => native_id.clone(),
        };
        let (model, effort) = (None, None);
        tell(Signal::Opened {
            native_id,
            model,
            effort,
        });
        tell(Signal::Began { token });
        tell(Signal::Output {
            of: Some(token),
            late: false,
            item: Item::Text(format!("返事{:x} ", token.0)),
        });
        tell(Signal::Completed {
            read: vec![token],
            unread: vec![],
            point: None,
            doubt: None,
        });
    }
}

/// 利用者が、残ったものをすべて決め、止めている理由を外し、どの会話も動かなくなるまで進める。「不明」の
/// ものは、`resend` が真なら送り直し、でなければ届いたものとする。
#[track_caller]
pub fn decide_all(place: &Place, runner: &Runner, mut resend: impl FnMut() -> bool) {
    loop {
        place.until_limits_are_over();
        if !decide_once(place, runner, &mut resend) {
            let going = "SELECT count(*) FROM turns WHERE state IN ('waiting', 'sent')";
            return place.until(going, "0");
        }
    }
}

/// 今あるものだけを決める。何もなければ偽。
#[track_caller]
pub fn decide_once(place: &Place, runner: &Runner, resend: &mut dyn FnMut() -> bool) -> bool {
    const LEFT: &str = "SELECT ifnull(group_concat(x, ' '), '') FROM (
        SELECT CAST(thread_id AS INTEGER) || '/' || number || '/' AS x FROM turns
            WHERE state = 'unknown'
        UNION ALL SELECT CAST(thread_id AS INTEGER) || '/' || turn || '/' || id FROM turn_inputs
            WHERE steer_state = 'unknown'
        UNION ALL SELECT CAST(h.thread_id AS INTEGER) || '//' || h.reason FROM thread_holds AS h
            JOIN threads AS t ON t.id = h.thread_id
            WHERE t.archived_at IS NULL AND h.reason <> 'usage_limit')";
    let left = place.one(LEFT);
    for one in left.split(' ').filter(|one| !one.is_empty()) {
        let [who, turn, what] = one.split('/').collect::<Vec<_>>()[..] else {
            panic!("{one}")
        };
        let who = ThreadId(who.parse().unwrap());
        let op = match turn.parse().map(TurnNo) {
            Ok(no) => {
                let target = match what {
                    "" => ResolveTarget::Turn(no),
                    id => {
                        let id = InputId(id.parse::<Ulid>().unwrap().number());
                        ResolveTarget::Steer(no, id)
                    }
                };
                // 片付けた会話では、送り直せない
                let gone = "SELECT count(*) FROM threads WHERE archived_at NOTNULL AND id = ";
                let gone = place.one(&format!("{gone}printf('%026d', {})", who.0));
                let resend = resend() && gone == "0";
                Op::Resolve { target, resend }
            }
            Err(_) => {
                let hold = match what {
                    "recovery" => Hold::Recovery,
                    "stopped" => Hold::Stopped(Stopper::User),
                    "cannot_start" => Hold::CannotStart,
                    other => panic!("起きないはずの理由: {other}\n{}", place.picture()),
                };
                let by = ReleasedBy::User;
                Op::Release { hold, by }
            }
        };
        let done = runner.save(|w| w.turn(who, |_| op, &With::default()));
        match done.unwrap() {
            // 先に、ほかで決まった
            Ok(_) | Err(acz_store::TurnError::Refused(..)) => {}
            Err(error) => panic!("{one}: {error:?}\n{}", place.picture()),
        }
    }
    !left.is_empty()
}

/// 道具が、Codexに送れない場所の中を読むとする判断。番号が `yes` で始まれば許し、`no` で始まれば断り、ほかは利用者に
/// 尋ねる。問い合わせのない道具も、その場所を読む。
pub struct Guarding;

/// 開いた、送らない場所
pub const GUARDED: &str =
    "SELECT count(*) FROM given_items WHERE section = 'place' AND how = 'opened'";
/// Turn 1の値が、Codexに送れないか
pub const NOT_TO_CODEX: &str =
    "SELECT ifnull(max(ai ->> '$.except.codex'), 'allow') FROM turns WHERE number = 1";

fn guarded_place() -> acz_store::Opens {
    acz_store::Opens::Places(vec![acz_store::GuardedPlace {
        path: "C:/fictional/closed".into(),
        ai: r#"{"all":"allow","except":{"codex":"deny"}}"#.parse().unwrap(),
    }])
}

impl acz_runner::Gate for Guarding {
    fn rule(&self, _: ThreadId, ask: &acz_provider_traits::link::Ask) -> acz_runner::Ruling {
        match ask.id.0.as_str() {
            id if id.starts_with("yes") => acz_runner::Ruling::Allow,
            id if id.starts_with("no") => acz_runner::Ruling::Deny {
                reason: "決まり".into(),
            },
            _ => acz_runner::Ruling::AskPerson {
                kind: acz_store::ApprovalKind::Run,
                reasons: vec!["読む".into()],
            },
        }
    }

    fn judge(
        &self,
        who: ThreadId,
        ask: &acz_provider_traits::link::Ask,
    ) -> (
        acz_runner::Ruling,
        acz_store::Opens,
        Option<acz_runner::Starts>,
    ) {
        (self.rule(who, ask), guarded_place(), None)
    }

    fn unasked(
        &self,
        _: ThreadId,
        _: &acz_provider_traits::link::ToolAct,
        _: &serde_json::Value,
    ) -> acz_store::Opens {
        guarded_place()
    }
}
