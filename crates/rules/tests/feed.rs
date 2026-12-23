//! 届ける知らせの試験（ACZ-30、48）。

use std::collections::{BTreeMap, BTreeSet};

use acz_rules::*;
use proptest::prelude::*;

const A: ThreadId = ThreadId(1);
const B: ThreadId = ThreadId(2);
const C: ThreadId = ThreadId(3);
const D: ThreadId = ThreadId(4);
const USER: Operator = Operator::Actor(ActorId(100));
const Q: Target = Target::Question(7);
const NEWS: About = About::Ruling;

fn seat(thread: ThreadId, actor: u128) -> Attachment {
    Attachment {
        thread,
        actor: Some(ActorId(actor)),
        current: true,
        gone: false,
        started_by: None,
        continued_by: None,
    }
}

/// A、B、Cに、同じ番号の担当が付いている。
fn seats() -> Vec<Attachment> {
    vec![seat(A, 1), seat(B, 2), seat(C, 3)]
}

/// Aの仕事を、Dが続けた。担当は `actor`。
fn continued(actor: u128) -> Vec<Attachment> {
    let mut seats = seats();
    seats[0].current = false;
    seats[0].continued_by = Some(D);
    seats.push(seat(D, actor));
    seats
}

fn on(threads: &[ThreadId]) -> Listeners {
    Listeners::Awaited(threads.to_vec())
}

fn of(actor: u128) -> Listeners {
    Listeners::Actors(vec![ActorId(actor)])
}

fn ruling(op: u128, what: Ruled, by: Operator) -> Ruling {
    let op = OpId(op);
    Ruling { op, what, by }
}

fn answered(op: u128) -> Ruling {
    ruling(op, Ruled::Answered, USER)
}

fn subject(target: Target, listeners: Listeners, rulings: &[Ruling]) -> Subject {
    let history = History::Read(rulings.to_vec());
    Subject {
        target,
        listeners,
        history,
    }
}

fn key(op: u128, thread: ThreadId, about: About) -> DeliveredKey {
    DeliveredKey {
        op: OpId(op),
        target: Q,
        to: Recipient::Thread(thread),
        about,
    }
}

fn threads(feed: &Feed) -> Vec<(ThreadId, u128, About)> {
    let row = |d: &Delivery| match d.key.to {
        Recipient::Thread(thread) => (thread, d.key.op.0, d.key.about),
        Recipient::User => panic!("利用者に示すものが、届けるものに入った"),
    };
    feed.deliver.iter().map(row).collect()
}

/// 利用者にだけ示すもの。
fn shown(feed: &Feed) -> Vec<(u128, About)> {
    let row = |d: &Delivery| {
        assert_eq!(d.key.to, Recipient::User);
        (d.key.op.0, d.key.about)
    };
    feed.user_only.iter().map(row).collect()
}

/// 変化に出た操作。
fn changed(target: Target, ops: &[u128]) -> Vec<(Target, OpId)> {
    ops.iter().map(|op| (target, OpId(*op))).collect()
}

/// 控えから戻った相手を読み直す。
fn resync(subject: &Subject, seats: &[Attachment], keys: &[DeliveredKey]) -> Feed {
    to_deliver(std::slice::from_ref(subject), Look::Resync, seats, keys)
}

#[test]
fn interest_follows_the_contract_tables() {
    use Interest as I;
    let table = [
        (Product::Wmh, "question", "answer", I::Ruling),
        (Product::Wmh, "question", "state", I::Ruling),
        (Product::Wmh, "report", "acceptance", I::Ruling),
        (Product::Wmh, "goal", "state", I::Ruling),
        (Product::Wmh, "goal", "assessment", I::Nothing),
        // Taskの状態は、報告の受入と別に出る。二重に届けない
        (Product::Wmh, "task", "state", I::Nothing),
        (Product::Wmh, "question", "created", I::Nothing),
        (Product::Wmh, "doc", "visibility", I::Value),
        (Product::Wmh, "doc", "redacted", I::Redacted),
        (Product::Wmh, "artifact", "lost", I::Lost),
        (Product::Kbp, "proposal", "state", I::Ruling),
        (Product::Kbp, "knowledge", "visibility", I::Value),
        (Product::Kbp, "entry", "redacted", I::Redacted),
        // 知らない種類は、読み直す合図
        (Product::Wmh, "question", "something_new", I::Reread),
        (Product::Kbp, "proposal", "something_new", I::Reread),
    ];
    for (product, kind, change, expected) in table {
        assert_eq!(interest(product, kind, change), expected, "{kind} {change}");
    }
    let known = [
        "version",
        "edited",
        "run",
        "assignment",
        "rights",
        "link",
        "integration",
        "replaced",
    ];
    for change in known {
        assert_eq!(interest(Product::Wmh, "task", change), I::Nothing);
    }
}

#[test]
fn acz_48_each_ruling_reaches_its_listeners() {
    let table = [
        (Q, on(&[A]), Ruled::Answered, vec![A]),
        (Target::Report(1), on(&[A, B]), Ruled::Returned, vec![A, B]),
        (Target::Goal(1), of(3), Ruled::GoalJudged, vec![C]),
        (Target::Proposal(1), of(3), Ruled::ProposalRejected, vec![C]),
    ];
    for (target, listeners, what, expected) in table {
        let subjects = [subject(target, listeners, &[ruling(1, what, USER)])];
        let ops = changed(target, &[1]);
        let feed = to_deliver(&subjects, Look::Changes(&ops), &seats(), &[]);
        let got: Vec<_> = threads(&feed).iter().map(|t| t.0).collect();
        assert_eq!(got, expected, "{what:?}");
        assert!(feed.deliver.iter().all(|d| d.what == Some(what)));
    }
    let reasons = [
        Ruled::Returned,
        Ruled::AcceptanceUndone,
        Ruled::ProposalRejected,
    ];
    assert!(reasons.iter().all(|r| r.needs_reason()));
    assert!(!Ruled::Accepted.needs_reason());
}

#[test]
fn own_changes_are_not_delivered_back() {
    let by = |actor| Operator::Actor(ActorId(actor));
    let one = |by| subject(Q, on(&[A, B]), &[ruling(1, Ruled::Accepted, by)]);
    assert_eq!(threads(&resync(&one(by(1)), &seats(), &[])), [(B, 1, NEWS)]);
    // 担当のないThreadは、Threadで見分ける
    let mut plain = seats();
    plain[0].actor = None;
    let own = one(Operator::Thread(A));
    assert_eq!(threads(&resync(&own, &plain, &[])), [(B, 1, NEWS)]);
    // 替えて続けた後も、前の担当が行ったことは除く
    let to_a = subject(Q, on(&[A]), &[ruling(1, Ruled::Accepted, by(1))]);
    let mut replaced = continued(40);
    assert_eq!(resync(&to_a, &replaced, &[]), Feed::default());
    // その担当が、今は別の仕事をしていれば、除かない
    replaced.push(seat(ThreadId(5), 1));
    assert_eq!(threads(&resync(&to_a, &replaced, &[])), [(D, 1, NEWS)]);
    // 続きをしているThreadが今の担当として行ったことは、いつでも除く
    let own = subject(Q, on(&[A]), &[ruling(1, Ruled::Accepted, by(40))]);
    assert_eq!(resync(&own, &replaced, &[]), Feed::default());
}

#[test]
fn acz_48_undone_proxy_record_also_reaches_the_recorder() {
    let recorder = Operator::Actor(ActorId(2));
    let undone = Ruled::ProxyUndone {
        recorded_by: recorder,
    };
    let accepted = ruling(1, Ruled::ProposalAccepted, recorder);
    let one = subject(Q, on(&[A]), &[accepted, ruling(2, undone, USER)]);
    // 採用と取り消しは、別の操作IDで、別の知らせになる
    let feed = resync(&one, &seats(), &[]);
    assert_eq!(threads(&feed), [(A, 1, NEWS), (A, 2, NEWS), (B, 2, NEWS)]);
    // 採用だけを届けてあれば、取り消しだけを届ける
    let feed = resync(&one, &seats(), &[key(1, A, NEWS)]);
    assert_eq!(threads(&feed), [(A, 2, NEWS), (B, 2, NEWS)]);
}

/// 続けても、担当を替えても、届け先は続きをするThread。前に届けたものは、届けたものとして数える。
#[test]
fn acz_30_48_continued_work_gets_only_what_was_not_delivered() {
    let rulings = [answered(1), answered(2)];
    let ops = changed(Q, &[1, 2]);
    for actor in [1, 40] {
        let seats = continued(actor);
        for look in [Look::Resync, Look::Changes(&ops)] {
            // 記録のThreadを移してあっても、移す前でも同じ
            for thread in [A, D] {
                let one = [subject(Q, on(&[thread]), &rulings)];
                let feed = to_deliver(&one, look, &seats, &[key(1, A, NEWS)]);
                assert_eq!(
                    threads(&feed),
                    [(D, 2, NEWS)],
                    "{actor} {look:?} {thread:?}"
                );
                // 別の仕事に届けた分は数えない
                let feed = to_deliver(&one, look, &seats, &[key(1, B, NEWS)]);
                assert_eq!(threads(&feed), [(D, 1, NEWS), (D, 2, NEWS)]);
            }
        }
    }
}

/// AからB、BからCへと続いた。続け方が混ざっていても、つながりだけで分かる。
#[test]
fn acz_30_chain_of_replacement_and_move_counts_as_one_work() {
    let link = |thread, actor, current, next| Attachment {
        current,
        continued_by: next,
        ..seat(thread, actor)
    };
    let seats = [
        link(A, 1, false, Some(B)),
        link(B, 2, false, Some(C)),
        link(C, 2, true, None),
    ];
    for thread in [A, B, C] {
        let one = subject(Q, on(&[thread]), &[answered(1)]);
        for told in [A, B, C] {
            assert_eq!(resync(&one, &seats, &[key(1, told, NEWS)]), Feed::default());
        }
        assert_eq!(threads(&resync(&one, &seats, &[])), [(C, 1, NEWS)]);
    }
}

/// 空いた担当を、別の仕事に使った。前の仕事の判断は、そこへ届かない。
#[test]
fn acz_48_reused_actor_is_another_work() {
    // 1番の担当は、AからDへ引き継がれた後、別の仕事のThread 5にいる
    let mut seats = continued(40);
    let other = ThreadId(5);
    seats.push(seat(other, 1));
    let recorded = subject(Q, on(&[A]), &[answered(1)]);
    // 記録がなければ、担当の今のThread。前の仕事で届けた分は、もう届けない
    let by_actor = subject(Q, of(1), &[answered(1)]);
    for reversed in [false, true] {
        if reversed {
            seats.reverse();
        }
        assert_eq!(threads(&resync(&recorded, &seats, &[])), [(D, 1, NEWS)]);
        assert_eq!(threads(&resync(&by_actor, &seats, &[])), [(other, 1, NEWS)]);
        let told = [key(1, A, NEWS)];
        assert_eq!(resync(&by_actor, &seats, &told), Feed::default());
        // 別の仕事で届けたことは、記録のある仕事には数えない
        let feed = resync(&recorded, &seats, &[key(1, other, NEWS)]);
        assert_eq!(threads(&feed), [(D, 1, NEWS)]);
    }
    // 担当の今のThreadがなければ、前にいたThreadから推し量らず、利用者に示す
    let replaced = continued(40);
    assert_eq!(shown(&resync(&by_actor, &replaced, &[])), [(1, NEWS)]);
}

#[test]
fn acz_48_nobody_left_is_shown_to_the_user_once() {
    let mut seats = continued(40);
    seats[3].gone = true;
    let one = subject(Q, on(&[A]), &[answered(1), answered(2)]);
    // 前のThreadに届け済みのものを、利用者へまとめて出さない
    let told = key(1, A, NEWS);
    let feed = resync(&one, &seats, &[told]);
    assert_eq!((threads(&feed), shown(&feed)), (vec![], vec![(2, NEWS)]));
    let keys = [told, feed.user_only[0].key];
    assert_eq!(resync(&one, &seats, &keys), Feed::default());
    // つながりの記録が輪になっていても止まる
    seats[3].continued_by = Some(A);
    assert_eq!(shown(&resync(&one, &seats, &[])), [(1, NEWS), (2, NEWS)]);
}

#[test]
fn acz_30_changes_deliver_only_the_listed_operations() {
    let one = [subject(Q, on(&[A]), &[answered(1), answered(2)])];
    let ops = changed(Q, &[2]);
    let feed = to_deliver(&one, Look::Changes(&ops), &seats(), &[]);
    assert_eq!(threads(&feed), [(A, 2, NEWS)]);
}

#[test]
fn acz_30_vanished_answer_is_told_once() {
    let mut one = subject(Q, on(&[A]), &[]);
    let mut keys = vec![key(1, A, NEWS)];
    for history in [History::Gone, History::Read(vec![])] {
        one.history = history;
        // ふつうの変化では、消えたとは言わない
        let feed = to_deliver(&[one.clone()], Look::Changes(&[]), &seats(), &keys);
        assert_eq!(feed, Feed::default());
        assert_eq!(
            threads(&resync(&one, &seats(), &keys)),
            [(A, 1, About::Vanished)]
        );
        // 続きをしているThreadには、まだ知らせていないときだけ知らせる
        let moved = continued(40);
        assert_eq!(
            threads(&resync(&one, &moved, &keys)),
            [(D, 1, About::Vanished)]
        );
        keys.push(key(1, A, About::Vanished));
        assert_eq!(resync(&one, &seats(), &keys), Feed::default());
        assert_eq!(resync(&one, &moved, &keys), Feed::default());
        keys.pop();
    }
    // 答え直されたら、新しい操作IDで届く
    keys.push(key(1, A, About::Vanished));
    one.history = History::Read(vec![answered(2)]);
    assert_eq!(threads(&resync(&one, &seats(), &keys)), [(A, 2, NEWS)]);
}

/// 履歴を取れなかったら、位置を進めず、「消えた」とも言わない。
#[test]
fn acz_48_missing_history_is_read_again() {
    let full = subject(Q, on(&[A]), &[answered(1)]);
    let ops = changed(Q, &[1]);
    let looks = [Look::Changes(&ops), Look::Resync];
    let mut lost = full.clone();
    lost.history = History::Unavailable;
    for look in looks {
        let feed = to_deliver(&[lost.clone()], look, &seats(), &[key(1, A, NEWS)]);
        assert_eq!((&feed.deliver[..], &feed.retry[..]), (&[][..], &[Q][..]));
        assert!(!feed.may_advance());
    }
    // 変化に出た操作が、まだ履歴にない。対象そのものを渡し忘れたときも同じ
    let stale = subject(Q, on(&[A]), &[]);
    for subjects in [vec![stale], vec![]] {
        let feed = to_deliver(&subjects, looks[0], &seats(), &[]);
        assert_eq!(feed.retry, [Q]);
    }
    // 取れた分は届け、鍵があるので、取り直しても二度届かない
    let report = Target::Report(1);
    lost.target = report;
    let both = [full.clone(), lost];
    let ops = [ops.clone(), changed(report, &[2])].concat();
    let feed = to_deliver(&both, Look::Changes(&ops), &seats(), &[]);
    assert_eq!(
        (threads(&feed), feed.retry),
        (vec![(A, 1, NEWS)], vec![report])
    );
    // 対象がないと確かめたか、届けないものだと分かれば、先へ進める
    let mut gone = full;
    gone.history = History::Gone;
    let other = subject(Q, on(&[A]), &[ruling(1, Ruled::Other, USER)]);
    for one in [gone, other] {
        let feed = to_deliver(&[one], looks[0], &seats(), &[]);
        assert_eq!(feed, Feed::default());
        assert!(feed.may_advance());
    }
}

// ── どの順で変化と復元が来ても ──

/// 相手の製品。更新番号は、控えから戻すと使い回されることにする（守りが鍵だけで足りるかを見る）。
#[derive(Clone, Default)]
struct Partner {
    log: Vec<(usize, Ruling)>,
    era: u32,
}

#[derive(Clone, Debug)]
enum Step {
    Rule(usize, u8, u8),
    Backup,
    Restore(usize),
    /// 変化を読む。`saved` が偽なら、保存する前に落ちた。`missing` の対象の履歴は取れない。
    Poll {
        saved: bool,
        missing: Option<usize>,
    },
    /// 仕事を続ける。担当は `Who` で選ぶ。`moved` なら、待っている対象の記録も移す。
    Continue {
        work: usize,
        who: Who,
        moved: bool,
    },
    /// 関係のない仕事を始める。
    Start(Who),
    Remove(usize),
}

#[derive(Clone, Copy, Debug)]
enum Who {
    Same,
    New,
    /// 今は使われていない担当。
    Free(usize),
}

fn who() -> impl Strategy<Value = Who> {
    prop_oneof![
        Just(Who::Same),
        Just(Who::New),
        any::<usize>().prop_map(Who::Free)
    ]
}

fn step() -> impl Strategy<Value = Step> {
    let poll = (
        prop::bool::weighted(0.7),
        proptest::option::weighted(0.3, 0..4usize),
    );
    prop_oneof![
        8 => (0..4usize, any::<u8>(), any::<u8>()).prop_map(|(t, w, b)| Step::Rule(t, w, b)),
        1 => Just(Step::Backup),
        1 => any::<usize>().prop_map(Step::Restore),
        5 => poll.prop_map(|(saved, missing)| Step::Poll { saved, missing }),
        4 => (0..3usize, who(), any::<bool>())
            .prop_map(|(work, who, moved)| Step::Continue { work, who, moved }),
        1 => who().prop_map(Step::Start),
        1 => (0..3usize).prop_map(Step::Remove),
    ]
}

/// 三つ目だけは、待っている対象の記録がなく、担当3で届け先を決める。
const TARGETS: [Target; 4] = [
    Target::Question(1),
    Target::Report(1),
    Target::Goal(1),
    Target::Proposal(1),
];

fn what(pick: u8, actors: u128) -> Ruled {
    let recorded_by = Operator::Actor(ActorId(1 + u128::from(pick / 8) % actors));
    let all = [
        Ruled::Answered,
        Ruled::Concluded,
        Ruled::Returned,
        Ruled::Accepted,
        Ruled::GoalJudged,
        Ruled::Other,
        Ruled::ProxyUndone { recorded_by },
        Ruled::AcceptanceUndone,
    ];
    all[usize::from(pick % 8)]
}

struct World {
    partner: Partner,
    backups: Vec<Partner>,
    seats: Vec<Attachment>,
    /// Threadごとの、仕事の番号。規則のつながりとは別に数える。
    work: BTreeMap<ThreadId, usize>,
    awaited: [Vec<ThreadId>; 4],
    actors: u128,
    /// 読んだ所まで。世代と、件数。
    position: (u32, usize),
    keys: BTreeSet<DeliveredKey>,
    ops: u128,
}

impl World {
    fn new() -> Self {
        World {
            partner: Partner::default(),
            backups: vec![Partner::default()],
            seats: seats(),
            work: [(A, 0), (B, 1), (C, 2)].into(),
            awaited: [vec![A], vec![A, B], vec![], vec![B]],
            actors: 3,
            position: (0, 0),
            keys: BTreeSet::new(),
            ops: 0,
        }
    }

    fn subjects(&self, missing: Option<usize>) -> Vec<Subject> {
        let one = |t: usize| {
            let log = self.partner.log.iter().filter(|(at, _)| *at == t);
            let rulings: Vec<_> = log.map(|(_, r)| *r).collect();
            let listeners = if t == 2 { of(3) } else { on(&self.awaited[t]) };
            let mut subject = subject(TARGETS[t], listeners, &rulings);
            if missing == Some(t) {
                subject.history = History::Unavailable;
            }
            subject
        };
        (0..4).map(one).collect()
    }

    /// 仕事を今しているThread。
    fn head(&self, work: usize) -> &Attachment {
        let mut mine = self.seats.iter().filter(|s| self.work[&s.thread] == work);
        mine.find(|s| s.continued_by.is_none()).unwrap()
    }

    fn at_work(&self, actor: u128) -> Option<&Attachment> {
        let mut seats = self.seats.iter();
        seats.find(|s| s.actor == Some(ActorId(actor)) && s.current && !s.gone)
    }

    fn actor_of(&self, thread: ThreadId) -> Option<ActorId> {
        let mut seats = self.seats.iter();
        seats.find(|s| s.thread == thread).unwrap().actor
    }

    fn poll(&mut self, saved: bool, missing: Option<usize>) {
        let keys: Vec<_> = self.keys.iter().copied().collect();
        let (era, from) = self.position;
        let new = self.partner.log.iter().skip(from);
        let new: Vec<_> = new.map(|(t, r)| (TARGETS[*t], r.op)).collect();
        let look = if era == self.partner.era {
            Look::Changes(&new)
        } else {
            Look::Resync
        };
        let feed = to_deliver(&self.subjects(missing), look, &self.seats, &keys);
        let mut reversed = self.seats.clone();
        reversed.reverse();
        let same = to_deliver(&self.subjects(missing), look, &reversed, &keys);
        assert_eq!(feed, same, "並びの順で答えが変わった");
        if let Some(t) = missing {
            let told = feed.deliver.iter().any(|d| d.key.target == TARGETS[t]);
            assert!(!told, "取れない履歴から、知らせを作った");
        }
        if !saved {
            return;
        }
        if feed.may_advance() {
            self.position = (self.partner.era, self.partner.log.len());
        }
        for d in &feed.deliver {
            self.check(d);
        }
        for d in feed.deliver.into_iter().chain(feed.user_only) {
            assert!(self.keys.insert(d.key), "ACZ-30 同じ鍵で二度届けた");
        }
    }

    /// 届けるものが、待っている仕事の今のThreadへ、初めて届くものか。
    fn check(&self, d: &Delivery) {
        let Recipient::Thread(to) = d.key.to else {
            unreachable!()
        };
        let seat = self.seats.iter().find(|s| s.thread == to).unwrap();
        assert!(
            !seat.gone && seat.continued_by.is_none(),
            "今のThreadではない"
        );
        let t = TARGETS.iter().position(|t| *t == d.key.target).unwrap();
        let waiting = |thread: &ThreadId| self.work[thread] == self.work[&to];
        let recorded = self.awaited[t].iter().any(waiting);
        let by_actor = match d.what {
            Some(Ruled::ProxyUndone {
                recorded_by: Operator::Actor(a),
            }) => seat.actor == Some(a),
            _ => false,
        } || (t == 2 && seat.actor == Some(ActorId(3)));
        // 消えたことは、届けた仕事へ知らせる
        let told = |k: &DeliveredKey| match k.to {
            Recipient::Thread(from) => k.op == d.key.op && waiting(&from),
            Recipient::User => false,
        };
        let vanished = d.what.is_none() && self.keys.iter().any(told);
        assert!(
            recorded || by_actor || vanished,
            "別の仕事に届けた: {:?}",
            d.key
        );
        let again = self
            .keys
            .iter()
            .any(|k| (k.op, k.target, k.about) == (d.key.op, d.key.target, d.key.about) && told(k));
        assert!(!again, "ACZ-30 同じ仕事へ、二度届けた: {:?}", d.key);
    }

    /// 新しいThreadの担当。
    fn pick(&mut self, who: Who, same: Option<ActorId>) -> Option<ActorId> {
        let used = |a: &u128| {
            self.seats
                .iter()
                .any(|s| s.current && s.actor == Some(ActorId(*a)))
        };
        let free: Vec<_> = (1..=self.actors).filter(|a| !used(a)).collect();
        match who {
            Who::Same if same.is_some() => same,
            Who::Free(n) if !free.is_empty() => Some(ActorId(free[n % free.len()])),
            _ => {
                self.actors += 1;
                Some(ActorId(self.actors))
            }
        }
    }

    fn step(&mut self, step: Step) {
        let next = ThreadId(10 + self.seats.len() as u128);
        match step {
            Step::Rule(target, pick, by) => {
                self.ops += 1;
                let by = match u128::from(by) % (self.actors * 2) {
                    n if n < self.actors => Operator::Actor(ActorId(n + 1)),
                    _ => USER,
                };
                let ruling = ruling(self.ops, what(pick, self.actors), by);
                self.partner.log.push((target, ruling));
            }
            Step::Backup => self.backups.push(self.partner.clone()),
            Step::Restore(pick) => {
                let era = self.partner.era.max(self.position.0) + 1;
                self.partner = self.backups[pick % self.backups.len()].clone();
                self.partner.era = era;
            }
            Step::Poll { saved, missing } => self.poll(saved, missing),
            Step::Continue { work, who, moved } => {
                let old = self.head(work).thread;
                let at = self.seats.iter().position(|s| s.thread == old).unwrap();
                if self.seats[at].gone {
                    return;
                }
                let same = self.seats[at].actor;
                self.seats[at].current = false;
                self.seats[at].continued_by = Some(next);
                let actor = self.pick(who, same);
                self.seats.push(Attachment {
                    actor,
                    ..seat(next, 0)
                });
                self.work.insert(next, work);
                if moved {
                    let all = self.awaited.iter_mut().flatten();
                    all.filter(|t| **t == old).for_each(|t| *t = next);
                }
            }
            Step::Start(who) => {
                let actor = self.pick(who, None);
                self.seats.push(Attachment {
                    actor,
                    ..seat(next, 0)
                });
                self.work.insert(next, self.seats.len());
            }
            Step::Remove(work) => {
                let old = self.head(work).thread;
                let mut seats = self.seats.iter_mut();
                let seat = seats.find(|s| s.thread == old).unwrap();
                // 保管するときに、担当を外す
                (seat.gone, seat.current) = (true, false);
            }
        }
    }

    /// 今の履歴にあるものは、待っている仕事に届いている。
    fn nothing_is_missing(&self) {
        for (t, ruling) in self
            .partner
            .log
            .iter()
            .filter(|(_, r)| r.what != Ruled::Other)
        {
            let mut to: Vec<&Attachment> = match t {
                2 => self.at_work(3).into_iter().collect(),
                _ => self.awaited[*t]
                    .iter()
                    .map(|a| self.head(self.work[a]))
                    .collect(),
            };
            if let Ruled::ProxyUndone {
                recorded_by: Operator::Actor(a),
            } = ruling.what
            {
                to.extend(self.at_work(a.0));
            }
            for seat in to.into_iter().filter(|s| !s.gone) {
                let work = self.work[&seat.thread];
                // 自分か、同じ仕事の前の担当で、今は別の仕事をしていない人が行った
                let itself = (1..=self.actors).any(|a| {
                    let mut mine = self.seats.iter().filter(|s| self.work[&s.thread] == work);
                    let elsewhere = self
                        .at_work(a)
                        .is_some_and(|s| self.work[&s.thread] != work);
                    ruling.by == Operator::Actor(ActorId(a))
                        && mine.any(|s| s.actor == Some(ActorId(a)))
                        && !elsewhere
                });
                let got = self.keys.iter().any(|k| {
                    let Recipient::Thread(thread) = k.to else {
                        return false;
                    };
                    // 担当で決めた相手は、その担当が前の仕事で受け取っていてもよい
                    let mine = self.work[&thread] == work || self.actor_of(thread) == seat.actor;
                    k.op == ruling.op && k.about == About::Ruling && mine
                });
                assert!(got || itself, "ACZ-48 届いていない: {ruling:?} {seat:?}");
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 3000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// ACZ-30、48。変化、控えからの復元、担当の交代、移動、空いた担当の使い回し、保存する前に落ちる
    /// ことが、どの順で来ても、同じ仕事に二度届かず、抜けず、別の仕事に届かない。
    #[test]
    fn acz_30_48_exactly_once_in_any_order(steps in prop::collection::vec(step(), 1..70)) {
        let mut w = World::new();
        steps.into_iter().for_each(|s| w.step(s));
        // 片付けた間に決まったことは、利用者にだけ示してある。ここからは、読み直して確かめる
        w.position.0 = u32::MAX;
        w.poll(true, None);
        w.nothing_is_missing();
        let keys = w.keys.len();
        w.position.0 = u32::MAX;
        w.poll(true, None);
        prop_assert_eq!(w.keys.len(), keys, "読み直すたびに増えた");
    }

    /// 復元と引き継ぎがなければ、変化を読むだけで抜けがない。
    #[test]
    fn acz_48_polling_alone_misses_nothing(steps in prop::collection::vec(step(), 1..60)) {
        let mut w = World::new();
        let plain = |s: &Step| matches!(s, Step::Rule(..) | Step::Poll { .. });
        steps.into_iter().filter(plain).for_each(|s| w.step(s));
        w.poll(true, None);
        w.nothing_is_missing();
    }
}
