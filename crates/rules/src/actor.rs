//! 担当の結び付け（7章「担当（Actor）との結び付け」、ACZ-37）。

use crate::feed::{ActorId, Attachment};
use crate::input::ThreadId;

/// 担当を選ぶ場面。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindScene {
    /// 利用者がThreadを作る。
    UserCreates,
    /// エージェントが別のThreadを起動する。
    AgentStarts,
    Fork,
    /// 同じ担当を、新しいThreadで続ける。
    Continue {
        from: ThreadId,
    },
    /// 新しいThreadで、担当を替える。
    Replace {
        from: ThreadId,
    },
    /// 担当なしのThreadに、後から付ける。
    AttachLater {
        thread: ThreadId,
    },
}

/// 選ぶ人。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chooser {
    User,
    Agent(ThreadId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorChoice {
    New,
    Existing(ActorId),
    /// 担当なし。
    Without,
}

/// 結び付けてよい。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bind {
    /// 同じ保存で、担当を外す前のThread。
    pub detach: Option<ThreadId>,
    /// 新しいThreadが、この続きをする。同じ保存で、前のThreadに、続いた先として残す。
    pub continues: Option<ThreadId>,
    /// 新しい担当を登録する人。結果が分かるまで「担当の登録待ち」で止める。
    pub register: Option<Chooser>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindRefusal {
    /// WMHにつないでいないので、担当は付けられない。
    NotConnected,
    /// この場面を選べる人ではない。
    WrongChooser,
    /// この場面では選べない。
    NotOffered,
    /// ほかのThreadで使われている。
    InUse(ThreadId),
    /// エージェントが選べるのは、自分が起動したThreadの担当だけ。
    NotStartedByYou,
    /// 起動する側に担当がないか、片付け済みなので、登録できない。
    NoRegistrar,
    /// 一度付けた担当は、そのThreadの中では替えない。
    AlreadyBound,
    /// もう、ほかのThreadが続きをしている。
    AlreadyContinued(ThreadId),
    NoSuchThread,
}

/// 場面、選ぶ人、担当の使われ方から、結び付けてよいかを決める。
///
/// `seats` には、担当を外した後のThreadも含める。`connected` は、WMHにつないでいるか。
///
/// 続けるときと替えるときは、呼ぶ側が、前のThreadを先に止めてから呼ぶ。応答中のプロセスは、
/// 外した後も前の担当を名乗るため。ここでは、止まっているかを確かめない。
pub fn bind_actor(
    scene: BindScene,
    by: Chooser,
    choice: ActorChoice,
    seats: &[Attachment],
    connected: bool,
) -> Result<Bind, BindRefusal> {
    let seat = |thread| {
        let mut seats = seats.iter();
        let found = seats.find(|s| s.thread == thread);
        found.ok_or(BindRefusal::NoSuchThread)
    };
    let started = |thread: &Attachment| match by {
        Chooser::User => true,
        Chooser::Agent(me) => thread.started_by == Some(me),
    };
    let right_chooser = match scene {
        BindScene::UserCreates | BindScene::Fork | BindScene::AttachLater { .. } => {
            by == Chooser::User
        }
        BindScene::AgentStarts => matches!(by, Chooser::Agent(_)),
        BindScene::Continue { from } | BindScene::Replace { from } => started(seat(from)?),
    };
    if !right_chooser {
        return Err(BindRefusal::WrongChooser);
    }
    if let BindScene::Continue { from } | BindScene::Replace { from } = scene
        && let Some(next) = seat(from)?.continued_by
    {
        return Err(BindRefusal::AlreadyContinued(next));
    }
    if let BindScene::AttachLater { thread } = scene
        && seat(thread)?.actor.is_some()
    {
        return Err(BindRefusal::AlreadyBound);
    }
    let offered = match (scene, choice) {
        (BindScene::UserCreates | BindScene::AgentStarts, _) => true,
        (BindScene::Fork, choice) => !matches!(choice, ActorChoice::Existing(_)),
        (BindScene::Continue { from }, choice) => {
            let seat = seat(from)?;
            let actor = seat.actor.filter(|_| seat.current);
            actor.is_some_and(|a| choice == ActorChoice::Existing(a))
        }
        (BindScene::Replace { .. } | BindScene::AttachLater { .. }, choice) => {
            choice != ActorChoice::Without
        }
    };
    if !offered {
        return Err(BindRefusal::NotOffered);
    }
    if !connected && choice != ActorChoice::Without {
        return Err(BindRefusal::NotConnected);
    }
    let detach = match scene {
        BindScene::Continue { from } | BindScene::Replace { from } => {
            let seat = seat(from)?;
            (seat.actor.is_some() && seat.current).then_some(from)
        }
        _ => None,
    };
    let mut register = None;
    match choice {
        ActorChoice::New => {
            if let Chooser::Agent(me) = by {
                let seat = seat(me)?;
                if seat.actor.is_none() || !seat.current || seat.gone {
                    return Err(BindRefusal::NoRegistrar);
                }
            }
            register = Some(by);
        }
        ActorChoice::Existing(actor) => {
            let mut used = seats.iter().filter(|s| s.actor == Some(actor));
            // 続けるときは、外してから付けるので、前のThreadは数えない
            let continued = |s: &Attachment| scene == BindScene::Continue { from: s.thread };
            if let Some(other) = used.clone().find(|s| s.current && !continued(s)) {
                return Err(BindRefusal::InUse(other.thread));
            }
            if !used.any(started) && by != Chooser::User {
                return Err(BindRefusal::NotStartedByYou);
            }
        }
        ActorChoice::Without => {}
    }
    let continues = match scene {
        BindScene::Continue { from } | BindScene::Replace { from } => Some(from),
        _ => None,
    };
    Ok(Bind {
        detach,
        continues,
        register,
    })
}

/// 画面と `acz` で、初めに選んでおくもの。`from` は、続ける前のThreadの担当。
pub fn default_choice(scene: BindScene, from: Option<ActorId>) -> ActorChoice {
    match (scene, from) {
        (BindScene::Continue { .. }, Some(actor)) => ActorChoice::Existing(actor),
        _ => ActorChoice::New,
    }
}
