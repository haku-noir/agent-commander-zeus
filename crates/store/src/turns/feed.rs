//! WMHとKBPで決まったことを、待っている会話に届ける（docs/DETAIL.md 11章「変化を入力にする」、ACZ-30）。
//!
//! 読むのと文を作るのは、呼ぶ側。ここは、待っている対象（`awaited`）と届けた知らせの鍵（`delivered`）を読み、入力、鍵、
//! 位置を一度に保存する。どこで落ちても、読み直せば同じ答えになる。
//!
//! 呼ぶ側が読んでから保存するまでに、担当を続けたり片付けたりして、届け先が変わることがある。読んだときの結び付きと違え
//! ば、何も保存せずに [`Fed::Stale`] を返す。

use std::collections::{BTreeMap, BTreeSet};

use acz_rules::{
    About, ActorId, Attachment, Chooser, DeliveredKey, Op, OpId, Recipient, Source, Target,
    ThreadId, TurnNo,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::names::{id, number};
use super::read::rows;
use super::with::{self, Checked, Content, Notice, With};
use super::{Ask, Mismatch, TurnError, actors, port, spellings};
use crate::db::{Reader, WriteTx, Writer};
use crate::{AiValue, StoreError, Ulid};

/// `feed_positions` の、入力にする読み方
const INPUTS: &str = "inputs";

/// 届け先を決めるのに要るもの
#[derive(Debug, Clone, Default)]
pub struct Listening {
    pub seats: Vec<Attachment>,
    /// 対象ごとの、待っていると記録したことのある会話。真なら、今も待っている
    pub waiting: BTreeMap<Target, Vec<(ThreadId, bool)>>,
    pub delivered: Vec<DeliveredKey>,
}

/// 待っているかの、今の様子
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waiting {
    /// まだ決まっていない
    Open,
    /// もう決まっているが、それを会話に届けたかは分からない。記録がなければ、待っているとする
    Unheard,
    /// 決まって、届けた
    Over,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wait {
    pub target: Target,
    pub threads: Vec<ThreadId>,
    pub now: Waiting,
}

/// 会話に届けるもの
#[derive(Debug, Clone)]
pub struct Arrival {
    pub key: DeliveredKey,
    pub to: ThreadId,
    pub body: String,
    /// 文を読み始めた時刻。対象の中身が入っていなければ `None`
    pub read_at: Option<String>,
    pub value: Checked,
}

/// 待っていた対象が、なくなっていた。まだ待っている記録があるときだけ、待ちを終え、一緒に知らせる
#[derive(Debug, Clone)]
pub struct Gone {
    pub target: Target,
    pub who: ThreadId,
    /// 会話に渡す文。送れると確かめられなければ `None`
    pub say: Option<(String, Checked)>,
    pub notice: Notice,
}

/// 相手が控えから戻ったときに、読み直すもの
#[derive(Debug, Clone, Default)]
pub struct ToReread {
    /// 待っている対象と、届けたことのある対象
    pub targets: BTreeSet<Target>,
    /// 終わっていない依頼のTask。版を付けない参照
    pub tasks: BTreeSet<String>,
}

/// 一度に保存するもの
#[derive(Debug, Clone, Default)]
pub struct FeedSave {
    pub product: String,
    /// 読んだときの、会話と担当の結び付き
    pub seats: Vec<Attachment>,
    pub waits: Vec<Wait>,
    pub arrivals: Vec<Arrival>,
    pub gone: Vec<Gone>,
    /// 届ける会話がないので、利用者にだけ示すもの
    pub user_only: Vec<(DeliveredKey, Notice)>,
    pub notices: Vec<Notice>,
    /// 読み終えた位置。取り直すものがあれば `None`
    pub position: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fed {
    /// 届けた会話
    Done(BTreeSet<ThreadId>),
    /// 読んだ後に、届け先が変わった。読み直して、もう一度行う
    Stale,
}

/// 何も保存せずにやめたわけ
enum Cut {
    Stale,
    Store(TurnError),
}

impl<E: Into<TurnError>> From<E> for Cut {
    fn from(why: E) -> Self {
        Self::Store(why.into())
    }
}

/// そのTurnが、何を待っているか
#[derive(Debug, Clone, Default)]
pub struct WaitsFound {
    pub waits: Vec<Wait>,
    /// 送れないものがあって、何を待っているかが分からない
    pub hidden: bool,
    pub notices: Vec<Notice>,
}

/// 会話 `?1` が、`product` に何を出したか、まだ分からないか。送れないものを出したかもしれないのは、最後に応答したTurnだけを
/// 見る。前のTurnの分まで見ると、答えが出たことも分からないので、いつまでも催促しなくなる
pub(super) fn is_unsure(product: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM turns AS t WHERE t.thread_id = ?1 AND t.{product}_links IN ('wanted', 'hidden')
             AND (t.{product}_links = 'wanted' OR t.answer_order =
                 (SELECT max(answer_order) FROM turns WHERE thread_id = ?1))
             AND EXISTS (SELECT 1 FROM settings WHERE key = 'linked_products' AND instr(value, '\"{product}\"') > 0))"
    )
}

/// SQLに入れてよい製品の名前
fn known(product: &str) -> Result<&'static str, TurnError> {
    ["wmh", "kbp"]
        .into_iter()
        .find(|name| *name == product)
        .ok_or_else(|| Mismatch::Row("知らない製品".into()).into())
}

/// 版と箇所を付けない参照。
pub fn target_ref(target: Target) -> String {
    let (kind, number) = match target {
        Target::Question(id) => ("wmh:question", id),
        Target::Report(id) => ("wmh:report", id),
        Target::Goal(id) => ("wmh:goal", id),
        Target::Proposal(id) => ("kbp:proposal", id),
    };
    format!("{kind}/{}", Ulid::from_number(number))
}

/// 待つ対象にならない種類か、形が違えば `None`。版と箇所は見ない
pub fn target_of(reference: &str) -> Option<Target> {
    let base = reference.split(['@', '#']).next()?;
    let (kind, id) = base.split_once('/')?;
    let id = id.parse::<Ulid>().ok()?.number();
    Some(match kind {
        "wmh:question" => Target::Question(id),
        "wmh:report" => Target::Report(id),
        "wmh:goal" => Target::Goal(id),
        "kbp:proposal" => Target::Proposal(id),
        _ => return None,
    })
}

fn about(name: &str) -> About {
    match name {
        "vanished" => About::Vanished,
        _ => About::Ruling,
    }
}

fn about_name(about: About) -> &'static str {
    match about {
        About::Ruling => "ruling",
        About::Vanished => "vanished",
    }
}

fn seats(conn: &Connection) -> Result<Vec<Attachment>, TurnError> {
    actors::seats(conn, Chooser::User, None, None)
}

impl Reader {
    /// `product` に、何を出したかを尋ねるTurn
    pub fn to_ask_outside(&self, product: &str) -> Result<Vec<(ThreadId, TurnNo)>, TurnError> {
        let sql = format!(
            "SELECT thread_id, number FROM turns WHERE {}_links IN ('wanted', 'hidden')
                 AND {0}_links = 'wanted' ORDER BY ended_at, thread_id, number",
            known(product)?
        );
        let all: Vec<(String, i64)> =
            rows(&self.conn, &sql, [], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let read =
            |(who, no): (String, i64)| Ok((ThreadId(number(&who)?), TurnNo(no.cast_unsigned())));
        all.into_iter().map(read).collect()
    }

    /// どこまで読んで、入力にしたか
    pub fn feed_position(&self, product: &str) -> Result<Option<String>, TurnError> {
        let sql = "SELECT position FROM feed_positions WHERE product = ?1 AND purpose = ?2";
        let mut find = self.conn.prepare_cached(sql)?;
        Ok(find
            .query_row([product, INPUTS], |row| row.get(0))
            .optional()?)
    }

    /// `product` の返事を待つ会話があるか。片付けた会話は、待たない
    pub fn is_waiting_outside(&self, product: &str) -> Result<bool, TurnError> {
        let product = known(product)?;
        let sql = format!(
            "WITH here AS (SELECT id FROM threads WHERE archived_at IS NULL AND deleted_at IS NULL)
             SELECT EXISTS (SELECT 1 FROM awaited WHERE ended_at IS NULL AND target_ref GLOB '{product}:*'
                     AND thread_id IN here)
                 OR EXISTS (SELECT 1 FROM turns AS t WHERE {product}_links IN ('wanted', 'hidden')
                     AND thread_id IN here AND answer_order = (
                         SELECT max(answer_order) FROM turns WHERE thread_id = t.thread_id))
                 OR EXISTS (SELECT 1 FROM messages WHERE kind = 'request' AND stage <> 'closed'
                     AND task_ref GLOB '{product}:*')"
        );
        let mut find = self.conn.prepare_cached(&sql)?;
        Ok(find.query_row([], |row| row.get(0))?)
    }

    /// 相手が控えから戻ったときに、読み直すもの。変化では知らされないので、記録から集める
    pub fn to_reread(&self, product: &str) -> Result<ToReread, TurnError> {
        let sql = "SELECT target_ref FROM awaited WHERE ended_at IS NULL AND target_ref GLOB ?1
                   UNION SELECT target_ref FROM delivered WHERE target_ref GLOB ?1
                   UNION SELECT task_ref FROM messages
                       WHERE kind = 'request' AND stage <> 'closed' AND task_ref GLOB ?1";
        let all = format!("{}:*", known(product)?);
        let all: Vec<String> = rows(&self.conn, sql, [all], |row| row.get(0))?;
        let mut found = ToReread::default();
        for one in all {
            match target_of(&one) {
                Some(target) => drop(found.targets.insert(target)),
                None => found.tasks.extend(
                    one.split('@')
                        .next()
                        .map(str::to_owned)
                        .filter(|_| one.starts_with("wmh:task/")),
                ),
            }
        }
        Ok(found)
    }

    /// 対象の、最後に確かめた値。渡したものと届いたもののうち、いちばん厳しいもの。一度も確かめていなければ `None`
    pub fn last_value(&self, target: Target) -> Result<Option<AiValue>, TurnError> {
        let sql = "WITH own AS (SELECT value FROM json_each(?1))
                   SELECT enforced_ai FROM given_items WHERE how <> 'omitted' AND ref IN own AND enforced_ai NOTNULL
                   UNION SELECT enforced_ai FROM turn_inputs WHERE origin_ref IN own AND enforced_ai NOTNULL";
        let own = spellings(&self.conn, &target_ref(target))?;
        let all: Vec<AiValue> = rows(&self.conn, sql, [own], |row| row.get(0))?;
        Ok(all.into_iter().reduce(|a, b| a.strictest(&b)))
    }

    pub fn listening(&self, targets: &BTreeSet<Target>) -> Result<Listening, TurnError> {
        let mut found = Listening {
            seats: seats(&self.conn)?,
            ..Listening::default()
        };
        for target in targets {
            let reference = target_ref(*target);
            let sql = "SELECT thread_id, max(ended_at IS NULL) FROM awaited WHERE target_ref = ?1
                       GROUP BY thread_id ORDER BY min(id)";
            let all: Vec<(String, bool)> = rows(&self.conn, sql, [&reference], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
            let read = |(who, open): (String, bool)| Ok((ThreadId(number(&who)?), open));
            let all: Result<Vec<_>, TurnError> = all.into_iter().map(read).collect();
            found.waiting.insert(*target, all?);
            let sql = "SELECT op_id, thread_id, about FROM delivered WHERE target_ref = ?1";
            type Row = (String, Option<String>, String);
            let all: Vec<Row> = rows(&self.conn, sql, [&reference], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
            for (op, to, what) in all {
                found.delivered.push(DeliveredKey {
                    op: OpId(number(&op)?),
                    target: *target,
                    to: match to {
                        Some(to) => Recipient::Thread(ThreadId(number(&to)?)),
                        None => Recipient::User,
                    },
                    about: about(&what),
                });
            }
        }
        Ok(found)
    }

    /// そのTaskを頼んだことのある会話。`task` は、版を付けない参照
    pub fn requesters(&self, task: &str) -> Result<Vec<ThreadId>, TurnError> {
        let sql =
            "SELECT DISTINCT reply_thread FROM messages WHERE kind = 'request' AND task_ref = ?1
                   ORDER BY reply_thread";
        let all: Vec<String> = rows(&self.conn, sql, [task], |row| row.get(0))?;
        let all = all.iter().map(|who| Ok(ThreadId(number(who)?)));
        all.collect()
    }

    /// 会話の、今のプロバイダ。会話がないか、まだ決まっていなければ `None`
    pub fn provider_of(&self, who: ThreadId) -> Result<Option<String>, TurnError> {
        let sql = "SELECT provider FROM threads WHERE id = ?1";
        let mut find = self.conn.prepare_cached(sql)?;
        let found = find.query_row([id(who.0)], |row| row.get(0)).optional()?;
        Ok(found.flatten())
    }
}

/// 続きをしている会話を、終わりまでたどる。片付けてあるか、なければ `None`
fn line_end(conn: &Connection, who: ThreadId) -> Result<Option<String>, TurnError> {
    let sql = "WITH RECURSIVE line (id, depth) AS (SELECT ?1, 0
                   UNION SELECT t.continued_by, depth + 1 FROM threads AS t JOIN line ON t.id = line.id
                       WHERE t.continued_by IS NOT NULL AND depth < 1000)
               SELECT t.id FROM threads AS t JOIN line ON t.id = line.id
               WHERE t.continued_by IS NULL AND t.archived_at IS NULL AND t.deleted_at IS NULL";
    let mut find = conn.prepare_cached(sql)?;
    Ok(find.query_row([id(who.0)], |row| row.get(0)).optional()?)
}

/// 待っている対象の記録を、今の様子に合わせる
fn wait(tx: &mut WriteTx<'_>, wait: &Wait) -> Result<(), TurnError> {
    let (target, now) = (target_ref(wait.target), tx.now());
    if wait.now == Waiting::Over {
        let sql = "UPDATE awaited SET ended_at = ?2 WHERE target_ref = ?1 AND ended_at IS NULL";
        tx.conn().execute(sql, [&target, &now])?;
    }
    for who in &wait.threads {
        let Some(who) = line_end(tx.conn(), *who)? else {
            continue;
        };
        let sql = "SELECT count(*), ifnull(sum(ended_at IS NULL), 0) FROM awaited
                   WHERE (thread_id, target_ref) = (?1, ?2)";
        let (all, open): (i64, i64) = tx
            .conn()
            .query_row(sql, [&who, &target], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let (add, ended) = match wait.now {
            Waiting::Open => (open == 0, None),
            Waiting::Unheard => (all == 0, None),
            // 後で尋ねたときに、まだ届けていないと取り違えない
            Waiting::Over => (all == 0, Some(&now)),
        };
        if add {
            let new = tx.new_id().map_err(StoreError::from)?.to_string();
            let sql = "INSERT INTO awaited (id, thread_id, target_ref, asked_at, ended_at)
                       VALUES (?1, ?2, ?3, ?4, ?5)";
            tx.conn()
                .execute(sql, params![new, who, target, now, ended])?;
        }
    }
    Ok(())
}

/// 鍵を残す。もう届けてあれば偽
fn deliver(tx: &WriteTx<'_>, key: &DeliveredKey, now: &str) -> Result<bool, TurnError> {
    let to = match key.to {
        Recipient::Thread(who) => Some(id(who.0)),
        Recipient::User => None,
    };
    let (op, target, about) = (id(key.op.0), target_ref(key.target), about_name(key.about));
    let sql = "SELECT 1 FROM delivered WHERE (op_id, target_ref, about) = (?1, ?2, ?3) AND thread_id IS ?4";
    let mut find = tx.conn().prepare_cached(sql)?;
    if find.exists(params![op, target, about, to])? {
        return Ok(false);
    }
    let sql = "INSERT INTO delivered (op_id, target_ref, about, thread_id, at) VALUES (?1, ?2, ?3, ?4, ?5)";
    tx.conn()
        .execute(sql, params![op, target, about, to, now])?;
    Ok(true)
}

/// 会話の、次に送る待ちのTurnに入れる
fn arrive(
    tx: &mut WriteTx<'_>,
    to: ThreadId,
    target: Target,
    (body, read_at): (&str, Option<&str>),
    value: &Checked,
) -> Result<(), TurnError> {
    let with = With {
        input: Some(Content {
            body: Some(body.into()),
            origin: Some(target_ref(target)),
            read_at: read_at.map(str::to_owned),
            value: value.clone(),
            ..Content::default()
        }),
        ..With::default()
    };
    let source = match target {
        Target::Proposal(_) => Source::Kbp,
        _ => Source::Wmh,
    };
    let arrive = |fresh: &mut port::Fresh<'_, '_>| {
        let input = fresh.input(source);
        let duplicate = false;
        Ask::Op(to, Op::Arrive { input, duplicate })
    };
    port::run(tx, arrive, &with)?;
    Ok(())
}

impl Writer {
    /// Turnが `product` に出したものを尋ね終えた。印と、待っている対象を、一緒に残す
    pub fn asked_outside(
        &mut self,
        product: &str,
        who: ThreadId,
        turn: TurnNo,
        asked: &WaitsFound,
    ) -> Result<(), TurnError> {
        let sql = format!(
            "UPDATE turns SET {}_links = ?3 WHERE (thread_id, number) = (?1, ?2)",
            known(product)?
        );
        let state = if asked.hidden { "hidden" } else { "seen" };
        self.change(|tx| {
            tx.conn()
                .execute(&sql, params![id(who.0), turn.0.cast_signed(), state])?;
            for one in &asked.waits {
                wait(tx, one)?;
            }
            for notice in &asked.notices {
                with::notify(tx, notice)?;
            }
            Ok(())
        })
    }

    /// 入力、届けた知らせの鍵、位置を、一度に保存する。もう届けてあるものは、入れない
    pub fn feed(&mut self, save: &FeedSave) -> Result<Fed, TurnError> {
        let done = self.change(|tx| {
            if seats(tx.conn())? != save.seats {
                return Err(Cut::Stale);
            }
            let now = tx.now();
            let mut told = BTreeSet::new();
            for one in &save.arrivals {
                if deliver(tx, &one.key, &now)? {
                    arrive(tx, one.to, one.key.target, (&one.body, one.read_at.as_deref()), &one.value)?;
                    told.insert(one.to);
                }
            }
            for one in &save.gone {
                let sql = "UPDATE awaited SET ended_at = ?3
                           WHERE (thread_id, target_ref) = (?1, ?2) AND ended_at IS NULL";
                let ended = params![id(one.who.0), target_ref(one.target), now];
                if tx.conn().execute(sql, ended)? == 0 {
                    continue;
                }
                with::notify(tx, &one.notice)?;
                if let Some((body, value)) = &one.say {
                    arrive(tx, one.who, one.target, (body, None), value)?;
                    told.insert(one.who);
                }
            }
            for (key, notice) in &save.user_only {
                if deliver(tx, key, &now)? {
                    with::notify(tx, notice)?;
                }
            }
            for one in &save.waits {
                wait(tx, one)?;
            }
            for notice in &save.notices {
                with::notify(tx, notice)?;
            }
            if let Some(position) = &save.position {
                let sql = "INSERT INTO feed_positions (product, purpose, position, updated_at)
                           VALUES (?1, ?2, ?3, ?4)
                           ON CONFLICT DO UPDATE SET position = excluded.position, updated_at = excluded.updated_at";
                tx.conn()
                    .execute(sql, params![save.product, INPUTS, position, now])?;
            }
            Ok(told)
        });
        match done {
            Ok(told) => Ok(Fed::Done(told)),
            // 結び付きは同じでも、片付ける途中の会話には、届けられない
            Err(Cut::Stale | Cut::Store(TurnError::Refused(..))) => Ok(Fed::Stale),
            Err(Cut::Store(why)) => Err(why),
        }
    }
}

/// ACZが知っている担当だけを選ぶ。ACZの会話と関わりのない判断まで、利用者に示さない
pub fn known_actors(seats: &[Attachment], actors: &[ActorId]) -> Vec<ActorId> {
    let known = |actor: &&ActorId| seats.iter().any(|seat| seat.actor == Some(**actor));
    actors.iter().filter(known).copied().collect()
}
