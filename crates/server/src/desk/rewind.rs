//! 会話を巻き戻す（T16）。利用者が画面から行う。エージェントの口はない。
//!
//! 1. 下読み。断るなら、会話を止める前に断る。見たものと違っていても、ここで断る。
//! 2. 会話を止め、CLIを閉じ、会話の持ち主がいなくなるのを待つ。終えるSessionのプロセスが後から書くと、取り消す
//!    応答が残る。
//! 3. 持ち主がいない間に、一つの保存で巻き戻す。

use acz_rules::{Stopper, ThreadId, TurnNo};
use acz_store::{Operation, RewindRehearsal, RewindSeen};

use super::Desk;
use super::http::Refused;
use super::screens::Done;

impl Desk {
    pub(super) fn rewind(
        &self,
        operation: &Operation<'_>,
        who: ThreadId,
        to: TurnNo,
        seen: &RewindSeen,
    ) -> Result<Done, Refused> {
        let looked = self.save(|writer| writer.rehearse_rewind(operation, who, to, seen))?;
        if let RewindRehearsal::Again(items) = looked {
            return Ok(acz_store::Applied::Again(items).into());
        }
        let unfinished = "会話を止めたが、CLIがまだ終わっていない。まだ巻き戻していない";
        let (applied, peers) =
            self.stop_then_alone(operation, who, Stopper::User, unfinished, |writer| {
                writer.rewind(operation, who, to, Some(seen))
            })?;
        for one in peers.into_iter().chain([who]) {
            self.changes.thread(one);
        }
        Ok(applied.into())
    }
}
