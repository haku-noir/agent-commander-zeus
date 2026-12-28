//! 担当と依頼の画面（12章）が読むもの。終わっていない依頼と質問、待ちの輪、自分からは動き出さない会話。

use std::collections::BTreeSet;

use acz_rules::{
    BoardSave, Decision, NextStep, Reason, ThreadId, Time, UserNotice, find_cycles, next_step,
};
use serde::Serialize;

use super::names::{id, number};
use super::read::{self, Depth, asking, rows};
use super::{TurnError, Want};
use crate::db::Reader;

/// 依頼か質問の一件。終わっていないものだけ
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LetterRow {
    pub id: String,
    /// `request`、`question`
    pub kind: String,
    /// 送った側の今の会話
    pub sender: String,
    pub receiver: String,
    /// 次に動くべき会話。送った側か、受けた側
    pub holder: String,
    pub task_ref: Option<String>,
    pub task_version: Option<i64>,
    /// 本文の初め
    pub body: String,
    pub created_at: String,
    pub accepted_at: Option<String>,
    /// 今の番で、催促した時刻
    pub reminded_at: Option<String>,
    /// 今の番で、返信がないと知らせた時刻
    pub silent_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Waits {
    /// 互いに返事を待っていて、どれも動いていない輪。輪を作る依頼と質問のID
    pub cycles: Vec<Vec<String>>,
    /// 尋ねた会話のうち、自分からは動き出さないもの
    pub resting: BTreeSet<String>,
}

/// 本文を見せる長さ（文字）
const EXCERPT: i64 = 400;

impl Reader {
    /// 終わっていない依頼と質問。送った順
    pub fn open_letters(&self) -> Result<Vec<LetterRow>, TurnError> {
        let sql = "SELECT id, kind, reply_thread, to_thread, holder, task_ref, task_version,
                       substr(body, 1, ?1), created_at, accepted_at, reminded_at, silence_told_at
                   FROM messages WHERE stage <> 'closed' AND kind IN ('request', 'question')
                   ORDER BY id";
        rows(&self.conn, sql, [EXCERPT], |row| {
            Ok(LetterRow {
                id: row.get(0)?,
                kind: row.get(1)?,
                sender: row.get(2)?,
                receiver: row.get(3)?,
                holder: row.get(4)?,
                task_ref: row.get(5)?,
                task_version: row.get(6)?,
                body: row.get(7)?,
                created_at: row.get(8)?,
                accepted_at: row.get(9)?,
                reminded_at: row.get(10)?,
                silent_at: row.get(11)?,
            })
        })
    }

    /// `now`（1970年からのミリ秒）の、待ちの輪と、`asked` のうち自分からは動き出さない会話。
    ///
    /// 輪は、利用者に知らせるとき（M7）と同じ決まりで探し、知らせたかによらず全部を返す。動き出さないのは、応答中でも
    /// 準備中でもすぐ始められるのでもなく、止めている理由があるか、返事も答えも待っていない会話
    pub fn waits(&self, now: i64, asked: &[String]) -> Result<Waits, TurnError> {
        let now = Time(now);
        let want = Want::default();
        let (board, _) = read::board(&self.conn, &want, Depth::Needed)?;
        let mut waits = Waits::default();
        if let Decision::Change(change) = find_cycles(&board, now) {
            let cycles = change.save.iter().filter_map(|save| match save {
                BoardSave::TellUser(UserNotice::Cycle(cycle)) => {
                    Some(cycle.0.iter().map(|(message, _)| id(message.0)).collect())
                }
                _ => None,
            });
            waits.cycles = cycles.collect();
        }
        // 番を持たない側が、返事を待っている
        let waiting: BTreeSet<String> = self
            .open_letters()?
            .into_iter()
            .map(|one| match one.holder == one.receiver {
                true => one.sender,
                false => one.receiver,
            })
            .collect();
        for text in asked {
            let who = ThreadId(number(text)?);
            let thread = match read::thread(&self.conn, who, &want, Depth::Needed) {
                Ok(Some(thread)) => thread,
                Ok(None) => continue,
                // 食い違って止めた会話は、動き出さない
                Err(TurnError::Mismatch(_)) => {
                    waits.resting.insert(text.clone());
                    continue;
                }
                Err(error) => return Err(error),
            };
            let moving = match next_step(&thread, now) {
                NextStep::Prepare(_) => true,
                NextStep::Wait(reasons) => reasons
                    .iter()
                    .any(|r| matches!(r, Reason::Answering(_) | Reason::Preparing(_))),
            };
            let held = !thread.holds().as_slice().is_empty();
            if !moving && (held || !(waiting.contains(text) || asking(&self.conn, who)?)) {
                waits.resting.insert(text.clone());
            }
        }
        Ok(waits)
    }
}
