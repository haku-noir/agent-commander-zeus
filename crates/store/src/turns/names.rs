//! 規則の型と、DBの名前の対応。書くときと読むときで、同じ表を使う。

use acz_rules::{
    ApprovalId, Cycle, Ending, Hold, Mail, MessageId, Own, Permit, PushStep, Range, ReplyAs,
    SendWhy, Source, SteerFate, Stopper, ThreadId, TurnNo, Why,
};

use super::{Mismatch, TurnError, time};
use crate::Ulid;

pub(super) fn id(number: u128) -> String {
    Ulid::from_number(number).to_string()
}

pub(super) fn number(text: &str) -> Result<u128, TurnError> {
    let id: Result<Ulid, _> = text.parse();
    id.map(Ulid::number).map_err(|_| unknown("ID", text))
}

/// 読めない値。IDと名前だけの列で使い、本文の列では使わない
pub(super) fn unknown(what: &str, found: &str) -> TurnError {
    Mismatch::Row(format!("{what} を読めない: {found}")).into()
}

/// 対の表から、書く名前と、読む関数を作る
macro_rules! names {
    ($write:ident, $read:ident, $type:ty, $what:literal, $($value:pat => $name:literal = $made:expr),+ $(,)?) => {
        pub(super) fn $write(value: $type) -> &'static str {
            match value { $($value => $name),+ }
        }
        pub(super) fn $read(name: &str) -> Result<$type, TurnError> {
            Ok(match name { $($name => $made,)+ other => return Err(unknown($what, other)) })
        }
    };
}

names!(fate, read_fate, SteerFate, "steer_state",
    SteerFate::Read => "read" = SteerFate::Read,
    SteerFate::Unknown => "unknown" = SteerFate::Unknown,
    SteerFate::Resent => "resent" = SteerFate::Resent,
);

names!(step, read_step, PushStep, "step",
    PushStep::New => "new" = PushStep::New,
    PushStep::Forward => "forward" = PushStep::Forward,
    PushStep::Forced => "forced" = PushStep::Forced,
    PushStep::Delete => "delete" = PushStep::Delete,
    PushStep::Rejected => "rejected" = PushStep::Rejected,
);

names!(send_why, read_send_why, SendWhy, "send_why",
    SendWhy::Moved => "moved" = SendWhy::Moved,
    SendWhy::NotForward => "not_forward" = SendWhy::NotForward,
    SendWhy::Foreign => "foreign" = SendWhy::Foreign,
    SendWhy::Gone => "gone" = SendWhy::Gone,
    SendWhy::Replaced => "replaced" = SendWhy::Replaced,
    SendWhy::Refused => "refused" = SendWhy::Refused,
    SendWhy::Unreachable => "unreachable" = SendWhy::Unreachable,
    SendWhy::TooLong => "too_long" = SendWhy::TooLong,
    SendWhy::NotArrived => "not_arrived" = SendWhy::NotArrived,
);

names!(ending, read_ending, Ending, "ending",
    Ending::Notice => "notice" = Ending::Notice,
    Ending::Result => "result" = Ending::Result,
    Ending::Answer => "answer" = Ending::Answer,
    Ending::Declined => "declined" = Ending::Declined,
    Ending::Withdrawn => "withdrawn" = Ending::Withdrawn,
    Ending::UserDropped => "user_dropped" = Ending::UserDropped,
    Ending::ThreadGone => "thread_gone" = Ending::ThreadGone,
);

names!(permit, read_permit, Permit, "権限の操作",
    Permit::Start => "start" = Permit::Start,
    Permit::Instruct => "instruct" = Permit::Instruct,
    Permit::Stop => "stop" = Permit::Stop,
    Permit::Contact => "contact" = Permit::Contact,
    Permit::Merge => "merge" = Permit::Merge,
);

names!(range, read_range, Range, "相手の範囲",
    Range::Starter => "starter" = Range::Starter,
    Range::Started => "started" = Range::Started,
    Range::SameWorkspace => "same_workspace" = Range::SameWorkspace,
    Range::DerivedWorktree => "derived_worktree" = Range::DerivedWorktree,
    Range::SameProject => "same_project" = Range::SameProject,
);

pub(super) fn reply_as(how: ReplyAs) -> &'static str {
    match how {
        ReplyAs::Accept { .. } => "accept",
        ReplyAs::Question => "question",
        ReplyAs::Answer => "answer",
        ReplyAs::Decline => "decline",
        ReplyAs::Result => "result",
    }
}

/// `why` と `stopped_by`。`resumed` は、別の列に持つ
pub(super) fn why(why: Why) -> (&'static str, Option<String>) {
    let name = match why {
        Why::Stopped(Stopper::User) => "stopped",
        Why::Stopped(Stopper::Thread(who)) => return ("stopped", Some(id(who.0))),
        Why::UsageLimit { .. } => "usage_limit",
        Why::Safety => "safety",
        Why::Failed => "failed",
        Why::ProcessExit => "process_exit",
        Why::PlannedStop { .. } => "planned_stop",
        Why::SilentTwice => "silent_twice",
        Why::ServerCrash => "server_crash",
        Why::Decided => "decided",
    };
    (name, None)
}

pub(super) fn read_why(name: &str, by: Option<&str>, resumed: bool) -> Result<Why, TurnError> {
    Ok(match name {
        "stopped" => Why::Stopped(stopper(by)?),
        "usage_limit" => Why::UsageLimit { resumed },
        "safety" => Why::Safety,
        "failed" => Why::Failed,
        "process_exit" => Why::ProcessExit,
        "planned_stop" => Why::PlannedStop { resumed },
        "silent_twice" => Why::SilentTwice,
        "server_crash" => Why::ServerCrash,
        "decided" => Why::Decided,
        other => return Err(unknown("why", other)),
    })
}

fn stopper(by: Option<&str>) -> Result<Stopper, TurnError> {
    Ok(match by {
        None => Stopper::User,
        Some(who) => Stopper::Thread(ThreadId(number(who)?)),
    })
}

/// `thread_holds` の `reason`、`peer`、`until`、`tries`
pub(super) type HoldRow = (String, Option<String>, Option<String>, Option<u32>);

pub(super) fn hold(hold: Hold) -> Result<HoldRow, TurnError> {
    let (mut peer, mut until, mut count) = (None, None, None);
    let reason = match hold {
        Hold::Stopped(Stopper::User) => "stopped",
        Hold::Stopped(Stopper::Thread(who)) => {
            peer = Some(id(who.0));
            "stopped"
        }
        Hold::UsageLimit { until: at } => {
            until = at.map(time::write).transpose()?;
            "usage_limit"
        }
        Hold::ConfirmSend => "confirm_send",
        Hold::Materials { retry_at, tries } => {
            (until, count) = (Some(time::write(retry_at)?), Some(tries));
            "materials"
        }
        Hold::TooLarge => "too_large",
        Hold::CannotStart => "cannot_start",
        Hold::RoundTrip { peer: who } => {
            peer = Some(id(who.0));
            "round_trip"
        }
        Hold::Frozen => "frozen",
        Hold::Recovery => "recovery",
        Hold::ActorPending => "actor_pending",
    };
    Ok((reason.into(), peer, until, count))
}

pub(super) fn read_hold((reason, peer, until, tries): &HoldRow) -> Result<Hold, TurnError> {
    let until = until.as_deref().map(time::read).transpose()?;
    let lacking = || unknown("止めている理由", reason);
    Ok(match reason.as_str() {
        "stopped" => Hold::Stopped(stopper(peer.as_deref())?),
        "usage_limit" => Hold::UsageLimit { until },
        "confirm_send" => Hold::ConfirmSend,
        "materials" => Hold::Materials {
            retry_at: until.ok_or_else(lacking)?,
            tries: tries.ok_or_else(lacking)?,
        },
        "too_large" => Hold::TooLarge,
        "cannot_start" => Hold::CannotStart,
        "round_trip" => Hold::RoundTrip {
            peer: ThreadId(number(peer.as_deref().ok_or_else(lacking)?)?),
        },
        "frozen" => Hold::Frozen,
        "recovery" => Hold::Recovery,
        "actor_pending" => Hold::ActorPending,
        _ => return Err(lacking()),
    })
}

/// 入力の種類と、関わるもの
#[derive(Default)]
pub(super) struct Kind {
    pub name: &'static str,
    pub from: Option<ThreadId>,
    /// 返信では、返した先の依頼か質問。DBの `message_id` は、返信の行を指す
    pub message: Option<MessageId>,
    pub about: Option<TurnNo>,
    /// 結果を知らせるpush
    pub approval: Option<ApprovalId>,
}

pub(super) fn kind(source: Source) -> Kind {
    let (name, from, message, about) = match source {
        Source::User => ("user", None, None, None),
        Source::Wmh => ("wmh", None, None, None),
        Source::Kbp => ("kbp", None, None, None),
        Source::Thread(from, mail) => {
            let (name, m) = match mail {
                Mail::Request(m) => ("request", m),
                Mail::Question(m) => ("question", m),
                Mail::Reply(m) => ("reply", m),
                Mail::Notice(m) => ("notice", m),
                Mail::Withdrawn(m) => ("withdrawn", m),
            };
            (name, Some(from), Some(m), None)
        }
        Source::Acz(own) => match own {
            Own::Resume => ("resume", None, None, None),
            Own::Reminder(m) => ("reminder", None, Some(m), None),
            Own::Silent(m) => ("silent", None, Some(m), None),
            Own::Halted(m, turn) => ("halted", None, Some(m), Some(turn)),
            Own::Closed(m) => ("closed", None, Some(m), None),
            Own::Undelivered(m) => ("undelivered", None, Some(m), None),
            Own::Pushed(_) => ("push", None, None, None),
        },
    };
    let approval = match source {
        Source::Acz(Own::Pushed(id)) => Some(id),
        _ => None,
    };
    Kind {
        name,
        from,
        message,
        about,
        approval,
    }
}

/// `subject` は、`message_id` か `approval_id`。返信では、返した先
pub(super) fn read_source(
    kind: &str,
    from: Option<&str>,
    subject: Option<&str>,
    about: Option<u64>,
) -> Result<Source, TurnError> {
    let lacking = || unknown("入力", kind);
    let from = || Ok::<_, TurnError>(ThreadId(number(from.ok_or_else(lacking)?)?));
    let subject = || number(subject.ok_or_else(lacking)?);
    let m = || Ok::<_, TurnError>(MessageId(subject()?));
    Ok(match kind {
        "user" => Source::User,
        "wmh" => Source::Wmh,
        "kbp" => Source::Kbp,
        "request" => Source::Thread(from()?, Mail::Request(m()?)),
        "question" => Source::Thread(from()?, Mail::Question(m()?)),
        "reply" => Source::Thread(from()?, Mail::Reply(m()?)),
        "notice" => Source::Thread(from()?, Mail::Notice(m()?)),
        "withdrawn" => Source::Thread(from()?, Mail::Withdrawn(m()?)),
        "resume" => Source::Acz(Own::Resume),
        "reminder" => Source::Acz(Own::Reminder(m()?)),
        "silent" => Source::Acz(Own::Silent(m()?)),
        "halted" => Source::Acz(Own::Halted(m()?, TurnNo(about.ok_or_else(lacking)?))),
        "closed" => Source::Acz(Own::Closed(m()?)),
        "undelivered" => Source::Acz(Own::Undelivered(m()?)),
        "push" => Source::Acz(Own::Pushed(ApprovalId(subject()?))),
        _ => return Err(lacking()),
    })
}

/// 知らせた輪の鍵の始まり。`cycle:<メッセージ>/<番を持つThread>,…` と書き、読み戻せる
pub(super) const CYCLE: &str = "cycle:";

pub(super) fn cycle(cycle: &Cycle) -> String {
    let links = cycle.0.iter();
    let links: Vec<_> = links
        .map(|(m, who)| format!("{}/{}", id(m.0), id(who.0)))
        .collect();
    format!("{CYCLE}{}", links.join(","))
}

pub(super) fn read_cycle(key: &str) -> Result<Cycle, TurnError> {
    let wrong = || unknown("知らせた輪", key);
    let links = key.strip_prefix(CYCLE).ok_or_else(wrong)?.split(',');
    let link = |link: &str| {
        let (m, who) = link.split_once('/').ok_or_else(wrong)?;
        Ok((MessageId(number(m)?), ThreadId(number(who)?)))
    };
    Ok(Cycle(links.map(link).collect::<Result<_, TurnError>>()?))
}
