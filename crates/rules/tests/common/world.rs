//! 性質の試験の台。操作の列を作って流し、決まりを確かめる。列の作り方と範囲は `properties.rs` に示す。
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use super::common::{A, B, BoardStore, Store};
use acz_rules::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

pub type Seen = BTreeMap<&'static str, u32>;

const C: ThreadId = ThreadId(3);
const ALL: [ThreadId; 3] = [A, B, C];

/// 番ごとに、催促と「返信なし」を届けた回数。規則の印とは別に数える。
#[derive(Clone, Copy, Default)]
struct Told {
    reminded: u32,
    silent: u32,
}

/// これから規則に聞くこと。
#[derive(Clone, Copy)]
pub enum Asked<'a> {
    Op(ThreadId, &'a Op),
    Message(MessageOp),
    FollowUp(ThreadId),
    Cycles,
    /// 全部のThreadの後始末（T10）を、まとめて行う。
    Restart(RestartKind),
    /// 全部のThreadの催促（M3、M4）と待ちの輪（M7）を、まとめて行う。
    Tend,
}

/// 同じ列を、横で別の保存にも流す口。`acz-store` の試験が、本物のDBを差し込む。
///
/// `ids` は、最後に使ったID。横の保存がIDを使ったら、その後から続くように進める。
pub trait Beside {
    /// 規則に聞く前。`before` は、今の状態。
    fn asked(&mut self, _before: &BoardStore, _asked: Asked<'_>, _now: Time, _ids: &mut u128) {}
    /// 変更を代役に当てはめた後。`after` を、同じ意味の、保存から読み直したものに替えてよい。
    fn saved(&mut self, _saves: &[BoardSave], _after: &mut BoardStore, _ids: &mut u128) {}
    /// 変わらなかった。
    fn unchanged(&mut self, _ids: &mut u128) {}
    /// この権利で書けるか。答えないなら `None`。
    fn spend(&mut self, _permit: &WritePermit) -> Option<bool> {
        None
    }
    /// 催促と待ちの輪を、いつもまとめて行うか。
    fn tends_all(&self) -> bool {
        false
    }
}

/// 代役だけに流す。
impl Beside for () {}

struct World {
    beside: Box<dyn Beside>,
    /// まとめて行っている間は、保存することをここに集め、終わってから一度に伝える。
    together: Option<Vec<BoardSave>>,
    s: BoardStore,
    up: bool,
    crashes: u32,
    now: Time,
    ids: u128,
    /// サーバーのメモリ：準備した文章に入っている入力と、書き込む権利。落ちると消える。
    preps: BTreeMap<PrepId, (ThreadId, Vec<InputId>)>,
    permits: Vec<WritePermit>,
    /// やり直したので、もう使えない準備。
    stale: Vec<(ThreadId, PrepId)>,
    /// 入力の番号と、それで渡る文章に入っている入力。
    carries: BTreeMap<Token, Vec<InputId>>,
    written: BTreeSet<Token>,
    /// プロバイダに届いた回数。
    got: BTreeMap<InputId, i32>,
    /// 利用者が送り直しを決めた操作の間だけ、真。
    resending: bool,
    /// 送り直しで作ったTurn。
    again: BTreeSet<(ThreadId, TurnNo)>,
    arrived: Vec<InputId>,
    dropped: BTreeSet<InputId>,
    /// 送り直したか、差し込みから移ったので、届いた順にならない入力。
    moved: BTreeSet<InputId>,
    told: BTreeMap<MessageId, Told>,
    /// 組ごとの、進みのないやり取りの数。規則の数とは別に数える。
    counts: BTreeMap<Pair, u32>,
    /// 計画した停止で止めた後、まだ何も送っていないThread。
    planned: BTreeSet<ThreadId>,
    /// その後に送ると決めたが、まだ待ちに戻るかもしれないThread。
    paused: BTreeSet<ThreadId>,
    /// 利用上限で終わった後、続きを作っていないThread。偽なら、送ると決めたが、まだ待ちに戻るかもしれない。
    limited: BTreeMap<ThreadId, bool>,
    /// 受領したか、読まれた入力。
    received: BTreeSet<InputId>,
    /// 送り直しの元になった入力。
    sent_again: BTreeSet<InputId>,
    /// 巻き戻しで取り消したTurn。
    undone: BTreeSet<(ThreadId, TurnNo)>,
    /// Threadごとの、応答したTurn。応答した順。規則の記録とは別に数える。
    answered: BTreeMap<ThreadId, Vec<TurnNo>>,
    seen: Seen,
}

/// 終わっていなければ、番を持つ側と待つ側。
fn sides(m: &Message) -> Option<(ThreadId, ThreadId)> {
    match m.stage {
        Stage::Receiver { .. } => Some((m.to, m.reply_to)),
        Stage::Sender { .. } => Some((m.reply_to, m.to)),
        Stage::Done(_) => None,
    }
}

/// 新しく届いた依頼か質問。
fn opens(source: Source) -> Option<MessageId> {
    match source {
        Source::Thread(_, Mail::Request(m) | Mail::Question(m)) => Some(m),
        _ => None,
    }
}

fn about(source: Source) -> Option<MessageId> {
    match source {
        Source::Thread(_, Mail::Reply(m) | Mail::Notice(m) | Mail::Withdrawn(m))
        | Source::Acz(
            Own::Reminder(m)
            | Own::Silent(m)
            | Own::Halted(m, _)
            | Own::Closed(m)
            | Own::Undelivered(m),
        ) => Some(m),
        source => opens(source),
    }
}

fn undecided_turn(s: &Store) -> bool {
    let mut turns = s.turns.iter();
    turns.any(|t| matches!(t.state, TurnState::Unknown { .. }))
}

fn body(state: &TurnState) -> Option<&Body> {
    match state {
        TurnState::Sent(Sent::Received { body, .. })
        | TurnState::Completed(body)
        | TurnState::Interrupted { body, .. } => Some(body),
        _ => None,
    }
}

impl World {
    fn new(beside: Box<dyn Beside>) -> Self {
        World {
            beside,
            together: None,
            s: BoardStore::new(&ALL),
            up: true,
            crashes: 0,
            now: Time(0),
            ids: 100,
            preps: BTreeMap::new(),
            permits: vec![],
            stale: vec![],
            carries: BTreeMap::new(),
            written: BTreeSet::new(),
            got: BTreeMap::new(),
            resending: false,
            again: BTreeSet::new(),
            arrived: vec![],
            dropped: BTreeSet::new(),
            moved: BTreeSet::new(),
            told: BTreeMap::new(),
            counts: BTreeMap::new(),
            planned: BTreeSet::new(),
            paused: BTreeSet::new(),
            limited: BTreeMap::new(),
            received: BTreeSet::new(),
            sent_again: BTreeSet::new(),
            undone: BTreeSet::new(),
            answered: BTreeMap::new(),
            seen: Seen::new(),
        }
    }

    fn id(&mut self) -> u128 {
        self.ids += 1;
        self.ids
    }

    fn saw(&mut self, what: &'static str) {
        *self.seen.entry(what).or_default() += 1;
    }

    fn thread(&self, who: ThreadId) -> Thread {
        self.s.thread(who).thread()
    }

    fn gone(&self, who: ThreadId) -> bool {
        self.s.thread(who).gone
    }

    fn sent(&self, who: ThreadId) -> Option<(TurnNo, Sent)> {
        self.thread(who).sent().map(|(no, s)| (no, s.clone()))
    }

    fn working(&self, who: ThreadId) -> bool {
        matches!(self.sent(who), Some((_, Sent::Received { .. })))
    }

    fn saving(&self, who: ThreadId) -> Vec<Saving> {
        match self.sent(who) {
            Some((_, Sent::Received { saving, .. })) => saving,
            _ => vec![],
        }
    }

    fn wrote(&self, sent: &Sent) -> bool {
        let mut tokens = sent.tokens().as_slice().iter();
        tokens.any(|t| self.written.contains(t))
    }

    fn inputs(&self, who: ThreadId) -> Vec<Input> {
        let thread = self.thread(who);
        let inputs = thread.waiting().flat_map(|(_, i, _)| i.as_slice());
        inputs.copied().collect()
    }

    /// 新しい依頼か質問が、まだ受け手の待ちにあるか。
    fn unread(&self, m: &Message) -> bool {
        let inputs = self.inputs(m.to);
        inputs.iter().any(|i| opens(i.source) == Some(m.id))
    }

    /// `who` が番を持ち、受け取っているもの。モデルの `Mine`。
    fn mine(&self, who: ThreadId) -> Vec<(MessageId, ThreadId)> {
        let open = self.s.messages.iter().filter_map(|m| {
            let (holder, waiter) = sides(m)?;
            let unread = matches!(m.stage, Stage::Receiver { .. }) && self.unread(m);
            (holder == who && !unread).then_some((m.id, waiter))
        });
        open.collect()
    }

    fn deliver(&mut self, token: Token, by: i32) {
        for id in self.carries[&token].clone() {
            assert!(
                by < 0 || !self.dropped.contains(&id),
                "ACZ-2 取り下げた入力を送った"
            );
            let got = self.got.entry(id).or_default();
            *got += by;
            assert!(*got <= 1, "ACZ-2 同じ入力が二度届いた");
        }
    }

    // ── 変更を当てはめて、決まりを確かめる ──

    /// 変更を保存し、前後の状態で決まりを確かめる。`actor` は、操作した側。
    fn apply(&mut self, actor: Option<ThreadId>, change: BoardChange) -> Vec<(ThreadId, Source)> {
        let before = self.s.clone();
        let unread: Vec<_> = before.messages.iter().filter(|m| self.unread(m)).collect();
        // 送り直しを待っているものは、元が読まれたかもしれない
        let waiting_again = |m: &Message| {
            let inputs = self.inputs(m.to);
            let mut mine = inputs.iter().filter(|i| opens(i.source) == Some(m.id));
            mine.any(|i| i.resent_from.is_some())
        };
        let again: Vec<_> = unread
            .iter()
            .filter(|m| waiting_again(m))
            .map(|m| m.id)
            .collect();
        let unread: Vec<_> = unread.into_iter().map(|m| m.id).collect();
        let new = self.s.delivered(&change);
        self.s.save(&change.save);
        match &mut self.together {
            Some(all) => all.extend(change.save.iter().cloned()),
            None => (self.beside).saved(&change.save, &mut self.s, &mut self.ids),
        }
        for save in &change.save {
            if let BoardSave::Thread(who, save) = save {
                self.note(*who, save);
            }
        }
        for (who, act) in change.then {
            self.act_on(who, act);
        }
        for who in ALL {
            self.check_step(before.thread(who), self.s.thread(who));
        }
        for id in again {
            let m = *self.s.message(id.0);
            let told = new
                .iter()
                .any(|(to, s)| *to == m.to && about(*s) == Some(id));
            let ended = sides(&m).is_none();
            assert!(
                !ended || told || self.gone(m.to),
                "ACZ-36 読まれたかもしれない側に知らせていない"
            );
            if ended {
                self.saw("cancel-resend");
            }
        }
        self.check_messages(actor, &before.messages, &unread, &new);
        self.check();
        new
    }

    /// 送るときに残した記録が、代役が数えた順と合うか。
    fn answer(&mut self, who: ThreadId, turn: TurnNo, sending: &Sending) {
        let before = self.answered.entry(who).or_default();
        let kept = before
            .iter()
            .filter(|no| !self.undone.contains(&(who, **no)));
        let context = kept.copied().collect();
        assert_eq!(sending.context, Some(context), "会話に入っているTurnが違う");
        assert_eq!(sending.order, before.len() as u64 + 1, "応答した順が違う");
        before.push(turn);
    }

    fn note(&mut self, who: ThreadId, save: &Save) {
        match save {
            Save::MarkSent { turn, sending, .. } => {
                self.answer(who, *turn, sending);
                if self.planned.remove(&who) {
                    self.paused.insert(who);
                }
                self.limited.entry(who).and_modify(|last| *last = false);
            }
            Save::OpenTurn { turn, opening, .. } => match opening {
                Opening::Waiting(_) => {}
                Opening::Carried { sending, .. } | Opening::SelfStarted { sending, .. } => {
                    self.answer(who, *turn, sending);
                    self.planned.remove(&who);
                    self.limited.remove(&who);
                }
            },
            // 送ったことにならないので、応答した順からも消える
            Save::ReturnToWaiting { turn, .. } => {
                assert_eq!(self.answered.get_mut(&who).unwrap().pop(), Some(*turn));
                if self.paused.remove(&who) {
                    self.planned.insert(who);
                }
                self.limited.entry(who).and_modify(|last| *last = true);
            }
            Save::Complete { .. } | Save::Interrupt { .. } | Save::MarkUnknown { .. } => {
                self.paused.remove(&who);
                if self.limited.get(&who) == Some(&false) {
                    self.limited.remove(&who);
                }
                if let Save::Interrupt { why, .. } = save
                    && matches!(why, Why::UsageLimit { .. })
                {
                    self.limited.insert(who, true);
                }
            }
            Save::SettleSteer {
                input,
                fate: SteerFate::Read,
                ..
            } => {
                self.received.insert(*input);
            }
            Save::MarkReceived { turn, rest, .. } => {
                if !rest.is_empty() {
                    self.saw("ack-part");
                }
                let state = self.s.thread(who).state(turn.0);
                let inputs = body(state).into_iter().flat_map(|b| &b.inputs);
                let later = |i: &&Input| !rest.iter().any(|s| s.input.id == i.id);
                self.received.extend(inputs.filter(later).map(|i| i.id));
            }
            _ => {}
        }
        let inputs = match save {
            Save::PutInput { input, .. } => vec![*input],
            Save::OpenTurn { opening, .. } => match opening {
                Opening::Waiting(inputs) => inputs.as_slice().to_vec(),
                Opening::Carried { inputs, .. } => {
                    // 待ちのTurnより後ろの番号になる。待ちに戻ると（T8）、届いた順にならない
                    self.moved.extend(inputs.as_slice().iter().map(|i| i.id));
                    vec![]
                }
                Opening::SelfStarted { .. } => vec![],
            },
            Save::AddSteer { input, token, .. } => {
                self.carries.insert(*token, vec![input.id]);
                vec![*input]
            }
            Save::WithdrawInput { input, .. } => {
                self.dropped.insert(*input);
                vec![]
            }
            Save::MarkSent { turn, token, .. } => {
                let TurnState::Sent(Sent::Unreceived { inputs, .. }) =
                    self.s.thread(who).state(turn.0)
                else {
                    panic!("送った直後に受領済みになった")
                };
                let ids: Vec<_> = inputs.as_slice().iter().map(|i| i.id).collect();
                assert_eq!(
                    ids, self.carries[token],
                    "ACZ-2 準備した文章と、送った入力が違う"
                );
                for id in inputs.as_slice().iter().filter_map(|i| opens(i.source)) {
                    let open = sides(self.s.message(id.0)).is_some();
                    assert!(open, "ACZ-2 終わった依頼を送った");
                }
                vec![]
            }
            Save::Interrupt {
                why: Why::PlannedStop { .. },
                ..
            } => {
                self.planned.insert(who);
                vec![]
            }
            _ => vec![],
        };
        for input in inputs {
            self.sent_again.extend(input.resent_from);
            if input.resent_from.is_some() && !self.arrived.contains(&input.id) {
                assert!(self.resending, "ACZ-2 利用者が決めずに送り直した");
                self.moved.insert(input.id);
            }
            if !self.arrived.contains(&input.id) {
                self.arrived.push(input.id);
            }
        }
    }

    /// 準備したのは、送り直しで作ったものが先、その中と残りは番号の順で、最初のもの。
    fn goes_first(&mut self, who: ThreadId, turn: TurnNo) {
        let turns = self.s.thread(who).turns.iter();
        let waiting = turns.filter(|t| matches!(t.state, TurnState::Waiting { .. }));
        let mut line: Vec<_> = waiting
            .map(|t| (!self.again.contains(&(who, t.no)), t.no))
            .collect();
        line.sort_unstable();
        assert_eq!(line[0].1, turn, "送る順が違う: {line:?}");
        if line.iter().any(|(_, no)| *no < turn) {
            self.saw("resent-first");
        }
    }

    fn act_on(&mut self, who: ThreadId, act: Act) {
        match act {
            Act::Prepare { turn, prep } => {
                let TurnState::Waiting { inputs, .. } = self.s.thread(who).state(turn.0) else {
                    panic!("待ちでないTurnを準備した")
                };
                let ids = inputs.as_slice().iter().map(|i| i.id).collect();
                self.goes_first(who, turn);
                self.preps.insert(prep, (who, ids));
            }
            Act::DropPrep(prep) => {
                self.preps.remove(&prep);
                self.stale.push((who, prep));
            }
            Act::Write(permit) => {
                let saved = permit.is_valid(&self.thread(who));
                assert!(saved, "ACZ-1 保存する前に書き込もうとした");
                self.permits.push(permit);
            }
            Act::StopProvider { .. } => {}
        }
    }

    fn check_step(&self, before: &Store, after: &Store) {
        let ended = |s: &TurnState| match s {
            TurnState::Completed(_) => Some(0),
            TurnState::Interrupted { .. } => Some(1),
            TurnState::Withdrawn => Some(2),
            _ => None,
        };
        let steers = |s: &TurnState| match s {
            TurnState::Sent(Sent::Received { saving, .. }) => saving.len(),
            _ => 0,
        };
        assert!(after.turns.len() >= before.turns.len(), "ACZ-6");
        let mut holds = before.holds.as_slice().iter();
        let free = !undecided_turn(before) && !holds.any(|h| h.blocks(self.now)) && !before.gone;
        for (old, new) in before.turns.iter().zip(&after.turns) {
            assert_eq!(old.no, new.no, "ACZ-6 番号が変わった");
            if ended(&old.state).is_some() {
                assert_eq!(
                    ended(&old.state),
                    ended(&new.state),
                    "ACZ-6 終わりが変わった"
                );
            }
            let was_waiting = matches!(old.state, TurnState::Waiting { .. });
            if was_waiting && matches!(new.state, TurnState::Sent(_)) {
                assert!(free, "ACZ-8 不明か、止める理由があるのに送った");
            }
            // 一部だけの受領で残りが「差し込み中」になるのは、新しい差し込みではない
            let answering = matches!(old.state, TurnState::Sent(Sent::Received { .. }));
            if answering && steers(&new.state) > steers(&old.state) {
                assert!(free, "ACZ-8 不明か、止める理由があるのに差し込んだ");
            }
        }
        // 止まっている間に待ちから外れたのは、取り下げたもの。送ると決めて、まだ書いていない間の止めだけが残る
        let waits = |s: &Store| -> Vec<InputId> {
            let thread = s.thread();
            let inputs = thread.waiting().flat_map(|(_, i, _)| i.as_slice());
            inputs.map(|i| i.id).collect()
        };
        let checking = |s: &Store| s.holds.contains(Hold::ConfirmSend);
        let unwritten = |t: &Turn| matches!(t.state, TurnState::Sent(Sent::Unreceived { .. }));
        if checking(before) && checking(after) && !before.turns.iter().any(unwritten) {
            let left = waits(after);
            let gone = waits(before).into_iter().any(|id| !left.contains(&id));
            assert!(!gone, "ACZ-23 確かめる入力が外れたのに、確認待ちが残った");
        }
    }

    fn check_messages(
        &mut self,
        actor: Option<ThreadId>,
        before: &[Message],
        unread: &[MessageId],
        new: &[(ThreadId, Source)],
    ) {
        for (to, source) in new {
            let side = |id: &MessageId| sides(before.iter().find(|m| m.id == *id).unwrap());
            match source {
                Source::Acz(Own::Reminder(id)) => {
                    let told = self.told.entry(*id).or_default();
                    told.reminded += 1;
                    assert_eq!(told.reminded, 1, "ACZ-13 同じ番で二度催促した");
                    assert_eq!(side(id).unwrap().0, *to, "番を持つ側ではない方に催促した");
                    let asking = self.s.asking.contains(to);
                    assert!(!asking, "ACZ-50 利用者の答えを待つ間に催促した");
                }
                Source::Acz(Own::Silent(id)) => {
                    let told = self.told.entry(*id).or_default();
                    told.silent += 1;
                    let once = (told.reminded, told.silent) == (1, 1);
                    assert!(once, "ACZ-13 催促の前か、二度目の「返信なし」");
                    assert_eq!(side(id).unwrap().1, *to, "待つ側ではない方に知らせた");
                }
                _ => {}
            }
        }
        let got = |who, id| {
            new.iter()
                .any(|(to, s)| *to == who && about(*s) == Some(id))
        };
        for m in &self.s.messages {
            let Some(old) = before.iter().find(|old| old.id == m.id) else {
                assert!(got(m.to, m.id), "ACZ-11 保存したのに配送していない");
                continue;
            };
            if sides(old) != sides(m) {
                self.told.remove(&m.id);
            }
            if sides(old).is_none() || sides(m).is_some() {
                continue;
            }
            // 終わり方が何であっても、終わらせた側ではない方に届く。読む前なら、入力がなくなる
            for side in [m.reply_to, m.to] {
                let never_read = side == m.to && unread.contains(&m.id) && !self.unread(m);
                assert!(
                    Some(side) == actor || got(side, m.id) || never_read,
                    "ACZ-36 終わったことを、待つ側に知らせていない"
                );
            }
        }
    }

    /// いつでも成り立つ決まり。
    fn check(&self) {
        self.s.board(); // 送信済みが二つ、入力の重なり、片付け済みの待ちなどがあると落ちる
        let mut live: BTreeMap<InputId, u32> = BTreeMap::new();
        let mut ended: BTreeSet<InputId> = BTreeSet::new();
        for store in &self.s.threads {
            let thread = store.thread();
            if thread.preparing().is_some() {
                let mut holds = store.holds.as_slice().iter();
                let free = !holds.any(|h| h.blocks(self.now));
                assert!(free, "ACZ-23 止めた後に、前の準備が残った");
            }
            // 送る順に見る。送り直したものは、番号の順より先になる
            let mut last: Vec<(Source, usize)> = vec![];
            for i in thread.waiting().flat_map(|(_, i, _)| i.as_slice()) {
                if self.moved.contains(&i.id) {
                    continue;
                }
                let at = self.arrived.iter().position(|a| *a == i.id).unwrap();
                let ordered = |(source, before): &(Source, usize)| {
                    !source.same_sender(i.source) || *before < at
                };
                assert!(last.iter().all(ordered), "同じ送り手の順番が入れ替わった");
                last.push((i.source, at));
            }
            for turn in &store.turns {
                let unreceived = match &turn.state {
                    TurnState::Waiting { inputs, .. }
                    | TurnState::Unknown { inputs }
                    | TurnState::Sent(Sent::Unreceived { inputs, .. }) => inputs.as_slice(),
                    _ => &[],
                };
                let back = unreceived.iter().any(|i| self.received.contains(&i.id));
                assert!(!back, "ACZ-2 受領した入力を、受領していない形に戻した");
                let mut add = |i: &Input| *live.entry(i.id).or_default() += 1;
                match &turn.state {
                    TurnState::Waiting { inputs, .. } => {
                        inputs.as_slice().iter().for_each(&mut add);
                    }
                    TurnState::Sent(Sent::Received { body, saving, .. }) => {
                        body.inputs.iter().for_each(&mut add);
                        body.steers.iter().for_each(|s| add(&s.input));
                        saving.iter().for_each(|s| add(&s.input));
                    }
                    TurnState::Sent(Sent::Unreceived { inputs, .. })
                    | TurnState::Unknown { inputs } => inputs.as_slice().iter().for_each(add),
                    TurnState::Completed(body) | TurnState::Interrupted { body, .. } => {
                        ended.extend(body.inputs.iter().map(|i| i.id));
                        ended.extend(body.steers.iter().map(|s| s.input.id));
                    }
                    TurnState::Withdrawn => {}
                }
            }
        }
        let mut origins: Vec<InputId> = vec![];
        for turn in self.s.threads.iter().flat_map(|s| &s.turns) {
            let inputs = match &turn.state {
                TurnState::Waiting { inputs, .. } | TurnState::Unknown { inputs } => {
                    inputs.as_slice()
                }
                state => body(state).map_or(&[][..], |b| &b.inputs),
            };
            origins.extend(inputs.iter().filter_map(|i| i.resent_from));
        }
        origins.sort_unstable();
        let twice = origins.windows(2).any(|w| w[0] == w[1]);
        assert!(!twice, "ACZ-2 一つの入力を、二度送り直した");
        for id in &self.arrived {
            let count = live.get(id).copied().unwrap_or(0);
            assert!(count <= 1, "ACZ-3 二つのTurnにある");
            assert!(
                count == 1 || ended.contains(id) || self.dropped.contains(id),
                "ACZ-3 入力が失われた"
            );
        }
    }

    // ── 規則を呼ぶ ──

    fn decide(
        &mut self,
        f: impl FnOnce(&Board, Time, &mut dyn FnMut() -> InputId) -> Decision<BoardChange>,
    ) -> Decision<BoardChange> {
        let mut next = self.ids;
        let decision = f(&self.s.board(), self.now, &mut || {
            next += 1;
            InputId(next)
        });
        self.ids = next;
        if !matches!(decision, Decision::Change(_)) && self.together.is_none() {
            self.beside.unchanged(&mut self.ids);
        }
        decision
    }

    fn ask(&mut self, asked: Asked<'_>) {
        if self.together.is_none() {
            (self.beside).asked(&self.s, asked, self.now, &mut self.ids);
        }
    }

    /// `all` を、一つの操作としてまとめて行う。
    fn all_together(&mut self, asked: Asked<'_>, all: impl FnOnce(&mut Self) -> bool) -> bool {
        self.ask(asked);
        self.together = Some(vec![]);
        let changed = all(self);
        let saves = self.together.take().unwrap();
        if changed {
            (self.beside).saved(&saves, &mut self.s, &mut self.ids);
        } else {
            self.beside.unchanged(&mut self.ids);
        }
        changed
    }

    fn tend(&mut self) -> bool {
        self.all_together(Asked::Tend, |w| {
            let followed = ALL.map(|who| w.follow(who)).contains(&true);
            w.cycles() || followed
        })
    }

    /// 一つのThreadへの操作。変わったら真。
    fn op(&mut self, who: ThreadId, op: Op) -> bool {
        let mine = self.mine(who);
        let was = self.sent(who).map(|(no, _)| no);
        let restart = matches!(op, Op::Restart(_));
        let resume = restart && self.planned.contains(&who) && !self.gone(who);
        let resets = match &op {
            Op::Arrive { input, .. } | Op::Steer { input, .. } if input.source == Source::User => {
                Some(None)
            }
            Op::Release {
                hold: Hold::RoundTrip { peer },
                ..
            } => Some(Some(Pair::new(who, *peer))),
            _ => None,
        };
        self.ask(Asked::Op(who, &op));
        let decision = self.decide(|board, now, ids| decide_in(board, who, op, now, ids));
        let Decision::Change(change) = decision else {
            return false;
        };
        let new = self.apply(Some(who), change);
        if let Some(only) = resets {
            self.counts
                .retain(|p, _| only.map_or(!p.has(who), |only| *p != only));
        }
        if restart {
            self.planned.remove(&who);
            assert!(self.sent(who).is_none(), "ACZ-7 前の送信済みが残った");
            let resumed = (who, Source::Acz(Own::Resume));
            let count = new.iter().filter(|n| **n == resumed).count();
            assert_eq!(count, usize::from(resume), "計画した停止の再開が合わない");
            if resume {
                self.saw("resume");
            }
        }
        if let Some(no) = was {
            let halted = match self.s.thread(who).state(no.0) {
                TurnState::Unknown { .. } => true,
                TurnState::Interrupted { why, .. } => !matches!(why, Why::PlannedStop { .. }),
                _ => false,
            };
            for (id, waiter) in mine.into_iter().filter(|_| halted) {
                let told = (waiter, Source::Acz(Own::Halted(id, no)));
                assert!(new.contains(&told), "ACZ-51 止まったことを知らせていない");
            }
        }
        true
    }

    fn message(&mut self, by: ThreadId, op: MessageOp) -> bool {
        self.ask(Asked::Message(op));
        let decision = self.decide(|board, now, ids| decide_message(board, op, now, ids));
        let Decision::Change(change) = decision else {
            return false;
        };
        let pair = match op {
            MessageOp::Send { from, to, .. } => Some((from, to)),
            MessageOp::Reply {
                answer: ReplyAs::Accept { text: false },
                ..
            } => None,
            MessageOp::Reply { id, .. } | MessageOp::Withdraw { id, .. } => {
                let m = self.s.message(id.0);
                Some((by, if m.reply_to == by { m.to } else { m.reply_to }))
            }
            _ => None,
        };
        let saves = change.save.clone();
        self.apply(Some(by), change);
        if let Some((from, to)) = pair {
            let count = self.counts.entry(Pair::new(from, to)).or_default();
            *count += 1;
            let hold = Hold::RoundTrip { peer: from };
            let held = self.s.thread(to).holds.contains(hold);
            assert!(*count <= 10 || held, "ACZ-14 上限を超えても止めていない");
            let new = BoardSave::Thread(to, Save::AddHold(hold));
            assert!(*count > 10 || !saves.contains(&new), "上限の前に止めた");
            if *count > 10 {
                self.saw("round-trip-limit");
            }
        }
        true
    }

    fn follow(&mut self, who: ThreadId) -> bool {
        if self.beside.tends_all() && self.together.is_none() {
            return self.tend();
        }
        self.ask(Asked::FollowUp(who));
        let decision = self.decide(|board, now, ids| follow_up(board, who, now, ids));
        let Decision::Change(change) = decision else {
            return false;
        };
        for (_, source) in self.apply(None, change) {
            match source {
                Source::Acz(Own::Reminder(_)) => self.saw("remind"),
                Source::Acz(Own::Silent(_)) => self.saw("silent"),
                _ => panic!("後始末ではない入力: {source:?}"),
            }
        }
        true
    }

    fn cycles(&mut self) -> bool {
        if self.beside.tends_all() && self.together.is_none() {
            return self.tend();
        }
        let told = self.s.told.len();
        self.ask(Asked::Cycles);
        let Decision::Change(change) = find_cycles(&self.s.board(), self.now) else {
            return false;
        };
        self.apply(None, change);
        self.saw("cycle-told");
        for (i, cycle) in self.s.told.iter().enumerate().skip(told) {
            assert!(!self.s.told[..i].contains(cycle), "同じ輪を二度知らせた");
            for (_, who) in &cycle.0 {
                assert!(self.sent(*who).is_none(), "動いている輪を知らせた");
            }
        }
        true
    }

    // ── 起きること ──

    fn arrive(&mut self, who: ThreadId, source: Source) -> bool {
        let id = InputId(self.id());
        let input = Input::new(id, source);
        let duplicate = false;
        let ok = self.op(who, Op::Arrive { input, duplicate });
        assert_eq!(ok, !self.gone(who), "片付け済みの会話に入った");
        let duplicate = true;
        assert!(!self.op(who, Op::Arrive { input, duplicate }));
        ok
    }

    fn prepare(&mut self, who: ThreadId) -> bool {
        let next = next_step(&self.thread(who), self.now);
        let prep = PrepId(self.id());
        let ok = self.op(who, Op::Prepare { prep });
        assert_eq!(ok, matches!(next, NextStep::Prepare(_)));
        ok
    }

    fn prepared(&self, who: ThreadId) -> Option<PrepId> {
        let mut preps = self.preps.iter();
        preps.find(|(_, p)| p.0 == who).map(|(k, _)| *k)
    }

    fn commit(&mut self, who: ThreadId) -> bool {
        let Some(prep) = self.prepared(who) else {
            return false;
        };
        let token = Token(self.id());
        // 今回準備した文章が渡る
        self.carries.insert(token, self.preps[&prep].1.clone());
        if !self.op(
            who,
            Op::Commit {
                prep,
                token,
                left_out: TurnSet::default(),
            },
        ) {
            return false;
        }
        self.preps.remove(&prep);
        self.stale.push((who, prep));
        true
    }

    /// 持っている権利の一つを使う。古い権利では書けない。
    fn write(&mut self, at: usize) -> bool {
        let permit = self.permits.remove(at);
        let thread = self.thread(permit.thread());
        if let Some(ok) = self.beside.spend(&permit) {
            assert_eq!(ok, permit.is_valid(&thread), "書いてよいかの答えが違う");
        }
        let token = match permit.spend(&thread) {
            Ok(spent) => spent.token(),
            Err(permit) => {
                // 使えない権利は、書いていない証拠として持っておく
                self.saw("stale-permit");
                self.permits.push(permit);
                return false;
            }
        };
        let mut holds = thread.holds().as_slice().iter();
        let held = holds.any(|h| matches!(h, Hold::ConfirmSend | Hold::Stopped(_)));
        assert!(!held, "止めた後に書いた");
        assert!(self.written.insert(token), "ACZ-1 二度書いた");
        self.deliver(token, 1);
        true
    }

    fn write_next(&mut self, who: ThreadId) -> bool {
        let thread = self.thread(who);
        let mut permits = self.permits.iter();
        let at = permits.position(|p| p.thread() == who && p.is_valid(&thread));
        at.is_some_and(|at| self.write(at))
    }

    /// 書こうとして、1バイトも書けなかった。使い切った印で、待ちに戻す。
    fn write_fails(&mut self, who: ThreadId) -> bool {
        let thread = self.thread(who);
        let mut permits = self.permits.iter();
        let at = permits.position(|p| p.thread() == who && p.is_valid(&thread));
        let Some(at) = at else { return false };
        let permit = self.permits.remove(at);
        if let Some(ok) = self.beside.spend(&permit) {
            assert!(ok, "書いてよいかの答えが違う");
        }
        let spent = permit.spend(&thread).unwrap();
        match spent.to() {
            WriteTo::Turn(turn) => {
                assert!(self.op(who, Op::Return(ReturnProof::NotWritten(spent))));
                let state = self.s.thread(who).state(turn.0).clone();
                let back = matches!(state, TurnState::Waiting { .. } | TurnState::Withdrawn);
                assert!(back, "書けなかったのに、待ちに戻らない: {state:?}");
            }
            WriteTo::Steer(_, input) => {
                self.moved.insert(input);
                let result = SteerResult::NotWritten(spent);
                assert!(self.op(who, Op::SteerResult { input, result }));
                self.saw("steer-write-fails");
            }
        }
        true
    }

    /// 上限が解けたか、プロバイダを替えた。続きは、ほかに止める理由がないときに一度だけ作る。
    fn resume(&mut self, who: ThreadId, switched: bool) -> bool {
        let count = |w: &Self| {
            let inputs = w.inputs(who).into_iter();
            inputs
                .filter(|i| i.source == Source::Acz(Own::Resume))
                .count()
        };
        let turns = |w: &Self| w.thread(who).waiting().count();
        let limit = |h: &Hold| matches!(h, Hold::UsageLimit { .. });
        let holds = self.s.thread(who).holds.clone();
        let mut holds = holds.as_slice().iter();
        let free = !holds.any(|h| h.blocks(self.now) && !(switched && limit(h)));
        let limited = self.limited.get(&who) == Some(&true);
        let still = self.sent(who).is_none() && !undecided_turn(self.s.thread(who));
        let expected = limited && free && still && !self.gone(who);
        let (before, waiting) = (count(self), turns(self));
        // 準備中だったなら、入力が増えるので、準備はやり直しになる
        let ok = self.op(who, Op::Resume { switched });
        assert_eq!(ok, expected, "上限の続きを作るかが違う");
        if ok {
            self.limited.remove(&who);
            assert_eq!(count(self), before + 1);
            assert_eq!(turns(self), waiting.max(1), "続きが、別のTurnに分かれた");
            let mut holds = self.s.thread(who).holds.as_slice().iter();
            assert!(!holds.any(limit));
            assert!(!self.op(who, Op::Resume { switched }), "続きを二度作った");
        }
        ok
    }

    /// 今の送信か差し込みを書く権利。まだ書いていないことの証拠になる。止まっていても見つける。
    fn unwritten(&mut self, who: ThreadId, token: Option<Token>) -> Option<WritePermit> {
        let (_, sent) = self.sent(who)?;
        let token = token.unwrap_or(sent.tokens().as_slice()[0]);
        let mut permits = self.permits.iter();
        let at = permits.position(|p| p.thread() == who && p.token() == token)?;
        Some(self.permits.remove(at))
    }

    fn reject(&mut self, who: ThreadId, s: &Saving) {
        if self.written.contains(&s.token) {
            self.deliver(s.token, -1);
        }
        let input = s.input.id;
        self.moved.insert(input);
        // 書いていなければ、その証拠で戻す。断られたのとは違い、「停止した」は外れない
        let stopped = |w: &Self| {
            let holds = w.s.thread(who).holds.as_slice().iter();
            holds.filter(|h| matches!(h, Hold::Stopped(_))).count()
        };
        let before = stopped(self);
        let result = match self.unwritten(who, Some(s.token)) {
            Some(permit) => SteerResult::Unwritten(permit),
            None => SteerResult::Rejected,
        };
        let unwritten = matches!(result, SteerResult::Unwritten(_));
        assert!(self.op(who, Op::SteerResult { input, result }));
        if unwritten {
            self.saw("steer-unwritten");
            assert_eq!(stopped(self), before, "書かなかっただけで、停止が外れた");
        }
    }

    fn complete(&mut self, who: ThreadId, pick: usize) -> bool {
        let Some((_, sent)) = self.sent(who) else {
            return false;
        };
        if !self.wrote(&sent) && !self.working(who) {
            return false;
        }
        // 差し込みをまとめたTurnでは、一部だけが読まれることがある
        let all = sent.tokens().as_slice();
        let chosen = |i: usize| i == pick % all.len() || (pick >> (i % 5)).is_multiple_of(2);
        let tokens = all.iter().enumerate().filter(|(i, _)| chosen(*i));
        let mut tokens: Vec<_> = tokens.map(|(_, t)| *t).collect();
        let left = all.len() - tokens.len();
        let rest = all.iter().filter(|t| !tokens.contains(t));
        let mut rest: Vec<InputId> = rest.flat_map(|t| self.carries[t].clone()).collect();
        let mut unread = vec![];
        let saving = self.saving(who);
        if saving.iter().any(|s| !s.carried) {
            let early = Op::Complete {
                tokens: tokens.clone(),
                unread: vec![],
            };
            assert!(!self.op(who, early), "差し込みの結果を決めずに完了にした");
        }
        for (i, s) in saving.iter().enumerate() {
            if !self.written.contains(&s.token) {
                // 書く前に応答が終わった。届いていない
                self.reject(who, s);
            } else if (pick + i).is_multiple_of(3) {
                tokens.push(s.token);
                self.saw("steer-read-by-completion");
            } else {
                // まとめたTurnの残りは、挙げても挙げなくてもよい
                if !s.carried || pick.is_multiple_of(2) {
                    unread.push(s.input.id);
                }
                rest.push(s.input.id);
            }
        }
        // 続きの入力の番号だけの知らせでも、先に受領した分は終わっている
        if self.working(who) && tokens.len() > 1 && pick.is_multiple_of(4) {
            tokens.remove(0);
            self.saw("complete-by-steer");
        }
        let carried = rest.len();
        assert!(self.op(who, Op::Complete { tokens, unread }));
        // 読まれていない入力は、完了に含めず、続きの送信済みTurnに移す
        let next = match self.sent(who) {
            Some((_, Sent::Unreceived { inputs, .. })) => inputs.as_slice().to_vec(),
            _ => vec![],
        };
        let next: Vec<_> = next.iter().map(|i| i.id).collect();
        assert_eq!(next, rest, "ACZ-2 読まれていない入力の行き先が違う");
        match (left, carried) {
            (0, 0) => {}
            (0, 1) => self.saw("carry-one"),
            (0, _) => self.saw("carry-many"),
            _ => self.saw("carry-again"),
        }
        true
    }

    /// 決まっていないもの：不明のTurnと、不明の差し込み（番号つき）。
    fn undecided(&self, who: ThreadId) -> Vec<(ResolveTarget, Vec<InputId>, Option<Token>)> {
        let mut found = vec![];
        for turn in &self.s.thread(who).turns {
            if let TurnState::Unknown { inputs } = &turn.state {
                let ids = inputs.as_slice().iter().map(|i| i.id).collect();
                found.push((ResolveTarget::Turn(turn.no), ids, None));
            }
            for s in body(&turn.state).into_iter().flat_map(|b| &b.steers) {
                if s.fate == SteerFate::Unknown {
                    let token = s.token;
                    let target = ResolveTarget::Steer(turn.no, s.input.id);
                    found.push((target, vec![s.input.id], Some(token)));
                }
            }
        }
        found
    }

    fn resolve(&mut self, who: ThreadId, pick: usize, resend: bool) -> bool {
        let open = self.undecided(who);
        if open.is_empty() {
            return false;
        }
        let (target, ids, steer) = &open[pick % open.len()];
        let target = *target;
        let allowed = !(resend && self.gone(who));
        if allowed && resend && steer.is_some() {
            self.saw("steer-resend");
        }
        self.resending = resend;
        let before = self.arrived.len();
        let ok = self.op(who, Op::Resolve { target, resend });
        self.resending = false;
        // 同じ内容の、新しい入力になる
        let new = if allowed && resend { ids.len() } else { 0 };
        assert_eq!(self.arrived.len() - before, new);
        assert_eq!(ok, allowed, "片付け済みから送り直した");
        // 待ちのTurnに混ぜない
        let new = &self.arrived[before..];
        for (no, inputs, _) in self.s.thread(who).thread().waiting() {
            let count = inputs.as_slice().iter().filter(|i| new.contains(&i.id));
            match count.count() {
                0 => {}
                n if n == inputs.as_slice().len() => _ = self.again.insert((who, no)),
                _ => panic!("送り直した入力を、待ちに混ぜた"),
            }
        }
        ok
    }

    fn restart(&mut self) {
        self.up = true;
        let kind = match self.crashes {
            n if n % 7 == 6 => RestartKind::Restored,
            n if n % 3 == 2 => RestartKind::CrashedTwice,
            _ => RestartKind::Normal,
        };
        self.all_together(Asked::Restart(kind), |w| {
            for who in ALL {
                assert!(w.op(who, Op::Restart(kind)));
            }
            true
        });
    }

    /// 会話に残っている催促。待ちのものと、取り消していないTurnで読んだもの
    fn reminders(&self, who: ThreadId) -> Vec<MessageId> {
        let turns = self.s.thread(who).turns.iter().filter(|t| !t.undone);
        let inputs = turns.flat_map(|t| match &t.state {
            TurnState::Waiting { inputs, .. } | TurnState::Unknown { inputs } => {
                inputs.as_slice().to_vec()
            }
            state => body(state).map_or(Vec::new(), |b| {
                let steers = b.steers.iter().map(|s| s.input);
                b.inputs.iter().copied().chain(steers).collect()
            }),
        });
        let of = inputs.filter_map(|input| match input.source {
            Source::Acz(Own::Reminder(id)) => Some(id),
            _ => None,
        });
        of.collect()
    }

    /// 巻き戻し（T16）。戻る先と、入力が何を頼りにするかは、列の値から作る。
    fn rewind(&mut self, who: ThreadId, pick: usize, more: usize) -> bool {
        let thread = self.thread(who);
        let sent = thread
            .turns()
            .iter()
            .filter(|t| t.sending.is_some() && !t.undone);
        let mut targets: Vec<(u64, TurnNo)> = sent
            .map(|t| (t.sending.as_ref().unwrap().order, t.no))
            .collect();
        targets.sort_unstable();
        // 一番後のTurnへは、戻るものがない
        let Some((_, last)) = targets.pop() else {
            return false;
        };
        let Some((_, to)) = targets.get(pick % targets.len().max(1)).copied() else {
            return false;
        };
        let turns = self.s.thread(who).turns.clone();
        let inputs = turns.iter().flat_map(|t| match &t.state {
            TurnState::Waiting { inputs, .. } | TurnState::Unknown { inputs } => {
                inputs.as_slice().to_vec()
            }
            state => body(state).map_or(Vec::new(), |b| {
                let steers = b.steers.iter().map(|s| s.input);
                b.inputs.iter().copied().chain(steers).collect()
            }),
        });
        let ties = inputs.map(|input| {
            let open = about(input.source).is_some_and(|id| {
                let message = self.s.messages.iter().find(|m| m.id == id);
                message.is_some_and(|m| m.open().is_some())
            });
            let since = match (input.id.0 as usize + more) % 4 {
                0 => Since::Nothing,
                1 => Since::Before,
                2 => Since::Turn(to),
                _ => Since::Turn(last),
            };
            Tie {
                input: input.id,
                since,
                open,
                resent: self.sent_again.contains(&input.id),
            }
        });
        let ties = ties.collect();
        let before = self.sent_again.len();
        let arrived = self.arrived.len();
        let reminders = self.reminders(who);
        self.resending = true;
        let done = self.op(who, Op::Rewind { to, ties });
        self.resending = false;
        if done {
            // 取り消したTurnは、この後の会話に入らない。止めた仕事も続けない
            let thread = self.thread(who);
            let undone = thread.turns().iter().filter(|t| t.undone);
            self.undone.extend(undone.map(|t| (who, t.no)));
            self.planned.remove(&who);
            self.paused.remove(&who);
            self.limited.remove(&who);
            // 会話に残らなくなった催促は、もう一度できる
            let left = self.reminders(who);
            for id in reminders.iter().filter(|id| !left.contains(id)) {
                if let Some(told) = self.told.get_mut(id).filter(|t| t.silent == 0) {
                    told.reminded = 0;
                }
            }
            // もう一度届けるものも、送り直しと同じく、先に送る
            let new = &self.arrived[arrived..];
            for (no, inputs, _) in self.s.thread(who).thread().waiting() {
                if inputs.as_slice().iter().any(|i| new.contains(&i.id)) {
                    self.again.insert((who, no));
                }
            }
            if self.sent_again.len() > before {
                self.saw("deliver-again");
            }
        }
        done
    }

    /// 応答中のエージェントが、ほかのThreadに対して行うこと。
    fn chat(&mut self, who: ThreadId, pick: usize, more: usize) -> bool {
        let held: Vec<_> = self.mine(who).into_iter().map(|m| m.0).collect();
        if more.is_multiple_of(3) || held.is_empty() {
            let others: Vec<_> = ALL.into_iter().filter(|t| *t != who).collect();
            let kinds = [
                MessageKind::Request { confirm: false },
                MessageKind::Request { confirm: true },
                MessageKind::Question,
                MessageKind::Notice,
            ];
            let (from, to) = (who, others[pick % 2]);
            let kind = kinds[(more / 3) % 4];
            let id = MessageId(self.id());
            let ok = self.message(from, MessageOp::Send { id, kind, from, to });
            assert_eq!(ok, !self.gone(to));
            if ok {
                self.saw("send");
            }
            return ok;
        }
        let how = [
            (ReplyAs::Question, "reply-question"),
            (ReplyAs::Answer, "reply-answer"),
            (ReplyAs::Result, "reply-result"),
            (ReplyAs::Decline, "reply-decline"),
            (ReplyAs::Accept { text: true }, "accept-text"),
            (ReplyAs::Accept { text: false }, "accept"),
        ];
        let id = held[pick % held.len()];
        let lacking = pick.is_multiple_of(4);
        // 使えない返信は断られるので、使えるものが出るまで順に試す
        for i in 0..how.len() {
            let (answer, name) = how[(more / 3 + i) % how.len()];
            let op = MessageOp::Reply {
                id,
                by: who,
                answer,
                lacking,
            };
            if self.message(who, op) {
                let taken = matches!(answer, ReplyAs::Accept { .. } | ReplyAs::Result);
                assert!(!(lacking && taken), "Taskが足りないのに引き受けた");
                self.saw(name);
                return true;
            }
        }
        false
    }

    /// 実行係、プロバイダ、エージェントが、順調なときに次に行うこと。
    fn natural(&self, who: ThreadId, more: usize) -> &'static str {
        match self.sent(who) {
            // 受領の知らせを逃して、完了の知らせが先に来ることもある
            Some((_, s @ Sent::Unreceived { .. })) if self.wrote(&s) => {
                if more.is_multiple_of(8) {
                    "complete"
                } else {
                    "ack"
                }
            }
            Some((_, Sent::Unreceived { .. })) => "write",
            Some((_, Sent::Received { saving, .. })) => {
                let mut saving = saving.iter();
                match more % 8 {
                    _ if saving.any(|s| !self.written.contains(&s.token)) => "write",
                    0 => "steer",
                    1..4 => "complete",
                    _ => "chat",
                }
            }
            // 上限で止まった。時刻が来るか、延びるか、続きを作る
            None if self.limited.get(&who) == Some(&true) && more.is_multiple_of(2) => {
                ["limit-over", "time", "limit-moved", "limit-over"][more / 2 % 4]
            }
            None if self.prepared(who).is_some() => "commit",
            None => match next_step(&self.thread(who), self.now) {
                NextStep::Prepare(_) => "prepare",
                NextStep::Wait(_) => "check",
            },
        }
    }

    fn step(&mut self, name: &'static str, pick: u8, more: u8) {
        let who = ALL[usize::from(pick % 3)];
        let (pick, more) = (usize::from(pick / 3), usize::from(more));
        if !self.up {
            // 落ちている間は、起動し直すほかに何も起きない
            self.restart();
            self.saw("restart");
            return;
        }
        let (rest, flag) = (more / 2, more.is_multiple_of(2));
        if name != "drive" && self.act(name, who, pick, rest, flag) {
            self.saw(name);
            return;
        }
        // その場で行えない操作なら、代わりに順調な一歩を進める
        let name = self.natural(who, more);
        if self.act(name, who, pick, rest, flag) {
            self.saw(name);
        }
    }

    fn act(&mut self, name: &str, who: ThreadId, pick: usize, more: usize, flag: bool) -> bool {
        let sent = self.sent(who);
        let started = sent
            .as_ref()
            .filter(|(_, s)| self.wrote(s) || self.working(who));
        let started =
            started.map(|(_, s)| s.tokens().as_slice()[pick % s.tokens().as_slice().len()]);
        match name {
            "rewind" => self.rewind(who, pick, more),
            "arrive" => {
                let source =
                    [Source::User, Source::Wmh, Source::Kbp][if flag { 0 } else { more % 3 }];
                self.arrive(who, source)
            }
            "chat" => self.working(who) && self.chat(who, pick, more),
            "prepare" => self.prepare(who),
            "commit" => self.commit(who),
            "write" => self.write_next(who),
            // 残っている権利を、古いものも含めて使おうとする
            "write-any" => !self.permits.is_empty() && self.write(pick % self.permits.len()),
            "ack" => match sent {
                Some((_, s @ Sent::Unreceived { .. })) if self.wrote(&s) => {
                    let token = s.tokens().as_slice()[pick % s.tokens().as_slice().len()];
                    self.op(who, Op::Ack { token })
                }
                _ => false,
            },
            "complete" => self.complete(who, pick),
            // 前の送信の番号や、知らない番号の知らせ。何も変えない
            "foreign" => {
                let mut current: Vec<Token> = self.saving(who).iter().map(|s| s.token).collect();
                current.extend(sent.iter().flat_map(|(_, s)| s.tokens().as_slice()));
                if let Some((_, Sent::Received { body, .. })) = &sent {
                    current.extend(body.steers.iter().map(|s| s.token));
                }
                current.extend(self.undecided(who).iter().filter_map(|u| u.2));
                let others = self.carries.keys().filter(|t| !current.contains(t));
                let others: Vec<_> = others.copied().collect();
                if others.is_empty() {
                    return false;
                }
                let token = others[(pick * 64 + more) % others.len()];
                let tokens = vec![token];
                let unread = vec![];
                let cause = Cause::UsageLimit { until: None };
                let exit = Cause::ProcessExit;
                let late = [
                    Op::Interrupt { token, cause: exit },
                    Op::Ack { token },
                    Op::Complete { tokens, unread },
                    Op::Interrupt { token, cause },
                    Op::Return(ReturnProof::SilentExit(token)),
                ];
                for op in late {
                    assert!(!self.op(who, op), "違う番号の知らせで変わった");
                }
                true
            }
            "interrupt" => {
                let Some(token) = started else { return false };
                let until = flag.then_some(Time(self.now.0 + 50_000));
                let limit = Cause::UsageLimit { until };
                let cause = [Cause::Failed, limit, Cause::Safety][more % 3];
                self.op(who, Op::Interrupt { token, cause })
            }
            "limit" => {
                let Some(token) = started else { return false };
                let until = (!more.is_multiple_of(4)).then_some(Time(self.now.0 + 30_000));
                let cause = Cause::UsageLimit { until };
                self.op(who, Op::Interrupt { token, cause })
            }
            "write-fails" => self.write_fails(who),
            "unsure" => {
                let (Some(token), Some((no, sent))) = (started, sent) else {
                    return false;
                };
                let cause = Cause::ProcessExit;
                assert!(self.op(who, Op::Interrupt { token, cause }));
                let state = self.s.thread(who).state(no.0);
                let carried = matches!(sent, Sent::Unreceived { carried: true, .. });
                match (&sent, state) {
                    (Sent::Unreceived { .. }, TurnState::Unknown { .. }) => assert!(!carried),
                    (_, TurnState::Interrupted { why, .. }) => {
                        assert!(carried || matches!(sent, Sent::Received { .. }));
                        assert_eq!(*why, Why::ProcessExit);
                    }
                    _ => panic!("プロセスが終わったのに、決まらない: {state:?}"),
                }
                true
            }
            "limit-over" => self.resume(who, flag),
            "limit-moved" => {
                let until = flag.then_some(Time(self.now.0 + 10_000 * more as i64));
                let new = Hold::UsageLimit { until };
                let mut holds = self.s.thread(who).holds.as_slice().iter();
                let old = holds
                    .find(|h| matches!(h, Hold::UsageLimit { .. }))
                    .copied();
                let ok = self.op(who, Op::MoveLimit { until });
                let expected = old.is_some_and(|h| h != new) && !self.gone(who);
                assert_eq!(ok, expected, "止めていないのに、上限で止めた");
                assert!(!ok || self.s.thread(who).holds.contains(new));
                ok
            }
            "planned-stop" => {
                let Some(token) = started else { return false };
                let cause = Cause::PlannedStop;
                self.op(who, Op::Interrupt { token, cause })
            }
            "stop" => {
                let unwritten = self.unwritten(who, None);
                let by = if flag {
                    Stopper::User
                } else {
                    Stopper::Thread(if who == A { B } else { A })
                };
                if unwritten.is_some() {
                    self.saw("stop-unwritten");
                }
                let ok = self.op(who, Op::Stop { by, unwritten });
                // 止めた仕事は、上限が解けても続けない
                self.limited.remove(&who);
                ok
            }
            "return" => match self.unwritten(who, None) {
                Some(permit) => self.op(who, Op::Return(ReturnProof::Unwritten(permit))),
                None => false,
            },
            "silent-exit" => match sent {
                Some((_, ref s @ Sent::Unreceived { returned, .. })) if self.wrote(s) => {
                    let tokens = s.tokens().as_slice();
                    if !returned {
                        tokens.iter().for_each(|t| self.deliver(*t, -1));
                    }
                    let proof = ReturnProof::SilentExit(tokens[pick % tokens.len()]);
                    self.op(who, Op::Return(proof))
                }
                _ => false,
            },
            "crash" => {
                self.up = false;
                self.crashes += 1;
                let preps = std::mem::take(&mut self.preps);
                self.stale.extend(preps.iter().map(|(k, p)| (p.0, *k)));
                self.permits.clear();
                true
            }
            "resolve" => self.resolve(who, pick, flag),
            // 不明の差し込みが読まれていたと、後から分かる
            "late-proof" => {
                let open = self.undecided(who);
                let steers = open
                    .iter()
                    .filter_map(|(target, _, token)| Some((*target, (*token)?)));
                let written = |(_, t): &(_, Token)| self.written.contains(t);
                let steers: Vec<_> = steers.filter(written).collect();
                if steers.is_empty() || self.gone(who) {
                    return false;
                }
                let (target, token) = steers[pick % steers.len()];
                let tokens = vec![token];
                let unread = vec![];
                // 応答中のTurnへの差し込みなら、完了の知らせはTurnの終わりになるので、受領で試す
                let ResolveTarget::Steer(at, _) = target else {
                    unreachable!()
                };
                let current = sent.as_ref().is_some_and(|(no, _)| *no == at);
                let op = if flag || current {
                    Op::Ack { token }
                } else {
                    Op::Complete { tokens, unread }
                };
                assert!(self.op(who, op));
                let mut left = self.undecided(who).into_iter();
                assert!(!left.any(|u| u.0 == target), "証拠が来ても不明のまま");
                true
            }
            "hold" => {
                let stopped = Hold::Stopped(Stopper::User);
                let holds = [Hold::Frozen, Hold::TooLarge, Hold::ConfirmSend, stopped];
                self.op(who, Op::Hold(holds[more % 4]))
            }
            "release" => {
                let holds = self.s.thread(who).holds.as_slice().to_vec();
                let ways = [ReleasedBy::User, ReleasedBy::Cleared];
                let release = |w: &mut Self, hold| {
                    let mut ways = ways.into_iter();
                    ways.any(|by| w.op(who, Op::Release { hold, by }))
                };
                !holds.is_empty() && release(self, holds[pick % holds.len()])
            }
            "time" => {
                self.now.0 += 20_000 * (1 + more as i64 % 4);
                true
            }
            "abandon" => {
                let Some(prep) = self.prepared(who) else {
                    return false;
                };
                self.preps.remove(&prep);
                self.stale.push((who, prep));
                let hold = [
                    None,
                    Some(Hold::TooLarge),
                    Some(Hold::CannotStart),
                    Some(Hold::ConfirmSend),
                    Some(self.s.thread(who).holds.materials_failed(self.now)),
                ][more % 5];
                self.op(who, Op::AbandonPrep { prep, hold })
            }
            "stale-commit" => {
                let mine: Vec<_> = self.stale.iter().filter(|s| s.0 == who).collect();
                if mine.is_empty() {
                    return false;
                }
                let prep = mine[pick % mine.len()].1;
                let token = Token(self.id());
                assert!(
                    !self.op(
                        who,
                        Op::Commit {
                            prep,
                            token,
                            left_out: TurnSet::default()
                        }
                    ),
                    "古い準備で送った"
                );
                true
            }
            "steer" => {
                let n = self.id();
                let source = if flag { Source::User } else { Source::Wmh };
                let input = Input::new(InputId(n), source);
                let supported = true;
                let token = Token(n);
                self.op(
                    who,
                    Op::Steer {
                        input,
                        token,
                        supported,
                    },
                )
            }
            "steer-read" | "steer-reject" | "steer-lost" => {
                let saving = self.saving(who);
                if saving.is_empty() {
                    return false;
                }
                let s = saving[pick % saving.len()];
                let written = self.written.contains(&s.token);
                match name {
                    "steer-reject" => {
                        self.reject(who, &s);
                        true
                    }
                    "steer-read" => written && self.op(who, Op::Ack { token: s.token }),
                    _ => {
                        let (input, result) = (s.input.id, SteerResult::NoAnswer);
                        written && self.op(who, Op::SteerResult { input, result })
                    }
                }
            }
            "self-start" => {
                let token = Token(self.id());
                let ok = self.op(
                    who,
                    Op::SelfStart {
                        token,
                        left_out: TurnSet::default(),
                    },
                );
                assert_eq!(ok, sent.is_none() && !self.gone(who));
                ok
            }
            "check" => self.follow(who),
            "find-cycle" => self.cycles(),
            "ask-person" => {
                let ok = self.working(who) && !self.s.asking.contains(&who);
                if ok {
                    self.s.asking.push(who);
                }
                ok
            }
            "answer-person" => {
                if !self.s.asking.contains(&who) {
                    return false;
                }
                self.s.asking.retain(|a| *a != who);
                // WMHの回答か、確認したpushの結果
                let answer = match pick % 2 {
                    0 => Source::Wmh,
                    _ => Source::Acz(Own::Pushed(ApprovalId(who.0))),
                };
                assert!(self.arrive(who, answer));
                let got = self.inputs(who).iter().any(|i| i.source == answer);
                assert!(got, "ACZ-50 利用者の答えが届いていない");
                true
            }
            "withdraw" => {
                let open = self.s.messages.iter();
                let open = open.filter(|m| m.reply_to == who && sides(m).is_some());
                let open: Vec<_> = open.map(|m| m.id).collect();
                if open.is_empty() || !self.working(who) {
                    return false;
                }
                let id = open[pick % open.len()];
                self.message(who, MessageOp::Withdraw { id, by: who })
            }
            "user-drop" | "withhold" => {
                let inputs = self.inputs(who);
                if inputs.is_empty() {
                    return false;
                }
                let Input {
                    id: input, source, ..
                } = inputs[pick % inputs.len()];
                let closes = opens(source).map(|id| *self.s.message(id.0));
                let closes = closes.filter(|m| matches!(m.stage, Stage::Receiver { .. }));
                if name == "user-drop" {
                    let by = Withdrawer::User;
                    assert!(self.op(who, Op::Withdraw { input, by }));
                } else {
                    assert!(self.message(who, MessageOp::Withhold { thread: who, input }));
                    if let Source::Thread(_, Mail::Reply(id)) = source {
                        self.saw("withhold-reply");
                        let told = Source::Acz(Own::Undelivered(id));
                        let got = self.inputs(who).iter().any(|i| i.source == told);
                        assert!(got, "ACZ-36 届けられなかったことを知らせていない");
                    }
                }
                // 届いたばかりの依頼か質問なら、断りとして、すぐに送り手に知らせる
                if let Some(m) = closes {
                    self.saw("drop-request");
                    let told = Source::Acz(Own::Closed(m.id));
                    let done = self.s.message(m.id.0).stage == Stage::Done(Ending::UserDropped);
                    let got = self.inputs(m.reply_to).iter().any(|i| i.source == told);
                    assert!(done && got, "ACZ-36 外した依頼を、送り手に知らせていない");
                }
                true
            }
            "remove" => {
                let ok = !self.gone(who) && sent.is_none();
                assert_eq!(self.message(who, MessageOp::Remove { thread: who }), ok);
                ok
            }
            // 不明にした後で、書いていなかったと分かった差し込み
            "take-back" => {
                let open = self.undecided(who);
                let tokens: Vec<_> = open.iter().filter_map(|u| u.2).collect();
                let mut permits = self.permits.iter();
                let at = permits.position(|p| p.thread() == who && tokens.contains(&p.token()));
                let Some(at) = at else { return false };
                let permit = self.permits.remove(at);
                let WriteTo::Steer(_, input) = permit.to() else {
                    unreachable!()
                };
                self.moved.insert(input);
                let holds = self.s.thread(who).holds.clone();
                let result = SteerResult::Unwritten(permit);
                let ok = self.op(who, Op::SteerResult { input, result });
                assert_eq!(ok, !self.gone(who));
                let kept = |h: &Hold| *h == Hold::TooLarge || self.s.thread(who).holds.contains(*h);
                assert!(
                    holds.as_slice().iter().all(kept),
                    "書かなかっただけで、止めが外れた"
                );
                ok
            }
            // 送った側の仕事が、別のThreadへ移った。受け手の番の間だけを試す
            "move-reply" => {
                let gone: Vec<_> = ALL.into_iter().filter(|t| self.gone(*t)).collect();
                let mut open = self.s.messages.iter_mut();
                let m = open.find(|m| {
                    let receiver = matches!(m.stage, Stage::Receiver { .. });
                    receiver && m.reply_to != who && m.to != who && !gone.contains(&who)
                });
                let Some(m) = m else { return false };
                m.reply_to = who;
                true
            }
            "progress" => {
                let pair = Pair::new(who, if who == A { B } else { A });
                self.counts.remove(&pair);
                self.message(who, MessageOp::TaskProgress { pair })
            }
            // 動いている間は、起動し直さない
            "restart" => false,
            _ => panic!("知らない動き: {name}"),
        }
    }

    // ── 終わりに確かめること ──

    /// 利用者が何もしないまま、止まるまで進める。`talk` が空なら、エージェントは返信を忘れ続ける。
    fn settle(&mut self, talk: &[(u8, u8)]) {
        let mut talk = talk.iter().cycle();
        for _ in 0..500 {
            let mut moved = false;
            for who in ALL {
                if let Some((_, sent)) = self.sent(who) {
                    while self.write_next(who) {}
                    if matches!(sent, Sent::Unreceived { .. }) && !self.act("ack", who, 0, 0, true)
                    {
                        // 止まったので書けない。書いていない証拠で、待ちに戻す
                        assert!(self.act("return", who, 0, 0, true), "書かれないまま残った");
                        moved = true;
                        continue;
                    }
                    if let Some((pick, more)) = talk.next() {
                        self.chat(who, usize::from(*pick), usize::from(*more));
                    }
                    moved |= self.complete(who, 0);
                } else {
                    moved |= self.commit(who) || self.prepare(who) || self.follow(who);
                }
            }
            if !moved && !self.cycles() {
                return;
            }
        }
        panic!("ACZ-14 進みのないやり取りが止まらない");
    }

    /// 止まった場面で終わっていないものは、たどった先のどこかを、誰かが知っている（ACZ-36）。
    fn nobody_is_forgotten(&self) {
        let open = self.s.messages.iter();
        let open: Vec<_> = open
            .filter_map(|m| sides(m).map(|(holder, waiter)| (m, holder, waiter)))
            .collect();
        let known = |(m, holder, _): &(&Message, ThreadId, ThreadId)| {
            let thread = self.s.thread(*holder);
            // 相手に知らせたか、利用者に見えている（答え待ち、止めている理由、不明、待ちの輪）
            matches!(m.open(), Some((_, _, marks))
                if marks.halted || marks.nudge == Nudge::SilentTold)
                || self.s.asking.contains(holder)
                || !thread.holds.as_slice().is_empty()
                || undecided_turn(thread)
                || self.s.told.iter().any(|c| c.0.contains(&(m.id, *holder)))
        };
        for start in &open {
            let mut chain = vec![*start];
            let mut at = 0;
            while at < chain.len() {
                let holder = chain[at].1;
                for next in open.iter().filter(|(_, _, waiter)| *waiter == holder) {
                    if !chain.iter().any(|c| c.0.id == next.0.id) {
                        chain.push(*next);
                    }
                }
                at += 1;
            }
            assert!(
                chain.iter().any(known),
                "ACZ-36 誰にも知らせずに止まった: {:?}",
                start.0
            );
        }
    }

    /// 利用者が決めれば、待ちはすべて送られる（ACZ-5）。返信も失われない（ACZ-12）。
    fn drain(&mut self) {
        self.now.0 += 1_000_000;
        for who in ALL {
            while self.resolve(who, 0, false) {}
            while self.act("release", who, 0, 0, true) {}
            assert!(self.s.thread(who).holds.as_slice().is_empty());
        }
        self.settle(&[]);
        for who in ALL {
            assert_eq!(self.inputs(who), [], "ACZ-5 待ちが送られない");
            assert!(self.sent(who).is_none());
        }
    }
}

/// 操作の名前と、モデルの `Next` の動きとの対応。
#[rustfmt::skip]
const NAMES: &[&str] = &[
    // AczTurn
    "arrive",        // Arrive（T1）
    "prepare",       // Prepare（T2）
    "commit",        // Commit（T3）
    "write",         // Write、SteerWrite（T4）
    "write-fails",   // WriteFails、SteerFails（T8、T13）
    "unsure",        // Unsure（T7）
    "limit",         // LimitHit（T7）
    "limit-over",    // LimitResume（T12）
    "ack",           // Ack（T5）
    "complete",      // Complete、CompleteCarry（T6）
    "foreign",       // ForeignDone
    "interrupt",     // Interrupt（T7）、EndBad（M5）
    "stop",          // Stop（T7、T8、T12）
    "silent-exit",   // SilentEnd（T8）
    "crash",         // Crash（T9）
    "restart",       // Restart（T10）
    "resolve",       // Decide、SteerDecide（T11）
    "release",       // Release（T12）
    "steer",         // SteerSave（T13）
    "steer-read",    // SteerAccepted
    "steer-reject",  // SteerRejected
    "steer-lost",    // SteerLost
    "self-start",    // SelfStart（T14）
    "user-drop",     // Drop（T15）、UserDrop（M8）
    // AczMessage。Start は prepare〜ack、EndOk は complete に当たる
    "chat",          // SendNew、ReplyDone、ReplyAsk、AnswerBack、Accept（M1、M2）
    "check",         // Check（M3、M4）
    "ask-person",    // AskPerson
    "answer-person", // AnswerPerson
    "withdraw",      // Withdraw（M6）
    "remove",        // Remove（M8）
    // モデルにない動き
    "return", "hold", "time", "abandon", "stale-commit", "write-any", "late-proof",
    "planned-stop", "withhold", "progress", "move-reply", "take-back", "limit-moved",
    // その場に合わせて、上のどれかを選ぶ。FindCycle（M7）は、止まったときに見る
    "drive", "find-cycle",
    // T16。多めにする操作に挙げた列だけで行う
    "rewind",
];

/// 列の中で起きた、細かい場合。
const INSIDE: &[&str] = &[
    "send",
    "reply-question",
    "reply-answer",
    "reply-result",
    "reply-decline",
    "accept-text",
    "accept",
    "remind",
    "silent",
    "round-trip-limit",
    "cycle-told",
    "drop-request",
    "withhold-reply",
    "resume",
    "stale-permit",
    "stop-unwritten",
    "carry-one",
    "carry-many",
    "carry-again",
    "ack-part",
    "complete-by-steer",
    "steer-unwritten",
    "steer-write-fails",
    "cancel-resend",
    "steer-resend",
    "resent-first",
    "steer-read-by-completion",
];

/// 操作の列を `cases` 本作って確かめ、何が何回起きたかを返す。`often` は、多めに選ぶ操作。
pub fn explore(seed: u8, often: &[&str], cases: u32, beside: impl Fn() -> Box<dyn Beside>) -> Seen {
    // 名前を重みの数だけ並べた表。列は、その表の位置として作る
    let table: Vec<&'static str> = NAMES
        .iter()
        .flat_map(|name| {
            let usual = match *name {
                "drive" => 100,
                "remove" => 1,
                "stop" | "hold" | "foreign" | "time" | "progress" | "find-cycle" => 1,
                "crash" => 2,
                "arrive" | "self-start" | "interrupt" | "user-drop" => 2,
                "stale-commit" | "write-any" => 2,
                "steer" | "release" | "resolve" => 10,
                "steer-read" | "steer-lost" | "steer-reject" | "late-proof" | "take-back" => 10,
                "silent-exit" | "return" => 8,
                _ => 4,
            };
            let usual = if *name == "rewind" && !often.contains(name) {
                0
            } else {
                usual
            };
            let weight = if often.contains(name) {
                usual * 4
            } else {
                usual
            };
            std::iter::repeat_n(*name, weight)
        })
        .collect();
    let steps = prop::collection::vec((0..table.len(), any::<u8>(), any::<u8>()), 20..180);
    let talk = prop::collection::vec(any::<(u8, u8)>(), 1..8);
    let config = Config {
        cases,
        failure_persistence: None,
        max_shrink_iters: 200,
        ..Config::default()
    };
    // 毎回同じ列になるように、種を決めておく
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[seed; 32]);
    let seen = RefCell::new(Seen::new());
    TestRunner::new_with_rng(config, rng)
        .run(&(steps, talk, any::<bool>()), |(steps, talk, quiet)| {
            let mut world = World::new(beside());
            world.arrive(A, Source::User);
            for (at, pick, more) in steps {
                world.step(table[at], pick, more);
            }
            if !world.up {
                world.restart();
            }
            world.settle(if quiet { &[] } else { &talk });
            world.nobody_is_forgotten();
            world.drain();
            for (name, count) in world.seen {
                *seen.borrow_mut().entry(name).or_default() += count;
            }
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{e}"));
    seen.into_inner()
}

/// どの操作も、細かい場合も、十分に試したか。
pub fn check_seen(seen: &Seen, often: &[&str]) {
    let names = NAMES
        .iter()
        .filter(|n| !["drive", "find-cycle"].contains(n));
    let rewinding = often.contains(&"rewind");
    let again = rewinding.then_some("deliver-again");
    let names = names.filter(|n| rewinding || **n != "rewind");
    for name in names.chain(INSIDE).chain(&again) {
        // まれにしか起きないものは、起きやすい操作を多めにした列だけで見る
        let needs = match *name {
            "carry-again" | "take-back" => Some("steer"),
            "cancel-resend" | "stale-permit" => Some("write-any"),
            _ => None,
        };
        if needs.is_some_and(|needs| !often.contains(&needs)) {
            continue;
        }
        let least = if often.contains(name) { 30 } else { 1 };
        let count = seen.get(name).copied().unwrap_or(0);
        assert!(count >= least, "{name} を十分に試していない: {seen:?}");
    }
}
