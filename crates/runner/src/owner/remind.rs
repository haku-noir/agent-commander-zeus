//! 圧縮の後の差し込み（docs/DETAIL.md 8章）。
//!
//! 応答の途中でプロバイダが会話を圧縮すると、渡した文章が失われる。応答が続いている間は、次のTurnを待たずに、
//! 今の仕事を差し込む。利用者の入力ではないので、規則の差し込みにはしない。読まれたと分かるまで、
//! `needs_context` の印は残し、読まれなければ次のTurnで渡る。

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Instant;

use acz_provider_traits::link::{Token, Wrote};
use acz_rules::TurnNo;
use acz_store::{Records, Standing};

use super::{Msg, Owner};
use crate::db::End;
use crate::records::said;
use crate::{Remind, Reminder};

#[derive(Default)]
pub(super) struct Reminding {
    count: u64,
    asked: Option<Asked>,
}

/// 作り始めたときの様子。戻ったときに違っていれば、書かない。
struct Asked {
    no: u64,
    /// 差し込む先（[`Owner::remind_to`]）。
    to: To,
    /// 秘密を消した回数。
    erasures: i64,
}

/// 接続の番号、圧縮した回数、応答しているTurn。
type To = (u64, u64, TurnNo);

impl Owner {
    /// 今、差し込める先。差し込まないなら `None`。止めた、終わった、凍結された応答は、送信済みのTurnがなくなる。
    fn remind_to(&self) -> Option<To> {
        let live = self.live.as_ref()?;
        let ending = self.leaving.is_some() || live.closing.is_some();
        if ending || live.link.no_steer().is_some() {
            return None;
        }
        Some((live.number, live.squeezed, self.now.as_ref()?.no))
    }

    /// 応答中なら、差し込むものを、別のスレッドで作り始める。前に作り始めたものは使わない。
    pub(super) fn remind(&mut self) -> Result<(), End> {
        self.reminding.asked = None;
        let (Some(to), Some(live)) = (self.remind_to(), &self.live) else {
            return Ok(());
        };
        let (provider, session) = (live.open.provider.clone(), live.session);
        let erasures = self.shared.db.with(|writer| writer.erasures())?;
        self.reminding.count += 1;
        let no = self.reminding.count;
        self.reminding.asked = Some(Asked { no, to, erasures });
        let (scene, thread, turn) = (self.shared.scene.clone(), self.who, to.2);
        self.away("acz-remind", move || {
            let provider = provider.as_str();
            let of = Remind {
                thread,
                turn,
                provider,
                session,
            };
            let build = || scene.remind(of);
            let result = catch_unwind(AssertUnwindSafe(build));
            let result = result.unwrap_or_else(|_| Err("組み立てが異常に終わりました".into()));
            let result = result.map(Box::new);
            Msg::Reminder { no, result }
        });
        Ok(())
    }

    /// 作っている間に、応答が終わった、別の応答が始まった、接続が替わった、また圧縮した、のどれかなら書かない。
    pub(super) fn on_reminder(
        &mut self,
        no: u64,
        result: Result<Box<Reminder>, String>,
    ) -> Result<(), End> {
        let Some(asked) = self.reminding.asked.take_if(|asked| asked.no == no) else {
            return Ok(());
        };
        if self.remind_to() != Some(asked.to) || self.standing()? != Standing::Open {
            return Ok(());
        }
        // 消す前に読んだ文章は書かず、作り直す
        if self.shared.db.with(|writer| writer.erasures())? != asked.erasures {
            return self.remind();
        }
        self.flush(true)?;
        let turn = asked.to.2;
        let reminder = match result {
            Ok(reminder) => *reminder,
            Err(why) => return self.not_reminded(turn, &why),
        };
        let note = reminder
            .note
            .map(|text| said("reinjected", Some(text), None));
        let records = Records {
            events: note.into_iter().collect(),
            given: reminder.given,
            ..Records::default()
        };
        let Some(input) = reminder.input else {
            return self.record(turn, &records);
        };
        let token = self.shared.db.with(|writer| writer.new_token())?;
        // 渡したものは、書く前に足す。後にすると、書いた直後に落ちたときに、残らない
        self.record(turn, &records)?;
        if let Err(why) = self.shared.db.with(|writer| writer.tell_given(self.who))? {
            return self.not_reminded(turn, &format!("会話の値のファイルに書けない: {why}"));
        }
        // この番号で届く出力は、今のTurnのもの
        self.remember(token, turn);
        let Some(live) = &mut self.live else {
            return Ok(());
        };
        live.given_by = Some(token);
        live.reinjected.push(token);
        live.used = Instant::now();
        match live.link.steer(token, &input) {
            Wrote::Written => Ok(()),
            // 書いていない番号は、読まれたと言われないので、印は残る
            Wrote::NotWritten(why) => self.not_reminded(turn, &format!("{why:?}")),
            // 書きかけの行に続けて書けないので、このCLIはもう使えない
            Wrote::Unclear(why) => {
                live.unsure = Some(why);
                self.start_closing();
                Ok(())
            }
        }
    }

    /// 圧縮の後に差し込んだものを、プロバイダが断った。
    pub(super) fn reinjection_refused(&mut self, token: Token) -> Result<(), End> {
        let Some(live) = &mut self.live else {
            return Ok(());
        };
        if !live.reinjected.contains(&token) {
            return Ok(());
        }
        live.reinjected.retain(|one| *one != token);
        live.given_by.take_if(|given| *given == token);
        match self.turn_of(Some(token)) {
            Some(turn) => self.not_reminded(turn, "プロバイダが断った"),
            None => Ok(()),
        }
    }

    /// 印は残っているので、次のTurnで渡る。
    fn not_reminded(&mut self, turn: TurnNo, why: &str) -> Result<(), End> {
        let why = self.env.redact(why);
        let text = format!("圧縮の後の差し込みはできなかった。次のTurnで渡す：{why}");
        let records = Records {
            events: vec![said("reinjected", Some(text), None)],
            ..Records::default()
        };
        self.record(turn, &records)
    }

    /// 差し込んだものが読まれた。応答が終わってから読まれたのなら、プロバイダが続けて応答を始めている。
    pub(super) fn reinjection_read(&mut self, token: Token) -> Result<(), End> {
        let Some(live) = &mut self.live else {
            return Ok(());
        };
        live.running.began(token);
        if let Some((session, change)) = live.context_was_read(&[token]) {
            self.change_session(session, &change)?;
        }
        if self.now.is_some() {
            return Ok(());
        }
        // 自分から始まる応答にする（T14）。停止していれば、そこで止まる
        if let Some(live) = &mut self.live {
            live.running.unsent(token);
        }
        self.self_began(token)
    }
}
