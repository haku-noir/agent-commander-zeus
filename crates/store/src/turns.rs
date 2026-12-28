//! 規則（`acz-rules`）と表をつなぐ。DBから今の状態を読み、規則に聞き、返った変更を保存する
//! （docs/DETAIL.md 4章、5章）。
//!
//! 読むのも書くのも、書く権利を取った [`WriteTx`] の中で行う。先に読むと、古い状態で判断し得る。
//! 確定した後に行うこと（`Act`）は、確定した後にだけ、呼ぶ側へ渡す。サーバーが使う口は [`port`] にある。

mod actors;
mod agents;
mod archive;
mod asks;
mod browsers;
mod carry;
mod checks;
mod classes;
mod closed;
mod decisions;
mod detail;
mod erasing;
mod feed;
mod fork;
mod freeze;
mod grants;
mod guarded;
mod handover;
mod limit;
mod names;
mod notes;
mod permit;
mod places;
mod port;
mod profiles;
mod push;
mod pushed;
mod read;
mod reread;
mod restart;
mod resume;
mod rewind;
mod rewind_preview;
mod save;
mod screen;
mod session;
mod statement;
mod succeed;
mod switch;
mod time;
mod usage;
mod value;
mod value_file;
mod view;
mod waits;
mod with;
mod work;
mod worktrees;

use acz_rules::{
    Board, BoardChange, BoardSave, Broken, BrokenBoard, Decision, InputId, MessageId, MessageOp,
    Op, Refusal, ReplyAs, ResolveTarget, Rule, Save, SteerResult, ThreadId, Time, TurnNo, WriteTo,
    decide_in, decide_message, find_cycles, follow_up,
};

use crate::StoreError;
use crate::db::WriteTx;
use crate::error::{bare, rule_in};
use crate::talk::Unsettled;

/// 会話の行のID
pub(crate) fn thread_key(who: ThreadId) -> String {
    names::id(who.0)
}

/// 中身を足せる、開いている会話か
pub(crate) fn open_thread(conn: &rusqlite::Connection, me: &str) -> Result<(), ChangeError> {
    match with::standing(conn, me)? {
        Standing::Open => Ok(()),
        Standing::Archived => Err(ChangeError::Closed),
        Standing::Erased => Err(ChangeError::NotThere("会話")),
    }
}

pub(crate) use actors::linked;
pub use actors::{
    ACTOR_NAME, ActorRefusal, ActorRow, ActorWish, Choosing, Registered, RegisteringRow,
    Registration, is_actor,
};
pub use agents::LetterTask;
pub(crate) use agents::related;
use agents::relations as relations_of;
pub use archive::{ArchiveError, Leaving, OpenLetter, Retire, Seen};
pub use asks::{AGENT_NOTICE, Replied};
pub use browsers::BrowserRow;
pub use checks::{CheckList, MOST_WORDS, NewWord, WordRow};
pub use closed::{NearPlace, NearTalk, PathRule};
pub use decisions::{AgainError, DecideError, Decided, DecisionRow, NewDecision, Sent, ToDecide};
pub use detail::{GivenRow, TurnDetail, UsedRow, WholeTurn};
pub use erasing::{EraseError, EraseRehearsal, EraseSeen, Heir};
pub use feed::{
    Arrival, Fed, FeedSave, Gone, Listening, ToReread, Wait, Waiting, WaitsFound, known_actors,
    target_of, target_ref,
};
pub use fork::ForkLeft;
pub use freeze::RepositoryPlace;
pub use grants::Together;
pub use guarded::{GuardedPlace, Opens};
pub use handover::{Again, Before, NoteToGive};
pub use limit::Limited;
pub(crate) use notes::LIVE as LIVE_NOTE;
pub use notes::{NoteBy, NoteEntry, NoteRow, NoteVersion, note_kind_name, note_kind_named};
pub use permit::{Approval, ApprovalKind, Handed, NewApproval};
pub use places::APPROVAL_MODES;
pub(crate) use places::{APPROVAL_MODE, PASS_NAMES, mode_rank};
pub use places::{
    ChangeError, GitPlace, LinkSeats, NewThread, NewWorkspace, RepositoryChange, SettingChange,
    ThreadChange,
};
pub use port::{Answer, Fresh, Once, Startable};
pub use profiles::{
    ContextPolicy, NewProfile, ProfileChange, ProfileContent, ProfileRow, RunAs, RunChoice,
    SharedRow, VersionRow, permissions_named,
};
pub(crate) use profiles::{common_names, narrowed};
pub use push::{Asked, Found, KnownRepository, NewPush, PushFrom, ScanSettings, Unscanned};
pub use pushed::{
    Allowing, SendEnd, StoredRef, ToSend, UnsettledPush, push_step_name, send_why_words,
};
pub(crate) use reread::{GIVEN_LATER, READ_LATER, Unsure, comparable, spellings};
pub use reread::{Object, Rereading};
pub use restart::Started;
pub use resume::Resumable;
pub use rewind::{Moved, RewindRehearsal, RewindSeen};
pub(crate) use rewind::{Redo, redo as rewind_redo};
pub use rewind_preview::{RewindPreview, SentPush};
pub(crate) use screen::held;
pub use screen::{
    ApprovalRow, CutResult, CutTurn, EventRow, GateFacts, GrantRow, GrantedPush, HoldRow,
    InputFile, InputRow, NoticeRow, Page, PushRow, RepositoryRow, SentLetter, ThreadRow, ToldRules,
    TurnRow, UsedPlace, WorkspaceRow,
};
pub use session::Session;
pub use statement::{Statement, Words};
pub use succeed::{CutReading, HandedOver, Inherited, LeftBehind, Rehearsal, Role, Succeeding};
pub use switch::{SwitchChoice, SwitchSource, SwitchView, Switching, Unconfirmed};
pub use usage::{Total, Totals};
pub use value::ThreadValue;
pub(crate) use value_file::{ValueFiles, clear_value_files};
pub use value_file::{source_file, value_file};
pub use view::{About, AboutTask, InputText, Standing, Watched};
pub use waits::{LetterRow, Waits};
pub(crate) use with::ADDED;
pub use with::{
    Checked, Content, Event, GivenItem, How, Letter, NewSession, Notice, Records, Removal,
    SendWith, SessionChange, Usage, With,
};
pub use work::{GivenTask, OpenTask};
pub use worktrees::{Making, NewWorktree, UNFIT};

#[derive(Debug, thiserror::Error)]
pub enum TurnError {
    /// 規則が断った。何も変えていない
    #[error("{0:?} で断った: {1:?}")]
    Refused(Rule, Refusal),
    /// DBの中身が、規則か表の決まりと食い違う。直さずに止める
    #[error("DBの中身が食い違っている: {0:?}")]
    Mismatch(Mismatch),
    /// 結果の分からない送る操作があるので、会話を消せない
    #[error("ほかの製品へ送る途中の操作が {} 件ある。結果が分かるまで待つか、承知の上で消す", .0.len())]
    Unsettled(Vec<Unsettled>),
    /// 保存できなかった
    #[error(transparent)]
    Store(StoreError),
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

impl TurnError {
    /// サーバーの記録に残す、わけの種類と、当たった決まりの名前（[`StoreError::sort`]）
    pub fn sort(&self) -> String {
        match self {
            Self::Refused(rule, why) => format!("Refused.{} {rule:?}", bare(why)),
            Self::Mismatch(Mismatch::Thread(_, broken)) => {
                format!("Mismatch.Thread.{}", bare(broken))
            }
            Self::Mismatch(Mismatch::Board(broken)) => format!("Mismatch.Board.{}", bare(broken)),
            Self::Mismatch(Mismatch::Table(why)) => {
                let rule = rule_in(why).unwrap_or_default();
                format!("Mismatch.Table {rule}").trim_end().to_owned()
            }
            Self::Mismatch(Mismatch::Row(_)) => "Mismatch.Row".into(),
            Self::Unsettled(_) => "Unsettled".into(),
            Self::Store(error) => error.sort(),
        }
    }
}

impl From<Mismatch> for TurnError {
    fn from(found: Mismatch) -> Self {
        Self::Mismatch(found)
    }
}

impl From<StoreError> for TurnError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Sql(error) => error.into(),
            error => Self::Store(error),
        }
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
                    // どのTurnを取り消すかは、応答した順で決まり、中身はもう一度届ける
                    Op::Rewind { .. } => want.whole = true,
                    Op::Ack { .. } | Op::Complete { .. } => want.past = Past::Late,
                    Op::Resolve { target, .. } => {
                        let (ResolveTarget::Turn(no) | ResolveTarget::Steer(no, _)) = target;
                        want.turn = Some(*no);
                    }
                    Op::SteerResult { result, .. } => {
                        let to = match result {
                            SteerResult::Unwritten(permit) => Some(permit.to()),
                            SteerResult::NotWritten(spent) => Some(spent.to()),
                            SteerResult::Rejected | SteerResult::NoAnswer => None,
                        };
                        if let Some(WriteTo::Steer(no, _)) = to {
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
                    | Op::Release { .. }
                    | Op::MoveLimit { .. }
                    | Op::Resume { .. } => {}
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
    /// 初めの一つについて、終わったTurnも中身まで読むか
    whole: bool,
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

/// 権限を確かめ、読んで、聞いて、保存する。確定は呼ぶ側が行い、`Answer` は、確定した後に使う
fn step(tx: &mut WriteTx<'_>, ask: Ask, with: &With) -> Result<Answer, TurnError> {
    agents::check(tx.conn(), &ask)?;
    save_step(tx, ask, with)
}

/// 権限を確かめ終えたものだけに使う
fn save_step(tx: &mut WriteTx<'_>, ask: Ask, with: &With) -> Result<Answer, TurnError> {
    let now = time::read(&tx.now())?;
    let want = ask.want();
    let (board, _) = read::board(tx.conn(), &want, read::Depth::Needed)?;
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
    let who = want.threads.first().copied();
    let answer = match decision {
        Decision::Change(change) => {
            check_given(&change.save, who, with)?;
            let items = save::change(tx, &change.save, now, with, reply)?;
            let then = change.then;
            Answer::Changed { items, then }
        }
        Decision::RecordOnly(rule) => Answer::Recorded(rule),
        Decision::Refuse(rule, why) => return Err(TurnError::Refused(rule, why)),
    };
    with.write_rest(tx, who)?;
    Ok(answer)
}

/// 送るとき（T3）の「渡したもの」は、送るTurnに付く。取り違えると、値をたどれなくなる
fn check_given(saves: &[BoardSave], who: Option<ThreadId>, with: &With) -> Result<(), TurnError> {
    let named = match &with.records {
        Some((turn, records)) if !records.given.is_empty() => *turn,
        _ => return Ok(()),
    };
    let mut sent = saves.iter().filter_map(|save| match save {
        BoardSave::Thread(to, Save::MarkSent { turn, .. }) if Some(*to) == who => Some(*turn),
        _ => None,
    });
    match sent.next() {
        Some(turn) if turn != named => {
            let found = format!(
                "送るのは {} なのに、渡したものは {} に付いている",
                turn.0, named.0
            );
            Err(Mismatch::Row(found).into())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
pub(crate) use for_tests::*;

/// 試験のための口
#[cfg(test)]
mod for_tests {
    use super::*;
    use crate::Writer;

    pub(crate) use super::read::Parts as Loaded;

    /// 権限を確かめずに保存する。規則だけを比べるときに使う
    pub(crate) fn unchecked(
        writer: &mut Writer,
        who: ThreadId,
        op: Op,
        with: &With,
    ) -> Result<Answer, TurnError> {
        writer.change(|tx| save_step(tx, Ask::Op(who, op), with))
    }

    /// DBの全部
    pub(crate) fn load(writer: &Writer) -> Loaded {
        read::parts(&writer.conn, &Want::default(), read::Depth::Whole).unwrap()
    }

    /// DBの全部を、規則の型で読む。食い違いがあれば落ちる
    pub(crate) fn whole_board(conn: &rusqlite::Connection) -> Board {
        let read = read::board(conn, &Want::default(), read::Depth::Whole);
        let (board, broken) = read.unwrap_or_else(|error| panic!("{error}"));
        assert!(broken.is_empty(), "{broken:?}");
        board
    }

    /// 要る分だけを読んだときと、全部を読んだときの、規則の答え
    pub(crate) fn answers(
        writer: &Writer,
        [needed, whole]: [Ask; 2],
        now: Time,
    ) -> (Decision<BoardChange>, Decision<BoardChange>) {
        let answer = |ask: Ask, depth| {
            let (board, _) = read::board(&writer.conn, &ask.want(), depth).unwrap();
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

    /// `who` だけを見る判断のために読み、読んだTurnの数を返す
    pub(crate) fn measure(writer: &Writer, who: ThreadId, whole: bool) -> usize {
        let want = Ask::FollowUp(who).want();
        let depth = if whole {
            read::Depth::Whole
        } else {
            read::Depth::Needed
        };
        let (board, _) = read::board(&writer.conn, &want, depth).unwrap();
        board.seat(who).unwrap().thread.turns().len()
    }
}
