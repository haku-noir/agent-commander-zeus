//! 届ける知らせ（11章「変化を入力にする」「`resync` を受けたとき」）。
//!
//! 流れは、変化を読むときも、控えから戻った相手を読み直すときも同じ。
//!
//! 1. [`interest`] で、変化の種類から、対象を読み直すかを決める。
//! 2. 呼ぶ側が、対象の履歴を読む。
//! 3. [`to_deliver`] が、履歴と届けた知らせの鍵から、入力にするものを決める。
//!
//! 答えの入力、鍵、新しい位置は、呼ぶ側が一度に保存する。取り直す対象があれば、位置は進めない。

use alloc::vec::Vec;

use crate::input::ThreadId;

/// 操作ID。WMHとKBPを通じて重ならない。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OpId(pub u128);

/// 担当（WMHのActor）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActorId(pub u128);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Product {
    Wmh,
    Kbp,
}

/// 決まったことを待つ対象。版は含めない。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Target {
    Question(u128),
    /// 差し戻しと受入は、Taskではなく報告に付く。
    Report(u128),
    Goal(u128),
    Proposal(u128),
}

/// 変化を見て、することの種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interest {
    /// 対象の履歴を読み、[`to_deliver`] に渡す。
    Ruling,
    /// 公開範囲が変わった。値を読み直す。
    Value,
    /// 本文が消された。写しも消すか、利用者に示す。
    Redacted,
    /// 実体が失われた。写しは残してよい。
    Lost,
    Nothing,
    /// 知らない種類。対象を読み直す。
    Reread,
}

/// `changes` の1件に、どう応じるか。`kind` は参照の種類、`change` は変化の種類。
pub fn interest(product: Product, kind: &str, change: &str) -> Interest {
    use Interest as I;
    match (product, kind, change) {
        (_, _, "visibility") => I::Value,
        (_, _, "redacted") => I::Redacted,
        (Product::Wmh, _, "lost") => I::Lost,
        (Product::Wmh, "question", "answer" | "state")
        | (Product::Wmh, "report", "acceptance")
        | (Product::Wmh, "goal", "state")
        | (Product::Kbp, "proposal", "state") => I::Ruling,
        (
            Product::Wmh,
            _,
            "created" | "version" | "state" | "edited" | "run" | "answer" | "acceptance"
            | "assessment" | "assignment" | "rights" | "link" | "integration" | "replaced",
        )
        | (Product::Kbp, _, "state") => I::Nothing,
        _ => I::Reread,
    }
}

/// 操作した人。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Operator {
    Actor(ActorId),
    /// 担当のないThread（KBPの `acz:thread/<ID>`）。
    Thread(ThreadId),
    /// 操作した人がいないか、分からない。
    Nobody,
}

/// 決まったこと。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ruled {
    Answered,
    AskedBack,
    Concluded,
    QuestionWithdrawn,
    Accepted,
    Returned,
    AcceptanceUndone,
    GoalJudged,
    ProposalAccepted,
    ProposalReturned,
    ProposalRejected,
    /// 代理の記録の取り消し。`recorded_by` は、代わりに記録した人。
    ProxyUndone {
        recorded_by: Operator,
    },
    /// 届けないもの（問いを後で決める、直した版が出た、など）。履歴から落とさずに、これとして渡す。
    /// 落とすと、変化に出た操作が見つからないので、取り直し続ける。
    Other,
}

impl Ruled {
    /// 理由を添えて届けるもの。
    pub fn needs_reason(self) -> bool {
        matches!(
            self,
            Ruled::Returned
                | Ruled::AcceptanceUndone
                | Ruled::ProposalReturned
                | Ruled::ProposalRejected
                | Ruled::ProxyUndone { .. }
        )
    }
}

/// 対象の履歴の1件。取り消しは、取り消した操作のIDで、別の1件にする（KBPの `withdrawn.op`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ruling {
    pub op: OpId,
    pub what: Ruled,
    pub by: Operator,
}

/// 決まったことを待っている側。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listeners {
    /// 待っている対象の記録（`awaited`）にあるThread。続きをするThreadがあれば、そこへ届ける。
    Awaited(Vec<ThreadId>),
    /// 記録がないときだけ使う。その担当の今のThreadへ届ける。
    Actors(Vec<ActorId>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subject {
    pub target: Target,
    pub listeners: Listeners,
    pub history: History,
}

/// 対象の履歴を読んだ結果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum History {
    /// 全部を読めた。古い順。
    Read(Vec<Ruling>),
    /// 対象がないと確かめた（`not_found`、`lost`）。
    Gone,
    /// 取れなかった（時間切れ、`unavailable`、途中で切れた）。
    Unavailable,
}

/// Threadと担当の結び付き。外した後のものも含める。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub thread: ThreadId,
    pub actor: Option<ActorId>,
    /// 今も使っているか。担当を別のThreadへ移したら偽。
    pub current: bool,
    /// 消したか、保管した。
    pub gone: bool,
    /// 起動したThread。利用者が作ったなら `None`。
    pub started_by: Option<ThreadId>,
    /// 担当を続けるか替えるかして、この続きをする新しいThread（[`Bind::continues`]）。
    ///
    /// [`Bind::continues`]: crate::Bind::continues
    pub continued_by: Option<ThreadId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum About {
    /// 決まったこと。
    Ruling,
    /// 届けた後に、相手が控えから戻って、履歴に残っていないこと。
    Vanished,
}

/// 届ける相手。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Recipient {
    Thread(ThreadId),
    /// 届ける相手のThreadがないので、利用者にだけ示す。
    User,
}

/// 届けた知らせの鍵（ACZ-30）。更新番号は、控えから戻した後に使い回され得るので入れない。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeliveredKey {
    pub op: OpId,
    pub target: Target,
    pub to: Recipient,
    pub about: About,
}

/// どこまでを見るか。
#[derive(Clone, Copy, Debug)]
pub enum Look<'a> {
    /// `changes` に出てきた、対象と操作の組だけ。[`interest`] が `Ruling` としたものをすべて渡す。
    Changes(&'a [(Target, OpId)]),
    /// 相手が控えから戻った（`resync`）。待っている対象と、届けたことのある対象を、すべて渡す。
    Resync,
}

/// 届けるもの。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub key: DeliveredKey,
    /// 消えたことの知らせでは `None`。
    pub what: Option<Ruled>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Feed {
    /// 入力と鍵を、一緒に保存する。
    pub deliver: Vec<Delivery>,
    /// 利用者にだけ示す。知らせと鍵を、一緒に保存する。
    pub user_only: Vec<Delivery>,
    /// 履歴を取り直す対象。空でない間は、位置を進めない。
    pub retry: Vec<Target>,
}

impl Feed {
    /// 新しい位置を保存してよいか。偽でも、`deliver` と `user_only` は保存してよい。鍵があるので、
    /// 取り直しても二度届かない。
    pub fn may_advance(&self) -> bool {
        self.retry.is_empty()
    }

    fn retry(&mut self, target: Target) {
        if !self.retry.contains(&target) {
            self.retry.push(target);
        }
    }
}

/// 履歴と、届けた知らせの鍵から、まだ届けていないものを選ぶ。
///
/// 同じ鍵のものは二度返さない。仕事を続けたり替えたりしていれば、前のThreadに届けたものも、
/// 届けたものとして数える。保存する前に落ちても、もう一度呼べば同じ答えになる。
///
/// そのため、前のThreadでまだ送っていない知らせの入力は、担当を移すときに、呼ぶ側が移った先へ移す。
/// ここからは、もう一度は出ない。
///
/// 履歴を取れなかった対象と、変化に出た操作が履歴に見つからない対象は、`retry` に入る。
/// 「履歴から消えた」とするのは、履歴を取れたか、対象がないと確かめたときだけ。
pub fn to_deliver(
    subjects: &[Subject],
    look: Look,
    seats: &[Attachment],
    delivered: &[DeliveredKey],
) -> Feed {
    let mut feed = Feed::default();
    if let Look::Changes(ops) = look {
        for (target, op) in ops {
            let found = subjects.iter().find(|s| s.target == *target);
            let known = found.is_some_and(|s| match &s.history {
                History::Read(rulings) => rulings.iter().any(|r| r.op == *op),
                History::Gone => true,
                History::Unavailable => false,
            });
            if !known {
                feed.retry(*target);
            }
        }
    }
    for subject in subjects {
        let rulings = match &subject.history {
            History::Read(rulings) => &rulings[..],
            History::Gone => &[],
            History::Unavailable => {
                feed.retry(subject.target);
                continue;
            }
        };
        for ruling in rulings.iter().filter(|r| r.what != Ruled::Other) {
            let listed = |ops: &[(Target, OpId)]| ops.contains(&(subject.target, ruling.op));
            if matches!(look, Look::Changes(ops) if !listed(ops)) {
                continue;
            }
            for listener in listeners(subject, ruling) {
                let to = current_thread(listener, seats);
                if to.is_some_and(|thread| did_it_itself(thread, ruling.by, seats)) {
                    continue;
                }
                let what = Some(ruling.what);
                feed.add(
                    ruling.op,
                    subject.target,
                    listener,
                    to,
                    what,
                    seats,
                    delivered,
                );
            }
        }
        if matches!(look, Look::Resync) {
            let mine = delivered.iter().filter(|k| k.target == subject.target);
            for key in mine.filter(|k| k.about == About::Ruling) {
                // 利用者にだけ示したものが消えても、待っているThreadはない
                let Recipient::Thread(thread) = key.to else {
                    continue;
                };
                if !rulings.iter().any(|r| r.op == key.op) {
                    let listener = Listener::Thread(thread);
                    let to = current_thread(listener, seats);
                    feed.add(key.op, key.target, listener, to, None, seats, delivered);
                }
            }
        }
    }
    feed
}

impl Feed {
    /// まだ届けていなければ加える。`what` がなければ、履歴から消えたことの知らせ。
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        op: OpId,
        target: Target,
        listener: Listener,
        to: Option<ThreadId>,
        what: Option<Ruled>,
        seats: &[Attachment],
        delivered: &[DeliveredKey],
    ) {
        let about = match what {
            Some(_) => About::Ruling,
            None => About::Vanished,
        };
        let key = DeliveredKey {
            op,
            target,
            to: to.map_or(Recipient::User, Recipient::Thread),
            about,
        };
        let same = |k: &DeliveredKey| {
            (k.op, k.target, k.about) == (op, target, about)
                && match k.to {
                    Recipient::Thread(thread) => same_side(listener, to, thread, seats),
                    Recipient::User => to.is_none(),
                }
        };
        let list = match to {
            Some(_) => &mut self.deliver,
            None => &mut self.user_only,
        };
        if !delivered.iter().any(same) && !list.iter().any(|d| d.key == key) {
            list.push(Delivery { key, what });
        }
    }
}

fn seat_of(thread: ThreadId, seats: &[Attachment]) -> Option<&Attachment> {
    seats.iter().find(|s| s.thread == thread)
}

/// 続きをするThreadを、終わりまでたどる。記録がないか、輪になっていれば `None`。
fn end_of(thread: ThreadId, seats: &[Attachment]) -> Option<&Attachment> {
    let mut at = seat_of(thread, seats)?;
    for _ in 0..seats.len() {
        match at.continued_by {
            Some(next) => at = seat_of(next, seats)?,
            None => return Some(at),
        }
    }
    None
}

/// 同じ仕事を続けてきたThreadか。
fn same_work(a: ThreadId, b: ThreadId, seats: &[Attachment]) -> bool {
    let end = |thread| end_of(thread, seats).map(|s| s.thread);
    a == b || (end(a).is_some() && end(a) == end(b))
}

/// `thread` に届けたものを、`to` に届けたものとして数えるか。続きのつながりだけで見る。
///
/// 担当で届ける相手を決めたとき（記録がないとき）だけは、その担当に届けたものも数える。空いた担当を
/// 別の仕事に使ったときに、前の仕事で届けた判断が、まとめて届くのを防ぐため。
fn same_side(
    listener: Listener,
    to: Option<ThreadId>,
    thread: ThreadId,
    seats: &[Attachment],
) -> bool {
    if to.is_some_and(|to| same_work(to, thread, seats)) {
        return true;
    }
    match listener {
        Listener::Thread(own) => same_work(own, thread, seats),
        Listener::Actor(actor) => seat_of(thread, seats).is_some_and(|s| s.actor == Some(actor)),
    }
}

/// 届ける相手の決め方。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listener {
    Thread(ThreadId),
    Actor(ActorId),
}

/// 待っている側。代理の記録の取り消しは、代わりに記録した担当にも届ける。
fn listeners(subject: &Subject, ruling: &Ruling) -> Vec<Listener> {
    let mut all: Vec<Listener> = match &subject.listeners {
        Listeners::Awaited(threads) => threads.iter().copied().map(Listener::Thread).collect(),
        Listeners::Actors(actors) => actors.iter().copied().map(Listener::Actor).collect(),
    };
    if let Ruled::ProxyUndone { recorded_by } = ruling.what {
        all.extend(match recorded_by {
            Operator::Actor(actor) => Some(Listener::Actor(actor)),
            Operator::Thread(thread) => Some(Listener::Thread(thread)),
            Operator::Nobody => None,
        });
    }
    all
}

/// 今のThread。片付け済みか、なければ `None`。
///
/// 担当が前にいたThreadから、続きの先を推し量らない。空いた担当を別の仕事に使うと、違う相手に届く。
fn current_thread(listener: Listener, seats: &[Attachment]) -> Option<ThreadId> {
    let seat = match listener {
        Listener::Thread(thread) => end_of(thread, seats),
        Listener::Actor(actor) => {
            let mine = seats.iter().filter(|s| s.actor == Some(actor) && s.current);
            // 使えるのは一つだけのはず。もし二つあっても、並びの順で答えを変えない
            mine.min_by_key(|s| s.thread)
        }
    };
    seat.filter(|s| !s.gone).map(|s| s.thread)
}

/// 届ける相手が自分で行ったことか。
///
/// 今の担当か、同じ仕事を続けてきた前の担当で、今は別の仕事をしていない人。別の仕事をしている人が
/// 行ったことは、この仕事の側では知らない。
fn did_it_itself(thread: ThreadId, by: Operator, seats: &[Attachment]) -> bool {
    match by {
        Operator::Thread(who) => same_work(who, thread, seats),
        Operator::Actor(actor) => {
            let mut mine = seats.iter().filter(|s| s.actor == Some(actor));
            let mut busy = mine.clone().filter(|s| s.current && !s.gone);
            mine.any(|s| same_work(s.thread, thread, seats))
                && !busy.any(|s| !same_work(s.thread, thread, seats))
        }
        Operator::Nobody => false,
    }
}
