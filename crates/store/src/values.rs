//! AIに送ってよいかの値を、DBの記録から計算する（docs/DETAIL.md 9章）。
//!
//! 計算そのものは `acz-rules`（[`compute`]）が行う。ここでは、DBの行を、その入力に組み立てるだけ。値の決め方を
//! 二か所に書くと、片方だけが緩くなるので、値の要る所は、必ずここを通す。
//!
//! 一つのTurnが読んだものは、保存してあるTurnの値、届いた入力、渡したものと開いたもの（`given_items`）の順に並べる。
//! 依頼、返信、現在地の「それまでに読んだものの数」は、`given_items` の、省いていない行の数を指す。
//!
//! 保存するTurnの値は、[`sent`] と [`opened`] が、直接つながるものの保存してある値だけから決める。[`Computed`]
//! は全部の会話を読むので、保存の中では使わない。保存した後に元が厳しくなった分は、[`crate::follow`] が伝える。
//!
//! 保存するTurnの値には、その会話自身の値（`threads.ai`）を入れない。使うときに合わせる。入れると、利用者が緩めても、
//! 戻せない。ほかの会話へ渡すとき（[`letter`]、[`of_reference`]）は、送り手の会話の値も合わせる。

use std::collections::{BTreeMap, BTreeSet};

use acz_rules::{
    BrokenFlow, CanGive, CarriedOf, Clearance, Denial, Item, Kept, Name, Provider, Sending,
    SwitchCheck, ThreadFlow, ThreadId, TurnFlow, TurnNo, TurnSet, Values, Visibility, Written,
    combine, compute,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::ai::{Access, AiValue};
use crate::{StoreError, Ulid, clearances, digest};

mod origins;

pub use origins::{OutsideOrigin, Reread};
pub(crate) use origins::{Traced, origins, reopened};

fn access(value: Access) -> acz_rules::Access {
    match value {
        Access::Allow => acz_rules::Access::Allow,
        Access::Deny => acz_rules::Access::Deny,
    }
}

pub(crate) fn to_rules(value: &AiValue) -> Visibility {
    let except = value.except();
    Visibility::new(
        access(value.all()),
        except.map(|(name, value)| (Provider(name.to_owned()), access(value))),
    )
}

pub(crate) fn from_rules(value: &Visibility) -> AiValue {
    let access = |value| match value {
        acz_rules::Access::Allow => Access::Allow,
        acz_rules::Access::Deny => Access::Deny,
    };
    let except = value.except();
    let except = except.map(|(name, value)| (name.0.clone(), access(value)));
    // 名前の形が違えば、書けない値なので、どこにも送れないものにする
    AiValue::new(access(value.all()), except).unwrap_or_else(|_| AiValue::closed())
}

/// DBの値。読めない値は、どこにも送れないものとして扱う
pub(crate) fn read(text: Option<String>) -> Option<Visibility> {
    let read = |text: String| text.parse().unwrap_or_else(|_| AiValue::closed());
    text.map(|text| to_rules(&read(text)))
}

/// 規則の側の番号。ACZの作った形でなければ、照合値から作る。計算の中で見分けるだけで、保存しない
pub(crate) fn thread_id(text: &str) -> ThreadId {
    let made = |_| {
        let digest = digest::of(text.as_bytes());
        let half: [u8; 16] = std::array::from_fn(|at| digest[at]);
        u128::from_be_bytes(half)
    };
    ThreadId(text.parse::<Ulid>().map_or_else(made, Ulid::number))
}

type At = (ThreadId, TurnNo);

/// 読んだもの一つ。`Written` の数は、まだ `given_items` の行の数
#[derive(Clone)]
enum Read {
    Source(Kept),
    /// 同じ会話のTurnを指す参照に写した値。元は、並べて積む `Written` でもたどれる
    Carried(Visibility, TurnSet),
    Written {
        at: At,
        /// `None` は、そのTurnのすべて
        rows: Option<u64>,
        last: Option<Visibility>,
    },
}

/// 名前の種類。どの記録の行から来たか。`part` は、一つの行から読んだものの中の番号
const START: u8 = 0;
const END: u8 = 1;
const INPUT: u8 = 2;
const GIVEN: u8 = 3;

/// 記録の一行から読んだものに、名前を付ける
fn named(kind: u8, row: u128, of: Vec<Read>) -> impl Iterator<Item = (Name, Read)> {
    let name = move |part| Name { kind, row, part };
    (0..).map(name).zip(of)
}

/// 一つのTurnが読んだもの。初めに入力までの値、終わりに保存してあるTurnの値が付く
#[derive(Default)]
struct Reads {
    all: Vec<(Name, Read)>,
    /// `given_items` を、この行の数まで読んだときの、`all` の数。初めは、入力だけを読んだとき
    upto: Vec<usize>,
}

/// 書いた所
#[derive(Clone)]
struct Message {
    at: At,
    rows: Option<u64>,
    /// 付いているTaskの値
    task: Option<Kept>,
    /// 書いた会話を消してある。読んだものの記録がないので、元はたどれない
    gone: bool,
}

/// すべての会話の値
pub(crate) struct Computed {
    values: Values,
    /// 会話の、すべてのTurnを合わせた値
    threads: BTreeMap<ThreadId, Visibility>,
    upto: BTreeMap<At, Vec<usize>>,
    messages: BTreeMap<String, Message>,
}

impl Computed {
    pub(crate) fn read(conn: &Connection) -> Result<Self, StoreError> {
        Self::build(conn, &|_| false, None)
    }

    /// 確認用の読み取りだけ。参照を省いても「書いた時までに読んだ数」は動かさない
    pub(crate) fn excluding(
        conn: &Connection,
        omit: &dyn Fn(&str) -> bool,
        original: &[ThreadFlow],
    ) -> Result<Self, StoreError> {
        Self::build(conn, omit, Some(original))
    }

    fn build(
        conn: &Connection,
        omit: &dyn Fn(&str) -> bool,
        original: Option<&[ThreadFlow]>,
    ) -> Result<Self, StoreError> {
        let messages = messages(conn, omit)?;
        let mut reads = inputs(conn, &messages, omit)?;
        given(conn, &messages, &mut reads, omit)?;
        let mut flows = flows(conn, &reads)?;
        if let Some(original) = original {
            acz_rules::exclude_copies(&mut flows, original, |names, at| {
                let name = names[at];
                match name.kind {
                    START => names
                        .iter()
                        .take_while(|n| n.kind != GIVEN && n.kind != END)
                        .count(),
                    GIVEN => {
                        at + names[at..]
                            .iter()
                            .take_while(|n| n.kind == GIVEN && n.row == name.row)
                            .count()
                    }
                    _ => at + 1,
                }
            });
        }
        let cleared = clearances::active(conn)?;
        // 記録の食い違った会話は外す。どこにも送れないものになり、そこから届いたものも、元をたどれない
        let values = loop {
            match compute(&flows, &cleared) {
                Ok(values) => break values,
                Err(
                    BrokenFlow::DuplicateThread(id)
                    | BrokenFlow::DuplicateTurn(id, _)
                    | BrokenFlow::SameOrder(id, _)
                    | BrokenFlow::ContextFromLater(id, _),
                ) => flows.retain(|flow| flow.id != id),
            }
        };
        let threads = flows.iter().map(|flow| {
            let turns = flow.turns.iter().map(|turn| values.turn(flow.id, turn.no));
            let turns: Vec<_> = turns.map(|value| value.unwrap_or_else(closed)).collect();
            (flow.id, combine(turns.iter().chain([&flow.value])))
        });
        let threads = threads.collect();
        let upto = reads.into_iter().map(|(at, reads)| (at, reads.upto));
        Ok(Self {
            values,
            threads,
            upto: upto.collect(),
            messages,
        })
    }

    /// 会話の値。すべてのTurnを合わせたもの
    pub(crate) fn thread(&self, thread: &str) -> AiValue {
        let found = self.threads.get(&thread_id(thread));
        found.map_or_else(AiValue::closed, from_rules)
    }

    /// Turnの終わりの値
    pub(crate) fn turn(&self, thread: &str, turn: i64) -> AiValue {
        let found = self.values.turn(thread_id(thread), number(turn));
        found.as_ref().map_or_else(AiValue::closed, from_rules)
    }

    /// `rows` 個を読んだ所で書いたものの値
    pub(crate) fn written(&self, thread: &str, turn: i64, rows: Option<i64>) -> AiValue {
        let at = (thread_id(thread), number(turn));
        let from = resolve(&self.upto, at, rows.map(i64::cast_unsigned));
        let found = self.values.written(from);
        found.as_ref().map_or_else(AiValue::closed, from_rules)
    }

    /// 依頼か返信の値。付いているTaskの値も合わせる
    pub(crate) fn message(&self, id: &str) -> AiValue {
        let Some(message) = self.messages.get(id) else {
            return AiValue::closed();
        };
        let written = self
            .values
            .written(resolve(&self.upto, message.at, message.rows))
            .unwrap_or_else(closed);
        let task = message.task.as_ref().map(Kept::usable);
        from_rules(&combine([&written].into_iter().chain(&task)))
    }

    /// `rows` 個を読んだ所で書いたものを、`receiver` の会話で、このプロバイダに渡してよいか
    pub(crate) fn can_give_written(
        &self,
        thread: &str,
        turn: i64,
        rows: Option<i64>,
        receiver: ThreadId,
        to: &str,
    ) -> CanGive {
        let at = (thread_id(thread), number(turn));
        let from = resolve(&self.upto, at, rows.map(i64::cast_unsigned));
        self.values.can_give(from, receiver, &Provider(to.into()))
    }

    /// 依頼か返信が、確かめた値で送れないと分かっているか。確かめられないだけなら偽
    pub(crate) fn forbids(&self, message: &str, receiver: ThreadId, to: &str) -> bool {
        let Some(message) = self.messages.get(message) else {
            return false;
        };
        let to = Provider(to.into());
        let from = resolve(&self.upto, message.at, message.rows);
        let task = message.task.as_ref().and_then(Kept::enforced);
        self.values.can_give(from, receiver, &to) == CanGive::No
            || task.is_some_and(|value| !value.allows(&to))
    }

    /// 依頼か返信を、`receiver` の会話で、このプロバイダに渡してよいか。付いているTaskも見る
    pub(crate) fn can_give(&self, message: &str, receiver: ThreadId, to: &str) -> CanGive {
        let Some(message) = self.messages.get(message) else {
            return CanGive::Unverified;
        };
        let to = Provider(to.into());
        let from = resolve(&self.upto, message.at, message.rows);
        let denied = |task: &Kept| !task.usable().allows(&to);
        match self.values.can_give(from, receiver, &to) {
            CanGive::Yes if message.task.as_ref().is_some_and(denied) => CanGive::No,
            answer => answer,
        }
    }
}

impl Computed {
    /// 利用者がこのTurnを許したとしたら、の計算にする。保存はしない
    pub(crate) fn allow(&mut self, thread: ThreadId, to: &str, turns: TurnSet) {
        self.values.allow(Clearance {
            thread,
            provider: Provider(to.into()),
            turns,
            seen: None,
        });
    }

    /// これらのTurnの「送れないわけ」。許しと一緒に残し、後で比べる
    pub(crate) fn denials(&self, thread: ThreadId, to: &str, turns: &TurnSet) -> BTreeSet<Denial> {
        self.values.reasons(thread, turns, &Provider(to.into()))
    }

    /// これまでの会話を、このプロバイダに渡せるか。`left_out` は、もう抜いてあるTurn
    pub(crate) fn check(&self, who: ThreadId, to: &str, left_out: &TurnSet) -> Option<SwitchCheck> {
        self.values
            .check_switch(who, &Provider(to.into()), left_out)
    }
}

pub(crate) fn closed() -> Visibility {
    Visibility::closed()
}

fn number(turn: i64) -> TurnNo {
    TurnNo(turn.cast_unsigned())
}

/// 行の数を、読んだものの数に直す。記録より多ければ、確かめられない
fn resolve(upto: &BTreeMap<At, Vec<usize>>, at: At, rows: Option<u64>) -> Written {
    let known = upto.get(&at).map_or(&[0][..], Vec::as_slice);
    // 初めの一つは、入力までの値。終わりの一つは、保存してあるTurnの値
    let reads = match rows {
        None => known.last().map(|all| all + 2),
        Some(rows) => {
            let rows = usize::try_from(rows).ok();
            rows.and_then(|rows| known.get(rows)).map(|some| some + 1)
        }
    };
    let reads = reads.unwrap_or(usize::MAX);
    Written {
        thread: at.0,
        turn: at.1,
        reads,
    }
}

/// 参照の値。参照がなければ、値は要らない
fn kept(row: &Row<'_>, source: usize) -> Result<Kept, StoreError> {
    Ok(Kept::new(
        read(row.get(source)?),
        read(row.get(source + 1)?),
    ))
}

/// このTurnに入る、WMHとKBPからの入力のうち、`provider` に送れないか、確かめたことのないもの
pub(crate) fn outside_denied(
    conn: &Connection,
    me: &str,
    turn: i64,
    provider: &str,
) -> Result<Vec<(String, bool)>, StoreError> {
    let sql =
        "SELECT id, source_ai, enforced_ai FROM turn_inputs WHERE thread_id = ?1 AND turn = ?2
               AND withdrawn_at IS NULL AND origin_ref NOT NULL ORDER BY id";
    let mut find = conn.prepare_cached(sql)?;
    let mut rows = find.query(params![me, turn])?;
    let provider = Provider(provider.into());
    let mut denied = vec![];
    while let Some(row) = rows.next()? {
        let value = kept(row, 1)?;
        if !value.usable().allows(&provider) {
            denied.push((row.get(0)?, value.enforced().is_some()));
        }
    }
    Ok(denied)
}

fn source(
    row: &Row<'_>,
    at: usize,
    reference: Option<&str>,
    omit: &dyn Fn(&str) -> bool,
) -> Result<Kept, StoreError> {
    if reference.is_some_and(omit) {
        Ok(Kept::new(None, Some(Visibility::open())))
    } else {
        kept(row, at)
    }
}

fn messages(
    conn: &Connection,
    omit: &dyn Fn(&str) -> bool,
) -> Result<BTreeMap<String, Message>, StoreError> {
    let sql = "SELECT id, from_thread, from_turn, written_reads, task_ref || iif(task_version = 0, '', '@' || task_version), source_ai,
                      enforced_ai, (SELECT deleted_at IS NOT NULL FROM threads WHERE id = from_thread)
               FROM messages";
    let mut found = BTreeMap::new();
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let task: Option<String> = row.get(4)?;
        let message = Message {
            at: (thread_id(&row.get::<_, String>(1)?), number(row.get(2)?)),
            rows: Some(row.get::<_, i64>(3)?.cast_unsigned()),
            task: task
                .map(|one| source(row, 5, Some(&one), omit))
                .transpose()?,
            gone: row.get(7)?,
        };
        found.insert(row.get(0)?, message);
    }
    Ok(found)
}

/// `last` は、読んだときに確かめた値。書いた会話を消してあれば、これだけが残る
fn of_message(message: &Message, last: Option<Visibility>) -> Vec<Read> {
    let written = match last {
        Some(last) if message.gone => Read::Source(Kept::new(None, Some(last))),
        last => Read::Written {
            at: message.at,
            rows: message.rows,
            last,
        },
    };
    let task = message.task.clone().map(Read::Source);
    [written].into_iter().chain(task).collect()
}

/// 届いた入力。応答の初めに読む
fn inputs(
    conn: &Connection,
    messages: &BTreeMap<String, Message>,
    omit: &dyn Fn(&str) -> bool,
) -> Result<BTreeMap<At, Reads>, StoreError> {
    let sql =
        "SELECT i.thread_id, i.turn, i.message_id, i.kind IN ('request', 'question', 'reply', 'notice'),
                      i.origin_ref, i.source_ai, i.enforced_ai, q.turn, q.subject ->> '$.reads',
                      q.thread_id,
                      (SELECT ifnull(ai_start, ai) FROM turns AS t WHERE t.thread_id = i.thread_id AND number = i.turn),
                      (SELECT deleted_at IS NOT NULL FROM threads WHERE id = q.thread_id), i.id
               FROM turn_inputs AS i
               LEFT JOIN approvals AS q ON q.id = i.approval_id AND q.kind = 'ask'
               WHERE i.withdrawn_at IS NULL ORDER BY i.id";
    let mut found: BTreeMap<At, Reads> = BTreeMap::new();
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let at = (thread_id(&row.get::<_, String>(0)?), number(row.get(1)?));
        let reads = found.entry(at).or_default();
        let mut of = vec![];
        // ACZの知らせ（催促など）と取り下げは、本文を渡さない
        if row.get(3)?
            && let Some(id) = row.get::<_, Option<String>>(2)?
        {
            of.extend(match messages.get(&id) {
                // 送ったTurnの値には、送るまでに確かめた分が入っている
                Some(message) => of_message(message, read(row.get(10)?)),
                None => vec![Read::Source(Kept::default())],
            });
        }
        if let Some(reference) = row.get::<_, Option<String>>(4)? {
            of.push(Read::Source(source(row, 5, Some(&reference), omit)?));
        }
        // 問いへの答えは、尋ねた所まで読んで書かれたものとする。尋ねたのは、続きをする前の会話のこともある
        if let Some(asked) = row.get::<_, Option<i64>>(7)? {
            // 尋ねた会話を消してあれば、送るまでに確かめた分だけが残る
            let known = read(row.get(10)?).filter(|_| row.get(11).unwrap_or(false));
            of.push(match known {
                Some(known) => Read::Source(Kept::new(None, Some(known))),
                None => Read::Written {
                    at: (thread_id(&row.get::<_, String>(9)?), number(asked)),
                    rows: row.get::<_, Option<i64>>(8)?.map(i64::cast_unsigned),
                    last: None,
                },
            });
        }
        // 入力の番号も、会話の番号と同じ形なので、同じ読み方をする
        let input = thread_id(&row.get::<_, String>(12)?).0;
        reads.all.extend(named(INPUT, input, of));
    }
    for reads in found.values_mut() {
        reads.upto.push(reads.all.len());
    }
    Ok(found)
}

/// 渡したものと、開いたもの。省いたものは、読んでいない
fn given(
    conn: &Connection,
    messages: &BTreeMap<String, Message>,
    found: &mut BTreeMap<At, Reads>,
    omit: &dyn Fn(&str) -> bool,
) -> Result<(), StoreError> {
    let sql = "SELECT thread_id, turn, ref, source_ai, enforced_ai, position FROM given_items
               WHERE how <> 'omitted' ORDER BY thread_id, turn, position";
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let at = (thread_id(&row.get::<_, String>(0)?), number(row.get(1)?));
        let reads = found.entry(at).or_insert_with(|| Reads {
            all: vec![],
            upto: vec![0],
        });
        let reference: Option<String> = row.get(2)?;
        let own = source(row, 3, reference.as_deref(), omit)?;
        let mut inside = reference
            .as_deref()
            .and_then(|one| inside(one, messages, own.enforced()));
        // 読んでいるTurn自身は、もう読んだものだけでできている。元に数えると、自分のために送れなくなる
        let itself = |one: &Read| matches!(one, Read::Written { at: from, .. } if *from == at);
        let turns = reference.as_deref().and_then(|one| turns_of(one, at.0));
        let turns = turns.map(|turns| turns.minus(&TurnSet::from_ranges([(at.1, at.1)])));
        if turns.is_some() {
            inside = inside.map(|all| all.into_iter().filter(|one| !itself(one)).collect());
        }
        let mut of = vec![];
        match (&reference, &inside) {
            // ACZの中のものは、元のTurnから分かる。確かめた値もあれば、両方を使う
            (_, Some(_)) | (None, _) if own.enforced().is_none() => {}
            _ if turns.as_ref().is_some_and(TurnSet::is_empty) => {}
            // 確かめたことのない参照は、どこにも送れない
            _ => of.push(match turns {
                Some(turns) if own.enforced().is_some() => Read::Carried(own.usable(), turns),
                _ => Read::Source(own),
            }),
        }
        of.extend(inside.into_iter().flatten());
        let position = u128::from(row.get::<_, i64>(5)?.cast_unsigned());
        reads.all.extend(named(GIVEN, position, of));
        reads.upto.push(reads.all.len());
    }
    Ok(())
}

/// ACZの中の参照
enum Inside<'a> {
    /// 役割と作業場所。値がない
    Plain,
    Message(&'a str),
    /// 会話と、Turnの範囲
    Turns(&'a str, u64, u64),
}

/// たどれない形なら `None`
fn acz(reference: &str) -> Option<Inside<'_>> {
    let (kind, rest) = reference.strip_prefix("acz:")?.split_once('/')?;
    match kind {
        "profile" | "workspace" => Some(Inside::Plain),
        "message" => Some(Inside::Message(rest)),
        "thread" => {
            let (thread, turns) = rest.split_once("#turn=")?;
            let (first, end) = turns.split_once('-').unwrap_or((turns, turns));
            let (first, end): (u64, u64) = (first.parse().ok()?, end.parse().ok()?);
            // 広すぎる範囲は、たどらずに、確かめた値だけを使う
            (end.checked_sub(first)? < 1000).then_some(Inside::Turns(thread, first, end))
        }
        _ => None,
    }
}

/// この会話のTurnを指す参照なら、その範囲
fn turns_of(reference: &str, here: ThreadId) -> Option<TurnSet> {
    match acz(reference)? {
        Inside::Turns(thread, first, end) if thread_id(thread) == here => {
            Some(TurnSet::from_ranges([(TurnNo(first), TurnNo(end))]))
        }
        _ => None,
    }
}

/// ACZの中の参照なら、書いた所
fn inside(
    reference: &str,
    messages: &BTreeMap<String, Message>,
    last: Option<&Visibility>,
) -> Option<Vec<Read>> {
    Some(match acz(reference)? {
        Inside::Plain => vec![],
        Inside::Message(id) => of_message(messages.get(id)?, last.cloned()),
        Inside::Turns(thread, first, end) => {
            let thread = thread_id(thread);
            let one = |turn| Read::Written {
                at: (thread, TurnNo(turn)),
                rows: None,
                last: last.cloned(),
            };
            (first..=end).map(one).collect()
        }
    })
}

fn flows(conn: &Connection, reads: &BTreeMap<At, Reads>) -> Result<Vec<ThreadFlow>, StoreError> {
    let upto: BTreeMap<At, Vec<usize>> = reads
        .iter()
        .map(|(at, reads)| (*at, reads.upto.clone()))
        .collect();
    let mut threads: BTreeMap<ThreadId, ThreadFlow> = BTreeMap::new();
    let mut statement = conn.prepare("SELECT id, ai FROM threads")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id = thread_id(&row.get::<_, String>(0)?);
        let value = read(row.get(1)?).unwrap_or_else(closed);
        let turns = vec![];
        threads.insert(id, ThreadFlow { id, value, turns });
    }
    let sql = "SELECT thread_id, number, ai, answer_order, included, undone, ai_start FROM turns
               ORDER BY thread_id, answer_order IS NULL, answer_order, number";
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query([])?;
    let mut last = 0;
    while let Some(row) = rows.next()? {
        let id = thread_id(&row.get::<_, String>(0)?);
        let Some(flow) = threads.get_mut(&id) else {
            continue;
        };
        if flow.turns.is_empty() {
            last = 0;
        }
        let no = number(row.get(1)?);
        let order: Option<i64> = row.get(3)?;
        let included: Option<String> = row.get(4)?;
        let sending = match order {
            Some(order) => Sending {
                order: order.cast_unsigned(),
                context: included.as_deref().map(ranges).transpose()?,
            },
            // まだ送っていないTurnは、会話に何も入っていないものとして、入力の値だけを見る
            None => Sending {
                order: last + 1,
                context: Some(TurnSet::default()),
            },
        };
        last = sending.order;
        let end = read(row.get(2)?);
        let start = match (read(row.get(6)?).or_else(|| end.clone()), order) {
            // 送ったのに値がなければ、確かめたことがない
            (None, Some(_)) => Item::Source(Kept::default()),
            (None, None) => Item::Source(Kept::new(None, Some(Visibility::open()))),
            (Some(value), _) => stored(value),
        };
        let mut items = vec![start];
        let stored_name = |kind| Name {
            kind,
            row: 0,
            part: 0,
        };
        let mut names = vec![stored_name(START)];
        for (name, one) in reads.get(&(id, no)).map_or(&[][..], |reads| &reads.all) {
            names.push(*name);
            items.push(match one.clone() {
                Read::Source(kept) => Item::Source(kept),
                Read::Carried(value, turns) => Item::Carried {
                    value,
                    of: CarriedOf::Turns(turns),
                },
                Read::Written { at, rows, last } => Item::Written {
                    from: resolve(&upto, at, rows),
                    last,
                },
            });
        }
        items.push(match end {
            Some(value) => stored(value),
            None => Item::Source(Kept::new(None, Some(Visibility::open()))),
        });
        names.push(stored_name(END));
        flow.turns.push(TurnFlow {
            no,
            sending,
            items,
            names,
            undone: row.get(5)?,
        });
    }
    Ok(threads.into_values().collect())
}

/// 保存したTurnの値。会話に入っていた前のTurnと、読んだものの値の写し
fn stored(value: Visibility) -> Item {
    let of = CarriedOf::Stored;
    Item::Carried { value, of }
}

/// 番号の範囲の列（`turns.included` と `threads.left_out` の書き方）
pub(crate) fn ranges(text: &str) -> Result<TurnSet, StoreError> {
    let ranges: Vec<(u64, u64)> = serde_json::from_str(text)?;
    let ranges = ranges.into_iter().map(|(a, b)| (TurnNo(a), TurnNo(b)));
    Ok(TurnSet::from_ranges(ranges))
}

// ── 保存する値 ──

/// Turnの値を保存する。**`turns` の値を書くのは、ここだけ。** 厳しくする向きにしか変えない。
/// 値が厳しくなったときに一緒に保存するものは、ここに足す。渡した先へ伝える分は、表のトリガーが拾う
pub(crate) fn tighten(
    conn: &Connection,
    (thread, turn): (&str, i64),
    start: &Visibility,
    end: &Visibility,
) -> Result<(), StoreError> {
    let sql = "SELECT ai_start, ai FROM turns WHERE thread_id = ?1 AND number = ?2";
    let mut find = conn.prepare_cached(sql)?;
    let (old_start, old_end) = find.query_row(params![thread, turn], |row| {
        Ok((read(row.get(0)?), read(row.get(1)?)))
    })?;
    let start = combine([start].into_iter().chain(&old_start));
    let end = combine([&start, end].into_iter().chain(&old_end));
    if (Some(&start), Some(&end)) == (old_start.as_ref(), old_end.as_ref()) {
        return Ok(());
    }
    let sql = "UPDATE turns SET ai_start = ?3, ai = ?4 WHERE thread_id = ?1 AND number = ?2";
    let (start, end) = (from_rules(&start), from_rules(&end));
    conn.prepare_cached(sql)?
        .execute(params![thread, turn, start, end])?;
    Ok(())
}

/// 送ったTurnの値を決める。送ったとき（T3、T6、T14）と、応答中に差し込んだとき（T13）に、入力を書いた後に呼ぶ
pub(crate) fn sent(conn: &Connection, thread: &str, turn: i64) -> Result<(), StoreError> {
    let sql = "SELECT answer_order, included FROM turns
               WHERE thread_id = ?1 AND number = ?2 AND answer_order IS NOT NULL";
    let mut find = conn.prepare_cached(sql)?;
    let found = find.query_row(params![thread, turn], |row| Ok((row.get(0)?, row.get(1)?)));
    let Some((order, included)) = found.optional()? else {
        return Ok(());
    };
    let mut parts = context(conn, thread, order, included)?;
    parts.extend(inputs_of(conn, thread, turn)?);
    let start = combine(&parts);
    let end = combine(&items(conn, thread, turn, None)?);
    tighten(conn, (thread, turn), &start, &end)
}

/// Turnの入力の値
pub(crate) fn inputs_of(
    conn: &Connection,
    thread: &str,
    turn: i64,
) -> Result<Vec<Visibility>, StoreError> {
    let mut parts = vec![];
    // 書いた会話を消してあれば、元はたどれない。前に決めた値があれば、その中に入っている
    let sql =
        "SELECT i.message_id, i.kind IN ('request', 'question', 'reply', 'notice'),
                      i.origin_ref IS NOT NULL, i.source_ai, i.enforced_ai, q.turn, q.subject ->> '$.reads',
                      q.thread_id,
                      EXISTS (SELECT 1 FROM messages AS m JOIN threads AS h ON h.id = m.from_thread
                              WHERE m.id = i.message_id AND h.deleted_at IS NOT NULL) AND t.ai IS NOT NULL,
                      EXISTS (SELECT 1 FROM threads AS h
                              WHERE h.id = q.thread_id AND h.deleted_at IS NOT NULL) AND t.ai IS NOT NULL
               FROM turn_inputs AS i JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
               LEFT JOIN approvals AS q ON q.id = i.approval_id AND q.kind = 'ask'
               WHERE i.thread_id = ?1 AND i.turn = ?2 AND i.withdrawn_at IS NULL";
    let mut inputs = conn.prepare_cached(sql)?;
    let mut rows = inputs.query(params![thread, turn])?;
    while let Some(row) = rows.next()? {
        // ACZの知らせ（催促など）と取り下げは、本文を渡さない
        if row.get(1)?
            && !row.get::<_, bool>(8)?
            && let Some(id) = row.get::<_, Option<String>>(0)?
        {
            parts.push(letter(conn, &id, thread)?);
        }
        if row.get(2)? {
            parts.push(kept(row, 3)?.usable());
        }
        if let Some(asked) = row.get::<_, Option<i64>>(5)?
            && !row.get::<_, bool>(9)?
        {
            let asker: String = row.get(7)?;
            parts.push(written_at(conn, (&asker, asked), row.get(6)?, thread)?);
        }
    }
    Ok(parts)
}

/// 送ったTurnに、渡したものか開いたものを足した。`all` は、その値
pub(crate) fn opened(
    conn: &Connection,
    thread: &str,
    turn: i64,
    all: &[Visibility],
) -> Result<(), StoreError> {
    let sql = "SELECT ai_start FROM turns WHERE thread_id = ?1 AND number = ?2 AND answer_order IS NOT NULL";
    let mut find = conn.prepare_cached(sql)?;
    let start = find.query_row(params![thread, turn], |row| Ok(read(row.get(0)?)));
    match start.optional()?.flatten() {
        Some(start) => tighten(conn, (thread, turn), &start, &combine(all)),
        // まだ送っていないTurnでは、送るときに合わせる。送ったのに値がなければ、もうどこにも送れない
        None => Ok(()),
    }
}

/// 会話 `here` の一覧に残す値。ACZの中のもので、まだ確かめていなければ、元の値を写す。後で元をたどらずに済むように
pub(crate) fn of_reference(
    conn: &Connection,
    here: &str,
    reference: Option<&str>,
    own: Option<&AiValue>,
) -> Result<Option<AiValue>, StoreError> {
    let found = match (own, reference.and_then(acz)) {
        (Some(own), _) => return Ok(Some(own.clone())),
        (None, None | Some(Inside::Plain)) => return Ok(None),
        (None, Some(Inside::Message(id))) => letter(conn, id, here)?,
        (None, Some(Inside::Turns(thread, first, end))) => {
            let ranges = TurnSet::from_ranges([(TurnNo(first), TurnNo(end))]);
            let mut all = turns(conn, thread, &ranges)?;
            if thread != here {
                all.push(own_value(conn, thread)?);
            }
            combine(&all)
        }
    };
    Ok(Some(from_rules(&found)))
}

/// 会話自身の、利用者が決めた値
fn own_value(conn: &Connection, thread: &str) -> Result<Visibility, StoreError> {
    let sql = "SELECT ai FROM threads WHERE id = ?1";
    let mut find = conn.prepare_cached(sql)?;
    let own = find.query_row([thread], |row| Ok(read(row.get(0)?)));
    Ok(own.optional()?.flatten().unwrap_or_else(closed))
}

/// 会話 `here` が前に開いた、ACZの中のものの、今の値。元をたどれなければ `None`。開いたときに写した値を使う
pub(crate) fn source_now(
    conn: &Connection,
    here: &str,
    reference: &str,
) -> Result<Option<Visibility>, StoreError> {
    match acz(reference) {
        None | Some(Inside::Plain) => Ok(None),
        Some(Inside::Message(id)) => {
            let sql = "SELECT 1 FROM messages AS m JOIN threads AS h ON h.id = m.from_thread
                       WHERE m.id = ?1 AND h.deleted_at IS NULL";
            let there = conn.prepare_cached(sql)?.exists([id])?;
            there.then(|| letter(conn, id, here)).transpose()
        }
        Some(Inside::Turns(thread, first, end)) => {
            let there = "SELECT 1 FROM threads WHERE id = ?1";
            if !conn.prepare_cached(there)?.exists([thread])? {
                return Ok(None);
            }
            // 送ったTurnがそろっているかは、開いたときに見てある
            let sql = "SELECT DISTINCT ai FROM turns
                       WHERE thread_id = ?1 AND number BETWEEN ?2 AND ?3 AND ai IS NOT NULL";
            let mut find = conn.prepare_cached(sql)?;
            let range = params![thread, first.cast_signed(), end.cast_signed()];
            let found = find.query_map(range, |row| Ok(read(row.get(0)?)))?;
            let mut all = vec![];
            if thread != here {
                all.push(own_value(conn, thread)?);
            }
            for one in found {
                all.push(one?.unwrap_or_else(closed));
            }
            Ok(Some(combine(&all)))
        }
    }
}

/// 会話 `here` が、自分のTurnか、自分の書いた依頼と返信を読んだときの、読んだものの値。会話自身の値は入れない。
/// 自分のものでなければ `None`
pub(crate) fn read_of_own(
    conn: &Connection,
    here: &str,
    reference: &str,
) -> Result<Option<Visibility>, StoreError> {
    let (first, last) = match acz(reference) {
        Some(Inside::Message(id)) => {
            let sql = "SELECT 1 FROM messages WHERE id = ?1 AND from_thread = ?2";
            let mine = conn.prepare_cached(sql)?.exists([id, here])?;
            return mine.then(|| letter(conn, id, here)).transpose();
        }
        Some(Inside::Turns(thread, first, last)) if thread == here => (first, last),
        // 会話だけの参照と、たどらない広い範囲
        None if reference
            .strip_prefix("acz:thread/")
            .and_then(|rest| rest.strip_prefix(here))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('#')) =>
        {
            (0, i64::MAX.cast_unsigned())
        }
        _ => return Ok(None),
    };
    let range = params![here, first.cast_signed(), last.cast_signed()];
    let sql = "SELECT DISTINCT ai FROM turns
               WHERE thread_id = ?1 AND number BETWEEN ?2 AND ?3 AND answer_order IS NOT NULL";
    let mut find = conn.prepare_cached(sql)?;
    let found = find.query_map(range, |row| Ok(read(row.get(0)?)))?;
    let found = found.map(|one| Ok(one?.unwrap_or_else(closed)));
    let mut all = found.collect::<Result<Vec<_>, StoreError>>()?;
    // まだ送っていないTurnは、届いた入力の値
    let sql = "SELECT number FROM turns
               WHERE thread_id = ?1 AND number BETWEEN ?2 AND ?3 AND answer_order IS NULL";
    let mut find = conn.prepare_cached(sql)?;
    let waiting = find.query_map(range, |row| row.get::<_, i64>(0))?;
    for turn in waiting.collect::<Result<Vec<_>, _>>()? {
        all.extend(inputs_of(conn, here, turn)?);
    }
    Ok(Some(combine(&all)))
}

/// `own` が、`now` の禁じるものを、もうすべて禁じているか
pub(crate) fn covers(own: &Visibility, now: &Visibility) -> bool {
    own.and(now) == *own
}

/// 一覧の一行の値
pub(crate) fn of_item(reference: Option<&str>, own: Option<&AiValue>) -> Visibility {
    match (own, reference) {
        (Some(own), _) => to_rules(own),
        (None, None) => Visibility::open(),
        (None, Some(reference)) => match acz(reference) {
            Some(Inside::Plain) => Visibility::open(),
            _ => closed(),
        },
    }
}

/// 会話に入っている前のTurnの値
fn context(
    conn: &Connection,
    thread: &str,
    order: i64,
    included: Option<String>,
) -> Result<Vec<Visibility>, StoreError> {
    if let Some(included) = included {
        return turns(conn, thread, &ranges(&included)?);
    }
    let sql = "SELECT DISTINCT ai FROM turns WHERE thread_id = ?1 AND answer_order < ?2";
    let mut find = conn.prepare_cached(sql)?;
    let found = find.query_map(params![thread, order], |row| Ok(read(row.get(0)?)))?;
    found
        .map(|one| Ok(one?.unwrap_or_else(closed)))
        .collect::<Result<_, _>>()
}

/// 送ったTurnの値。記録のないTurnがあれば、確かめられない
pub(crate) fn turns(
    conn: &Connection,
    thread: &str,
    of: &TurnSet,
) -> Result<Vec<Visibility>, StoreError> {
    let sql = "SELECT ai, count(*) FROM turns
               WHERE thread_id = ?1 AND number BETWEEN ?2 AND ?3 AND answer_order IS NOT NULL GROUP BY ai";
    let mut find = conn.prepare_cached(sql)?;
    let mut all = vec![];
    for (first, last) in of.ranges() {
        let (first, last) = (first.0.cast_signed(), last.0.cast_signed());
        let mut known = 0;
        let mut rows = find.query(params![thread, first, last])?;
        while let Some(row) = rows.next()? {
            all.push(read(row.get(0)?).unwrap_or_else(closed));
            known += row.get::<_, i64>(1)?;
        }
        if known != last - first + 1 {
            all.push(closed());
        }
    }
    Ok(all)
}

/// 依頼か返信が、会話 `to` に渡るときの値。書いた時までの値と、書いた会話の値と、付いているTaskの値
pub(crate) fn letter(conn: &Connection, id: &str, to: &str) -> Result<Visibility, StoreError> {
    let sql =
        "SELECT from_thread, from_turn, written_reads, task_ref IS NOT NULL, source_ai, enforced_ai
               FROM messages WHERE id = ?1";
    let mut find = conn.prepare_cached(sql)?;
    let mut rows = find.query([id])?;
    let Some(row) = rows.next()? else {
        return Ok(closed());
    };
    let (thread, turn, reads): (String, i64, i64) = (row.get(0)?, row.get(1)?, row.get(2)?);
    let mut parts = vec![written_at(conn, (&thread, turn), Some(reads), to)?];
    if row.get(3)? {
        parts.push(kept(row, 4)?.usable());
    }
    Ok(combine(&parts))
}

/// Turnの途中で、`reads` 個を読んだ所で書いたものの、会話 `to` に渡るときの値。数が分からないか、記録が足りなければ、
/// 確かめられない。ほかの会話へ渡るなら、書いた会話の値も合わせる。同じ会話の中では、使うときに合わせる
pub(crate) fn written_at(
    conn: &Connection,
    (thread, turn): (&str, i64),
    reads: Option<i64>,
    to: &str,
) -> Result<Visibility, StoreError> {
    let Some(reads) = reads else {
        return Ok(closed());
    };
    let mut parts = items(conn, thread, turn, Some(reads))?;
    if parts.len() as i64 != reads {
        return Ok(closed());
    }
    let sql = "SELECT ifnull(ai_start, ai) FROM turns WHERE thread_id = ?1 AND number = ?2";
    let mut find = conn.prepare_cached(sql)?;
    let start = find.query_row(params![thread, turn], |row| Ok(read(row.get(0)?)));
    parts.push(start.optional()?.flatten().unwrap_or_else(closed));
    if thread != to {
        parts.push(own_value(conn, thread)?);
    }
    Ok(combine(&parts))
}

/// Turnで渡したものと開いたものの値。`first` があれば、初めのその数だけ
pub(crate) fn items(
    conn: &Connection,
    thread: &str,
    turn: i64,
    first: Option<i64>,
) -> Result<Vec<Visibility>, StoreError> {
    let sql = "SELECT ref, enforced_ai FROM given_items
               WHERE thread_id = ?1 AND turn = ?2 AND how <> 'omitted' ORDER BY position LIMIT ?3";
    let mut find = conn.prepare_cached(sql)?;
    // 負の数は、上限なし
    let mut rows = find.query(params![thread, turn, first.unwrap_or(-1)])?;
    let mut all = vec![];
    while let Some(row) = rows.next()? {
        let own: Option<String> = row.get(1)?;
        let own = own.map(|own| own.parse().unwrap_or_else(|_| AiValue::closed()));
        let reference: Option<String> = row.get(0)?;
        all.push(of_item(reference.as_deref(), own.as_ref()));
    }
    Ok(all)
}
