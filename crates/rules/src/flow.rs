//! 値の計算と、切替の確認（9章「後からたどれるようにする」「プロバイダを替えるとき」）。
//!
//! 値は、渡したものからTurn、Turnから、それが会話に入っている次のTurnと、そこで書いた依頼、返信、
//! 現在地へ流れる。別のThreadへ渡った先も、書いたTurnまでたどる。番号の大小ではなく、送るときに
//! 会話に入っていたTurnの記録と、応答した順で見る。

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use crate::input::ThreadId;
use crate::turn::{Sending, Turn, TurnNo};
use crate::turnset::TurnSet;
use crate::visibility::{Kept, Provider, Visibility, combine};

/// 依頼、返信、現在地の版を書いた所。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Written {
    pub thread: ThreadId,
    pub turn: TurnNo,
    /// そのTurnで、書いた時までに読んだものの数。
    pub reads: usize,
}

/// Turnで渡したものか、開いたもの。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// WMHとKBPの参照など、値を持つもの。
    Source(Kept),
    /// ACZの中で書かれたもの。`last` は、元のTurnが消えたときに使う、最後に確かめた値。
    ///
    /// 元のTurnがあれば、`last` は見ない。控えから戻した後は、控えの後に厳しくした値を
    /// 当て直し終えてから計算する。先に計算すると、緩んだ元の値を使ってしまう。
    Written {
        from: Written,
        last: Option<Visibility>,
    },
    /// 前に応答した所の値の写し。元は、`of` のとおりに別にたどれる。
    ///
    /// 会話の中で渡せるかの確かめ（[`Values::check_switch`] と、同じ会話への [`Values::can_give`]）のほかでは、
    /// [`Item::Source`] と同じに扱う。
    Carried { value: Visibility, of: CarriedOf },
}

/// 写した値の元。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CarriedOf {
    /// 保存したTurnの値。会話に入っていた前のTurnと、読んだ同じ会話のTurnから来る。
    Stored,
    /// 同じ会話のTurnを指す、渡したものに写した値。
    Turns(TurnSet),
}

/// 読んだもの一つの、後から動かない名前。呼ぶ側が、記録の行から決める。
///
/// 何番目に読んだかは、応答中の差し込みや、入力の取り下げで動く。許したときの「送れないわけ」
/// （[`Denial`]）を、後で計算したものと比べるのに、番号は使えない。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name {
    pub kind: u8,
    pub row: u128,
    pub part: u32,
}

impl Name {
    /// 名前を付けていないもの。何番目かが、そのまま名前になる。
    fn at(index: usize) -> Self {
        Self {
            kind: u8::MAX,
            row: index as u128,
            part: 0,
        }
    }
}

/// 送れない元。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Denial {
    /// このThreadの値。
    Thread(ThreadId),
    /// このTurnで渡したものか、開いたものか、保存した値。
    Item(ThreadId, TurnNo, Name),
    /// このTurnの、記録が足りない。
    Unrecorded(ThreadId, TurnNo),
}

/// 送ったことのあるTurnの、値に関わるもの。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnFlow {
    pub no: TurnNo,
    /// 送るときに残した記録。`context` がなければ、先に応答したTurnがすべて入っていたとする。
    pub sending: Sending,
    /// 渡した順、開いた順。
    pub items: Vec<Item>,
    /// `items` と同じ並びの名前。足りない分は、何番目かが名前になる。
    pub names: Vec<Name>,
    /// 巻き戻しで取り消した。値の計算には使わない。もう渡さないものを、切替の確認から外すだけ。
    pub undone: bool,
}

impl TurnFlow {
    /// 送っていないTurnなら `None`。
    pub fn of(turn: &Turn, items: Vec<Item>) -> Option<Self> {
        Some(Self {
            no: turn.no,
            sending: turn.sending.clone()?,
            items,
            names: Vec::new(),
            undone: turn.undone,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadFlow {
    pub id: ThreadId,
    /// 利用者が決めた、Threadの値。すべてのTurnに効く。
    pub value: Visibility,
    pub turns: Vec<TurnFlow>,
}

impl ThreadFlow {
    /// 分岐した新しいThreadの、値に関わる記録。取り消していないTurnと、Threadの値、会話に入っていた
    /// Turnの記録を写す。利用者の許しは写さないので、もう一度確かめてもらう。
    pub fn fork(&self, id: ThreadId) -> Self {
        let live = self.turns.iter().filter(|t| !t.undone);
        let turns = live.map(|turn| {
            let mut turn = turn.clone();
            // 記録がなければ、取り消したTurnも入っていたとみなす。写さないので「確かめられない」になる
            let before = |t: &&TurnFlow| t.sending.order < turn.sending.order;
            if turn.sending.context.is_none() && self.turns.iter().any(|t| t.undone && before(&t)) {
                let all = self.turns.iter().filter(before).map(|t| t.no);
                turn.sending.context = Some(all.collect());
            }
            turn
        });
        Self {
            id,
            value: self.value.clone(),
            turns: turns.collect(),
        }
    }
}

/// 利用者が見て、このプロバイダに渡してよいと許したTurn。そのThreadの中だけで効く。
///
/// 効くのは、そのTurnの今の「送れないわけ」が、許したときのわけに収まる間だけ。利用者が見て許したときに
/// なかったわけがあれば、効かない。間の値が前から送れなかったときも、元の資料までたどって見る。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clearance {
    pub thread: ThreadId,
    pub provider: Provider,
    pub turns: TurnSet,
    /// 許したときの「送れないわけ」（[`Values::reasons`]）。`None` は、利用者が今の値を見ているところ。
    pub seen: Option<BTreeSet<Denial>>,
}

/// 計算できない、つながりの形。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrokenFlow {
    DuplicateThread(ThreadId),
    DuplicateTurn(ThreadId, TurnNo),
    /// 応答した順が、ほかのTurnと同じ。
    SameOrder(ThreadId, TurnNo),
    /// 会話に入っていたとするTurnが、自分より後に応答している。
    ContextFromLater(ThreadId, TurnNo),
}

/// 計算した値と、今も効く許し。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Values {
    threads: BTreeMap<ThreadId, Thread>,
    cleared: Vec<Clearance>,
}

/// 計算し直した結果。`expired` を消すことと、元の値の変更は、一つの保存にする。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recomputed {
    pub values: Values,
    /// 効かなくなった許し。
    pub expired: Vec<Clearance>,
    /// 値が変わったThreadと、変わったTurnのうち最も小さい番号（`acz changes` に出す）。
    pub changed: Vec<(ThreadId, TurnNo)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Thread {
    value: Visibility,
    turns: BTreeMap<TurnNo, Node>,
    /// 応答した順。
    order: Vec<TurnNo>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Node {
    undone: bool,
    source: Vec<Item>,
    names: Vec<Name>,
    /// 会話に入っていた前のTurn。
    context: TurnSet,
    /// 値を引き継ぐTurn。`context` のほかのTurnの値は、これらが含んでいる。
    after: Vec<TurnNo>,
    /// `context` に、記録のないTurnがある。
    missing: bool,
    /// 何も読む前の値。
    start: Known,
    items: Vec<Known>,
}

/// 一つのTurnを、この会話の中で、あるプロバイダに渡せるか。
#[derive(Clone, Copy, Debug)]
struct Pass {
    /// 利用者が、このTurnを許した。
    seen: bool,
    /// 会話の値と、会話に入っていた前のTurnが、渡せる。
    base: bool,
    /// 渡せない、最初の読んだもの。なければ、読んだものの数。
    until: usize,
}

impl Pass {
    /// `reads` 個を読んだ所までを渡せるか。
    fn at(self, node: &Node, reads: usize) -> bool {
        // 読んだものの記録が足りない所と、その内容が届いた先は、許しがあっても渡さない
        node.sure(reads) && (self.seen || self.base && reads <= self.until)
    }
}

/// 一つの会話を、応答した順に調べたもの。
#[derive(Debug, Default)]
struct Run {
    turns: BTreeMap<TurnNo, Pass>,
    /// すべては渡せないTurn。
    blocked: BTreeSet<TurnNo>,
}

impl Run {
    fn add(&mut self, no: TurnNo, node: &Node, pass: Pass) {
        if !pass.at(node, node.items.len()) {
            self.blocked.insert(no);
        }
        self.turns.insert(no, pass);
    }

    /// Turnの全部を渡せる。まだ調べていないTurnは、渡せない。
    fn passes(&self, no: TurnNo) -> bool {
        self.turns.contains_key(&no) && !self.blocked.contains(&no)
    }
}

/// 許しがあるときと、ないときを並べる。
#[derive(Debug, Default)]
struct Walk {
    with: Run,
    without: Run,
    /// 許しがあるから、すべてを渡せるTurn。
    by_clearance: Vec<TurnNo>,
}

impl Walk {
    /// `reads` 個を読んだ所までが、許しを外すと渡せず、許しがあれば渡せる。
    fn relies(&self, node: &Node, no: TurnNo, reads: usize) -> bool {
        let passes = |run: &Run| run.turns.get(&no).map(|p| p.at(node, reads));
        passes(&self.with) == Some(true) && passes(&self.without) == Some(false)
    }
}

/// 値と、それを確かめられるか。
#[derive(Clone, Debug, PartialEq, Eq)]
struct Known {
    value: Visibility,
    /// 読んだものの記録が足りている。偽なら、利用者の許しがあっても渡さない。
    sure: bool,
}

impl Known {
    fn sure(value: Visibility) -> Self {
        let sure = true;
        Self { value, sure }
    }

    /// 記録が足りない。
    fn unsure() -> Self {
        Self {
            value: Visibility::closed(),
            sure: false,
        }
    }

    fn all<'a>(parts: impl Iterator<Item = &'a Known> + Clone) -> Self {
        Self {
            value: combine(parts.clone().map(|p| &p.value)),
            sure: parts.clone().all(|p| p.sure),
        }
    }
}

impl Node {
    /// `reads` 個を読んだ時点の値。記録にない分があれば、どこにも送れない。
    fn at(&self, reads: usize) -> Known {
        match self.items.get(..reads) {
            Some(items) => Known::all(items.iter().chain([&self.start])),
            None => Known::unsure(),
        }
    }

    /// `reads` 個を読んだ所まで、記録が足りている。
    fn sure(&self, reads: usize) -> bool {
        let read = self.items.get(..reads);
        self.start.sure && read.is_some_and(|items| items.iter().all(|k| k.sure))
    }

    fn end(&self) -> Known {
        self.at(self.items.len())
    }
}

/// つながりをたどって、すべてのTurnの値を計算する。**起動したときにだけ使う。**
///
/// `cleared` は、保存してある許し。今の「送れないわけ」が、許したときのわけに収まらないものは外す。
/// 控えから戻すときは、許しをすべて終わらせてから、ここで計算する。
/// 厳しくなる向きにしか動かないので、つながりが輪になっていても止まる。
pub fn compute(threads: &[ThreadFlow], cleared: &[Clearance]) -> Result<Values, BrokenFlow> {
    let mut values = Values {
        threads: BTreeMap::new(),
        cleared: Vec::new(),
    };
    for flow in threads {
        if values.threads.insert(flow.id, start(flow)?).is_some() {
            return Err(BrokenFlow::DuplicateThread(flow.id));
        }
    }
    let ids: Vec<ThreadId> = values.threads.keys().copied().collect();
    loop {
        let mut moved = false;
        for id in &ids {
            let turns = values.threads.get(id).map(|t| t.order.clone());
            for no in turns.into_iter().flatten() {
                let Some((start, items)) = values.step(*id, no) else {
                    continue;
                };
                let thread = values.threads.get_mut(id);
                if let Some(node) = thread.and_then(|t| t.turns.get_mut(&no))
                    && (&node.start, &node.items) != (&start, &items)
                {
                    (node.start, node.items) = (start, items);
                    moved = true;
                }
            }
        }
        if !moved {
            break;
        }
    }
    // わけは値だけから決まるので、値を計算し終えてから比べる
    let holds = |c: &&Clearance| {
        let now = || values.reasons(c.thread, &c.turns, &c.provider);
        c.seen.as_ref().is_none_or(|seen| now().is_subset(seen))
    };
    values.cleared = cleared.iter().filter(holds).cloned().collect();
    Ok(values)
}

/// 確認用に一部の元を除いた時、保存した合成値からもその分を除く（ACZ-23）。
/// 同じ記録の二通りの読み方を渡す。違うのは除いた元の値だけ。残した元と会話自身の制限は
/// 呼び手の compute でもう一度重なる。送るための値には使わない。
pub fn exclude_copies(
    kept: &mut [ThreadFlow],
    original: &[ThreadFlow],
    reads: impl Fn(&[Name], usize) -> usize,
) {
    let mut removed = original.to_vec();
    let open = || Item::Source(Kept::new(None, Some(Visibility::open())));
    for (flow, own) in removed.iter_mut().zip(kept.iter()) {
        flow.value = Visibility::open();
        for (turn, now) in flow.turns.iter_mut().zip(&own.turns) {
            for (item, new) in turn.items.iter_mut().zip(&now.items) {
                match item {
                    Item::Written { last, .. } => *last = Some(Visibility::open()),
                    _ if item == new => *item = open(),
                    _ => {}
                }
            }
        }
    }
    let Ok(mask) = compute(&removed, &[]) else {
        return;
    };
    for flow in kept {
        for turn in &mut flow.turns {
            for (at, item) in turn.items.iter_mut().enumerate() {
                if let Item::Carried { value, .. } = item {
                    // 写した時までの分だけ。後で開いた元を理由に、先にあった制限を消さない
                    let when = Written {
                        thread: flow.id,
                        turn: turn.no,
                        reads: reads(&turn.names, at),
                    };
                    let Some(excluded) = mask.written(when) else {
                        continue;
                    };
                    // 写しにだけ残っている不可は、除いた元で説明できるものだけを外す
                    *value = Visibility::open().tighten(&excluded, value);
                }
            }
        }
    }
}

fn start(flow: &ThreadFlow) -> Result<Thread, BrokenFlow> {
    let mut sorted: Vec<&TurnFlow> = flow.turns.iter().collect();
    sorted.sort_by_key(|t| t.sending.order);
    let mut turns: BTreeMap<TurnNo, Node> = BTreeMap::new();
    let mut order: Vec<TurnNo> = Vec::new();
    let mut known = TurnSet::default();
    let mut last = None;
    for turn in sorted {
        if last == Some(turn.sending.order) {
            return Err(BrokenFlow::SameOrder(flow.id, turn.no));
        }
        last = Some(turn.sending.order);
        let context = match &turn.sending.context {
            Some(context) => context.clone(),
            None => known.clone(),
        };
        let unknown = context.minus(&known);
        let later = |t: &TurnFlow| unknown.contains(t.no);
        if flow.turns.iter().any(later) {
            return Err(BrokenFlow::ContextFromLater(flow.id, turn.no));
        }
        // 最後に応答したものが含んでいる分は、たどらない
        let nearest = order.iter().rev().find(|no| context.contains(**no));
        let covered = nearest.and_then(|no| turns.get(no)).map(|n| &n.context);
        let extra = match covered {
            Some(covered) => context.minus(covered),
            None => context.clone(),
        };
        let node = Node {
            undone: turn.undone,
            source: turn.items.clone(),
            names: turn.names.clone(),
            after: extra.minus(&unknown).iter().collect(),
            missing: !unknown.is_empty(),
            context,
            start: Known::sure(Visibility::open()),
            items: turn
                .items
                .iter()
                .map(|_| Known::sure(Visibility::open()))
                .collect(),
        };
        if turns.insert(turn.no, node).is_some() {
            return Err(BrokenFlow::DuplicateTurn(flow.id, turn.no));
        }
        order.push(turn.no);
        known = known.and(&[turn.no].into_iter().collect());
    }
    let value = flow.value.clone();
    Ok(Thread {
        value,
        turns,
        order,
    })
}

impl Values {
    /// 今の計算から求め直した、Turnの始めの値と、読んだものの値。
    fn step(&self, id: ThreadId, no: TurnNo) -> Option<(Known, Vec<Known>)> {
        let thread = self.threads.get(&id)?;
        let node = thread.turns.get(&no)?;
        let items = node.source.iter().map(|i| self.item(i)).collect();
        let start = if node.missing {
            Known::unsure()
        } else {
            let before = node.after.iter().filter_map(|no| thread.turns.get(no));
            let mut parts: Vec<_> = before.map(Node::end).collect();
            parts.push(Known::sure(thread.value.clone()));
            Known::all(parts.iter())
        };
        Some((start, items))
    }

    fn item(&self, item: &Item) -> Known {
        match item {
            Item::Source(kept) => Known::sure(kept.usable()),
            Item::Carried { value, .. } => Known::sure(value.clone()),
            // 元のTurnがなければ、最後に確かめた値。覚えていなければ、送れないものとする
            Item::Written { from, last } => self.known(*from).unwrap_or_else(|| {
                let last = last.clone();
                Known::sure(last.unwrap_or_else(Visibility::closed))
            }),
        }
    }

    fn known(&self, from: Written) -> Option<Known> {
        Some(self.node(from.thread, from.turn)?.at(from.reads))
    }

    fn node(&self, thread: ThreadId, no: TurnNo) -> Option<&Node> {
        self.threads.get(&thread)?.turns.get(&no)
    }

    /// Turnの終わりの値。
    pub fn turn(&self, thread: ThreadId, no: TurnNo) -> Option<Visibility> {
        Some(self.node(thread, no)?.end().value)
    }

    /// 依頼、返信、現在地の値。書いたTurnがなければ `None`。
    pub fn written(&self, from: Written) -> Option<Visibility> {
        Some(self.known(from)?.value)
    }

    /// 今も効く許し。
    pub fn cleared(&self) -> &[Clearance] {
        &self.cleared
    }

    /// 利用者が、今の値を見て許した。
    pub fn allow(&mut self, clearance: Clearance) {
        self.cleared.push(clearance);
    }

    /// 元の値、Threadの値、Turnが変わった後に計算し直す。効かなくなった許しは、ここで外れる。
    ///
    /// わけを持たない許しは、この値を見て許したものとする。
    pub fn recompute(&self, threads: &[ThreadFlow]) -> Result<Recomputed, BrokenFlow> {
        let seen = |c: &Clearance| {
            let mut c = c.clone();
            let now = || self.reasons(c.thread, &c.turns, &c.provider);
            c.seen = Some(c.seen.take().unwrap_or_else(now));
            c
        };
        let cleared: Vec<Clearance> = self.cleared.iter().map(seen).collect();
        let values = compute(threads, &cleared)?;
        let gone = |(_, c): &(&Clearance, &Clearance)| !values.cleared.contains(c);
        let expired = self.cleared.iter().zip(&cleared).filter(gone);
        let expired = expired.map(|(old, _)| old.clone()).collect();
        let mut changed = Vec::new();
        for (id, thread) in &values.threads {
            let first = thread.turns.iter().find(|(no, node)| {
                let old = self.turn(*id, **no);
                old.is_some_and(|old| old != node.end().value)
            });
            changed.extend(first.map(|(no, _)| (*id, *no)));
        }
        Ok(Recomputed {
            values,
            expired,
            changed,
        })
    }

    /// これらのTurnの内容を、このプロバイダに送れない元。元の資料まで、たどれるだけたどる。
    ///
    /// 値だけから決まり、許しには依らない。
    pub fn reasons(&self, thread: ThreadId, turns: &TurnSet, to: &Provider) -> BTreeSet<Denial> {
        let mut found = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let whole = |no: TurnNo| Written {
            thread,
            turn: no,
            reads: self.node(thread, no).map_or(0, |n| n.source.len()),
        };
        let mut next: Vec<Written> = turns.iter().map(whole).collect();
        while let Some(at) = next.pop() {
            if !seen.insert(at) {
                continue;
            }
            let Some(node) = self.node(at.thread, at.turn) else {
                found.insert(Denial::Unrecorded(at.thread, at.turn));
                continue;
            };
            if self
                .threads
                .get(&at.thread)
                .is_some_and(|t| !t.value.allows(to))
            {
                found.insert(Denial::Thread(at.thread));
            }
            if node.missing || at.reads > node.source.len() {
                found.insert(Denial::Unrecorded(at.thread, at.turn));
            }
            next.extend(node.after.iter().filter_map(|no| {
                let reads = self.node(at.thread, *no)?.source.len();
                Some(Written {
                    thread: at.thread,
                    turn: *no,
                    reads,
                })
            }));
            for (i, item) in node.source.iter().enumerate().take(at.reads) {
                match item {
                    Item::Written { from, .. } if self.node(from.thread, from.turn).is_some() => {
                        next.push(*from);
                    }
                    item if !self.item(item).value.allows(to) => {
                        let name = node.names.get(i).copied().unwrap_or_else(|| Name::at(i));
                        found.insert(Denial::Item(at.thread, at.turn, name));
                    }
                    _ => {}
                }
            }
        }
        found
    }

    /// 会話のTurnを、応答した順に調べる。
    ///
    /// 写した値の「送れない」を数えないのは、その元が、先に応答したTurnのうち許しがあるから渡せるものに
    /// あるときだけ。先のTurnだけを根拠にするので、自分で自分を許す形にはならない。
    fn walk(&self, id: ThreadId, thread: &Thread, to: &Provider) -> Walk {
        let mut walk = Walk::default();
        let open = thread.value.allows(to);
        let here = self.cleared.iter();
        let cleared: Vec<&TurnSet> = here
            .filter(|c| c.thread == id && c.provider == *to)
            .map(|c| &c.turns)
            .collect();
        for no in &thread.order {
            let Some(node) = thread.turns.get(no) else {
                continue;
            };
            let base = |run: &Run| open && !run.blocked.iter().any(|b| node.context.contains(*b));
            let without = Pass {
                seen: false,
                base: base(&walk.without),
                until: self.until(id, thread, *no, node, to, &walk, false),
            };
            let with = Pass {
                seen: cleared.iter().any(|turns| turns.contains(*no)),
                base: base(&walk.with),
                until: self.until(id, thread, *no, node, to, &walk, true),
            };
            walk.without.add(*no, node, without);
            walk.with.add(*no, node, with);
            if walk.relies(node, *no, node.items.len()) {
                walk.by_clearance.push(*no);
            }
        }
        walk
    }

    /// このTurnの、渡せない最初の読んだもの。`walk` には、先に応答したTurnだけが入っている。
    #[allow(clippy::too_many_arguments)]
    fn until(
        &self,
        id: ThreadId,
        thread: &Thread,
        no: TurnNo,
        node: &Node,
        to: &Provider,
        walk: &Walk,
        with: bool,
    ) -> usize {
        let run = if with { &walk.with } else { &walk.without };
        let ok = |at: usize, item: &Item, known: &Known| match item {
            // 同じ会話で書かれたものは、そこまでを、この会話の中で渡せるかで決める
            Item::Written { from, .. } if from.thread == id => {
                let earlier = run.turns.get(&from.turn).zip(thread.turns.get(&from.turn));
                match earlier {
                    Some((pass, origin)) => pass.at(origin, from.reads),
                    // このTurnで前に読んだ所までは、ここまでで調べてある
                    None if from.turn == no && from.reads <= at => node.sure(from.reads),
                    None => known.value.allows(to),
                }
            }
            Item::Carried { of, .. } => {
                known.value.allows(to) || with && self.explained(id, thread, node, at, of, walk)
            }
            _ => known.value.allows(to),
        };
        let mut read = node.source.iter().zip(&node.items).enumerate();
        let first = read.find(|(at, (item, known))| !ok(*at, item, known));
        first.map_or(node.items.len(), |(at, _)| at)
    }

    /// 写した値の「送れない」が、許して渡せるようになった元から来ているか。
    fn explained(
        &self,
        id: ThreadId,
        thread: &Thread,
        node: &Node,
        at: usize,
        of: &CarriedOf,
        walk: &Walk,
    ) -> bool {
        match of {
            // 指しているTurnの全部が、この会話の中で渡せて、その中に、許しがあるから渡せるものがある
            CarriedOf::Turns(turns) => {
                turns.iter().all(|no| walk.with.passes(no))
                    && walk.by_clearance.iter().any(|no| turns.contains(*no))
            }
            // 会話に入っていた前のTurnか、ここまでに読んだ同じ会話のTurnに、許しがあるから渡せるものがある
            CarriedOf::Stored => {
                let mut before = walk.by_clearance.iter();
                let read = |item: &Item| match item {
                    Item::Written { from, .. } if from.thread == id => {
                        let origin = thread.turns.get(&from.turn);
                        origin.is_some_and(|n| walk.relies(n, from.turn, from.reads))
                    }
                    _ => false,
                };
                before.any(|no| node.context.contains(*no)) || node.source.iter().take(at).any(read)
            }
        }
    }

    /// このプロバイダに渡せないTurn。応答した順。
    fn blocked(&self, id: ThreadId, thread: &Thread, to: &Provider) -> Vec<TurnNo> {
        let walk = self.walk(id, thread, to);
        let blocked = thread.order.iter().copied();
        blocked
            .filter(|no| walk.with.blocked.contains(no))
            .collect()
    }

    /// 替える先に、この会話を渡せるかを確かめる（切替の確認）。
    ///
    /// 同じプロバイダで続けるときと、新しいSessionを始めるときも、今のプロバイダを渡して使う。
    /// `left_out` は、前の切替で、この会話から抜いてあるTurn。
    /// Threadの記録がなければ `None`。確かめられないので、替えない。
    pub fn check_switch(
        &self,
        id: ThreadId,
        to: &Provider,
        left_out: &TurnSet,
    ) -> Option<SwitchCheck> {
        let thread = self.threads.get(&id)?;
        let blocked = self.blocked(id, thread, to);
        let live = thread.order.iter().copied().filter(|no| {
            let undone = thread.turns.get(no).is_some_and(|n| n.undone);
            !undone && !left_out.contains(*no)
        });
        let live: Vec<TurnNo> = live.collect();
        let first = live.iter().position(|no| blocked.contains(no));
        let (before, after) = live.split_at(first.unwrap_or(live.len()));
        let unsure = |no: &TurnNo| thread.turns.get(no).is_some_and(|n| !n.end().sure);
        Some(SwitchCheck {
            unverified: after.iter().copied().filter(unsure).collect(),
            blocked: after
                .iter()
                .copied()
                .filter(|no| blocked.contains(no))
                .collect(),
            until: first.and(before.last().copied()),
            leave_out: left_out.and(&after.iter().copied().collect()),
            thread_denied: !thread.value.allows(to),
        })
    }

    /// 現在地の版、依頼、返信を、`receiver` のThreadで、このプロバイダに渡せるか。
    ///
    /// 利用者の許しは、書いたThreadの中で渡すときだけに効く。別のThreadへ渡すときは、改めて確かめる。
    pub fn can_give(&self, from: Written, receiver: ThreadId, to: &Provider) -> CanGive {
        let node = self.node(from.thread, from.turn);
        let (Some(thread), Some(node)) = (self.threads.get(&from.thread), node) else {
            return CanGive::Unverified;
        };
        let known = node.at(from.reads);
        let allowed = if from.thread == receiver {
            let walk = self.walk(receiver, thread, to);
            let pass = walk.with.turns.get(&from.turn);
            pass.is_some_and(|pass| pass.at(node, from.reads))
        } else {
            known.value.allows(to)
        };
        match (known.sure, allowed) {
            (false, _) => CanGive::Unverified,
            (true, true) => CanGive::Yes,
            (true, false) => CanGive::No,
        }
    }
}

/// 渡せるかの答え。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanGive {
    Yes,
    /// 送れない。そのThreadの中で渡すなら、利用者が見て許せる。
    No,
    /// 読んだものの記録が足りず、確かめられない。利用者が許しても渡さない。
    Unverified,
}

/// 切替の確認の答え。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchCheck {
    blocked: Vec<TurnNo>,
    unverified: Vec<TurnNo>,
    until: Option<TurnNo>,
    leave_out: TurnSet,
    thread_denied: bool,
}

/// 替えようとしているもの。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchBy {
    User,
    /// 利用上限による自動の切替。
    UsageLimit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchAnswer {
    Go,
    /// 替えずに、選び方を利用者に示す。
    Ask,
    /// 切り替えずに、利用者に知らせる。
    Stay,
}

impl SwitchCheck {
    /// 送れない最初のTurn。応答した順で見る。
    pub fn first_blocked(&self) -> Option<TurnNo> {
        self.blocked.first().copied()
    }

    /// 送れないTurn。応答した順。
    pub fn blocked(&self) -> &[TurnNo] {
        &self.blocked
    }

    /// 送れないTurnのうち、「確かめられない」もの。利用者が許しても渡せないので、抜くしかない。
    pub fn unverified(&self) -> &[TurnNo] {
        &self.unverified
    }

    /// 送れないものがあるとき、「ここまでで続ける」と勧められる最後のTurn。`None` なら、一つもない。
    pub fn sendable_until(&self) -> Option<TurnNo> {
        self.until
    }

    /// 「ここまでで続ける」を選んだとき、会話から抜くTurn。前に抜いたものも含む。
    /// 送ると決めるとき（T3）に、そのまま渡す。
    pub fn leave_out(&self) -> &TurnSet {
        &self.leave_out
    }

    /// Threadの値そのものが、送れない設定になっている。Turnがなくても替えられない。
    pub fn thread_denied(&self) -> bool {
        self.thread_denied
    }

    pub fn answer(&self, by: SwitchBy) -> SwitchAnswer {
        match by {
            _ if self.blocked.is_empty() && !self.thread_denied => SwitchAnswer::Go,
            SwitchBy::User => SwitchAnswer::Ask,
            SwitchBy::UsageLimit => SwitchAnswer::Stay,
        }
    }
}
