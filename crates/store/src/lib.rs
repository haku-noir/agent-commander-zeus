//! ACZの保存。データの場所と設定、DBを開く口、IDと操作IDを受け持つ（docs/DETAIL.md 3章、11章）。
//!
//! DBを変えられるのは、`sky/lock` を取った [`Writer`] だけ（ACZ-55）。[`Reader`] は鍵を取らず、読むだけ。
//!
//! ```no_run
//! # fn f(root: &acz_store::DataRoot, op: &acz_store::Operation<'_>) -> Result<(), acz_store::StoreError> {
//! let mut writer = acz_store::Writer::open(root, acz_store::SystemSource)?;
//! writer.apply(op, |_tx| Ok::<_, acz_store::StoreError>(vec![]))?;
//! # Ok(()) }
//! ```
//!
//! 控えは [`Writer::start_backup`] で作り、[`Backups`] で確かめて掃除する。戻すのは [`restore`]。ACZを止めてから使う。
//!
//! 読むだけの口には、変える操作がない。
//!
//! ```compile_fail,E0599
//! # fn f(root: &acz_store::DataRoot, op: &acz_store::Operation<'_>) -> Result<(), acz_store::StoreError> {
//! let mut reader = acz_store::Reader::open(root)?;
//! reader.apply(op, |_tx| Ok::<_, acz_store::StoreError>(vec![]))?;
//! # Ok(()) }
//! ```

mod ai;
mod attachments;
mod backup;
mod clearances;
mod config;
mod db;
mod digest;
mod erased;
mod error;
mod export;
mod follow;
mod id;
mod journal;
mod keep;
mod ledger;
mod marks;
mod note;
mod once;
mod open;
mod reapply;
mod redact;
mod requests;
mod restore;
mod results;
mod retold;
mod sealed;
#[cfg(test)]
mod stop;
#[cfg(test)]
pub(crate) mod table_tests;
mod talk;
#[cfg(test)]
mod tests;
mod turns;
mod values;

pub use ai::{Access, AiValue, AiValueError};
pub use attachments::{Attached, Attachment, MOST_ATTACHMENT, Staged, stage_attachment};
pub use backup::{
    Backup, BackupAsked, BackupFault, BackupInfo, BackupReason, Backups, BrokenDb, Listed,
    SetMember, TheirBackup, Tidied, backups, backups_apart, broken_dbs,
};
pub use config::{
    ConfigError, DataRoot, Deadlines, Given, Held, Intervals, Located, Origin, OsPlaces, Places,
    Process, Programs, Push, Remote, Settings, Worktrees, claim_cosmos, holds, locate, settings,
};
pub use db::{Reader, WriteTx, Writer, data_form};
pub use error::StoreError;
pub use export::{EXPORT_NOTICE, ExportError, ExportPlace, Exported, Exporting, Written};
pub use id::{IdError, Source, SystemSource, Ulid, time_ms, time_text};
pub use keep::{Day, local_day};
pub use note::{Counted, NOTE_ITEMS, RESTORED, RestoreNote};
pub use once::RestoredBefore;
pub use open::{
    ChangeKind, MOST_REFS, More, OpenError, Opened, Reading, Since, StatusRow, Statuses, Warning,
};
pub use reapply::Reapplied;
pub use redact::{
    Beyond, BeyondKind, Effect, Erased, Erasing, ErasingSide, Erasures, Everywhere, Field, Guard,
    Left, Look, OtherAttachment, Past, Pending, Place, Prepared, Ready, RedactError, Redacted,
    Redactor, Searched, Secrets, Sent, SideState, Spot, Told, TooPlain, Unfound, Unusable, Wish,
    Workspaces, pending_erasures,
};
pub use requests::{Applied, Item, Operation};
pub use restore::{
    DataLack, Database, LostResult, LostTurns, MarksLack, Previous, RestoreDone, RestoreFrom,
    RestoreHold, Restored, Restoring, Unsure, backup_record, peer_place, peer_restores,
    rehearse_restore, restore,
};
pub use results::{Kept, ResultStore};
pub use talk::{Reaching, TalkTraces, Unsettled, talk_traces};
pub use turns::ForkLeft;
pub use turns::Resumable;
pub use turns::{
    ACTOR_NAME, APPROVAL_MODES, ActorRefusal, ActorRow, ActorWish, Choosing, Registered,
    RegisteringRow, Registration, is_actor,
};
pub use turns::{
    AGENT_NOTICE, Allowing, ApprovalRow, BrowserRow, ChangeError, CheckList, ContextPolicy,
    CutResult, CutTurn, EventRow, GateFacts, GitPlace, GrantRow, GrantedPush, HoldRow, InputFile,
    InputRow, LinkSeats, MOST_WORDS, NewProfile, NewThread, NewWord, NewWorkspace, NoteBy,
    NoteEntry, NoteRow, NoteVersion, NoticeRow, Page, ProfileChange, ProfileContent, ProfileRow,
    PushRow, Replied, RepositoryChange, RepositoryPlace, RepositoryRow, RunAs, RunChoice, SendEnd,
    SentLetter, SettingChange, SharedRow, StoredRef, ThreadChange, ThreadRow, ThreadValue, ToSend,
    Together, ToldRules, TurnRow, UnsettledPush, UsedPlace, VersionRow, WordRow, WorkspaceRow,
    note_kind_name, note_kind_named, permissions_named, push_step_name, send_why_words,
};
pub use turns::{
    About, Again, Answer, Approval, ApprovalKind, Asked, Before, Checked, Content, Event, Found,
    Fresh, GivenItem, Handed, How, InputText, KnownRepository, Letter, Limited, Making, Mismatch,
    NewApproval, NewPush, NewSession, NewWorktree, NoteToGive, Notice, Once, PushFrom, Records,
    Removal, ScanSettings, SendWith, Session, SessionChange, Standing, Startable, Started,
    TurnError, UNFIT, Unscanned, Usage, Watched, With,
};
pub use turns::{AboutTask, GivenTask, LetterTask, OpenTask, source_file, value_file};
pub use turns::{
    AgainError, DecideError, Decided, DecisionRow, NewDecision, Sent as SentDecision, ToDecide,
};
pub use turns::{ArchiveError, Leaving, OpenLetter, Retire, Seen};
pub use turns::{
    Arrival, Fed, FeedSave, Gone, Listening, ToReread, Wait, Waiting, WaitsFound, known_actors,
    target_of, target_ref,
};
pub use turns::{CutReading, HandedOver, Inherited, LeftBehind, Rehearsal, Role, Succeeding};
pub use turns::{EraseError, EraseRehearsal, EraseSeen, Heir};
pub use turns::{GivenRow, TurnDetail, UsedRow, WholeTurn};
pub use turns::{GuardedPlace, NearPlace, NearTalk, Object, Opens, PathRule, Rereading};
pub use turns::{LetterRow, Waits};
pub use turns::{Moved, RewindPreview, RewindRehearsal, RewindSeen, SentPush};
pub use turns::{Statement, Words};
pub use turns::{SwitchChoice, SwitchSource, SwitchView, Switching, Unconfirmed};
pub use turns::{Total, Totals};
pub use values::{OutsideOrigin, Reread};
