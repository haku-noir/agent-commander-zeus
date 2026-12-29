//! プロバイダを替える（docs/DETAIL.md 9章「プロバイダを替えるとき」）。
//!
//! 確かめる計算は全部の会話を読むので、保存の外で行う（[`Reader::switch_check`]）。替える保存の中では、計算した時と
//! 会話が同じことと、利用者の見た確かめが今のものであることだけを見る。

use acz_rules::{
    CanGive, Hold, Op, ReleasedBy, SwitchCheck, ThreadId, TurnNo, TurnSet, may_switch,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::json;

use super::actors::user_actor;
use super::freeze::{self, Resized};
use super::handover::{Again, answered, seen};
use super::names::id;
use super::places::item;
use super::port;
use super::profiles::latest;
use super::read::rows;
use super::save::ranges_text;
use super::with::OUTSIDE;
use super::{Ask, ChangeError, Fresh, Notice, Standing, TurnError, With, with};
use crate::db::{Reader, WriteTx, Writer};
use crate::open::UNNAMED;
use crate::values::{self, Computed, OutsideOrigin, Reread};
use crate::{AiValue, Applied, Operation, StoreError, clearances, digest};

/// 見せる、送れない元と、変わったファイルの数の上限
const SOURCES: usize = 10;
const FILES: usize = 100;

/// 送れない元になった、渡したもの、エージェントが開いたもの、ほかの会話から届いたもの
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SwitchSource {
    pub turn: u64,
    /// 渡したものか開いたものの題。なければ参照。届いたものなら、書いた会話の題
    pub title: String,
    /// 渡したものでなく、エージェントが道具で開いたもの
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub opened: bool,
    /// 届いたものの種類（`request`、`question`、`reply`、`notice`）。渡したものにはない
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// 値を開き直せず、最後に確かめた値を使ったもの
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unconfirmed {
    /// `wmh` か `kbp`
    pub product: String,
    pub count: usize,
    /// 最後に確かめた時刻のうち、いちばん古いもの。どれも覚えていなければ `None`
    pub oldest: Option<String>,
}

/// 替える前に、利用者に示すもの。番号はTurnの番号
#[derive(Debug, Clone, Serialize)]
pub struct SwitchView {
    pub from: String,
    pub to: String,
    /// 送れない最初のTurn。応答した順で見る
    pub first_blocked: Option<u64>,
    pub blocked: Vec<u64>,
    /// 利用者が見て渡してよいと選び、替えるときに許すTurn。`blocked` には入らない
    pub allow: Vec<u64>,
    /// 送れないもののうち、読んだものの記録が足りず、利用者が見ても渡せないもの
    pub unverified: Vec<u64>,
    /// 「ここまでで続ける」の、最後のTurn。送れるTurnが一つもなければ `None`
    pub until: Option<u64>,
    /// 替えたときに、会話から抜くTurnの範囲
    pub leave_out: Vec<(u64, u64)>,
    /// 会話の値そのものが、替える先に送れない
    pub thread_denied: bool,
    /// 公開範囲を確認中。利用者が許しても、切替はまだできない
    pub pending: bool,
    pub sources: Vec<SwitchSource>,
    /// 抜くTurnの間に変わったファイル
    pub files: Vec<String>,
    /// 抜くTurnの間に、作業場所の外のファイルも変わった
    pub outside: bool,
    /// WMHとKBPに、今の値を確かめ直せなかったもの
    pub unconfirmed: Vec<Unconfirmed>,
    /// この確かめの印。替えるときに返す
    pub check: String,
}

/// 確かめた結果と、その時の会話の様子
#[derive(Debug, Clone)]
pub struct Switching {
    pub view: SwitchView,
    last: (i64, i64),
    leave_out: TurnSet,
    allow: TurnSet,
    /// `allow` の「送れないわけ」。保存する形
    denials: String,
    /// 待っている入力に、替える先へ渡せないものがある
    waiting: bool,
}

impl Switching {
    /// 利用者に尋ねずに替えてよいか。送れないものも、確かめ直せないものも、一つもないときだけ
    pub fn goes(&self) -> bool {
        self.view.blocked.is_empty()
            && !self.view.pending
            && !self.view.thread_denied
            && !self.waiting
            && self.view.unconfirmed.is_empty()
    }
}

impl Switching {
    /// 今の値を確かめ直せれば、尋ねずに替えられるか
    pub fn is_only_unconfirmed(&self) -> bool {
        !self.goes() && self.view.blocked.is_empty() && !self.view.thread_denied && !self.waiting
    }
}

/// 利用者の選んだこと
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchChoice {
    /// 送れないものがないので、そのまま替える
    Go,
    /// 送れるところまでで続ける
    Cut,
    /// 替えない
    Stay,
}

impl Reader {
    /// この会話を `to` に替えられるかを確かめる。開いている会話がなければ `None`。
    ///
    /// `allow` は、利用者が見て渡してよいと選んだTurn。そのうち、今は送れなくて、記録の足りているものを、
    /// 許したとして確かめる。`unconfirmed` は、呼ぶ前に開き直して、確かめられなかったもの（[`Writer::reopened`]）。
    pub fn switch_check(
        &self,
        who: ThreadId,
        to: &str,
        allow: &[u64],
        unconfirmed: Vec<Unconfirmed>,
    ) -> Result<Option<Switching>, TurnError> {
        let me = &id(who.0);
        let tx = self.conn.unchecked_transaction()?;
        let sql = "SELECT ifnull(provider, '') FROM threads
                   WHERE id = ?1 AND archived_at IS NULL AND deleted_at IS NULL";
        let from: Option<String> = tx.query_row(sql, [me], |row| row.get(0)).optional()?;
        let Some(from) = from else {
            return Ok(None);
        };
        let (answered, left_out) = answered(&tx, me)?;
        // 替える先のSessionが覚えているTurnは、抜いたままにできない
        let sql = "SELECT s.id FROM sessions AS s JOIN threads AS t ON t.id = s.thread_id
                   WHERE s.thread_id = ?1 AND s.provider = ?2 AND s.ended_at IS NULL
                   AND s.workspace_id = t.workspace_id ORDER BY s.id DESC LIMIT 1";
        let session: Option<String> = tx.query_row(sql, [me, to], |row| row.get(0)).optional()?;
        let current = match session {
            Some(session) => left_out.minus(&seen(&tx, me, &session)?),
            None => left_out,
        };
        let mut all = Computed::read(&tx)?;
        let mut check = all.check(who, to, &current);
        let allow: TurnSet = match &check {
            Some(check) => answered
                .iter()
                .copied()
                .filter(|no| allow.contains(&no.0))
                .filter(|no| check.blocked().contains(no) && !check.unverified().contains(no))
                .collect(),
            None => TurnSet::default(),
        };
        let mut denials = String::new();
        if !allow.is_empty() {
            denials = clearances::written(&all.denials(who, to, &allow))?;
            all.allow(who, to, allow.clone());
            check = all.check(who, to, &current);
        }
        let inside = |no: &&TurnNo| answered.contains(no);
        let numbers =
            |turns: &[TurnNo]| -> Vec<u64> { turns.iter().filter(inside).map(|no| no.0).collect() };
        let blocked = check
            .as_ref()
            .map_or_else(Vec::new, |c| numbers(c.blocked()));
        let leave_out: TurnSet = match &check {
            Some(check) => answered
                .iter()
                .copied()
                .filter(|no| check.leave_out().contains(*no))
                .collect(),
            None => answered.iter().copied().collect(),
        };
        let until = check.as_ref().and_then(SwitchCheck::sendable_until);
        let sources = sources(&tx, &all, who, to, &blocked)?;
        let (files, outside) = files(&tx, me, &leave_out)?;
        let view = SwitchView {
            from,
            to: to.into(),
            first_blocked: blocked.first().copied(),
            allow: allow.iter().map(|no| no.0).collect(),
            unverified: check
                .as_ref()
                .map_or_else(Vec::new, |c| numbers(c.unverified())),
            until: until.filter(|_| !blocked.is_empty()).map(|no| no.0),
            leave_out: leave_out.ranges().iter().map(|(a, b)| (a.0, b.0)).collect(),
            // 記録を読めない会話は、確かめられないので、替えない
            pending: super::reread::is_unconfirmed(&tx, who)?,
            thread_denied: check.as_ref().is_none_or(SwitchCheck::thread_denied),
            files,
            outside,
            unconfirmed,
            sources,
            blocked,
            check: String::new(),
        };
        let last = last(&tx, me)?;
        let mut switching = Switching {
            view,
            last,
            leave_out,
            allow,
            denials,
            waiting: false,
        };
        // わけが変わっていれば、見たものが違う
        let seen = json!([&switching.view, last, &switching.denials]).to_string();
        switching.view.check = digest::hex(&digest::of(seen.as_bytes()));
        Ok(Some(switching))
    }
}

impl Reader {
    /// 利用者に尋ねずに替える（利用上限）前の確かめ。何も選ばずに確かめ、待っている入力も渡せるかを見る
    pub fn switch_unasked(
        &self,
        who: ThreadId,
        to: &str,
        unconfirmed: Vec<Unconfirmed>,
    ) -> Result<Option<Switching>, TurnError> {
        let Some(mut found) = self.switch_check(who, to, &[], unconfirmed)? else {
            return Ok(None);
        };
        let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND state = 'waiting'
                   ORDER BY number";
        let waiting: Vec<i64> = rows(&self.conn, sql, [id(who.0)], |row| row.get(0))?;
        for next in waiting {
            if !found.goes() {
                break;
            }
            let turn = TurnNo(next.cast_unsigned());
            let before = self.before_sending(who, turn, to, Again::All, None)?;
            found.waiting = before.denied || !before.unsendable.is_empty();
        }
        Ok(Some(found))
    }
}

// ── 元の値を開き直す ──

impl Reader {
    /// この会話の中身の、WMHとKBPにある元。ほかの会話から届いたものも、元までたどる
    pub fn origins(&self, who: ThreadId) -> Result<Vec<OutsideOrigin>, TurnError> {
        let tx = self.conn.unchecked_transaction()?;
        Ok(values::origins(&tx, who)?)
    }
}

impl Writer {
    /// 開き直した値を反映する。使う値は、厳しくなる向きにしか変えない。厳しくなったものがあれば真
    pub fn reopened(&mut self, all: &[(String, Reread)]) -> Result<bool, TurnError> {
        self.change(|tx| {
            let now = tx.now();
            let mut tightened = false;
            for (reference, read) in all {
                tightened |= values::reopened(tx.conn(), reference, read, &now)?;
            }
            Ok(tightened)
        })
    }
}

/// 規則が断るときは、何もしない
fn if_allowed(tx: &mut WriteTx<'_>, who: ThreadId, op: Op) -> Result<(), TurnError> {
    let ask = |_: &mut Fresh<'_, '_>| Ask::Op(who, op);
    match port::run(tx, ask, &With::default()) {
        Ok(_) | Err(TurnError::Refused(..)) => Ok(()),
        Err(error) => Err(error),
    }
}

/// 替える中身を書く。確かめは、呼ぶ側が済ませてある。`caller` は、利用者の担当がないときに、許した人として残す
fn change_provider(
    tx: &mut WriteTx<'_>,
    who: ThreadId,
    found: &Switching,
    caller: &str,
) -> Result<(), TurnError> {
    let (me, from, to) = (&id(who.0), &found.view.from, &found.view.to);
    // 会話だけのモデルと努力度は、ほかのプロバイダでは意味が違うので、消す
    let sql = "UPDATE threads SET left_out = ?3, rev = rev + 1,
                   model = iif(provider IS ?2, model, NULL),
                   effort = iif(provider IS ?2, effort, NULL),
                   provider = ?2
               WHERE id = ?1";
    let left_out = ranges_text(&found.leave_out);
    tx.conn().execute(sql, params![me, to, left_out])?;
    if !found.allow.is_empty() {
        let actor = user_actor(tx.conn())?.unwrap_or_else(|| caller.into());
        let sql = "INSERT INTO clearances (id, thread_id, provider, turns, denials, actor, at)
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
        let (new, at) = (tx.new_id().map_err(StoreError::from)?.to_string(), tx.now());
        let turns = ranges_text(&found.allow);
        let row = params![new, me, to, turns, found.denials, actor, at];
        tx.conn().execute(sql, row)?;
    }
    if from != to || !found.allow.is_empty() {
        freeze::try_again(tx, &Resized::Thread(me))?;
    }
    if from != to {
        // 中断したTurnがないか、ほかに止める理由があれば、「再開」は作らない
        if_allowed(tx, who, Op::Resume { switched: true })?;
    }
    Ok(())
}

impl Writer {
    /// 利用上限のときの、代わりの候補（Profileの `others`）。先のものから。今のプロバイダは入らない
    pub fn fallbacks(&self, who: ThreadId) -> Result<Vec<String>, TurnError> {
        let sql = "SELECT profile_id, ifnull(provider, '') FROM threads
                   WHERE id = ?1 AND archived_at IS NULL AND deleted_at IS NULL";
        let found: Option<(String, String)> = self
            .conn
            .query_row(sql, [id(who.0)], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((profile, current)) = found else {
            return Ok(vec![]);
        };
        let others = latest(&self.conn, &profile)?.map(|profile| profile.content.run.others);
        let others = others.unwrap_or_default().into_iter();
        Ok(others
            .map(|one| one.provider)
            .filter(|provider| *provider != current)
            .collect())
    }

    /// 利用上限で中断した会話を、利用者に尋ねずに替える。`turn` は中断したTurn、`found` は保存の外で確かめた
    /// 結果（[`Reader::switch_unasked`]）。確かめた後に会話が変わったか、送れないものがあれば、何もせず `false`
    pub fn switch_for_limit(
        &mut self,
        who: ThreadId,
        turn: TurnNo,
        found: &Switching,
    ) -> Result<bool, TurnError> {
        // 確かめる間に、解除の時刻を過ぎることがある
        let now = self.now()?;
        let waiting = self.limited()?.into_iter().any(|one| {
            one.thread == who && one.turn == turn && may_switch(one.until, one.in_a_row, now)
        });
        if !waiting || !self.auto_resume()? || !found.goes() {
            return Ok(false);
        }
        self.change(|tx| {
            let me = id(who.0);
            let sql = "SELECT ifnull(provider, '') FROM threads WHERE id = ?1";
            let from: String = tx.conn().query_row(sql, [&me], |row| row.get(0))?;
            if from != found.view.from || last(tx.conn(), &me)? != found.last {
                return Ok(false);
            }
            if super::reread::is_unconfirmed(tx.conn(), who)? {
                return Ok(false);
            }
            change_provider(tx, who, found, "acz")?;
            let body = json!({ "turn": turn.0, "from": from, "to": found.view.to,
                               "why": "usage_limit" });
            let notice = Notice {
                kind: "provider_switched".into(),
                thread: Some(who),
                body,
                once: None,
            };
            with::notify(tx, &notice)?;
            Ok(true)
        })
    }
}

/// 最後のTurnの番号と、最後に応答した順
fn last(conn: &Connection, me: &str) -> Result<(i64, i64), TurnError> {
    let sql = "SELECT ifnull(max(number), 0), ifnull(max(answer_order), 0) FROM turns
               WHERE thread_id = ?1";
    Ok(conn.query_row(sql, [me], |row| Ok((row.get(0)?, row.get(1)?)))?)
}

/// 送れないTurnで読んだもののうち、`to` に送れないもの。届いた依頼と返信は、書いた会話の題と種類で示し、
/// 渡したものと開いたものは、題か、なければ参照で示す
fn sources(
    conn: &Connection,
    all: &Computed,
    who: ThreadId,
    to: &str,
    blocked: &[u64],
) -> Result<Vec<SwitchSource>, TurnError> {
    let me = &id(who.0);
    let sql = "SELECT i.turn, i.kind, i.message_id, t.title, t.deleted_at IS NOT NULL
               FROM turn_inputs AS i
               JOIN messages AS m ON m.id = i.message_id
               JOIN threads AS t ON t.id = m.from_thread
               WHERE i.thread_id = ?1 AND i.withdrawn_at IS NULL
               AND i.kind IN ('request', 'question', 'reply', 'notice') ORDER BY i.turn, i.id";
    let letters = rows(conn, sql, [me], |row| {
        Ok((
            row.get::<_, i64>(0)?.cast_unsigned(),
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, bool>(4)?,
        ))
    })?;
    let letters = letters.into_iter().filter(|(turn, _, message, ..)| {
        blocked.contains(turn) && all.can_give(message, who, to) != CanGive::Yes
    });
    let letters = letters.map(|(turn, kind, _, title, gone)| {
        let unnamed = match gone {
            true => "（消した会話）",
            false => UNNAMED,
        };
        SwitchSource {
            turn,
            title: title.unwrap_or_else(|| unnamed.into()),
            opened: false,
            kind: Some(kind),
        }
    });
    let sql = "SELECT turn, coalesce(title, ref), enforced_ai, how = 'opened' FROM given_items
               WHERE thread_id = ?1 AND how <> 'omitted' AND coalesce(title, ref) IS NOT NULL
               AND enforced_ai IS NOT NULL ORDER BY turn, position";
    let found = rows(conn, sql, [me], |row| {
        Ok((
            row.get::<_, i64>(0)?.cast_unsigned(),
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, bool>(3)?,
        ))
    })?;
    let denied = |value: &str| !value.parse().is_ok_and(|value: AiValue| value.allows(to));
    let found = found
        .into_iter()
        .filter(|(turn, _, value, _)| blocked.contains(turn) && denied(value))
        .map(|(turn, title, _, opened)| SwitchSource {
            turn,
            title,
            opened,
            kind: None,
        });
    let mut found: Vec<_> = letters.chain(found).collect();
    found.sort_by_key(|one| one.turn);
    found.truncate(SOURCES);
    Ok(found)
}

fn files(conn: &Connection, me: &str, turns: &TurnSet) -> Result<(Vec<String>, bool), TurnError> {
    let sql = "SELECT turn, path FROM turn_files WHERE thread_id = ?1 ORDER BY path, turn";
    let found = rows(conn, sql, [me], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let inside = |turn: i64| turns.contains(TurnNo(turn.cast_unsigned()));
    let mut all: Vec<String> = found
        .into_iter()
        .filter(|(turn, _)| inside(*turn))
        .map(|(_, path)| path)
        .collect();
    all.dedup();
    let before = all.len();
    all.retain(|path| path != OUTSIDE);
    let outside = all.len() < before;
    all.truncate(FILES);
    Ok((all, outside))
}

impl Writer {
    /// プロバイダを替える。`found` は、保存の外で確かめた結果。`check` は、利用者の見た確かめの印。
    /// 替えただけでは送らない。上限で中断したTurnがあれば、「再開」の入力を作る
    pub fn switch_provider(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        choice: SwitchChoice,
        check: &str,
        found: Option<&Switching>,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let me = id(who.0);
            match with::standing(tx.conn(), &me)? {
                Standing::Open => {}
                Standing::Archived => return Err(ChangeError::Closed),
                Standing::Erased => return Err(ChangeError::NotThere("会話")),
            }
            if choice != SwitchChoice::Stay {
                let found = found.ok_or(ChangeError::NotThere("会話"))?;
                if found.view.pending || super::reread::is_unconfirmed(tx.conn(), who)? {
                    return Err(ChangeError::Blocked(
                        "公開範囲を確認中です。確認が終わるまで切り替えられません",
                    ));
                }
                let sql = "SELECT 1 FROM turns WHERE thread_id = ?1
                           AND (state = 'sent' OR prep_id IS NOT NULL)";
                if tx.conn().prepare(sql)?.exists([&me])? {
                    return Err(ChangeError::Busy);
                }
                let sql = "SELECT ifnull(provider, '') FROM threads WHERE id = ?1";
                let from: String = tx.conn().query_row(sql, [&me], |row| row.get(0))?;
                if from != found.view.from
                    || last(tx.conn(), &me)? != found.last
                    || check != found.view.check
                {
                    return Err(ChangeError::Stale);
                }
                if found.view.thread_denied {
                    return Err(ChangeError::Denied);
                }
                if choice == SwitchChoice::Go && !found.view.blocked.is_empty() {
                    return Err(ChangeError::Unsendable);
                }
                // 利用者が選んだので、「送ってよいかの確認待ち」は外す。まだ送れなければ、次の準備でまた止まる
                let (hold, by) = (Hold::ConfirmSend, ReleasedBy::User);
                if_allowed(tx, who, Op::Release { hold, by })?;
                change_provider(tx, who, found, operation.caller)?;
            }
            let sql = "SELECT rev FROM threads WHERE id = ?1";
            let rev: i64 = tx
                .conn()
                .query_row(sql, [&me], |row| row.get(0))
                .map_err(StoreError::from)?;
            Ok(vec![item("thread", &me, Some(rev), false)])
        })
    }
}
