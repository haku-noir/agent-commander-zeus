//! 規則（`acz-rules`）と表をつなぐ。DBから今の状態を読み、規則に聞き、返った変更を保存する
//! （docs/DETAIL.md 4章、5章）。
//!
//! 読むのも書くのも、書く権利を取った [`WriteTx`] の中で行う。先に読むと、古い状態で判断し得る。
//! 確定した後に行うこと（`Act`）は、確定した後にだけ、呼ぶ側へ渡す。

mod names;
mod read;
mod save;
mod time;

use acz_rules::{
    Act, Board, BoardChange, Broken, BrokenBoard, Decision, InputId, MessageId, MessageOp, Op,
    Refusal, ReplyAs, ResolveTarget, Rule, SteerResult, ThreadId, Time, TurnNo, WriteTo, decide_in,
    decide_message, find_cycles, follow_up,
};

use crate::db::WriteTx;
use crate::{AiValue, StoreError, Ulid};

#[derive(Debug, thiserror::Error)]
pub enum TurnError {
    /// 規則が断った。何も変えていない
    #[error("{0:?} で断った: {1:?}")]
    Refused(Rule, Refusal),
    /// DBの中身が、規則か表の決まりと食い違う。直さずに止める
    #[error("DBの中身が食い違っている: {0:?}")]
    Mismatch(Mismatch),
    /// 保存できなかった
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// 食い違い。本文は入れない
#[derive(Debug, PartialEq, Eq)]
pub enum Mismatch {
    Thread(ThreadId, Broken),
    Board(BrokenBoard),
    /// 規則の返した変更を、表の制約が断った
    Table(String),
    /// 行を読めないか、あるはずの行がない。場所だけを書く
    Row(String),
}

impl From<Mismatch> for TurnError {
    fn from(found: Mismatch) -> Self {
        Self::Mismatch(found)
    }
}

impl From<rusqlite::Error> for TurnError {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::ConstraintViolation) => {
                Mismatch::Table(error.to_string()).into()
            }
            _ => Self::Store(error.into()),
        }
    }
}

/// 規則が知らないもの。変更と同じ保存で書く
#[derive(Debug, Clone, Default)]
pub struct With {
    /// 利用者、WMH、KBPから届いた入力の中身（T1、T13）
    pub input: Option<Content>,
    /// 送るメッセージか返信の中身（M1、M2）
    pub letter: Option<Letter>,
    pub removal: Removal,
}

#[derive(Debug, Clone, Default)]
pub struct Content {
    pub body: Option<String>,
    pub attachments: Vec<Ulid>,
    /// WMHとKBPの参照
    pub origin: Option<String>,
    pub value: Checked,
}

/// 参照の値。どちらもなければ、確かめたことがない。使う値を決めるのは規則で、ここでは写さない
#[derive(Debug, Clone, Default)]
pub struct Checked {
    /// 相手から読んだ値と、確かめた時刻
    pub source: Option<(AiValue, Time)>,
    pub enforced: Option<AiValue>,
}

#[derive(Debug, Clone)]
pub struct Letter {
    /// 書いたTurnと、その時までに読んだものの数
    pub turn: TurnNo,
    pub reads: u64,
    pub body: String,
    /// Taskの参照と版
    pub task: Option<(String, i64)>,
    pub value: Checked,
}

/// 会話を片付けるときの、保管か削除か。文章を消すのは、別の操作
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Removal {
    #[default]
    Archive,
    Delete,
}

/// 規則に聞くこと
#[derive(Debug)]
pub(crate) enum Ask {
    /// T1〜T15と、ほかのThreadへの知らせ
    Op(ThreadId, Op),
    /// M1、M2、M6、M8
    Message(MessageOp),
    /// M3、M4
    FollowUp(ThreadId),
    /// M7
    Cycles,
}

/// 返信。`by` が `to` に `how` で返す
#[derive(Debug, Clone, Copy)]
struct Reply {
    to: MessageId,
    by: ThreadId,
    how: ReplyAs,
}

#[derive(Debug)]
pub(crate) enum Answer {
    /// 変えた。確定した後に行うこと
    Changed(Vec<(ThreadId, Act)>),
    /// 変えることはない
    Recorded(Rule),
}

impl Ask {
    /// 判断に要る範囲
    fn want(&self) -> Want {
        let mut want = Want::default();
        match self {
            Ask::Op(who, op) => {
                want.threads.push(*who);
                match op {
                    Op::Arrive { input, .. } | Op::Steer { input, .. } => {
                        want.input = Some(input.id);
                    }
                    Op::Withdraw { input, .. } => want.input = Some(*input),
                    Op::Commit { .. } | Op::SelfStart { .. } => want.past = Past::Answered,
                    Op::Ack { .. } | Op::Complete { .. } => want.past = Past::Late,
                    Op::Resolve { target, .. } => {
                        let (ResolveTarget::Turn(no) | ResolveTarget::Steer(no, _)) = target;
                        want.turn = Some(*no);
                    }
                    Op::SteerResult { result, .. } => {
                        if let SteerResult::Unwritten(permit) = result
                            && let WriteTo::Steer(no, _) = permit.to()
                        {
                            want.turn = Some(no);
                        }
                    }
                    Op::Prepare { .. }
                    | Op::AbandonPrep { .. }
                    | Op::Interrupt { .. }
                    | Op::Return(_)
                    | Op::Restart(_)
                    | Op::Stop { .. }
                    | Op::Hold(_)
                    | Op::Release { .. } => {}
                }
            }
            Ask::Message(op) => match op {
                MessageOp::Send { id, from, to, .. } => {
                    want.message = Some(*id);
                    want.threads.extend([*from, *to]);
                }
                MessageOp::Reply { id, by, .. } | MessageOp::Withdraw { id, by } => {
                    want.message = Some(*id);
                    want.threads.push(*by);
                }
                MessageOp::Remove { thread } => want.threads.push(*thread),
                MessageOp::Withhold { thread, input } => {
                    want.threads.push(*thread);
                    want.input = Some(*input);
                }
                MessageOp::TaskProgress { .. } => {}
            },
            Ask::FollowUp(who) => want.threads.push(*who),
            Ask::Cycles => want.told = true,
        }
        want
    }

    fn reply(&self) -> Option<Reply> {
        match self {
            Ask::Message(MessageOp::Reply { id, by, answer, .. }) => Some(Reply {
                to: *id,
                by: *by,
                how: *answer,
            }),
            _ => None,
        }
    }

    fn decide(
        self,
        board: &Board,
        now: Time,
        ids: &mut dyn FnMut() -> InputId,
    ) -> Decision<BoardChange> {
        match self {
            Ask::Op(who, op) => decide_in(board, who, op, now, ids),
            Ask::Message(op) => decide_message(board, op, now, ids),
            Ask::FollowUp(who) => follow_up(board, who, now, ids),
            Ask::Cycles => find_cycles(board, now),
        }
    }
}

/// 判断に要る範囲。終わっていないメッセージと、その両端のThreadは、いつも読む
#[derive(Debug, Default)]
struct Want {
    /// 操作するThread。`input`、`turn`、`past` は、初めの一つについて
    threads: Vec<ThreadId>,
    /// 終わっていても読むメッセージ
    message: Option<MessageId>,
    input: Option<InputId>,
    turn: Option<TurnNo>,
    past: Past,
    /// 利用者に知らせた輪も読むか
    told: bool,
}

/// 終わったTurnのうち、要るもの
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Past {
    #[default]
    None,
    /// 不明の差し込みのあるTurnと、取り消したTurn（T5、T6）
    Late,
    /// 応答したTurnすべての、番号と順番。送るときに、会話に入っているTurnを記録するため（T3、T14）
    Answered,
}

/// 読んで、聞いて、保存する。確定は呼ぶ側が行い、`Answer` は、確定した後に使う
pub(crate) fn step(tx: &mut WriteTx<'_>, ask: Ask, with: &With) -> Result<Answer, TurnError> {
    let now = time::read(&tx.now())?;
    let board = read::board(tx.conn(), &ask.want(), read::Depth::Needed)?;
    let reply = ask.reply();
    let mut failed = None;
    let decision = ask.decide(&board, now, &mut || match tx.new_id() {
        Ok(id) => InputId(id.number()),
        Err(error) => {
            failed = Some(error);
            InputId(0)
        }
    });
    if let Some(error) = failed {
        return Err(StoreError::from(error).into());
    }
    match decision {
        Decision::Change(change) => {
            save::change(tx, &change.save, now, with, reply)?;
            Ok(Answer::Changed(change.then))
        }
        Decision::RecordOnly(rule) => Ok(Answer::Recorded(rule)),
        Decision::Refuse(rule, why) => Err(TurnError::Refused(rule, why)),
    }
}

#[cfg(test)]
pub(crate) use for_tests::*;

/// 試験のための口
#[cfg(test)]
mod for_tests {
    use super::*;
    use crate::Writer;
    use acz_rules::BoardSave;

    pub(crate) use super::read::Parts as Loaded;

    /// DBの全部
    pub(crate) fn load(writer: &Writer) -> Loaded {
        read::parts(&writer.conn, &Want::default(), read::Depth::Whole).unwrap()
    }

    /// 要る分だけを読んだときと、全部を読んだときの、規則の答え
    pub(crate) fn answers(
        writer: &Writer,
        [needed, whole]: [Ask; 2],
        now: Time,
    ) -> (Decision<BoardChange>, Decision<BoardChange>) {
        let answer = |ask: Ask, depth| {
            let board = read::board(&writer.conn, &ask.want(), depth).unwrap();
            let mut next = 1 << 100;
            ask.decide(&board, now, &mut || {
                next += 1;
                InputId(next)
            })
        };
        (
            answer(needed, read::Depth::Needed),
            answer(whole, read::Depth::Whole),
        )
    }

    /// 規則の返した変更だけを保存する
    pub(crate) fn keep(
        writer: &mut Writer,
        saves: &[BoardSave],
        now: Time,
        with: &With,
        message: Option<MessageOp>,
    ) -> Result<(), TurnError> {
        let reply = message.and_then(|op| Ask::Message(op).reply());
        writer.change(|tx| save::change(tx, saves, now, with, reply))
    }

    /// `who` だけを見る判断のために読み、読んだTurnの数を返す
    pub(crate) fn measure(writer: &Writer, who: ThreadId, whole: bool) -> usize {
        let want = Ask::FollowUp(who).want();
        let depth = if whole {
            read::Depth::Whole
        } else {
            read::Depth::Needed
        };
        let board = read::board(&writer.conn, &want, depth).unwrap();
        board.seat(who).unwrap().thread.turns().len()
    }
}
