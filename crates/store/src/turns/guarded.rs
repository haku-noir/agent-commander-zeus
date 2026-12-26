//! 送らない場所（`path_rules`）の中を開いたときの値（docs/DETAIL.md 9章）。
//!
//! どの場所を開いたかは、許可の判断と同じ規則が決める。ここでは、許すと答える前に残し、値のファイルにも足す。後から
//! 規則が厳しくなれば、残した場所の値も厳しくする。緩めはしない。

use acz_os_platform::workspace_path_key;
use acz_rules::{ThreadId, TurnNo};
use rusqlite::{Connection, OptionalExtension, params};

use super::names::id;
use super::read::rows;
use super::with::{self, Checked, GivenItem, How, Records};
use super::{TurnError, notes};
use crate::AiValue;
use crate::db::{Reader, Writer};
use crate::redact::within;

/// `given_items.section`
const PLACE: &str = "place";

/// 送らないプロバイダのある場所
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedPlace {
    pub path: String,
    pub ai: AiValue,
}

/// 道具が中を読む、送らない場所
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opens {
    Places(Vec<GuardedPlace>),
    /// 決められなかった。登録した、どの場所の中も読んだかもしれない
    Unclear,
}

impl Default for Opens {
    fn default() -> Self {
        Opens::Places(vec![])
    }
}

impl GivenItem {
    pub fn place(place: &GuardedPlace) -> Self {
        Self {
            section: Some(PLACE.into()),
            text: Some(place.path.clone()),
            // 替えられないわけとして、利用者に示す
            title: Some(format!("送らない場所：{}", place.path)),
            value: Checked {
                source: None,
                enforced: Some(place.ai.clone()),
            },
            ..Self::new(How::Opened)
        }
    }
}

/// 送らないプロバイダのある規則のすべて
pub(super) fn places(conn: &Connection) -> Result<Vec<GuardedPlace>, TurnError> {
    let sql = "SELECT path, ai FROM path_rules ORDER BY path_key";
    let all: Vec<(String, AiValue)> = rows(conn, sql, [], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let all = all.into_iter().filter(|(_, ai)| ai.denies());
    Ok(all.map(|(path, ai)| GuardedPlace { path, ai }).collect())
}

fn read(text: &str) -> AiValue {
    text.parse().unwrap_or_else(|_| AiValue::closed())
}

/// Turnに残してある場所と、その値
fn kept(conn: &Connection, me: &str, turn: i64) -> Result<Vec<GuardedPlace>, TurnError> {
    let sql = "SELECT t.text, g.enforced_ai FROM given_items AS g JOIN given_texts AS t ON t.id = g.text_id
               WHERE g.thread_id = ?1 AND g.turn = ?2 AND g.section = ?3";
    rows(conn, sql, params![me, turn, PLACE], |row| {
        Ok(GuardedPlace {
            path: row.get(0)?,
            ai: read(&row.get::<_, String>(1)?),
        })
    })
}

/// Turnに残してある場所の、最も厳しい値。値のファイルに足す
pub(super) fn value_of(
    conn: &Connection,
    me: &str,
    turn: i64,
) -> Result<Option<AiValue>, TurnError> {
    let all = kept(conn, me, turn)?.into_iter().map(|place| place.ai);
    Ok(all.reduce(|a, b| a.strictest(&b)))
}

/// 残した場所のうち、今の規則より緩いもの：文章のID、今の値、直した値
fn behind(conn: &Connection) -> Result<Vec<(String, String, AiValue)>, TurnError> {
    let sql = "SELECT DISTINCT g.text_id, t.text, g.enforced_ai
               FROM given_items AS g JOIN given_texts AS t ON t.id = g.text_id WHERE g.section = 'place'";
    let kept: Vec<(String, String, String)> = rows(conn, sql, [], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    if kept.is_empty() {
        return Ok(vec![]);
    }
    let rules = places(conn)?;
    let rules: Vec<(String, AiValue)> = rules
        .into_iter()
        .map(|rule| (workspace_path_key(&rule.path), rule.ai))
        .collect();
    let mut found = vec![];
    for (text, path, had) in kept {
        let key = workspace_path_key(&path);
        // どのファイルを読んだかは残していない。中の所だけの規則でも、重なれば数える
        let near = rules
            .iter()
            .filter(|(rule, _)| within(&key, rule) || within(rule, &key));
        let was = read(&had);
        let was = was.strictest(&was);
        let now = near.fold(was.clone(), |sum, (_, ai)| sum.strictest(ai));
        if now != was {
            found.push((text, had, now));
        }
    }
    Ok(found)
}

impl Reader {
    /// 会話の作業フォルダを、中に含む場所。CLIは、道具を使わなくても、作業フォルダの中を読む
    pub fn places_around(&self, who: ThreadId) -> Result<Vec<GuardedPlace>, TurnError> {
        let sql =
            "SELECT w.path_key FROM threads AS t JOIN workspaces AS w ON w.id = t.workspace_id
                   WHERE t.id = ?1";
        let mut find = self.conn.prepare_cached(sql)?;
        let work: Option<String> = find.query_row([id(who.0)], |row| row.get(0)).optional()?;
        let mut all = places(&self.conn)?;
        all.retain(|place| {
            let key = workspace_path_key(&place.path);
            work.as_ref().is_some_and(|work| within(work, &key))
        });
        Ok(all)
    }

    /// 規則が、残した場所の値より厳しくなっているか
    pub fn places_are_behind(&self) -> Result<bool, TurnError> {
        Ok(!behind(&self.conn)?.is_empty())
    }
}

impl Writer {
    /// 残した場所の値を、今の規則まで厳しくする。渡した先のTurnまでは、表のトリガーが伝える
    pub fn follow_places(&mut self) -> Result<bool, TurnError> {
        self.change(|tx| {
            let found = behind(tx.conn())?;
            for (text, had, now) in &found {
                let sql = "UPDATE given_items SET enforced_ai = ?3
                           WHERE section = 'place' AND text_id = ?1 AND enforced_ai = ?2";
                tx.conn()
                    .prepare_cached(sql)?
                    .execute(params![text, had, now])?;
            }
            Ok(!found.is_empty())
        })
    }

    /// 道具に許すと答える前に呼ぶ。開く場所を、最後に応答したTurnに残し、値を厳しくする。
    ///
    /// 会話の値のファイルには、先に足す。同じTurnの中で、WMHとKBPに書く記録の値も厳しくなるように。足せなければ偽。
    /// 偽なら、許してはならない
    pub fn open_places(&mut self, who: ThreadId, opens: &Opens) -> Result<bool, TurnError> {
        let all = match opens {
            Opens::Places(all) if all.is_empty() => return Ok(true),
            Opens::Places(all) => all.clone(),
            Opens::Unclear => places(&self.conn)?,
        };
        if all.is_empty() {
            return Ok(true);
        }
        let me = id(who.0);
        let Some(turn) = notes::last_answered(&self.conn, &me)? else {
            return Ok(false);
        };
        let had = kept(&self.conn, &me, turn)?;
        let new: Vec<&GuardedPlace> = all
            .iter()
            .filter(|place| {
                let mut same = had.iter().filter(|had| had.path == place.path);
                !same.any(|had| had.ai.strictest(&place.ai) == had.ai.strictest(&had.ai))
            })
            .collect();
        let sum = new.iter().map(|place| place.ai.clone());
        let Some(sum) = sum.reduce(|a, b| a.strictest(&b)) else {
            return Ok(true);
        };
        let told = self.tell_value(who, turn, sum).is_ok();
        let records = Records {
            given: new.into_iter().map(GivenItem::place).collect(),
            ..Records::default()
        };
        self.change(|tx| with::records(tx, who, TurnNo(turn.cast_unsigned()), &records))?;
        Ok(told)
    }
}
