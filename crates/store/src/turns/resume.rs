//! 受領の後に中断して、ほかに止めている理由のない会話と、その一括の再開（docs/DETAIL.md 4章）。

use acz_rules::{NextStep, Op, Own, Reason, Source, ThreadId, Time, TurnNo, next_step};
use rusqlite::{Connection, params};

use super::names::{id, number};
use super::places::item;
use super::port::run;
use super::read::{self, Depth, rows};
use super::{Ask, TurnError, Want, With};
use crate::db::{Reader, Writer};
use crate::{Applied, Operation};

/// 再開できる会話
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resumable {
    pub thread: ThreadId,
    /// 中断したTurn
    pub turn: TurnNo,
    /// 中断したわけ。`turns.why` の名前
    pub why: String,
    pub ended_at: String,
}

/// 再開できる会話。`only` があれば、その会話だけを見る。
///
/// 利用者が止めたものと、利用上限のもの（解けた後に続ける仕組みが、別にある）は入れない。別の会話が続きをしていれば、
/// 同じ仕事を二つ動かさないように、前の会話は入れない
fn cut(conn: &Connection, only: Option<&str>) -> Result<Vec<Resumable>, TurnError> {
    let sql = "SELECT t.id, u.number, u.why, u.ended_at FROM threads AS t
               JOIN turns AS u ON u.thread_id = t.id AND u.answer_order =
                   (SELECT max(answer_order) FROM turns WHERE thread_id = t.id)
               WHERE (?1 IS NULL OR t.id = ?1)
                 AND t.archived_at IS NULL AND t.deleted_at IS NULL AND t.continued_by IS NULL
                 AND u.state = 'interrupted' AND u.undone = 0 AND u.received_at IS NOT NULL
                 AND u.why NOT IN ('stopped', 'usage_limit')
                 AND NOT EXISTS (SELECT 1 FROM turn_inputs WHERE thread_id = t.id
                                 AND steer_state = 'unknown' AND withdrawn_at IS NULL)
               ORDER BY t.id";
    let found = rows(conn, sql, params![only], |row| {
        let thread: String = row.get(0)?;
        Ok((thread, row.get::<_, i64>(1)?, row.get(2)?, row.get(3)?))
    })?;
    let mut cut = vec![];
    for (thread, turn, why, ended_at) in found {
        let who = ThreadId(number(&thread)?);
        let loaded = match read::thread(conn, who, &Want::default(), Depth::Needed) {
            Ok(Some(loaded)) => loaded,
            Ok(None) | Err(TurnError::Mismatch(_)) => continue,
            Err(error) => return Err(error),
        };
        // 一番早い時刻で見て、時刻で外れる理由も、外れていないとする
        let free = matches!(
            next_step(&loaded, Time(i64::MIN)),
            NextStep::Wait(reasons) if reasons == [Reason::NothingWaiting]
        );
        if free {
            cut.push(Resumable {
                thread: who,
                turn: TurnNo(turn.cast_unsigned()),
                why,
                ended_at,
            });
        }
    }
    Ok(cut)
}

impl Reader {
    pub fn resumable(&self) -> Result<Vec<Resumable>, TurnError> {
        cut(&self.conn, None)
    }
}

impl Writer {
    /// `asked` のうち、今も再開できる会話に、続きの入力（T1）を、一度の確定で入れる。返す項目が、再開した会話
    pub fn resume_cut(
        &mut self,
        operation: &Operation<'_>,
        asked: &[ThreadId],
    ) -> Result<Applied, TurnError> {
        self.apply(operation, |tx| {
            let mut items = vec![];
            for &who in asked {
                let me = id(who.0);
                if cut(tx.conn(), Some(&me))?.is_empty() {
                    continue;
                }
                let arrive = |fresh: &mut super::Fresh<'_, '_>| {
                    let input = fresh.input(Source::Acz(Own::Resume));
                    let duplicate = false;
                    Ask::Op(who, Op::Arrive { input, duplicate })
                };
                run(tx, arrive, &With::default())?;
                items.push(item("thread", &me, None, false));
            }
            Ok::<_, TurnError>(items)
        })
    }
}
