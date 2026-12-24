//! 計画した停止。新しいものを始めず、応答が終わるのを待って、CLIを閉じる。

use std::time::Instant;

use acz_rules::{Cause, Op};
use acz_store::With;

use super::{Done, Owner};
use crate::db::End;

impl Owner {
    /// 待っている間も、停止と許可の答えは受ける。
    pub(super) fn on_leave(&mut self, until: Instant) -> Result<(), End> {
        self.leaving = Some(until);
        // 準備は捨てる。入力は待ちに残り、起動した後に、準備からやり直す
        if self.still_wanted()?
            && let Some(prep) = self.prep.as_ref().map(|prep| prep.id)
        {
            self.op(|_| Op::AbandonPrep { prep, hold: None }, &With::default())?;
        }
        self.drop_reopening();
        Ok(())
    }

    /// 上限まで待っても終わらない。受領したものは、起動した後に「再開」で続ける。
    pub(super) fn leave_now(&mut self) -> Result<(), End> {
        self.flush(true)?;
        let Some(now) = &self.now else {
            // DBのTurnはもう終わっているのに、プロバイダが終えていない
            self.mark_stopping();
            return Ok(());
        };
        if !(now.received || now.carried) {
            // 読まれたか分からないので、「再開」では続けられない。残った合図を読んでから決める
            if let Some(live) = &mut self.live {
                let why = "受領を確かめる前に、計画した停止で止めました";
                live.unsure = Some(why.into());
            }
            self.start_closing();
            return Ok(());
        }
        let token = now.tokens[0];
        let turn = now.no;
        let cause = Cause::PlannedStop;
        let none = With::default();
        if let Done::Changed(_) = self.op(|_| Op::Interrupt { token, cause }, &none)? {
            self.mark_stopping();
            self.stop_provider(turn);
        }
        Ok(())
    }
}
