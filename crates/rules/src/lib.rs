//! ACZ の判断の規則（docs/DETAIL.md 13章）。
//!
//! どの関数も、受け取った値だけから答えを返す。DB、時刻、ファイル、プロセス、環境変数には触れない。
//! 時刻とIDは引数で受け取る。`no_std` なので、`std::fs` などを使うとビルドが通らない。
//!
//! - [`next_step`]：次の一手（T2、T3の条件）
//! - [`place`]：入れる先（4章「入力の入れ方」）
//! - [`decide`]：状態の変更（T1〜T15）。一つのThreadの中だけを見る
//! - [`decide_in`]：状態の変更に、ほかのThreadへの知らせ（M5、M8）を合わせる。**サーバーはこちらを使う**
//! - [`decide_message`]：送る、返信する、取り下げる、会話の片付け（M1、M2、M6、M8）
//! - [`follow_up`]：Turnの後始末（M3、M4）
//! - [`find_cycles`]：待ちの輪（M7）
//! - [`combine`]：値の合成。[`Kept`]：元の値の、二つの覚え方
//! - [`veil`]：秘密らしい文字列を伏せる。[`undecided`]：書いている途中の文章の、まだ保存できない終わり
//! - [`compute`]：値の計算。[`Values::check_switch`]：切替の確認
//! - [`after_limit_is_lifted`]：利用上限が解けたときに、自動で続けてよいか
//! - [`interest`]、[`to_deliver`]：届ける知らせ
//! - [`extend_ceiling`]：使ってよい番号の上限。[`numbers_after_restore`]：復元の後の番号
//! - [`bind_actor`]：担当の結び付け
//! - [`change_note`]：現在地の変更
//! - [`compose`]：渡す文章の組み立て。[`carry`]：続きに入れる会話の選び方
//! - [`Permissions`]：権限
//! - [`proxy_origin`]：代理の記録の発端
//! - [`decide_push`]：pushの扱い。[`check_before_send`]、[`arrival`]：送る直前と、送った後の確かめ
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod actor;
mod board;
mod carry;
mod change;
mod compose;
mod deliver;
mod earlier;
pub use earlier::{PeerRestore, earlier_key};
mod feed;
mod flow;
mod follow;
mod fork;
mod input;
mod limit;
mod next;
mod note;
mod permission;
mod place;
mod proxy;
mod push;
mod restore;
mod rewind;
mod transition;
mod turn;
mod turnset;
mod veil;
mod visibility;

pub use actor::{ActorChoice, Bind, BindRefusal, BindScene, Chooser, bind_actor, default_choice};
pub use board::{
    Board, BoardChange, BoardSave, BrokenBoard, Cycle, Ending, Marks, Message, MessageKind, Nudge,
    Pair, ROUND_TRIP_LIMIT, Seat, Stage, UserNotice,
};
pub use carry::{
    Carried, EARLIER_LIMIT, Speaker, Talk, TalkTurn, Utterance, carry, shorten, turn_words,
};
pub use change::{
    Act, Change, Decision, Opening, Refusal, Rule, Save, Spent, WritePermit, WriteTo,
};
pub use compose::{
    Composed, ContextLimits, FOLDER_LIMIT, Got, Handling, Impact, Knowledge, Listed, Materials,
    Pointer, Scene, Section, Task, TaskPart, TooLarge, Wanted, Wants, compose, wanted,
};
pub use deliver::{MessageOp, ReplyAs, decide_in, decide_message};
pub use feed::{
    About, ActorId, Attachment, DeliveredKey, Delivery, Feed, History, Interest, Listeners, Look,
    OpId, Operator, Product, Recipient, Ruled, Ruling, Subject, Target, interest, to_deliver,
};
pub use flow::{
    BrokenFlow, CanGive, CarriedOf, Clearance, Denial, Item, Name, Recomputed, SwitchAnswer,
    SwitchBy, SwitchCheck, ThreadFlow, TurnFlow, Values, Written, compute, exclude_copies,
};
pub use follow::{find_cycles, follow_up};
pub use fork::{ForkRefusal, Forked, fork};
pub use input::{ApprovalId, Input, InputId, Inputs, Mail, MessageId, Own, Source, ThreadId};
pub use limit::{
    AfterLimit, LIMITS_IN_A_ROW, NoResume, QuotaSeen, after_limit_is_lifted, may_switch, used_up,
};
pub use next::{NextStep, Reason, next_step};
pub use note::{
    NOTE_LIMIT, NOTE_MOST, Note, NoteEdit, NoteItem, NoteKind, NoteLine, NoteRefusal, NoteSpot,
    NoteWeight, change_note,
};
pub use permission::{Denied, Permissions, Permit, Range, Reach, StartPlace, needed_to_send};
pub use place::{Slot, place};
pub use proxy::{OriginRefusal, proxy_origin};
pub use push::{
    Arrival, Audience, Checked, PushDenied, PushFacts, PushNeed, PushPolicy, PushRef, PushRuling,
    PushStep, RefNow, Repositories, RepositoryRule, SendWhy, arrival, check_before_send,
    decide_push, may_grant,
};
pub use restore::{
    Ceiling, Numbers, NumbersRefusal, Restored, extend_ceiling, numbers_after_restore,
};
pub use rewind::{Since, Tie};
pub use transition::{
    Cause, Op, ReleasedBy, ResolveTarget, RestartKind, ReturnProof, SteerResult, Withdrawer,
    after_limit, decide,
};
pub use turn::{
    Body, Broken, Hold, Holds, PrepId, Saving, Sending, Sent, Steer, SteerFate, Stopper, Thread,
    Time, Token, Tokens, Turn, TurnNo, TurnState, Why,
};
pub use turnset::TurnSet;
pub use veil::{VEIL, trail, undecided, veil, veil_after, veil_parts};
pub use visibility::{Access, Kept, Provider, Reader, Reread, Updated, Visibility, combine};
