//! 準備から書き込みまで（T2〜T4、T8）。
//!
//! 時間のかかること（文章の組み立て、CLIを開くこと）は、別のスレッドで行い、結果を受け箱で受け取る。
//! その間も、合図と止める操作を受けられる。**前の準備のスレッドが戻るまで、次の準備を始めない。** 同じ会話を
//! 二つのプロセスで開かないため。

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Instant;

use acz_provider_traits::link::{EnvVars, How, Leftover, OpenSpec, Unwritten, Wrote};
use acz_rules::{
    Act, Hold, NextStep, Op, PrepId, ReturnProof, Spent, TurnNo, WritePermit, next_step,
};
use acz_store::{NewSession, Records, SendWith, Session, SessionChange, Standing, With};

use super::{Done, Live, Msg, Opened, Owner};
use crate::db::End;
use crate::linked::Running;
use crate::{Heard, Opening, PrepareError, Ready, ToPrepare};

/// 続けて書けなかったら、起動できないとして止める回数。
const FAILURES: u32 = 3;

/// このプロセスの間だけ持つもの。捨てると、渡した鍵が無効になる。
pub(super) type Keep = Option<Box<dyn Send>>;

pub(super) struct Prep {
    pub id: PrepId,
    pub turn: TurnNo,
    pub stage: Stage,
    /// あきらめる時刻。あきらめた後は `None` で、スレッドが戻るのだけを待つ。
    until: Option<Instant>,
    /// 読んだ後に、秘密を消した。使わずに、作り直す（`pour.rs`）。
    pub stale: bool,
}

pub(super) enum Stage {
    /// 文章と開き方を組み立てている。
    Thinking,
    /// 開き方が変わったので、前のプロセスの終わりを待っている。
    Closing(Box<Ready>),
    /// CLIを開いている。
    Opening(Box<Ready>, Option<Box<Session>>, Keep),
}

impl Prep {
    pub fn until(&self) -> Option<Instant> {
        self.until
    }

    /// 前のプロセスを閉じて、開き直すのを待っている。
    pub fn is_reopening(&self) -> bool {
        matches!(self.stage, Stage::Closing(_))
    }

    /// 別のスレッドが動いている。
    pub fn is_away(&self) -> bool {
        !self.is_reopening()
    }
}

impl Owner {
    /// T2。始めてよいかは、規則がもう一度確かめる。
    pub(super) fn start(&mut self) -> Result<(), End> {
        // 計画した停止の前に見つかった分が、後から届くことがある
        if self.leaving.is_some() || self.letting_go {
            return Ok(());
        }
        let busy = |live: &Live| !live.running.is_empty() || live.closing.is_some();
        // プロバイダがまだ応答しているか、前の準備が戻っていない。終わったら、探す係を起こす
        if self.live.as_ref().is_some_and(busy) {
            return Ok(());
        }
        if let Some(prep) = &self.prep {
            // 待つのをやめた準備は、いつ戻るか分からない。黙って待つと、わけのない待ちに見える
            return match prep.until {
                Some(_) => Ok(()),
                None if self.is_startable()? => {
                    self.cannot_start("前の準備が、まだ終わっていません")
                }
                None => Ok(()),
            };
        }
        let none = With::default();
        let done = self.op(|new| Op::Prepare { prep: new.prep() }, &none)?;
        let Done::Changed(acts) = done else {
            return Ok(());
        };
        for act in acts {
            if let Act::Prepare { turn, prep } = act {
                self.think(turn, prep)?;
            }
        }
        Ok(())
    }

    /// 探す係の合図は、重なることも、遅れて届くこともある。今も始めてよいかを、DBで確かめ直す。
    fn is_startable(&self) -> Result<bool, End> {
        self.shared.db.with(|writer| {
            let now = writer.now()?;
            let thread = writer.thread(self.who)?;
            let next = thread.map(|thread| next_step(&thread, now));
            Ok(matches!(next, Some(NextStep::Prepare(_))))
        })
    }

    fn think(&mut self, turn: TurnNo, id: PrepId) -> Result<(), End> {
        let read = |w: &mut acz_store::Writer| w.turn_inputs(self.who, turn);
        let inputs = self.shared.db.with(read)?;
        let ask = ToPrepare {
            thread: self.who,
            turn,
            inputs,
        };
        self.prep = Some(Prep {
            id,
            turn,
            stage: Stage::Thinking,
            until: Some(Instant::now() + self.shared.waits.prepare),
            stale: false,
        });
        let scene = self.shared.scene.clone();
        self.away("acz-prepare", move || {
            let result = catch_unwind(AssertUnwindSafe(|| scene.prepare(&ask)));
            let failed = || PrepareError::CannotStart("準備が異常に終わりました".into());
            let result = result.unwrap_or_else(|_| Err(failed())).map(Box::new);
            Msg::Ready { prep: id, result }
        });
        Ok(())
    }

    /// 別のスレッドで行い、結果を自分の受け箱に入れる。受け箱がもうなければ、結果は捨てられる
    /// （開いた接続は、捨てると閉じる）。
    fn away(&self, name: &str, work: impl FnOnce() -> Msg + Send + 'static) {
        let me = self.me.clone();
        let run = move || drop(me.send(work()));
        let made = std::thread::Builder::new().name(name.into()).spawn(run);
        // 作れなければ、上限の時間であきらめる
        drop(made);
    }

    fn is_mine(&self, id: PrepId) -> bool {
        self.prep.as_ref().is_some_and(|prep| prep.id == id)
    }

    /// この準備が、今もDBで準備中か。止めた、取り下げた、自分から始まる応答が入った、のどれかなら偽。
    pub(super) fn still_wanted(&mut self) -> Result<bool, End> {
        if self.drop_stale()? {
            return Ok(false);
        }
        let thread = self.shared.db.with(|writer| writer.thread(self.who))?;
        let now = thread.and_then(|t| t.preparing()).map(|(_, id)| id);
        let mine = self.prep.as_ref().filter(|prep| prep.until.is_some());
        Ok(now.is_some() && now == mine.map(|prep| prep.id))
    }

    pub(super) fn on_ready(
        &mut self,
        id: PrepId,
        result: Result<Box<Ready>, PrepareError>,
    ) -> Result<(), End> {
        if !self.is_mine(id) {
            return Ok(());
        }
        if !self.still_wanted()? {
            return self.forget_prep();
        }
        let ready = match result {
            Ok(ready) => ready,
            Err(why) => return self.not_ready(why),
        };
        if !self.shared.connectors.contains_key(&ready.open.provider) {
            let why = format!("接続がありません: {}", ready.open.provider);
            return self.not_ready(PrepareError::CannotStart(why));
        }
        match &self.live {
            // 閉じている途中の接続には、書かない
            Some(live) if live.open == ready.open && live.closing.is_none() => self.commit(*ready),
            // 閉じるのは、応答が終わってから少し経った後（`quiet_until`）
            Some(_) => {
                self.stage(Stage::Closing(ready));
                Ok(())
            }
            None => self.open(ready),
        }
    }

    fn stage(&mut self, stage: Stage) {
        if let Some(prep) = &mut self.prep {
            prep.stage = stage;
            // 前のプロセスの終わりは、別の上限で待つ
            let waits = &self.shared.waits;
            prep.until = Some(Instant::now() + waits.prepare + waits.keep + waits.exit);
        }
    }

    /// 準備を捨てて、探し直す。
    pub(super) fn forget_prep(&mut self) -> Result<(), End> {
        self.prep = None;
        // 閉じるはずだったCLIが、開かなかった
        self.letting_go &= self.live.is_some();
        self.shared.poke();
        Ok(())
    }

    fn not_ready(&mut self, why: PrepareError) -> Result<(), End> {
        let Some(prep) = self.prep.take() else {
            return Ok(());
        };
        self.give_up(prep.id, why)
    }

    /// 準備中を外し、わけに合う理由で止める。
    fn give_up(&mut self, prep: PrepId, why: PrepareError) -> Result<(), End> {
        let mut with = With::default();
        let thread = self.shared.db.with(|writer| writer.thread(self.who))?;
        self.op(
            |new| {
                let hold = match why {
                    PrepareError::Materials(_) => {
                        let now = new.now();
                        thread.map(|t| t.holds().materials_failed(now))
                    }
                    PrepareError::TooLarge(_) => Some(Hold::TooLarge),
                    PrepareError::ConfirmSend { .. } => Some(Hold::ConfirmSend),
                    PrepareError::CannotStart(_) => Some(Hold::CannotStart),
                };
                Op::AbandonPrep { prep, hold }
            },
            {
                match &why {
                    PrepareError::CannotStart(why) => {
                        with.notices.push(self.cannot_start_notice(why));
                    }
                    PrepareError::ConfirmSend { why, inputs } => {
                        with.notices.push(self.confirm_send_notice(why, inputs));
                    }
                    PrepareError::Materials(_) | PrepareError::TooLarge(_) => {}
                }
                &with
            },
        )?;
        self.shared.poke();
        Ok(())
    }

    /// 上限を過ぎても戻らない。止めて知らせるが、スレッドが戻るまでは、次の準備を始めない。
    pub(super) fn prepare_too_long(&mut self) -> Result<(), End> {
        let wanted = self.still_wanted()?;
        let Some(prep) = &mut self.prep else {
            return Ok(());
        };
        prep.until = None;
        let (id, away) = (prep.id, prep.is_away());
        if !away {
            self.prep = None;
        }
        // 止めたか、やり直しになった。知らせることはない
        if !wanted {
            return Ok(());
        }
        let why = "準備が、決めた時間に終わりませんでした".into();
        self.give_up(id, PrepareError::CannotStart(why))
    }

    /// 前のプロセスが終わった。開き直すのを待っていれば、開く。
    pub(super) fn after_exit(&mut self) -> Result<(), End> {
        match self.prep.take() {
            Some(Prep {
                stage: Stage::Closing(ready),
                id,
                turn,
                until,
                stale,
            }) => {
                self.prep = Some(Prep {
                    id,
                    turn,
                    until,
                    stale,
                    stage: Stage::Thinking,
                });
                match self.still_wanted()? {
                    true => self.open(ready),
                    false => self.forget_prep(),
                }
            }
            prep => {
                self.prep = prep;
                self.shared.poke();
                Ok(())
            }
        }
    }

    // ── 開く ──

    fn open(&mut self, ready: Box<Ready>) -> Result<(), End> {
        let provider = ready.open.provider.clone();
        let read = |w: &mut acz_store::Writer| w.session(self.who, &provider);
        let mut session = self.shared.db.with(read)?;
        // プロバイダ側のIDが分からないまま終わった会話は、続けられない
        if let Some(lost) = session.take_if(|session| session.name.is_none()) {
            let ended = SessionChange::Ended("プロバイダ側の番号が分からない".into());
            let save = |w: &mut acz_store::Writer| w.change_session(lost.id, &ended);
            self.shared.db.with(save)?;
        }
        let how = match session.as_ref().and_then(|s| s.name.clone()) {
            Some(native_id) => How::Resume { native_id },
            None => How::New,
        };
        // 鍵は、開くたびに替える。前のプロセスの終わりで無効になるのは、前の鍵だけ
        let Opening { env, keep } = self.shared.scene.opening(self.who);
        let old = ready.open.env.iter().map(|(n, v)| (n.into(), v.into()));
        let env = EnvVars::new(old.chain(env).collect());
        let spec = OpenSpec {
            how,
            cwd: ready.open.cwd.clone(),
            model: ready.open.model.clone(),
            effort: ready.open.effort.clone(),
            instructions: ready.open.instructions.clone(),
            env: env.clone(),
            writable: ready.open.writable.clone(),
            web_search: ready.open.web_search,
            new_token: self.shared.new_token.clone(),
        };
        self.env = env;
        let connector = self.shared.connectors.get(&provider).cloned();
        self.stage(Stage::Opening(ready, session.map(Box::new), keep));
        let Some(id) = self.prep.as_ref().map(|prep| prep.id) else {
            return Ok(());
        };
        self.away("acz-open", move || {
            let open = || connector.map(|c| c.open(spec));
            let result = match catch_unwind(AssertUnwindSafe(open)) {
                Ok(Some(opened)) => opened.map_err(|error| error.to_string()),
                Ok(None) => Err("接続がありません".into()),
                Err(_) => Err("接続を開く間に、異常に終わりました".into()),
            };
            Msg::Opened { prep: id, result }
        });
        Ok(())
    }

    pub(super) fn on_opened(
        &mut self,
        id: PrepId,
        result: Result<Opened, String>,
    ) -> Result<(), End> {
        if !self.is_mine(id) {
            return Ok(());
        }
        let wanted = self.still_wanted()?;
        // 待つのをやめた準備でも、開いたものは受け持つ。捨てると、次に同じ会話を開くときに重なる
        let Some(prep) = self.prep.take_if(|prep| prep.id == id) else {
            return Ok(());
        };
        let Stage::Opening(ready, session, keep) = prep.stage else {
            return Ok(());
        };
        let (link, signals) = match result {
            Ok(opened) => opened,
            Err(why) if wanted => return self.give_up(id, PrepareError::CannotStart(why)),
            // 止めた後に開けなかった。知らせることはない
            Err(_) => return self.forget_prep(),
        };
        if self.leaving.is_some() || self.standing()? != Standing::Open {
            // 開いている間に、片付けたか、計画した停止になった。使わないので、受け持たない
            link.close();
            return self.forget_prep();
        }
        self.adopt(link, signals, &ready, session.map(|s| *s), keep)?;
        self.prep = Some(Prep {
            stage: Stage::Thinking,
            ..prep
        });
        match wanted {
            true => self.commit(*ready),
            false => self.forget_prep(),
        }
    }

    /// 開いた接続を受け持つ。
    fn adopt(
        &mut self,
        link: Arc<dyn acz_provider_traits::link::Link>,
        signals: std::sync::mpsc::Receiver<acz_provider_traits::link::Signal>,
        ready: &Ready,
        session: Option<Session>,
        keep: Keep,
    ) -> Result<(), End> {
        let process = link.process();
        let new = NewSession {
            thread: self.who,
            provider: ready.open.provider.clone(),
            name: None,
            workspace: ready.workspace,
            profile: ready.profile,
            shared: ready.shared,
            local: ready.local,
        };
        let known = session.as_ref().map(|s| s.id);
        let id = self.shared.db.with(|writer| {
            let id = match known {
                Some(id) => id,
                None => writer.start_session(&new)?,
            };
            let change = SessionChange::Process {
                pid: process.pid,
                started: process.started,
            };
            writer.change_session(id, &change)?;
            Ok(id)
        })?;
        let number = self.shared.number();
        self.live = Some(Live {
            number,
            link,
            open: ready.open.clone(),
            session: id,
            name: session.as_ref().and_then(|s| s.name.clone()),
            needs_context: session.as_ref().is_none_or(|s| s.needs_context),
            profile: ready.profile,
            model: None,
            running: Running::default(),
            stopping: None,
            closing: None,
            left: Leftover::default(),
            used: Instant::now(),
            rested: None,
            unsure: None,
            _keep: keep,
        });
        let resumed = session.as_ref().is_some_and(|s| s.name.is_some());
        self.shared.gate.hear(self.who, Heard::Opened { resumed });
        let me = self.me.clone();
        let relay = move || {
            for signal in signals {
                let live = number;
                if me.send(Msg::Signal { live, signal }).is_err() {
                    return;
                }
            }
            let _ = me.send(Msg::Over { live: number });
        };
        let made = std::thread::Builder::new()
            .name("acz-relay".into())
            .spawn(relay);
        if made.is_err() {
            // 合図を読めない接続は使えない
            self.start_closing();
        }
        Ok(())
    }

    // ── 送る ──

    /// 送ると決めて保存し（T3）、権利を使い切ってから、一度だけ書く（T4）。
    fn commit(&mut self, ready: Ready) -> Result<(), End> {
        let (Some(prep), Some(live)) = (self.prep.take(), &mut self.live) else {
            return Ok(());
        };
        live.profile = ready.profile;
        let turn = prep.turn;
        let with = With {
            sending: Some(SendWith {
                session: Some(live.session),
                model: ready.open.model.clone(),
                effort: ready.open.effort.clone(),
                profile: ready.profile,
            }),
            records: Some((
                turn,
                Records {
                    given: ready.given,
                    ..Records::default()
                },
            )),
            ..With::default()
        };
        self.left_out = ready.left_out.clone();
        let (id, left_out) = (prep.id, ready.left_out);
        let op = |new: &mut acz_store::Fresh<'_, '_>| Op::Commit {
            prep: id,
            token: new.token(),
            left_out,
        };
        let Done::Changed(acts) = self.op(op, &with)? else {
            // 準備の間に、止まったか、やり直しになった
            let give_up = |_: &mut acz_store::Fresh<'_, '_>| Op::AbandonPrep {
                prep: id,
                hold: None,
            };
            self.op(give_up, &With::default())?;
            self.shared.poke();
            return Ok(());
        };
        let permit = acts.into_iter().find_map(|act| match act {
            Act::Write(permit) => Some(permit),
            _ => None,
        });
        match permit {
            Some(permit) => self.write(permit, turn, &ready.input),
            None => Ok(()),
        }
    }

    fn write(
        &mut self,
        permit: WritePermit,
        turn: TurnNo,
        input: &acz_provider_traits::TurnInput,
    ) -> Result<(), End> {
        if let Err(why) = self.shared.scene.before_write(self.who, turn) {
            self.put_back(ReturnProof::Unwritten(permit))?;
            return self.cannot_start(&why);
        }
        let spent = match self.shared.db.with(|writer| writer.spend(permit))? {
            Ok(spent) => spent,
            // 保存した後に止まった。書いていない証拠で戻す
            Err(permit) => return self.put_back(ReturnProof::Unwritten(permit)),
        };
        let Some(live) = &mut self.live else {
            return self.put_back(ReturnProof::NotWritten(spent));
        };
        live.running.sent(spent.token());
        match live.link.send(spent.token(), input) {
            Wrote::Written => Ok(()),
            Wrote::NotWritten(why) => self.not_written(spent, why),
            Wrote::Unclear(why) => {
                live.unsure = Some(why);
                self.start_closing();
                Ok(())
            }
        }
    }

    fn put_back(&mut self, proof: ReturnProof) -> Result<(), End> {
        let none = With::default();
        self.op(|_| Op::Return(proof), &none).map(|_| ())
    }

    /// 1バイトも書けなかった。待ちに戻し、続けば止める。
    fn not_written(&mut self, spent: Spent, why: Unwritten) -> Result<(), End> {
        if let Some(live) = &mut self.live {
            live.running.unsent(spent.token());
        }
        self.put_back(ReturnProof::NotWritten(spent))?;
        let count = self.shared.not_written(self.who);
        let why = match why {
            // 入力そのものを組み立てられない。何度試しても同じ
            Unwritten::BadInput(why) => return self.cannot_start(&why),
            // どちらも応答中と思っていないなら、食い違っている。開き直してそろえる
            why => format!("{why:?}"),
        };
        self.start_closing();
        if count >= FAILURES {
            // 利用者が止めを外したら、また数え直す
            self.shared.was_read(self.who);
            return self.cannot_start(&format!("続けて書けませんでした: {why}"));
        }
        Ok(())
    }
}
