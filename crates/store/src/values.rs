//! AIに送ってよいかの値を、DBの記録から計算する（docs/DETAIL.md 9章）。
//!
//! 計算そのものは `acz-rules`（[`compute`]）が行う。ここでは、DBの行を、その入力に組み立てるだけ。値の決め方を
//! 二か所に書くと、片方だけが緩くなるので、値の要る所は、必ずここを通す。
//!
//! 一つのTurnが読んだものは、保存してあるTurnの値、届いた入力、渡したものと開いたもの（`given_items`）の順に並べる。
//! 依頼、返信、現在地の「それまでに読んだものの数」は、`given_items` の、省いていない行の数を指す。

use std::collections::BTreeMap;

use acz_rules::{
    BrokenFlow, CanGive, Item, Kept, Provider, Sending, ThreadFlow, ThreadId, TurnFlow, TurnNo,
    TurnSet, Values, Visibility, Written, combine, compute,
};
use rusqlite::{Connection, Row};

use crate::ai::{Access, AiValue};
use crate::{StoreError, Ulid, digest};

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
fn read(text: Option<String>) -> Option<Visibility> {
    let read = |text: String| text.parse().unwrap_or_else(|_| AiValue::closed());
    text.map(|text| to_rules(&read(text)))
}

/// 規則の側の番号。ACZの作った形でなければ、照合値から作る。計算の中で見分けるだけで、保存しない
fn thread_id(text: &str) -> ThreadId {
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
    Written {
        at: At,
        /// `None` は、そのTurnのすべて
        rows: Option<u64>,
        last: Option<Visibility>,
    },
}

/// 一つのTurnが読んだもの
#[derive(Default)]
struct Reads {
    all: Vec<Read>,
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
        let messages = messages(conn)?;
        let mut reads = inputs(conn, &messages)?;
        given(conn, &messages, &mut reads)?;
        let mut flows = flows(conn, &reads)?;
        // 記録の食い違った会話は外す。どこにも送れないものになり、そこから届いたものも、元をたどれない
        let values = loop {
            match compute(&flows, &[]) {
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

fn closed() -> Visibility {
    Visibility::closed()
}

fn number(turn: i64) -> TurnNo {
    TurnNo(turn.cast_unsigned())
}

/// 行の数を、読んだものの数に直す。記録より多ければ、確かめられない
fn resolve(upto: &BTreeMap<At, Vec<usize>>, at: At, rows: Option<u64>) -> Written {
    // 何も読んでいないTurnには、保存してある値だけがある
    let known = upto.get(&at).map_or(&[0][..], Vec::as_slice);
    let reads = match rows {
        None => known.last().copied(),
        Some(rows) => usize::try_from(rows)
            .ok()
            .and_then(|rows| known.get(rows).copied()),
    };
    // 初めの一つは、保存してあるTurnの値
    let reads = reads.map_or(usize::MAX, |reads| reads + 1);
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

fn messages(conn: &Connection) -> Result<BTreeMap<String, Message>, StoreError> {
    let sql = "SELECT id, from_thread, from_turn, written_reads, task_ref IS NOT NULL, source_ai,
                      enforced_ai FROM messages";
    let mut found = BTreeMap::new();
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let task = row.get(4)?;
        let message = Message {
            at: (thread_id(&row.get::<_, String>(1)?), number(row.get(2)?)),
            rows: Some(row.get::<_, i64>(3)?.cast_unsigned()),
            task: if task { Some(kept(row, 5)?) } else { None },
        };
        found.insert(row.get(0)?, message);
    }
    Ok(found)
}

fn of_message(message: &Message, last: Option<Visibility>) -> Vec<Read> {
    let written = Read::Written {
        at: message.at,
        rows: message.rows,
        last,
    };
    let task = message.task.clone().map(Read::Source);
    [written].into_iter().chain(task).collect()
}

/// 届いた入力。応答の初めに読む
fn inputs(
    conn: &Connection,
    messages: &BTreeMap<String, Message>,
) -> Result<BTreeMap<At, Reads>, StoreError> {
    let sql =
        "SELECT thread_id, turn, message_id, kind IN ('request', 'question', 'reply', 'notice'),
                      origin_ref IS NOT NULL, source_ai, enforced_ai
               FROM turn_inputs WHERE withdrawn_at IS NULL ORDER BY id";
    let mut found: BTreeMap<At, Reads> = BTreeMap::new();
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let at = (thread_id(&row.get::<_, String>(0)?), number(row.get(1)?));
        let reads = found.entry(at).or_default();
        // ACZの知らせ（催促など）と取り下げは、本文を渡さない
        if row.get(3)?
            && let Some(id) = row.get::<_, Option<String>>(2)?
        {
            reads.all.extend(match messages.get(&id) {
                Some(message) => of_message(message, None),
                None => vec![Read::Source(Kept::default())],
            });
        }
        if row.get(4)? {
            reads.all.push(Read::Source(kept(row, 5)?));
        }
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
) -> Result<(), StoreError> {
    let sql = "SELECT thread_id, turn, ref, source_ai, enforced_ai FROM given_items
               WHERE how <> 'omitted' ORDER BY thread_id, turn, position";
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let at = (thread_id(&row.get::<_, String>(0)?), number(row.get(1)?));
        let reads = found.entry(at).or_insert_with(|| Reads {
            all: vec![],
            upto: vec![0],
        });
        let own = kept(row, 3)?;
        let reference: Option<String> = row.get(2)?;
        let inside = reference
            .as_deref()
            .and_then(|one| inside(one, messages, own.enforced()));
        match (&reference, &inside) {
            // ACZの中のものは、元のTurnから分かる。確かめた値もあれば、両方を使う
            (_, Some(_)) | (None, _) if own.enforced().is_none() => {}
            // 確かめたことのない参照は、どこにも送れない
            _ => reads.all.push(Read::Source(own)),
        }
        reads.all.extend(inside.into_iter().flatten());
        reads.upto.push(reads.all.len());
    }
    Ok(())
}

/// ACZの中の参照なら、書いた所。たどれない形なら `None`
fn inside(
    reference: &str,
    messages: &BTreeMap<String, Message>,
    last: Option<&Visibility>,
) -> Option<Vec<Read>> {
    let (kind, rest) = reference.strip_prefix("acz:")?.split_once('/')?;
    match kind {
        // 役割と作業場所には、値がない
        "profile" | "workspace" => Some(vec![]),
        "message" => Some(of_message(messages.get(rest)?, last.cloned())),
        "thread" => {
            let (thread, turns) = rest.split_once("#turn=")?;
            let (first, end) = turns.split_once('-').unwrap_or((turns, turns));
            let (first, end): (u64, u64) = (first.parse().ok()?, end.parse().ok()?);
            // 広すぎる範囲は、たどらずに、確かめた値だけを使う
            let turns = (first..=end).take(1000);
            let thread = thread_id(thread);
            let one = |turn| Read::Written {
                at: (thread, TurnNo(turn)),
                rows: None,
                last: last.cloned(),
            };
            (end.checked_sub(first)? < 1000).then(|| turns.map(one).collect())
        }
        _ => None,
    }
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
    let sql = "SELECT thread_id, number, ai, answer_order, included, undone FROM turns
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
        let stored = read(row.get(2)?);
        let stored = match (stored, order) {
            // 送ったのに値がなければ、確かめたことがない
            (None, Some(_)) => Kept::default(),
            (None, None) => Kept::new(None, Some(Visibility::open())),
            (value, _) => Kept::new(None, value),
        };
        let mut items = vec![Item::Source(stored)];
        for one in reads.get(&(id, no)).map_or(&[][..], |reads| &reads.all) {
            items.push(match one.clone() {
                Read::Source(kept) => Item::Source(kept),
                Read::Written { at, rows, last } => Item::Written {
                    from: resolve(&upto, at, rows),
                    last,
                },
            });
        }
        flow.turns.push(TurnFlow {
            no,
            sending,
            items,
            undone: row.get(5)?,
        });
    }
    Ok(threads.into_values().collect())
}

fn ranges(text: &str) -> Result<TurnSet, StoreError> {
    let ranges: Vec<(u64, u64)> = serde_json::from_str(text)?;
    let ranges = ranges.into_iter().map(|(a, b)| (TurnNo(a), TurnNo(b)));
    Ok(TurnSet::from_ranges(ranges))
}
