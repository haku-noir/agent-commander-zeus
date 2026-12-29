//! 会話の中身の、WMHとKBPにある元を集める（docs/DETAIL.md 9章「プロバイダを替えるとき」の1）。
//!
//! たどる範囲は、値の計算（[`Computed`]）と同じ記録から決める。会話に入っている前のTurn、ほかの会話から届いた依頼と返信と
//! 答え、参照で開いた会話を、元までたどる。計算の途中で「書いた時までに読んだもの」に限る所は、ここでも限る。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use acz_rules::{Item, Kept, ThreadFlow, ThreadId, TurnFlow, TurnNo, combine};
use rusqlite::{Connection, params};

use super::{
    At, GIVEN, INPUT, Message, flows, from_rules, given, inputs, messages, number, read, resolve,
    thread_id,
};
use crate::StoreError;
use crate::ai::AiValue;

/// 開き直した値
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reread {
    /// 今の値
    Now(AiValue),
    /// 相手も、今は確かめ直せていない値。厳しければ使うが、確かめたことにはしない
    Old(AiValue),
}

/// 会話の中身の元になった、ほかの製品の対象
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideOrigin {
    /// 渡したときのままの参照
    pub reference: String,
    /// 値を最後に確かめた時刻。覚えていなければ `None`
    pub checked_at: Option<String>,
}

/// `who` の会話の中身の元。同じ参照は一つにする
pub(crate) fn origins(conn: &Connection, who: ThreadId) -> Result<Vec<OutsideOrigin>, StoreError> {
    Traced::read(conn)?.turns(who, None)
}

/// 元をたどるための記録。何度も尋ねるときに、一度だけ読む
pub(crate) struct Traced<'c> {
    conn: &'c Connection,
    messages: BTreeMap<String, Message>,
    upto: BTreeMap<At, Vec<usize>>,
    pub(crate) flows: Vec<ThreadFlow>,
}

impl<'c> Traced<'c> {
    pub(crate) fn read(conn: &'c Connection) -> Result<Self, StoreError> {
        let keep = |_: &str| false;
        let messages = messages(conn, &keep)?;
        let mut reads = inputs(conn, &messages, &keep)?;
        given(conn, &messages, &mut reads, &keep)?;
        let flows = flows(conn, &reads)?;
        let upto = reads.into_iter().map(|(at, reads)| (at, reads.upto));
        Ok(Self {
            conn,
            messages,
            upto: upto.collect(),
            flows,
        })
    }

    /// この範囲のTurnの中身の元。範囲がなければ、会話の全体
    pub(crate) fn turns(
        &self,
        who: ThreadId,
        range: Option<(i64, i64)>,
    ) -> Result<Vec<OutsideOrigin>, StoreError> {
        let own = self.flows.iter().filter(|flow| flow.id == who);
        let own = own.flat_map(|flow| flow.turns.iter().map(|turn| turn.no));
        let inside = |no: &TurnNo| {
            range.is_none_or(|(first, last)| (first..=last).contains(&no.0.cast_signed()))
        };
        let from = own.filter(inside).map(|no| ((who, no), usize::MAX));
        collect(self.conn, reached(&self.flows, from), BTreeSet::new())
    }

    /// 依頼か返信の中身の元。書いた時までに読んだものと、付いているTask
    pub(crate) fn message(&self, id: &str) -> Result<Vec<OutsideOrigin>, StoreError> {
        let Some(message) = self.messages.get(id) else {
            return Ok(vec![]);
        };
        let from = resolve(&self.upto, message.at, message.rows);
        let seen = reached(&self.flows, [(message.at, from.reads)]);
        collect(self.conn, seen, BTreeSet::from([id.to_owned()]))
    }
}

/// たどり着いた記録の行から、参照を集める。`letters` は、付いているTaskを見る依頼と返信
fn collect(
    conn: &Connection,
    seen: BTreeMap<At, BTreeSet<(u8, u128)>>,
    mut letters: BTreeSet<String>,
) -> Result<Vec<OutsideOrigin>, StoreError> {
    let mut found: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut add = |reference: String, at: Option<String>| {
        // ACZの中のものは、元のTurnまでたどってある
        if !reference.starts_with("acz:") {
            let known = found.entry(reference).or_default();
            *known = known.take().max(at);
        }
    };
    let mut threads = conn.prepare("SELECT id FROM threads")?;
    let threads = threads.query_map([], |row| row.get::<_, String>(0))?;
    for thread in threads {
        let thread = thread?;
        let id = thread_id(&thread);
        if seen
            .range((id, TurnNo(0))..=(id, TurnNo(u64::MAX)))
            .next()
            .is_none()
        {
            continue;
        }
        let sql = "SELECT turn, position, ref, source_checked_at FROM given_items
                   WHERE thread_id = ?1 AND how <> 'omitted' AND ref IS NOT NULL";
        let mut rows = conn.prepare_cached(sql)?;
        let mut rows = rows.query([&thread])?;
        while let Some(row) = rows.next()? {
            let (at, position): (At, i64) = ((id, number(row.get(0)?)), row.get(1)?);
            let named = (GIVEN, u128::from(position.cast_unsigned()));
            if !seen.get(&at).is_some_and(|seen| seen.contains(&named)) {
                continue;
            }
            let reference: String = row.get(2)?;
            match reference.strip_prefix("acz:message/") {
                Some(message) => drop(letters.insert(message.into())),
                None => add(reference, row.get(3)?),
            }
        }
        let sql = "SELECT turn, id, origin_ref, source_checked_at, message_id FROM turn_inputs
                   WHERE thread_id = ?1 AND withdrawn_at IS NULL
                       AND (origin_ref IS NOT NULL OR message_id IS NOT NULL)";
        let mut rows = conn.prepare_cached(sql)?;
        let mut rows = rows.query([&thread])?;
        while let Some(row) = rows.next()? {
            let at: At = (id, number(row.get(0)?));
            let named = (INPUT, thread_id(&row.get::<_, String>(1)?).0);
            if !seen.get(&at).is_some_and(|seen| seen.contains(&named)) {
                continue;
            }
            if let Some(reference) = row.get(2)? {
                add(reference, row.get(3)?);
            }
            letters.extend(row.get::<_, Option<String>>(4)?);
        }
    }
    let sql = "SELECT task_ref, task_version, source_checked_at FROM messages
               WHERE id = ?1 AND task_ref IS NOT NULL";
    for letter in letters {
        let mut rows = conn.prepare_cached(sql)?;
        let mut rows = rows.query([letter])?;
        while let Some(row) = rows.next()? {
            add(
                task_ref(&row.get::<_, String>(0)?, row.get(1)?),
                row.get(2)?,
            );
        }
    }
    let origin = |(reference, checked_at)| OutsideOrigin {
        reference,
        checked_at,
    };
    Ok(found.into_iter().map(origin).collect())
}

/// 依頼に付いたTaskの参照。下書きには、版がない
fn task_ref(reference: &str, version: i64) -> String {
    match version {
        0 => reference.into(),
        version => format!("{reference}@{version}"),
    }
}

/// `from` からたどり着くTurnと、そこで読んだ記録の行の名前。`from` の数は、読んだものの数
fn reached(
    flows: &[ThreadFlow],
    from: impl IntoIterator<Item = (At, usize)>,
) -> BTreeMap<At, BTreeSet<(u8, u128)>> {
    let turns: BTreeMap<At, &TurnFlow> = flows
        .iter()
        .flat_map(|flow| flow.turns.iter().map(|turn| ((flow.id, turn.no), turn)))
        .collect();
    let threads: BTreeMap<ThreadId, &ThreadFlow> =
        flows.iter().map(|flow| (flow.id, flow)).collect();
    let mut upto: BTreeMap<At, usize> = BTreeMap::new();
    let mut next: VecDeque<(At, usize)> = from.into_iter().collect();
    let mut found: BTreeMap<At, BTreeSet<(u8, u128)>> = BTreeMap::new();
    while let Some((at, reads)) = next.pop_front() {
        let Some(turn) = turns.get(&at) else {
            continue;
        };
        let reads = reads.min(turn.items.len());
        let before = upto.get(&at).copied();
        if before.is_some_and(|before| before >= reads) {
            continue;
        }
        upto.insert(at, reads);
        let seen = found.entry(at).or_default();
        for (item, name) in turn.items.iter().zip(&turn.names).take(reads) {
            seen.insert((name.kind, name.row));
            if let Item::Written { from, .. } = item {
                next.push_back(((from.thread, from.turn), from.reads));
            }
        }
        if before.is_none() {
            // 会話に入っていた前のTurn。記録がなければ、先に応答したすべて
            let all = threads.get(&at.0).into_iter().flat_map(|flow| &flow.turns);
            let inside = all.filter(|one| match &turn.sending.context {
                Some(context) => context.contains(one.no),
                None => one.sending.order < turn.sending.order,
            });
            next.extend(inside.map(|one| ((at.0, one.no), usize::MAX)));
        }
    }
    found
}

/// 開き直した値を、同じ参照を持つすべての行に反映する。使う値は、厳しくなる向きにしか変えない。厳しくなった行があれば真
///
/// 今の値なら、相手から読んだ値と時刻は、いつも新しくする。渡した先のTurnまでは、表のトリガーが伝える。
pub(crate) fn reopened(
    conn: &Connection,
    reference: &str,
    fresh: &Reread,
    at: &str,
) -> Result<bool, StoreError> {
    let (base, version) = match reference.rsplit_once('@') {
        Some((base, version)) if version.parse::<i64>().is_ok() => (base, version.parse().ok()),
        _ => (reference, Some(0)),
    };
    let mut tightened = false;
    // どの表も、行を `rowid` で指せないので、値の組ごとに直す。同じ参照の行は、多くが同じ値を持つ
    for (table, matches) in [
        ("given_items", "ref = ?1 AND how <> 'omitted' AND ?2 IS ?2"),
        ("turn_inputs", "origin_ref = ?1 AND ?2 IS ?2"),
        ("messages", "task_ref = ?1 AND task_version = ?2"),
    ] {
        let reference = if table == "messages" { base } else { reference };
        let sql = format!("SELECT DISTINCT source_ai, enforced_ai FROM {table} WHERE {matches}");
        let mut find = conn.prepare_cached(&sql)?;
        type Pair = (Option<String>, Option<String>);
        let pairs = find.query_map(params![reference, version], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        let pairs: Vec<Pair> = pairs.collect::<Result<_, _>>()?;
        for (source, enforced) in pairs {
            let kept = Kept::new(read(source.clone()), read(enforced.clone()));
            let now = match fresh {
                Reread::Now(now) => now,
                Reread::Old(old) => {
                    let value = combine([&kept.usable(), &super::to_rules(old)]);
                    if kept.usable().tightened_in(&value) {
                        tightened = true;
                        let sql = format!(
                            "UPDATE {table} SET enforced_ai = ?3 WHERE {matches}
                                 AND source_ai IS ?4 AND enforced_ai IS ?5"
                        );
                        let row = params![reference, version, from_rules(&value), source, enforced];
                        conn.prepare_cached(&sql)?.execute(row)?;
                    }
                    continue;
                }
            };
            let updated = kept.reread(acz_rules::Reread::Value(super::to_rules(now)));
            tightened |= updated.tightened;
            let value = from_rules(&updated.kept.usable());
            let sql = format!(
                "UPDATE {table} SET source_ai = ?3, source_checked_at = ?4, enforced_ai = ?5
                 WHERE {matches} AND source_ai IS ?6 AND enforced_ai IS ?7"
            );
            conn.prepare_cached(&sql)?.execute(params![
                reference, version, now, at, value, source, enforced
            ])?;
        }
    }
    Ok(tightened)
}
