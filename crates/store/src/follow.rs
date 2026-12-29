//! 値が変わったことを、厳しくなった分は渡した先の会話まで伝え、`acz changes` に出す（docs/DETAIL.md 9章「後からたどれるように
//! する」、ACZ-22・23）。
//!
//! 値の列が変わると、表のトリガーが `value_moves` に、会話とTurnと、変わる前の値を書く。確定する前に
//! （[`WriteTx::commit`]）、それを会話ごとに見直す。
//!
//! 1. その会話のTurnを、保存してある元の値と合わせ直す。同じ会話の、後のTurnまで。
//! 2. 値の変わったTurnがあれば、`changes` に、最初のTurnの番号を付けて1行足す。利用者が会話の値を緩めたときも出す。
//! 3. 渡した先（届いた依頼と返信、開いた参照）のうち、まだ緩いものを、`value_moves` に足す。
//!
//! 一度の保存で待たせる分には、上限がある。残りは `value_moves` に残り、次の保存か、実行係の探す係が続ける。落ちても
//! 残る。どの段も「比べて、緩ければ直す」なので、何度行っても同じ。厳しくなる向きだけなので、つながりが輪でも止まる。
//!
//! 残りがある間、保存してある値は、まだ緩いことがある。[`Known`] は、そのときだけ [`Computed`] で元までたどる。
//!
//! [`WriteTx::commit`]: crate::db::WriteTx::commit

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use acz_rules::{TurnNo, TurnSet, Visibility, combine};
use rusqlite::{Connection, OptionalExtension, params};

use crate::StoreError;
use crate::ai::AiValue;
use crate::id::Ids;
use crate::values::{self, Computed, closed, covers, from_rules, ranges, read};

/// 一度の保存で、直すTurnの数と、使う時間。直したTurnの数だけ、控えの印も書くので、時間だけでは足りない
const TURNS: usize = 100;
const TIME: Duration = Duration::from_millis(5);

/// 時間が切れていても、一つの会話で見るTurnの数。長い会話では、始めるまでの読み取りだけで、時間が切れることがある。
/// 一つずつしか進まないと、終わらない
const LEAST: usize = 50;

/// 一度の保存で行う分
struct Budget {
    turns: usize,
    until: Option<Instant>,
    least: usize,
}

impl Budget {
    fn is_over(&self) -> bool {
        self.turns == 0 || self.until.is_some_and(|until| Instant::now() >= until)
    }
}

#[cfg(test)]
thread_local!(static LIMIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) });

/// 試験のために、一度の保存で直すTurnの数を決める。時間では切らない
#[cfg(test)]
pub(crate) fn limit(turns: Option<usize>) {
    LIMIT.set(turns);
}

fn budget() -> Budget {
    #[cfg(test)]
    if let Some(turns) = LIMIT.get() {
        let (until, least) = (None, 1);
        return Budget {
            turns,
            until,
            least,
        };
    }
    Budget {
        turns: TURNS,
        until: Some(Instant::now() + TIME),
        least: LEAST,
    }
}

/// 見直しの残りがあるか
pub(crate) fn is_left(conn: &Connection) -> Result<bool, StoreError> {
    let sql = "SELECT 1 FROM value_moves LIMIT 1";
    Ok(conn.prepare_cached(sql)?.exists([])?)
}

/// 見直す。`whole` なら、上限なしに終わりまで
pub(crate) fn settle(conn: &Connection, ids: &mut Ids, whole: bool) -> Result<(), StoreError> {
    if !is_left(conn)? {
        return Ok(());
    }
    let mut budget = match whole {
        true => Budget {
            turns: usize::MAX,
            until: None,
            least: 1,
        },
        false => budget(),
    };
    // 今の保存で変わった会話は、上限を超えても、同じ保存で知らせる
    let sql = "SELECT thread_id, old_ai IS NOT NULL FROM value_moves
               ORDER BY old_ai IS NULL, thread_id LIMIT 1";
    let mut find = conn.prepare_cached(sql)?;
    // ひどく混んでいて、見る前に時間が切れても、一つは進める
    let mut going = false;
    loop {
        let next = find.query_row([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
        });
        match next.optional()? {
            Some((thread, fresh)) if fresh || !going || !budget.is_over() => {
                going = true;
                look(conn, ids, &thread, &mut budget)?;
            }
            _ => return Ok(()),
        }
    }
}

/// 会話の、値の変わった所
struct Moves {
    /// Turnの番号と、変わる前の値。0は、会話の値
    turns: BTreeMap<i64, Option<AiValue>>,
    op: Option<String>,
    actor: Option<String>,
}

fn moves(conn: &Connection, thread: &str) -> Result<Moves, StoreError> {
    let sql = "SELECT turn, old_ai, op_id, actor FROM value_moves WHERE thread_id = ?1";
    let mut find = conn.prepare_cached(sql)?;
    let mut rows = find.query([thread])?;
    let mut found = Moves {
        turns: BTreeMap::new(),
        op: None,
        actor: None,
    };
    while let Some(row) = rows.next()? {
        let old: Option<String> = row.get(1)?;
        let old = old.map(|old| old.parse().unwrap_or_else(|_| AiValue::closed()));
        found.turns.insert(row.get(0)?, old);
        found.op = found.op.or(row.get(2)?);
        found.actor = found.actor.or(row.get(3)?);
    }
    Ok(found)
}

pub(crate) fn forget(conn: &Connection, thread: &str) -> Result<(), StoreError> {
    let sql = "DELETE FROM value_moves WHERE thread_id = ?1";
    conn.prepare_cached(sql)?.execute([thread])?;
    Ok(())
}

fn add(conn: &Connection, thread: &str, turn: i64, op: &str) -> Result<(), StoreError> {
    let sql = "INSERT INTO value_moves (thread_id, turn, op_id) VALUES (?1, ?2, ?3)
               ON CONFLICT DO NOTHING";
    conn.prepare_cached(sql)?
        .execute(params![thread, turn, op])?;
    Ok(())
}

/// 一つの会話を見直す
fn look(
    conn: &Connection,
    ids: &mut Ids,
    thread: &str,
    budget: &mut Budget,
) -> Result<(), StoreError> {
    let sql = "SELECT ai FROM threads WHERE id = ?1 AND deleted_at IS NULL";
    let mut find = conn.prepare_cached(sql)?;
    let own = find.query_row([thread], |row| row.get::<_, Option<String>>(0));
    // 消した会話の値は、もう変わらない。消す前に、渡した先まで伝え終えてある
    let Some(own) = own.optional()? else {
        return forget(conn, thread);
    };
    let own = read(own).unwrap_or_else(closed);
    let next = pull(conn, thread, &moves(conn, thread)?, budget)?;
    let now = moves(conn, thread)?;
    let op = match &now.op {
        Some(op) => op.clone(),
        None => ids.next()?.to_string(),
    };
    if let Some(first) = first_changed(conn, thread, &own, &now)? {
        let sql = "INSERT INTO changes (type, thread_id, first_turn, actor, op_id, at)
                   VALUES ('visibility', ?1, ?2, ?3, ?4, ?5)";
        conn.prepare_cached(sql)?
            .execute(params![thread, first, now.actor, op, ids.now()])?;
    }
    let first = now.turns.keys().next().copied().unwrap_or(0);
    // 先に消す。渡した先には、この会話の、ほかのTurnもあり得る
    match next {
        None => forget(conn, thread)?,
        // 見終えたTurnの分を消す。残りは、前の値を知らせ終えたので、値を持たない
        Some(next) => {
            let sql = "DELETE FROM value_moves WHERE thread_id = ?1 AND ifnull(
                           (SELECT answer_order FROM turns WHERE thread_id = ?1 AND number = turn)
                           < (SELECT answer_order FROM turns WHERE thread_id = ?1 AND number = ?2), 1)";
            conn.prepare_cached(sql)?.execute(params![thread, next])?;
            let sql = "UPDATE value_moves SET old_ai = NULL, actor = NULL, op_id = ?2 WHERE thread_id = ?1";
            conn.prepare_cached(sql)?.execute([thread, &op])?;
            add(conn, thread, next, &op)?;
        }
    }
    let left = push(conn, thread, first, &op, budget)?;
    left.map_or(Ok(()), |turn| add(conn, thread, turn, &op))
}

/// 会話のTurnを、応答した順に、元の値と合わせ直す。上限で止めたら、まだ見ていない初めのTurnを返す
fn pull(
    conn: &Connection,
    thread: &str,
    moves: &Moves,
    budget: &mut Budget,
) -> Result<Option<i64>, StoreError> {
    // 番号の順と、応答した順は、違うことがある。後のTurnに入っているのは、先に応答したものだけ
    let sql = "SELECT min(answer_order) FROM value_moves AS m
               JOIN turns AS t ON (t.thread_id, t.number) = (m.thread_id, m.turn) WHERE m.thread_id = ?1";
    let mut find = conn.prepare_cached(sql)?;
    let start: Option<i64> = find.query_row([thread], |row| row.get(0))?;
    let Some(mut order) = start else {
        return Ok(None);
    };
    let mut known = Contexts::before(conn, thread, order)?;
    let sql = "SELECT number, included, ai_start, ai, answer_order FROM turns
               WHERE thread_id = ?1 AND answer_order >= ?2 ORDER BY answer_order LIMIT 256";
    let mut find = conn.prepare_cached(sql)?;
    type Row = (i64, Option<String>, Option<String>, Option<String>, i64);
    let mut looked = 0;
    loop {
        let rows = find.query_map(params![thread, order], |row| {
            let end = (row.get(3)?, row.get(4)?);
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, end.0, end.1))
        })?;
        // 読みながら同じ表を変えないように、先に写す
        let rows: Vec<Row> = rows.collect::<Result<_, _>>()?;
        let Some((.., last)) = rows.last() else {
            return Ok(None);
        };
        order = last + 1;
        for (turn, included, start, end, _) in rows {
            if looked >= budget.least && budget.is_over() {
                return Ok(Some(turn));
            }
            looked += 1;
            let dirty = moves.turns.contains_key(&turn);
            if one(
                conn,
                (thread, turn),
                included,
                (start, end),
                dirty,
                &mut known,
            )? {
                budget.turns = budget.turns.saturating_sub(1);
            }
        }
    }
}

/// 一つのTurnを合わせ直す。直したら真。`dirty` は、読んだものの値が変わったか、渡されたもの
fn one(
    conn: &Connection,
    (thread, turn): (&str, i64),
    included: Option<String>,
    (old_start, old_end): (Option<String>, Option<String>),
    dirty: bool,
    known: &mut Contexts,
) -> Result<bool, StoreError> {
    // 送ったのに値がないTurnは、もうどこにも送れない
    if old_end.is_none() {
        known.add(turn, turn, closed());
        return Ok(false);
    }
    let old_end = known.value(old_end);
    let old_start = old_start.map_or(old_end.clone(), |old| known.value(Some(old)));
    let included = included.as_deref().map(ranges).transpose()?;
    let mut start = vec![old_start.clone()];
    start.extend(known.inside(included.as_ref()));
    let mut end = vec![old_end.clone()];
    if dirty {
        start.extend(values::inputs_of(conn, thread, turn)?);
        refresh(conn, thread, turn)?;
        end.extend(values::items(conn, thread, turn, None)?);
    }
    let start = combine(&start);
    let end = combine(end.iter().chain([&start]));
    known.add(turn, turn, end.clone());
    if (&start, &end) == (&old_start, &old_end) {
        return Ok(false);
    }
    values::tighten(conn, (thread, turn), &start, &end)?;
    Ok(true)
}

/// 制限のある値ごとに、それを持つTurn。値の種類は少ないので、Turnが多くても、比べる数は増えない
#[derive(Default)]
struct Contexts {
    sets: Vec<(Visibility, TurnSet)>,
    read: BTreeMap<Option<String>, Visibility>,
}

impl Contexts {
    fn value(&mut self, text: Option<String>) -> Visibility {
        let value = self.read.entry(text.clone());
        value
            .or_insert_with(|| read(text).unwrap_or_else(closed))
            .clone()
    }

    /// `order` より先に応答したTurnの値
    fn before(conn: &Connection, thread: &str, order: i64) -> Result<Self, StoreError> {
        let mut known = Self::default();
        let sql = "SELECT ai, min(number), max(number), count(*) FROM turns
                   WHERE thread_id = ?1 AND answer_order < ?2 GROUP BY ai";
        let mut find = conn.prepare_cached(sql)?;
        let mut rows = find.query(params![thread, order])?;
        let each =
            "SELECT number FROM turns WHERE thread_id = ?1 AND answer_order < ?2 AND ai IS ?3
                    ORDER BY number";
        while let Some(row) = rows.next()? {
            let text: Option<String> = row.get(0)?;
            let (first, last, count): (i64, i64, i64) = (row.get(1)?, row.get(2)?, row.get(3)?);
            let value = known.value(text.clone());
            // たいていは、続いた番号が同じ値になる
            if last - first + 1 == count {
                known.add(first, last, value);
            } else if value != Visibility::open() {
                let mut find = conn.prepare_cached(each)?;
                let turns = find.query_map(params![thread, order, text], |row| row.get(0))?;
                for turn in turns {
                    let turn: i64 = turn?;
                    known.add(turn, turn, value.clone());
                }
            }
        }
        Ok(known)
    }

    fn add(&mut self, first: i64, last: i64, value: Visibility) {
        if value == Visibility::open() {
            return;
        }
        let some = TurnSet::from_ranges([(number(first), number(last))]);
        match self.sets.iter_mut().find(|(known, _)| *known == value) {
            Some((_, set)) => *set = set.and(&some),
            None => self.sets.push((value, some)),
        }
    }

    /// 会話に入っていたTurnの値。`None` は、前のすべて
    fn inside(&self, included: Option<&TurnSet>) -> impl Iterator<Item = Visibility> {
        let inside = self
            .sets
            .iter()
            .filter(move |(_, set)| included.is_none_or(|all| set.minus(all) != *set));
        inside.map(|(value, _)| value.clone())
    }
}

fn number(turn: i64) -> TurnNo {
    TurnNo(turn.cast_unsigned())
}

/// Turnで開いた、ACZの中のものの値を、今の元の値と合わせる
fn refresh(conn: &Connection, thread: &str, turn: i64) -> Result<(), StoreError> {
    let sql = "SELECT position, ref, enforced_ai FROM given_items
               WHERE thread_id = ?1 AND turn = ?2 AND how <> 'omitted' AND ref GLOB 'acz:*'";
    let mut find = conn.prepare_cached(sql)?;
    let rows = find.query_map(params![thread, turn], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    let rows: Vec<(i64, String, Option<String>)> = rows.collect::<Result<_, _>>()?;
    for (position, reference, own) in rows {
        // 値のないものは、もうどこにも送れない
        let (Some(own), Some(now)) = (read(own), values::source_now(conn, thread, &reference)?)
        else {
            continue;
        };
        if covers(&own, &now) {
            continue;
        }
        let sql = "UPDATE given_items SET enforced_ai = ?4
                   WHERE thread_id = ?1 AND turn = ?2 AND position = ?3";
        let new = from_rules(&combine([&own, &now]));
        conn.prepare_cached(sql)?
            .execute(params![thread, turn, position, new])?;
    }
    Ok(())
}

/// 使うときの値（会話の値と、Turnの値を合わせたもの）が、前と違う最初のTurn。厳しくなったか、緩んだかは分けない
fn first_changed(
    conn: &Connection,
    thread: &str,
    own: &Visibility,
    moves: &Moves,
) -> Result<Option<i64>, StoreError> {
    let old = |turn: i64| {
        let old = moves.turns.get(&turn).and_then(Option::as_ref);
        old.map(values::to_rules)
    };
    let before = old(0);
    let changed = |turn: i64, now: &Visibility| {
        let was = old(turn).unwrap_or_else(|| now.clone());
        let was = combine([&was, before.as_ref().unwrap_or(own)]);
        was != combine([now, own])
    };
    // 会話の値が変わったなら、すべてのTurnが変わり得る
    let turns: Vec<i64> = if before.is_some() {
        let sql = "SELECT number FROM turns WHERE thread_id = ?1 ORDER BY number";
        let mut find = conn.prepare_cached(sql)?;
        let turns = find.query_map([thread], |row| row.get(0))?;
        turns.collect::<Result<_, _>>()?
    } else {
        let known = moves.turns.iter().filter(|(_, old)| old.is_some());
        known.map(|(turn, _)| *turn).collect()
    };
    for turn in turns {
        if changed(turn, &combine(&read_by(conn, thread, turn)?)) {
            return Ok(Some(turn));
        }
    }
    Ok(None)
}

/// 会話のすべてのTurnが読んだものの値。利用者が会話に付けた値は入れない。見直しの残りがある間は、保存してある値が
/// まだ緩いので、実際より緩いことがある
pub(crate) fn read_in(conn: &Connection, thread: &str) -> Result<AiValue, StoreError> {
    let sql = "SELECT number FROM turns WHERE thread_id = ?1";
    let mut find = conn.prepare_cached(sql)?;
    let mut rows = find.query([thread])?;
    let mut parts = vec![];
    while let Some(row) = rows.next()? {
        parts.extend(read_by(conn, thread, row.get(0)?)?);
    }
    Ok(from_rules(&combine(&parts)))
}

/// Turnが読んだものの値。会話自身の値は入れない
pub(crate) fn read_by(
    conn: &Connection,
    thread: &str,
    turn: i64,
) -> Result<Vec<Visibility>, StoreError> {
    let sql = "SELECT ai, answer_order IS NOT NULL FROM turns WHERE thread_id = ?1 AND number = ?2";
    let mut find = conn.prepare_cached(sql)?;
    let found = find.query_row(params![thread, turn], |row| {
        Ok((read(row.get(0)?), row.get::<_, bool>(1)?))
    });
    Ok(match found.optional()? {
        None => vec![closed()],
        Some((value, true)) => vec![value.unwrap_or_else(closed)],
        // まだ送っていないTurnは、入力の値だけを見る
        Some((value, false)) => {
            let mut parts: Vec<_> = value.into_iter().collect();
            parts.extend(values::inputs_of(conn, thread, turn)?);
            parts.extend(values::items(conn, thread, turn, None)?);
            parts
        }
    })
}

/// 渡した先のうち、まだ緩いものを、見直す所に足す。上限で止めたら、続きのTurnを返す
fn push(
    conn: &Connection,
    thread: &str,
    first: i64,
    op: &str,
    budget: &Budget,
) -> Result<Option<i64>, StoreError> {
    // 会話のTurnを開いた所。元の会話を指す参照は少ないので、分けない
    let begin = format!("acz:thread/{thread}#");
    let end = format!("acz:thread/{thread}$");
    let sql = "SELECT thread_id, turn, ref, enforced_ai FROM given_items
               WHERE ref >= ?1 AND ref < ?2 AND how <> 'omitted' AND enforced_ai IS NOT NULL";
    let mut find = conn.prepare_cached(sql)?;
    let mut rows = find.query([begin, end])?;
    let mut known: BTreeMap<(String, bool), Option<Visibility>> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        // 引き継ぎ文は、自分の会話も参照で指す。そのときは、会話自身の値を合わせない
        let here: String = row.get(0)?;
        let one = (row.get::<_, String>(2)?, here == thread);
        let now = match known.get(&one) {
            Some(now) => now.clone(),
            None => {
                let now = values::source_now(conn, &here, &one.0)?;
                known.entry(one).or_insert(now).clone()
            }
        };
        let kept = read(row.get(3)?).unwrap_or_else(closed);
        if now.is_some_and(|now| !covers(&kept, &now)) {
            add(conn, &here, row.get(1)?, op)?;
        }
    }
    asked(conn, thread, first, op)?;
    let sql = "SELECT from_turn, id, written_reads, task_ref IS NOT NULL FROM messages
               WHERE from_thread = ?1 AND from_turn >= ?2 ORDER BY from_turn";
    let mut find = conn.prepare_cached(sql)?;
    let mut rows = find.query(params![thread, first])?;
    let mut last = None;
    // 同じTurnの、同じ所までを読んで書いたものは、付いているTaskがなければ、値も同じ
    let mut same: BTreeMap<i64, Visibility> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let (turn, id): (i64, String) = (row.get(0)?, row.get(1)?);
        // Turnの途中では止めない。止めると、続きの始まりが分からない
        if last.is_some_and(|last| last != turn) && budget.is_over() {
            return Ok(Some(turn));
        }
        if last != Some(turn) {
            same.clear();
        }
        last = Some(turn);
        let (reads, task): (i64, bool) = (row.get(2)?, row.get(3)?);
        let now = match same.get(&reads) {
            Some(now) if !task => now.clone(),
            _ => values::letter(conn, &id, "")?,
        };
        given_to(conn, thread, &id, &now, op)?;
        if !task {
            same.insert(reads, now);
        }
    }
    Ok(None)
}

/// 利用者に尋ねた問いの、答えの届いた先。同じ会話でも、尋ねたTurnが、会話に入っていないことがある（切替で抜いたとき）。
/// 数は少ないので、途中で止めない
fn asked(conn: &Connection, thread: &str, first: i64, op: &str) -> Result<(), StoreError> {
    let sql =
        "SELECT q.turn, q.subject ->> '$.reads', i.thread_id, i.turn, ifnull(t.ai_start, t.ai)
               FROM approvals AS q JOIN turn_inputs AS i ON i.approval_id = q.id
               JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
               WHERE q.thread_id = ?1 AND q.turn >= ?2 AND q.kind = 'ask' AND i.withdrawn_at IS NULL
               AND t.answer_order IS NOT NULL AND t.ai IS NOT NULL";
    let mut find = conn.prepare_cached(sql)?;
    let mut rows = find.query(params![thread, first])?;
    while let Some(row) = rows.next()? {
        let here: String = row.get(2)?;
        let now = values::written_at(conn, (thread, row.get(0)?), row.get(1)?, &here)?;
        if !covers(&read(row.get(4)?).unwrap_or_else(closed), &now) {
            add(conn, &here, row.get(3)?, op)?;
        }
    }
    Ok(())
}

/// 値が `now` の依頼か返信の、届いた先のうち、まだ緩いもの
fn given_to(
    conn: &Connection,
    from: &str,
    id: &str,
    now: &Visibility,
    op: &str,
) -> Result<(), StoreError> {
    let sql = "SELECT i.thread_id, i.turn, ifnull(t.ai_start, t.ai)
               FROM turn_inputs AS i JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
               WHERE i.message_id = ?1 AND i.kind IN ('request', 'question', 'reply', 'notice')
               AND i.withdrawn_at IS NULL AND t.answer_order IS NOT NULL AND t.ai IS NOT NULL
               UNION ALL
               SELECT thread_id, turn, enforced_ai FROM given_items
               WHERE ref = 'acz:message/' || ?1 AND how <> 'omitted' AND enforced_ai IS NOT NULL";
    let mut find = conn.prepare_cached(sql)?;
    let mut rows = find.query([id])?;
    while let Some(row) = rows.next()? {
        let here: String = row.get(0)?;
        let kept = read(row.get(2)?).unwrap_or_else(closed);
        // 書いた会話が、自分で開いたとき。会話自身の値は、使うときに合わせる
        let loose = match here == from {
            true => !covers(&kept, &values::letter(conn, id, from)?),
            false => !covers(&kept, now),
        };
        if loose {
            add(conn, &here, row.get(1)?, op)?;
        }
    }
    Ok(())
}

/// 今の値。見直しの残りがなければ、保存してある値から求める。残っていれば、全部の会話をたどる
pub(crate) struct Known<'c> {
    conn: &'c Connection,
    all: Option<Computed>,
}

impl<'c> Known<'c> {
    pub(crate) fn read(conn: &'c Connection) -> Result<Self, StoreError> {
        let all = is_left(conn)?.then(|| Computed::read(conn));
        let all = all.transpose()?;
        Ok(Self { conn, all })
    }

    pub(crate) fn excluding(
        conn: &'c Connection,
        pending: &crate::turns::Unsure<'_>,
    ) -> Result<Self, StoreError> {
        let all = Some(Computed::excluding(
            conn,
            &|one| pending.contains(one),
            &pending.traced.flows,
        )?);
        Ok(Self { conn, all })
    }

    /// いつも全部の会話をたどる。答えるまでの時間から、会話があることを知らせないため
    pub(crate) fn whole(conn: &'c Connection) -> Result<Self, StoreError> {
        let all = Some(Computed::read(conn)?);
        Ok(Self { conn, all })
    }

    /// Turnの終わりの値
    pub(crate) fn turn(&self, thread: &str, turn: i64) -> Result<AiValue, StoreError> {
        if let Some(all) = &self.all {
            return Ok(all.turn(thread, turn));
        }
        let sql = "SELECT ai FROM threads WHERE id = ?1";
        let mut find = self.conn.prepare_cached(sql)?;
        let own = find.query_row([thread], |row| Ok(read(row.get(0)?)));
        let mut parts = read_by(self.conn, thread, turn)?;
        parts.push(own.optional()?.flatten().unwrap_or_else(closed));
        Ok(from_rules(&combine(&parts)))
    }

    /// 会話の値。すべてのTurnを合わせたもの
    pub(crate) fn thread(&self, thread: &str) -> Result<AiValue, StoreError> {
        if let Some(all) = &self.all {
            return Ok(all.thread(thread));
        }
        let sql = "SELECT ai FROM threads WHERE id = ?1";
        let mut find = self.conn.prepare_cached(sql)?;
        let own = find.query_row([thread], |row| Ok(read(row.get(0)?)));
        let Some(own) = own.optional()? else {
            return Ok(AiValue::closed());
        };
        let mut parts = vec![own.unwrap_or_else(closed)];
        let sql = "SELECT DISTINCT ai FROM turns WHERE thread_id = ?1 AND answer_order IS NOT NULL";
        let mut find = self.conn.prepare_cached(sql)?;
        let mut rows = find.query([thread])?;
        while let Some(row) = rows.next()? {
            parts.push(read(row.get(0)?).unwrap_or_else(closed));
        }
        let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND answer_order IS NULL";
        let mut find = self.conn.prepare_cached(sql)?;
        let mut rows = find.query([thread])?;
        while let Some(row) = rows.next()? {
            parts.push(values::to_rules(&self.turn(thread, row.get(0)?)?));
        }
        Ok(from_rules(&combine(&parts)))
    }

    /// `reads` 個を読んだ所で書いたものの値
    pub(crate) fn written(
        &self,
        thread: &str,
        turn: i64,
        reads: Option<i64>,
    ) -> Result<AiValue, StoreError> {
        match (&self.all, reads) {
            (Some(all), _) => Ok(all.written(thread, turn, reads)),
            (None, None) => self.turn(thread, turn),
            (None, _) => {
                let value = values::written_at(self.conn, (thread, turn), reads, "")?;
                Ok(from_rules(&value))
            }
        }
    }

    /// 依頼か返信の値
    pub(crate) fn message(&self, id: &str) -> Result<AiValue, StoreError> {
        match &self.all {
            Some(all) => Ok(all.message(id)),
            None => Ok(from_rules(&values::letter(self.conn, id, "")?)),
        }
    }
}
