//! 送る前に確かめることと、会話に渡し直すもの（docs/DETAIL.md 8章「場面」「続き」、9章）。
//!
//! 送ってよいかの計算は、全部の会話を読む。一回の準備では、一度だけ行い、届いた依頼と返信、これまでの会話、現在地の
//! どれにも同じ答えを使う。どれも要らなければ、行わない。

use std::collections::{BTreeMap, BTreeSet};

use acz_rules::{
    CanGive, InputId, Note, Speaker, Talk, TalkTurn, ThreadId, TurnNo, TurnSet, Utterance,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::names::{id, number};
use super::notes::{self, LIVE as LIVE_NOTE};
use super::read::rows;
use super::{GivenItem, How, TurnError};
use crate::db::Reader;
use crate::follow::Known;
use crate::values::{self, Computed, ranges};
use crate::{AiValue, Ulid};

/// 会話に渡し直すもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Again {
    /// 同じ会話の続き。利用者が直した現在地だけ
    Changed,
    /// 圧縮で失われた。現在地
    Note,
    /// 新しいSession。現在地と、これまでの会話
    All,
}

/// 送る前に分かったこと。
#[derive(Debug, Clone, Default)]
pub struct Before {
    /// このTurnの依頼、質問、返信、連絡、WMHとKBPからの知らせと、問いへの答えのうち、このプロバイダに渡してはいけないもの。送れないものと、
    /// 確かめられないものの両方（ACZ-23、ACZ-24）
    pub unsendable: Vec<InputId>,
    /// `unsendable` に、確かめた値で送れないと分かったものがある。偽なら、どれも確かめられないだけ。利用者に示す文を分ける
    pub unsendable_known: bool,
    /// この会話は、このプロバイダに送れない設定になっている。続けるSessionでは、送れないTurnがあるときも
    pub denied: bool,
    /// `denied` が、確かめた値で送れないと分かったもの
    pub denied_known: bool,
    /// 続けるSessionで、送れない最初のTurn。あれば、次を始めずに止める（9章「今のプロバイダに送れなくなったとき」）
    pub blocked_from: Option<TurnNo>,
    /// 会話から抜いてあるTurn。送るとき（T3）に渡す
    pub left_out: TurnSet,
    pub note: Option<NoteToGive>,
    /// 現在地があるが、送れる版がない
    pub note_withheld: bool,
    /// これまでの会話。初めての会話か、何も渡し直さないなら `None`
    pub talk: Option<Talk>,
    /// `talk` のTurnの添付。抜くTurnのものは入れない。番号と、そのTurn
    pub files: Vec<(TurnNo, Ulid)>,
    /// 前に使っていたSessionへ戻る。`talk` は、離れていた間のTurnだけ
    pub back: bool,
    /// 前のSessionが終わったわけ
    pub last_end: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteToGive {
    pub note: Note,
    pub version: i64,
    /// 中身の値。計算したときだけ
    pub value: Option<AiValue>,
    reflected: i64,
    /// 値の元。書いた会話が別なら、その番号も
    from: Option<notes::Point>,
}

/// 現在地の更新を頼んだ文の印。渡したものの一覧の `reason` に入れる
pub(super) const ASKED: &str = "note_asked";

impl GivenItem {
    /// ACZが添えた文に、現在地の更新を頼むものが入っている
    pub fn asks_for_note(self) -> Self {
        Self {
            reason: Some(ASKED.into()),
            ..self
        }
    }
}

impl NoteToGive {
    /// 値のファイルに書く参照。書いたTurnを指す。番号がないと、会話の全部を読んだことになる
    pub fn source(&self, who: ThreadId) -> String {
        let reference = self.given(who).reference;
        reference.unwrap_or_else(|| format!("acz:thread/{}", id(who.0)))
    }

    /// 渡したものの一覧に残す行。値は、元のTurnから決まる
    pub fn given(&self, who: ThreadId) -> GivenItem {
        let mut item = GivenItem::from_acz(self.note.words());
        if let Some(from) = &self.from {
            let me = id(who.0);
            item = GivenItem::new(How::Given);
            item.reference = Some(notes::turn_ref(from.thread(&me), from.turn));
            item.bytes = Some(self.note.bytes() as u64);
        }
        item.section = Some(notes::GIVEN.into());
        item.range = Some(format!("v{}", self.version));
        item
    }
}

/// 相手が読んだTurn（`t`）。受領したものと、利用者が「届いたものとする」と決めたもの。送り直すと決めたものは入らない
const WAS_READ: &str = "(t.received_at IS NOT NULL OR (t.why IS 'decided' AND NOT EXISTS (
    SELECT 1 FROM turn_inputs AS i JOIN turn_inputs AS n ON n.resent_from = i.id
    WHERE i.thread_id = t.thread_id AND i.turn = t.number)))";

/// 読まれたTurnがあるか。`session` があれば、そのSessionの中で
pub(super) fn was_read(
    conn: &Connection,
    me: &str,
    session: Option<String>,
) -> Result<bool, TurnError> {
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM turns AS t
         WHERE thread_id = ?1 AND ifnull(session_id = ?2, ?2 IS NULL) AND undone = 0 AND {WAS_READ})"
    );
    let mut read = conn.prepare_cached(&sql)?;
    Ok(read.query_row(params![me, session], |row| row.get(0))?)
}

impl Reader {
    /// このSessionで、入力が一度でも読まれたか
    pub fn was_read(&self, who: ThreadId, session: Ulid) -> Result<bool, TurnError> {
        was_read(&self.conn, &id(who.0), Some(session.to_string()))
    }

    /// 会話の今の値。会話の値と、最後に応答したTurnの値
    pub fn value_now(&self, who: ThreadId) -> Result<AiValue, TurnError> {
        let me = &id(who.0);
        let tx = self.conn.unchecked_transaction()?;
        let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND answer_order IS NOT NULL
                   ORDER BY answer_order DESC LIMIT 1";
        let last: Option<i64> = tx.query_row(sql, [me], |row| row.get(0)).optional()?;
        let sql = "SELECT ai FROM threads WHERE id = ?1";
        Ok(match last {
            Some(last) => Known::read(&tx)?.turn(me, last)?,
            None => tx.query_row(sql, [me], |row| row.get(0))?,
        })
    }

    /// 現在地に反映していない会話の量（バイト）。前に更新を頼んだ後の分だけを数え、たまるまでは、また頼まない
    pub fn unreflected(&self, who: ThreadId) -> Result<usize, TurnError> {
        let me = &id(who.0);
        // 頼んだTurnの初めの記録。読まれなかったものは、頼んでいないのと同じ
        let sql = format!(
            "SELECT max(
                ifnull((SELECT reflected FROM notes WHERE thread_id = ?1 AND {LIVE_NOTE}
                        ORDER BY version DESC LIMIT 1), 0),
                ifnull((SELECT min(e.seq) FROM events AS e WHERE e.thread_id = ?1 AND e.turn = (
                    SELECT max(g.turn) FROM given_items AS g
                        JOIN turns AS t ON (t.thread_id, t.number) = (g.thread_id, g.turn)
                    WHERE g.thread_id = ?1 AND g.reason = ?2 AND t.received_at IS NOT NULL
                        AND t.undone = 0)), 0))"
        );
        let mut read = self.conn.prepare_cached(&sql)?;
        let after: i64 = read.query_row(params![me, ASKED], |row| row.get(0))?;
        // 入力には位置がないので、それより後に返答のあるTurnのものを数える
        let sql = "SELECT ifnull((SELECT sum(octet_length(text)) FROM events
                       WHERE thread_id = ?1 AND seq > ?2 AND kind = 'agent' AND turn NOT IN
                           (SELECT number FROM turns WHERE thread_id = ?1 AND undone = 1)), 0)
                   + ifnull((SELECT sum(octet_length(body)) FROM turn_inputs
                       WHERE thread_id = ?1 AND kind = 'user' AND withdrawn_at IS NULL AND turn IN (
                           SELECT turn FROM events WHERE thread_id = ?1 AND seq > ?2 AND kind = 'agent')
                           AND turn NOT IN
                               (SELECT number FROM turns WHERE thread_id = ?1 AND undone = 1)), 0)";
        let mut read = self.conn.prepare_cached(sql)?;
        let bytes: i64 = read.query_row(params![me, after], |row| row.get(0))?;
        Ok(usize::try_from(bytes).unwrap_or(usize::MAX))
    }

    /// 道具が読んでよい添付（10章）。この会話に入っているTurnの添付のうち、`provider` に渡せるもの。`named` が偽の
    /// ものは、値を計算する前に外す。添付は自分の値を持たないので、Turnが渡せるかで決まる
    pub fn readable_attachments(
        &self,
        who: ThreadId,
        provider: &str,
        named: &dyn Fn(Ulid) -> bool,
    ) -> Result<Vec<Ulid>, TurnError> {
        let me = &id(who.0);
        let tx = self.conn.unchecked_transaction()?;
        let mut found = attached(&tx, me)?;
        found.retain(|(_, file)| named(*file));
        if found.is_empty() || !own(&tx, me)?.allows(provider) {
            return Ok(vec![]);
        }
        let (answered, left_out) = answered(&tx, me)?;
        let Some(check) = Computed::read(&tx)?.check(who, provider, &left_out) else {
            return Ok(vec![]);
        };
        if check.thread_denied() {
            return Ok(vec![]);
        }
        found.retain(|(turn, _)| {
            answered.contains(turn) && !left_out.contains(*turn) && !check.blocked().contains(turn)
        });
        let files: BTreeSet<Ulid> = found.into_iter().map(|(_, file)| file).collect();
        Ok(files.into_iter().collect())
    }

    /// このSessionを続けてよいか。抜くと決めたTurnを覚えているSessionは、続けない
    pub fn may_continue(&self, who: ThreadId, session: Ulid) -> Result<bool, TurnError> {
        let me = &id(who.0);
        let tx = self.conn.unchecked_transaction()?;
        let Some(left_out) = chosen(&tx, me)? else {
            return Ok(true);
        };
        let seen = seen(&tx, me, &session.to_string())?;
        Ok(seen == seen.minus(&left_out))
    }

    /// 準備の初めに確かめ、渡し直すものを集める。すべて、同じ時点のもの。`session` は、続けるSession
    pub fn before_sending(
        &self,
        who: ThreadId,
        turn: TurnNo,
        provider: &str,
        again: Again,
        session: Option<Ulid>,
    ) -> Result<Before, TurnError> {
        let me = &id(who.0);
        let tx = self.conn.unchecked_transaction()?;
        let sql = "SELECT id, message_id FROM turn_inputs WHERE thread_id = ?1 AND turn = ?2
                   AND withdrawn_at IS NULL AND kind IN ('request', 'question', 'reply', 'notice')
                   ORDER BY id";
        let letters: Vec<(String, String)> =
            rows(&tx, sql, params![me, turn.0.cast_signed()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        // 答えは利用者の言葉でも、問いを書いたときに読んだものが混ざる。問いの値を引き継ぐ
        let sql = "SELECT i.id, q.turn, q.subject ->> '$.reads', q.thread_id FROM turn_inputs AS i
                   JOIN approvals AS q ON q.id = i.approval_id AND q.kind = 'ask'
                   WHERE i.thread_id = ?1 AND i.turn = ?2 AND i.withdrawn_at IS NULL ORDER BY i.id";
        let answers: Vec<(String, i64, Option<i64>, String)> =
            rows(&tx, sql, params![me, turn.0.cast_signed()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
        let (answered, left_out) = answered(&tx, me)?;
        // 何も読まれていなければ、これまでの会話はない。担当を続けた会話なら、前の会話から写した現在地だけがある
        let again = match again == Again::All && !was_read(&tx, me, None)? {
            true if notes::is_inherited(&tx, me)? => Again::Note,
            true => Again::Changed,
            false => again,
        };
        // 続けるSessionを離れていた間に、ほかのSessionで応答したTurn
        let away = match session.filter(|_| again != Again::All) {
            Some(session) => away(&tx, me, &session.to_string())?,
            None => None,
        };
        let back = away.as_ref().is_some_and(|away| !away.turns.is_empty());
        let mut before = Before {
            left_out,
            back,
            ..Before::default()
        };
        // 利用者が直した版も、元が別のプロバイダのTurnのことがあるので、確かめてから添える
        let edited = notes::changed_by_user(&tx, me)?;
        let inputs = !letters.is_empty() || !answers.is_empty();
        // 応答したTurnがあれば、毎回確かめる。渡した後に、元が厳しくなっているかもしれない
        let nothing =
            answered.is_empty() && !inputs && again == Again::Changed && !back && edited.is_none();
        // 会話の値は、計算しなくても分かる。応答したTurnがない会話も、送れない設定なら始めない
        let saved = saved_value(&tx, me)?;
        before.denied_known = saved.as_ref().is_some_and(|value| !value.allows(provider));
        before.denied = before.denied_known || saved.is_none();
        for (input, known) in values::outside_denied(&tx, me, turn.0.cast_signed(), provider)? {
            before.unsendable.push(InputId(number(&input)?));
            before.unsendable_known |= known;
        }
        let all = match nothing {
            true => None,
            false => Some(Computed::read(&tx)?),
        };
        if let Some(all) = &all {
            for (input, message) in &letters {
                if all.can_give(message, who, provider) != CanGive::Yes {
                    before.unsendable.push(InputId(number(input)?));
                    before.unsendable_known |= all.forbids(message, who, provider);
                }
            }
            for (input, asked, reads, asker) in &answers {
                let given = all.can_give_written(asker, *asked, *reads, who, provider);
                if given != CanGive::Yes {
                    before.unsendable.push(InputId(number(input)?));
                    before.unsendable_known |= given == CanGive::No;
                }
            }
        }
        if let Some(all) = &all {
            let check = all.check(who, provider, &before.left_out);
            // 記録を読めない会話は、確かめられないので、送らない
            before.denied |= check.as_ref().is_none_or(|check| check.thread_denied());
            if let Some(check) = &check {
                if again == Again::All {
                    // 「ここまでで続ける」と同じ。送れないTurnの後は、その内容を読んで応答している
                    // 値の計算には、これから送るTurnも入っている
                    let after = answered
                        .iter()
                        .filter(|no| check.leave_out().contains(**no));
                    before.left_out = after.copied().collect();
                } else {
                    // 続けるSessionは、前の内容を読み直す。黙って抜けないので、利用者に確かめる
                    let mut blocked = check.blocked().iter();
                    before.blocked_from = blocked.find(|no| answered.contains(no)).copied();
                    before.denied |= before.blocked_from.is_some();
                    before.denied_known |= check
                        .blocked()
                        .iter()
                        .any(|no| answered.contains(no) && !check.unverified().contains(no));
                }
            }
            // 渡し直すのは、今の版。同じ続きでは利用者が直したもの、戻ったときは離れていた間に変わったもの
            let wanted = match again {
                Again::Changed if back => away.as_ref().is_some_and(|away| away.note_changed),
                Again::Changed => edited.is_some(),
                Again::Note | Again::All => true,
            };
            if wanted {
                before.note = notes::newest(&tx, me, |from| {
                    let (turn, reads) = (from.turn, from.reads);
                    // 抜いたTurnで書いたものは、たどらなくても渡せない
                    let left_out = from.thread.is_none()
                        && before.left_out.contains(TurnNo(turn.cast_unsigned()));
                    let thread = from.thread(me);
                    let given = all.can_give_written(thread, turn, Some(reads), who, provider);
                    !left_out && given == CanGive::Yes
                })?
                .map(|found| {
                    let value = found.origin.as_ref();
                    let value =
                        value.map(|from| all.written(from.thread(me), from.turn, Some(from.reads)));
                    NoteToGive {
                        value: Some(value.unwrap_or_else(AiValue::open)),
                        ..found.into()
                    }
                });
                before.note_withheld = before.note.is_none() && notes::exists(&tx, me)?;
            }
        }
        if again == Again::All {
            let reflected = before.note.as_ref().map_or(0, |note| note.reflected);
            before.talk = Some(Talk {
                turns: turns(&tx, me, &answered)?,
                reflected,
                withheld: before.left_out.clone(),
            });
            let sql =
                "SELECT end_reason FROM sessions WHERE thread_id = ?1 AND end_reason IS NOT NULL
                       ORDER BY id DESC LIMIT 1";
            before.last_end = rows(&tx, sql, [me], |row| row.get(0))?.pop();
        } else if let Some(away) = away.filter(|_| back) {
            // 離れていた間のTurnは、現在地に書いてあっても、このSessionは知らないので、原文で渡す
            before.talk = Some(Talk {
                turns: turns(&tx, me, &away.turns)?,
                reflected: 0,
                withheld: before.left_out.clone(),
            });
        }
        if let Some(talk) = &before.talk {
            let told: BTreeSet<TurnNo> = talk.turns.iter().map(|turn| turn.no).collect();
            let mut files = attached(&tx, me)?;
            files.retain(|(turn, _)| told.contains(turn) && !before.left_out.contains(*turn));
            before.files = files;
        }
        Ok(before)
    }
}

impl From<notes::Newest> for NoteToGive {
    fn from(found: notes::Newest) -> Self {
        Self {
            note: found.note,
            version: found.version,
            value: None,
            reflected: found.reflected,
            from: found.origin,
        }
    }
}

/// 入力に添えた添付を、届いた順に。取り下げた入力のものは入れない。送り直したものは、後の行だけを見る
fn attached(conn: &Connection, me: &str) -> Result<Vec<(TurnNo, Ulid)>, TurnError> {
    let sql = "SELECT i.turn, a.value FROM turn_inputs AS i, json_each(i.attachments) AS a
               WHERE i.thread_id = ?1 AND i.withdrawn_at IS NULL
               AND NOT EXISTS (SELECT 1 FROM turn_inputs AS n WHERE n.resent_from = i.id)
               ORDER BY i.id, a.key";
    let found: Vec<(i64, String)> = rows(conn, sql, [me], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let found = found.into_iter().map(|(turn, file)| {
        let turn = TurnNo(turn.cast_unsigned());
        Ok((turn, Ulid::from_number(number(&file)?)))
    });
    found.collect()
}

/// 利用者が決めた、会話の値。読めなければ、どこにも送れない
fn own(conn: &Connection, me: &str) -> Result<AiValue, TurnError> {
    Ok(saved_value(conn, me)?.unwrap_or_else(AiValue::closed))
}

/// 保存してある会話の値。ないか読めなければ `None`
fn saved_value(conn: &Connection, me: &str) -> Result<Option<AiValue>, TurnError> {
    let sql = "SELECT ai FROM threads WHERE id = ?1";
    let mut read = conn.prepare_cached(sql)?;
    let found: Option<Option<String>> = read.query_row([me], |row| row.get(0)).optional()?;
    Ok(found.flatten().and_then(|text| text.parse().ok()))
}

/// 替えるときに抜くと決めたTurn。決めていなければ `None`
pub(super) fn chosen(conn: &Connection, me: &str) -> Result<Option<TurnSet>, TurnError> {
    let sql = "SELECT left_out FROM threads WHERE id = ?1";
    let mut read = conn.prepare_cached(sql)?;
    let found: Option<Option<String>> = read.query_row([me], |row| row.get(0)).optional()?;
    Ok(found.flatten().as_deref().map(ranges).transpose()?)
}

/// このSessionが覚えているTurn。送ったTurnと、その時に会話に入っていた前のTurn。読まれたか分からないものも数える
pub(super) fn seen(conn: &Connection, me: &str, session: &str) -> Result<TurnSet, TurnError> {
    let sql = "SELECT number, included, ifnull(session_id = ?2, 0) FROM turns
               WHERE thread_id = ?1 AND answer_order IS NOT NULL ORDER BY answer_order";
    let mut read = conn.prepare_cached(sql)?;
    let mut found = read.query([me, session])?;
    let (mut before, mut seen) = (TurnSet::default(), TurnSet::default());
    while let Some(row) = found.next()? {
        let no = TurnNo(row.get::<_, i64>(0)?.cast_unsigned());
        let own: TurnSet = [no].into_iter().collect();
        if row.get(2)? {
            // 記録がなければ、先に応答したものは、すべて入っていたとする
            let included = row.get::<_, Option<String>>(1)?;
            let included = included.as_deref().map(ranges).transpose()?;
            seen = seen
                .and(&included.unwrap_or_else(|| before.clone()))
                .and(&own);
        }
        before = before.and(&own);
    }
    Ok(seen)
}

struct Away {
    /// このSessionで最後に読まれたTurnより後に、ほかのSessionで応答したTurn。応答した順
    turns: Vec<TurnNo>,
    /// その間に、現在地の版が増えた
    note_changed: bool,
}

/// このSessionで何も読まれていなければ `None`
fn away(conn: &Connection, me: &str, session: &str) -> Result<Option<Away>, TurnError> {
    let sql = format!(
        "SELECT answer_order, sent_at FROM turns AS t
         WHERE thread_id = ?1 AND session_id = ?2 AND undone = 0 AND {WAS_READ}
         ORDER BY answer_order DESC LIMIT 1"
    );
    let mut read = conn.prepare_cached(&sql)?;
    let last = read.query_row([me, session], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    });
    let Some((order, sent)) = last.optional()? else {
        return Ok(None);
    };
    let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND undone = 0 AND answer_order > ?2
               AND session_id IS NOT ?3 ORDER BY answer_order";
    let turns = rows(conn, sql, params![me, order, session], |row| {
        Ok(TurnNo(row.get::<_, i64>(0)?.cast_unsigned()))
    })?;
    let sql = "SELECT EXISTS (SELECT 1 FROM notes WHERE thread_id = ?1 AND at >= ?2)";
    let note_changed = conn.query_row(sql, params![me, sent], |row| row.get(0))?;
    Ok(Some(Away {
        turns,
        note_changed,
    }))
}

/// 応答したTurnを、応答した順に。二つ目は、今の会話から抜いてあるTurn（替えるときに決めたもの。決めていなければ、
/// 最後に送ったときに、入っていなかったもの）
pub(super) fn answered(conn: &Connection, me: &str) -> Result<(Vec<TurnNo>, TurnSet), TurnError> {
    let sql = "SELECT number, included FROM turns
               WHERE thread_id = ?1 AND answer_order IS NOT NULL AND undone = 0 ORDER BY answer_order";
    let mut last: Option<(TurnNo, Option<String>)> = None;
    let mut all = vec![];
    let mut read = conn.prepare_cached(sql)?;
    let mut found = read.query([me])?;
    while let Some(row) = found.next()? {
        let no = TurnNo(row.get::<_, i64>(0)?.cast_unsigned());
        all.push(no);
        last = Some((no, row.get(1)?));
    }
    if let Some(chosen) = chosen(conn, me)? {
        let inside = all.iter().copied().collect::<TurnSet>().minus(&chosen);
        let left_out = all.iter().copied().collect::<TurnSet>().minus(&inside);
        return Ok((all, left_out));
    }
    // 記録がなければ、先に応答したものは、すべて入っていたとする
    let Some((last, Some(included))) = last else {
        return Ok((all, TurnSet::default()));
    };
    let inside = ranges(&included)?.and(&[last].into_iter().collect());
    let left_out = all.iter().copied().collect::<TurnSet>().minus(&inside);
    Ok((all, left_out))
}

/// 応答したTurnの、入力と返答。渡さないものも入れる（選ぶのは規則）
fn turns(conn: &Connection, me: &str, order: &[TurnNo]) -> Result<Vec<TalkTurn>, TurnError> {
    let mut all: BTreeMap<TurnNo, TalkTurn> = order.iter().map(|&no| (no, empty(no))).collect();
    let sql = "SELECT number, why FROM turns WHERE thread_id = ?1 AND state = 'interrupted'";
    for (no, why) in rows(conn, sql, [me], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?))
    })? {
        if let Some(turn) = all.get_mut(&TurnNo(no.cast_unsigned())) {
            turn.cut = why.as_deref().map(cut_name).map(Into::into);
        }
    }
    // 送り直したものと、移したものは、後の方だけを渡す
    // 利用者の言葉が問いへの答えなら、問いも渡す。答えだけでは、何のことか分からない
    let sql =
        "SELECT i.turn, i.kind, CASE WHEN i.kind IN ('request', 'question', 'reply', 'notice')
                   THEN m.body ELSE i.body END, q.subject ->> '$.question'
               FROM turn_inputs AS i LEFT JOIN messages AS m ON m.id = i.message_id
               LEFT JOIN approvals AS q ON q.id = i.approval_id AND q.kind = 'ask'
               WHERE i.thread_id = ?1 AND i.withdrawn_at IS NULL
               AND i.kind IN ('user', 'request', 'question', 'reply', 'notice', 'wmh', 'kbp')
               AND NOT EXISTS (SELECT 1 FROM turn_inputs AS n WHERE n.resent_from = i.id)
               ORDER BY i.id";
    let mut read = conn.prepare_cached(sql)?;
    let mut found = read.query([me])?;
    while let Some(row) = found.next()? {
        let no = TurnNo(row.get::<_, i64>(0)?.cast_unsigned());
        let (Some(turn), Some(text)) = (all.get_mut(&no), row.get::<_, Option<String>>(2)?) else {
            continue;
        };
        let by = match row.get::<_, String>(1)?.as_str() {
            "user" => Speaker::User,
            "request" => Speaker::Other("別の会話からの依頼".into()),
            "question" => Speaker::Other("別の会話からの質問".into()),
            "reply" => Speaker::Other("別の会話からの返信".into()),
            "notice" => Speaker::Other("別の会話からの連絡".into()),
            kind => Speaker::Other(kind.to_uppercase()),
        };
        if let Some(question) = row.get::<_, Option<String>>(3)? {
            turn.said.push(Utterance {
                by: Speaker::Other("利用者に尋ねたこと".into()),
                text: question,
                seq: None,
            });
        }
        turn.said.push(Utterance {
            by,
            text,
            seq: None,
        });
    }
    let sql = "SELECT turn, seq, kind, iif(kind = 'agent', text, NULL) FROM events
               WHERE thread_id = ?1 ORDER BY seq";
    let mut read = conn.prepare_cached(sql)?;
    let mut found = read.query([me])?;
    // 続けて保存した文章は、一つの返答にまとめる。間に道具があれば、分ける
    let mut open = None;
    while let Some(row) = found.next()? {
        let no = TurnNo(row.get::<_, i64>(0)?.cast_unsigned());
        let seq: i64 = row.get(1)?;
        let Some(turn) = all.get_mut(&no) else {
            continue;
        };
        turn.began.get_or_insert(seq);
        match (
            row.get::<_, String>(2)?.as_str(),
            row.get::<_, Option<String>>(3)?,
        ) {
            ("agent", Some(text)) => {
                match turn.said.last_mut().filter(|_| open == Some(no)) {
                    Some(said) => {
                        said.text.push_str(&text);
                        said.seq = Some(seq);
                    }
                    None => turn.said.push(Utterance {
                        by: Speaker::Agent("エージェント".into()),
                        text,
                        seq: Some(seq),
                    }),
                }
                open = Some(no);
            }
            ("tool_call", _) => {
                turn.tools += 1;
                open = None;
            }
            _ => {}
        }
    }
    Ok(order.iter().filter_map(|no| all.remove(no)).collect())
}

fn empty(no: TurnNo) -> TalkTurn {
    TalkTurn {
        no,
        began: None,
        said: vec![],
        tools: 0,
        cut: None,
    }
}

fn cut_name(why: &str) -> &'static str {
    match why {
        "stopped" => "止められた",
        "usage_limit" => "利用上限",
        "safety" => "プロバイダの安全の仕組み",
        "process_exit" => "CLIのプロセスが終わった",
        "planned_stop" => "ACZを止めた",
        "server_crash" => "ACZが落ちた",
        "decided" => "届いたか分からない",
        _ => "失敗",
    }
}
