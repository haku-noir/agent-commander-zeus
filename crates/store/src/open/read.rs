//! 会話の発言を読む（`acz thread read`）。

use std::iter::Peekable;

use acz_rules::{VEIL, veil, veil_parts};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};

use super::{
    More, OpenError, Opened, Reading, Shot, Talk, Target, Title, actor, ai, checking_original,
    covers, kept_title, target, to_rules, undone,
};
use crate::StoreError;
use crate::ai::AiValue;
use crate::db::Reader;
use crate::turns::ADDED;

/// 一度に返す `turns` の大きさ。一つのTurnだけでこれを超えるときは、そのTurnだけを返す
const MOST_BYTES: usize = 256 * 1024;

/// 参照の `#turn=12-15`。両端を含む
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub(super) first: i64,
    pub(super) last: i64,
}

impl Range {
    pub(crate) fn ends(&self) -> (i64, i64) {
        (self.first, self.last)
    }

    /// 書き方が違えば `None`
    pub(super) fn parse(place: &str) -> Option<Result<Self, OpenError>> {
        let number = |text: &str| {
            let plain = !text.starts_with('0') && !text.is_empty();
            let plain = plain && text.bytes().all(|b| b.is_ascii_digit());
            // 大きすぎる番号は、まだない番号と同じ
            plain.then(|| text.parse().unwrap_or(i64::MAX))
        };
        let range = place.strip_prefix("turn=")?;
        let (first, last) = range.split_once('-').unwrap_or((range, range));
        let (first, last) = (number(first)?, number(last)?);
        if last < first {
            let say = "範囲の終わりが、始まりより前です";
            return Some(Err(OpenError::Invalid(say)));
        }
        Some(Ok(Self { first, last }))
    }
}

/// Turnの、中身のほか
pub(super) struct Head {
    pub no: i64,
    pub state: String,
    pub undone: bool,
    pub ai: AiValue,
    /// 最後に変わった時刻
    pub at: String,
    created_at: String,
    sent_at: Option<String>,
    ended_at: Option<String>,
    provider: Option<String>,
    model: Option<String>,
}

pub(super) struct Heads {
    pub turns: Vec<Head>,
    /// 範囲の中の、失われた番号
    pub lost: Vec<Range>,
    /// 範囲が、まだない番号を含む
    pub beyond: bool,
}

enum Entry<'a> {
    Turn(&'a Head),
    Lost(Range),
}

impl Entry<'_> {
    fn first(&self) -> i64 {
        match self {
            Self::Turn(turn) => turn.no,
            Self::Lost(range) => range.first,
        }
    }
}

/// 一つずつの番号にする。失われた範囲は、とても広いことがあるので、並びを作らない
fn each<'a>(entries: Vec<Entry<'a>>, from: i64) -> impl Iterator<Item = (i64, Option<&'a Head>)> {
    entries.into_iter().flat_map(move |entry| {
        let (range, turn) = match entry {
            Entry::Turn(turn) => (turn.no..=turn.no, Some(turn)),
            Entry::Lost(range) => (range.first..=range.last, None),
        };
        (from.max(*range.start())..=*range.end()).map(move |no| (no, turn))
    })
}

impl Reader {
    /// 利用者の、WMHの担当。まだ結んでいなければ `None`
    pub fn user_actor(&self) -> Result<Option<String>, OpenError> {
        person(&self.conn)
    }

    /// 会話の発言を、Turnの順に返す。`after` は、前の返事の `next`。その番号のTurnから返す
    pub fn read_thread(
        &self,
        reference: &str,
        limit: Option<u64>,
        after: Option<&str>,
        reading: &Reading,
    ) -> Result<Opened, OpenError> {
        let asked = target(reference)?;
        let Target::Thread(id, range) = &asked else {
            return Err(OpenError::Invalid("会話の参照を渡してください"));
        };
        self.is_settled(reading)?;
        let from: Option<i64> = after.map(str::parse).transpose().unwrap_or(Some(0));
        if from.is_some_and(|from| from < 1) || limit == Some(0) {
            let say = "--after には前の返事の next を、--limit には1以上の数を渡してください";
            return Err(OpenError::Invalid(say));
        }
        let shot = self.conn.unchecked_transaction()?;
        let shot = Shot::for_open(&shot, reading)?;
        let talk = shot.talk(id)?.ok_or(OpenError::NotFound)?;
        let mut all = Opened {
            data: json!({ "ref": reference, "status": "lost", "title": null, "turns": [] }),
            warnings: vec![],
            more: More {
                limited: 0,
                withheld: Some(0),
                next: None,
            },
            shown: vec![],
        };
        if talk.erased {
            return Ok(all);
        }
        let heads = shot.heads(id, range.as_ref())?;
        if heads.beyond {
            return Err(OpenError::NotFound);
        }
        if shot.pending(&asked, &mut all)? {
            return Err(OpenError::Pending);
        }
        let readable = heads.turns.iter().filter(|turn| shot.allows(&turn.ai));
        let (readable, any) = (readable.collect::<Vec<_>>(), !heads.turns.is_empty());
        let empty = !any && range.is_none() && !shot.allows(&talk.whole);
        if empty || (any && readable.is_empty()) {
            return Err(OpenError::Withheld(reading.reader.clone()));
        }
        all.more.withheld = Some((heads.turns.len() - readable.len()) as u64);

        let from = from.unwrap_or(1);
        let mut entries: Vec<_> = heads.turns.iter().map(Entry::Turn).collect();
        entries.extend(heads.lost.iter().copied().map(Entry::Lost));
        entries.sort_by_key(Entry::first);
        let size = |entry: &Entry| match entry {
            Entry::Turn(turn) => u64::from(turn.no >= from),
            Entry::Lost(range) => (range.last - from.max(range.first) + 1)
                .max(0)
                .cast_unsigned(),
        };
        let total: u64 = entries.iter().map(size).sum();
        if reading.reader != acz_rules::Reader::Human && shot.checking_copies(id, range.as_ref())? {
            all.warnings.push(checking_original());
        }
        let (turns, next) = shot.page(&talk, each(entries, from).peekable(), limit, &mut all)?;
        all.more.limited = total - turns.len() as u64;
        all.more.next = next.map(|no| no.to_string());

        if any || range.is_none() {
            all.data["title"] = shot.title_of(&talk, &readable, &mut all);
            // 範囲を渡されなければ、会話そのものの様子。取り消したTurnは、Turnごとに示す
            let any = range.is_some() && readable.iter().any(|turn| turn.undone);
            all.data["status"] = undone(any).into();
        }
        all.data["turns"] = turns.into();
        Ok(all)
    }
}

impl Shot<'_> {
    pub(super) fn heads(&self, id: &str, range: Option<&Range>) -> Result<Heads, OpenError> {
        let all = Range {
            first: 1,
            last: i64::MAX,
        };
        let Range { first, last } = *range.unwrap_or(&all);
        let sql = "SELECT number, state, undone, t.created_at, sent_at, received_at, t.ended_at,
                s.provider, ifnull(actual_model, t.model)
            FROM turns AS t LEFT JOIN sessions AS s ON s.id = t.session_id
            WHERE t.thread_id = ?1 AND number BETWEEN ?2 AND ?3 AND NOT EXISTS (
                SELECT 1 FROM lost_turns AS l WHERE l.thread_id = ?1 AND number BETWEEN l.first AND l.last)
            ORDER BY number";
        let mut read = self.conn.prepare_cached(sql)?;
        let turns = read.query_map(params![id, first, last], |row: &Row<'_>| {
            let no = row.get(0)?;
            let created: String = row.get(3)?;
            let (sent, received, ended) = (row.get(4)?, row.get(5)?, row.get(6)?);
            let times: [&Option<String>; 3] = [&ended, &received, &sent];
            let at = times
                .into_iter()
                .flatten()
                .next()
                .unwrap_or(&created)
                .clone();
            Ok(Head {
                no,
                state: row.get(1)?,
                undone: row.get(2)?,
                ai: AiValue::closed(),
                at,
                created_at: created,
                sent_at: sent,
                ended_at: ended,
                provider: row.get(7)?,
                model: row.get(8)?,
            })
        })?;
        let mut turns = turns.collect::<Result<Vec<Head>, _>>()?;
        for turn in &mut turns {
            turn.ai = self.values.turn(id, turn.no)?;
        }
        if range.is_none() {
            // 失われた番号は、範囲で尋ねられたときだけ示す。戻すと、とても大きく飛ぶことがある
            let (lost, beyond) = (vec![], false);
            return Ok(Heads {
                turns,
                lost,
                beyond,
            });
        }
        let sql = "SELECT max(first, ?2), min(last, ?3) FROM lost_turns
                   WHERE thread_id = ?1 AND first <= ?3 AND last >= ?2 ORDER BY first";
        let mut read = self.conn.prepare_cached(sql)?;
        let lost = read.query_map(params![id, first, last], |row| {
            Ok(Range {
                first: row.get(0)?,
                last: row.get(1)?,
            })
        })?;
        let lost = lost.collect::<Result<_, _>>()?;
        let sql = "SELECT max(ifnull((SELECT max(number) FROM turns WHERE thread_id = ?1), 0),
                              ifnull((SELECT max(last) FROM lost_turns WHERE thread_id = ?1), 0))";
        let used: i64 = self.conn.query_row(sql, [id], |row| row.get(0))?;
        Ok(Heads {
            turns,
            lost,
            beyond: last > used,
        })
    }

    fn checking_copies(&self, id: &str, range: Option<&Range>) -> Result<bool, OpenError> {
        let sql = "SELECT 1 FROM turn_inputs i JOIN feed_positions p ON p.product=i.kind AND p.purpose='erasing'
                   WHERE i.thread_id=?1 AND i.turn BETWEEN ?2 AND ?3 AND i.withdrawn_at IS NULL AND i.origin_ref NOTNULL";
        let (first, last) = range.map_or((1, i64::MAX), Range::ends);
        Ok(self
            .conn
            .prepare_cached(sql)?
            .exists(params![id, first, last])?)
    }

    /// 題は、返すTurnのどれと一緒に覚えられても、緩くならないときだけ返す
    fn title_of(&self, talk: &Talk, readable: &[&Head], all: &mut Opened) -> Value {
        let values = readable.iter().map(|turn| &turn.ai);
        let titles = values.map(|own| self.title(talk, own));
        let mut titles: Vec<_> = titles.collect();
        if titles.is_empty() {
            titles.push(self.title(talk, &talk.whole));
        }
        let pending = titles.iter().any(|title| matches!(title, Title::Pending));
        let kept = pending || titles.iter().any(|title| matches!(title, Title::Kept));
        match titles.pop() {
            Some(Title::Shown(title)) if !kept => {
                // 題の値が、返したTurnのどれよりも厳しければ、題を読んだことも残す
                let shown = all.shown.iter().map(|(_, value)| value);
                let turns = shown.fold(AiValue::open(), |sum, one| sum.strictest(one));
                if title.is_some() && !covers(&turns, &talk.whole) {
                    let thread = format!("acz:thread/{}", talk.id);
                    all.shown.push((thread, talk.whole.clone()));
                }
                title.into()
            }
            _ => {
                all.warnings.push(kept_title(None, pending));
                all.data["hidden"] = json!(["title"]);
                Value::Null
            }
        }
    }

    /// 上限まで。二つ目は、続きの番号
    fn page<'h>(
        &self,
        talk: &Talk,
        mut entries: Peekable<impl Iterator<Item = (i64, Option<&'h Head>)>>,
        limit: Option<u64>,
        all: &mut Opened,
    ) -> Result<(Vec<Value>, Option<i64>), OpenError> {
        let (mut turns, mut bytes) = (vec![], 0);
        while let Some((no, turn)) = entries.peek().copied() {
            if limit.is_some_and(|limit| turns.len() as u64 >= limit) {
                return Ok((turns, Some(no)));
            }
            let (value, told) = match turn {
                None => (json!({ "no": no, "status": "lost" }), None),
                Some(turn) if !self.allows(&turn.ai) => {
                    (json!({ "no": no, "status": "withheld" }), None)
                }
                Some(turn) if self.untold(&turn.ai) => return Err(OpenError::Untold),
                Some(turn) => (self.turn(talk, turn)?, Some(turn.ai.clone())),
            };
            bytes += value.to_string().len() + 1;
            if bytes > MOST_BYTES && !turns.is_empty() {
                return Ok((turns, Some(no)));
            }
            turns.push(value);
            let reference = || format!("acz:thread/{}#turn={no}", talk.id);
            all.shown.extend(told.map(|value| (reference(), value)));
            entries.next();
        }
        Ok((turns, None))
    }

    fn turn(&self, talk: &Talk, turn: &Head) -> Result<Value, OpenError> {
        let provider = turn
            .sent_at
            .as_ref()
            .and(turn.provider.as_ref().or(talk.provider.as_ref()));
        let (utterances, hidden) = self.utterances(talk, turn, provider)?;
        let mut shown = json!({
            "no": turn.no, "status": undone(turn.undone), "state": turn.state, "ai": ai(&turn.ai),
            "started_at": turn.sent_at, "ended_at": turn.ended_at,
            "provider": provider, "model": turn.model,
            "utterances": utterances,
        });
        if !hidden.is_empty() {
            shown["hidden"] = json!(hidden);
        }
        Ok(shown)
    }

    /// 発言と、その中で伏せた項目の名前。道具の呼び出しと結果は含まない
    fn utterances(
        &self,
        talk: &Talk,
        turn: &Head,
        provider: Option<&String>,
    ) -> Result<(Vec<Value>, Vec<String>), OpenError> {
        let mut said: Vec<(String, Said)> = vec![];
        let at = turn.sent_at.as_ref().unwrap_or(&turn.created_at);
        // ACZが添えた文。待ちに戻して送り直すと、同じ文がもう一行できる
        let sql = "SELECT t.text FROM given_items AS g JOIN given_texts AS t ON t.id = g.text_id
                   WHERE g.thread_id = ?1 AND g.turn = ?2 AND g.section = ?3
                   GROUP BY t.id ORDER BY min(g.position)";
        let mut read = self.conn.prepare_cached(sql)?;
        let added = read.query_map(params![talk.id, turn.no, ADDED], |row| row.get(0))?;
        for text in added {
            // 番号の順で、入力より前に置く
            said.push((String::new(), Said::plain(at, system(), text?)));
        }
        // `messages` の本文を渡すのは、ほかのThreadから届いたものだけ。ACZの知らせも指しているが、その値は、この
        // Turnの値に入っていない
        let sql = "SELECT i.id, i.kind, ifnull(i.body, iif(i.from_thread IS NULL, NULL, m.body)),
                       i.created_at, i.from_thread IS NOT NULL, m.id, m.from_thread, m.from_turn,
                       i.origin_ref NOTNULL AND EXISTS (SELECT 1 FROM feed_positions WHERE product=i.kind AND purpose='erasing')
                   FROM turn_inputs AS i LEFT JOIN messages AS m ON m.id = i.message_id
                   WHERE i.thread_id = ?1 AND i.turn = ?2 AND i.withdrawn_at IS NULL";
        let mut read = self.conn.prepare_cached(sql)?;
        let mut rows = read.query(params![talk.id, turn.no])?;
        while let Some(row) = rows.next()? {
            let Some(text) = row.get::<_, Option<String>>(2)? else {
                continue;
            };
            let text = if row.get::<_, bool>(8)? && self.reading.reader != acz_rules::Reader::Human
            {
                "（消去を確認中）".into()
            } else {
                text
            };
            let speaker = if row.get(4)? {
                self.sender(&turn.ai, row.get(5)?, row.get(6)?, row.get(7)?)?
            } else if row.get::<_, String>(1)? == "user" {
                Speaker::open(
                    json!({ "kind": "person", "name": "利用者", "actor": person(self.conn)? }),
                )
            } else {
                system()
            };
            let at: String = row.get(3)?;
            said.push((row.get(0)?, Said::plain(&at, speaker, text)));
        }
        let sql = "SELECT id, kind = 'agent', at, iif(kind = 'agent', text, NULL) FROM events
                   WHERE thread_id = ?1 AND turn = ?2
                   AND kind IN ('agent', 'tool_call', 'tool_result', 'nested') ORDER BY seq";
        let mut read = self.conn.prepare_cached(sql)?;
        let mut rows = read.query(params![talk.id, turn.no])?;
        while let Some(row) = rows.next()? {
            let (id, agent, at) = (row.get(0)?, row.get(1)?, row.get(2)?);
            let text = row.get::<_, Option<String>>(3)?.unwrap_or_default();
            let one = if agent {
                Said::Agent(at, text)
            } else {
                Said::Tool
            };
            said.push((id, one));
        }
        // どの番号も、書いた順に大きくなる
        said.sort_by(|(a, _), (b, _)| a.cmp(b));

        // 応答は、少しずつ分けて保存してある。鍵が切れ目にかかるので、Turnの全部をつないで見る
        let parts = said.iter().filter_map(|(_, one)| match one {
            Said::Agent(_, text) => Some(text.as_str()),
            _ => None,
        });
        let mut parts = veil_parts(&parts.collect::<Vec<_>>()).into_iter();
        let agent = json!({ "kind": "agent", "name": provider, "actor": self.actor_of(&talk.id)? });
        let agent = Speaker::open(agent);
        let mut all: Vec<(String, Speaker, String)> = vec![];
        let mut going = false;
        for (_, one) in said {
            match one {
                Said::Plain(at, speaker, text) => all.push((at, speaker, veil(&text))),
                Said::Agent(at, _) => {
                    let text = parts.next().unwrap_or_default();
                    match all.last_mut() {
                        Some((_, _, before)) if going => before.push_str(&text),
                        _ => all.push((at, agent.clone(), text)),
                    }
                    going = true;
                    continue;
                }
                Said::Tool => {}
            }
            going = false;
        }
        all.retain(|(_, _, text)| !text.trim().is_empty());
        let hidden = all.iter().enumerate();
        let hidden = hidden.filter(|(_, (_, speaker, _))| speaker.hidden);
        let hidden = hidden.map(|(at, _)| format!("utterances.{at}.speaker.thread"));
        let hidden = hidden.collect();
        let numbered = all.into_iter().zip(1..).map(|((at, speaker, text), no)| {
            let masked = text.matches(VEIL).count();
            let speaker = speaker.shown;
            json!({ "no": no, "at": at, "speaker": speaker, "text": text, "masked": masked })
        });
        Ok((numbered.collect(), hidden))
    }

    /// ほかのThreadから届いた発言の送り手。送り手のTurnが、このTurnより厳しければ、その参照は伏せて、伏せた
    /// と示す。参照だけでも、送れないものと何が結び付いているかが分かる
    fn sender(
        &self,
        own: &AiValue,
        message: Option<String>,
        thread: Option<String>,
        turn: Option<i64>,
    ) -> Result<Speaker, OpenError> {
        let (Some(message), Some(thread), Some(turn)) = (message, thread, turn) else {
            return Ok(Speaker::open(json!({ "kind": "thread" })));
        };
        let sql = "SELECT p.name FROM threads AS t JOIN profiles AS p ON p.id = t.profile_id WHERE t.id = ?1";
        let name: String = self.conn.query_row(sql, [&thread], |row| row.get(0))?;
        let mut speaker = json!({
            "kind": "thread", "name": veil(&name), "actor": self.actor_of(&thread)?,
            "message": format!("acz:message/{message}"),
        });
        let from = self.values.turn(&thread, turn)?;
        let seen = to_rules(&from).readable(&self.reading.reader);
        let hidden =
            self.reading.reader != acz_rules::Reader::Human && !(seen && covers(own, &from));
        if !hidden {
            speaker["thread"] = format!("acz:thread/{thread}#turn={turn}").into();
        }
        let shown = speaker;
        Ok(Speaker { shown, hidden })
    }

    /// 会話の担当。一つの会話の担当は替わらないので、外した後も、発言した担当は同じ
    fn actor_of(&self, thread: &str) -> Result<Option<String>, OpenError> {
        let sql = "SELECT actor FROM thread_actors WHERE thread_id = ?1";
        let mut read = self.conn.prepare_cached(sql)?;
        Ok(actor(
            read.query_row([thread], |row| row.get(0)).optional()?,
        ))
    }
}

/// 利用者の、WMHの担当。まだ結んでいなければ `None`
pub(crate) fn person(conn: &Connection) -> Result<Option<String>, OpenError> {
    let sql = "SELECT value FROM settings WHERE key = 'user_actor'";
    let mut read = conn.prepare_cached(sql)?;
    let found: Option<String> = read.query_row([], |row| row.get(0)).optional()?;
    let found: Option<Option<String>> = found
        .map(|value| serde_json::from_str(&value).map_err(StoreError::from))
        .transpose()?;
    Ok(actor(found.flatten()))
}

/// 発言した人
#[derive(Clone)]
struct Speaker {
    shown: Value,
    /// 送り手のTurnの参照を伏せた
    hidden: bool,
}

impl Speaker {
    fn open(shown: Value) -> Self {
        let hidden = false;
        Self { shown, hidden }
    }
}

enum Said {
    Plain(String, Speaker, String),
    Agent(String, String),
    /// 道具の呼び出しと結果。発言の切れ目になる
    Tool,
}

impl Said {
    fn plain(at: &str, speaker: Speaker, text: String) -> Self {
        Self::Plain(at.to_owned(), speaker, text)
    }
}

fn system() -> Speaker {
    Speaker::open(json!({ "kind": "system", "name": "ACZ" }))
}
