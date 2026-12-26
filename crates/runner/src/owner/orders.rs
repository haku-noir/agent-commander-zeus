//! 利用者かエージェントに頼まれた、停止（T7、T12）と差し込み（T13）。

use std::sync::mpsc::Sender;
use std::time::Instant;

use acz_provider_traits::TurnInput;
use acz_provider_traits::link::{AskId, Unwritten, Verdict, Wrote};
use acz_rules::{Act, InputId, Op, Refusal, Source, SteerResult, Stopper, TurnNo};
use acz_store::{Answer, Applied, Content, Fresh, Notice, Once, Records, TurnError, With};
use serde_json::json;

use super::prepare::Prep;
use super::{Done, Live, Owner, SwitchWork};
use crate::News;
use crate::db::End;
use crate::records::said;
use crate::{NotClosed, NotSteered, Request, Steered};

/// 差し込むもの。
pub(crate) struct Steer {
    pub source: Source,
    /// 保存する中身。
    pub content: Content,
    /// プロバイダに渡す形。
    pub input: TurnInput,
}

/// 頼まれた操作の結果。
type Took = Result<(Applied, Vec<Act>), TurnError>;

impl Owner {
    /// 同じ操作IDでは一度だけ行う。断られたわけは、頼んだ側に返す。
    fn once(
        &mut self,
        request: &Request,
        op: impl FnOnce(&mut Fresh<'_, '_>) -> Op,
        with: &With,
    ) -> Result<Took, End> {
        let who = self.who;
        let ask = |w: &mut acz_store::Writer| w.turn_once(&request.operation(), who, op, with);
        let (items, then) = match self.shared.db.requested(ask)? {
            Ok(Once::First(Answer::Changed { items, then })) => (items, then),
            Ok(Once::First(Answer::Recorded(_))) => {
                return Ok(Ok((Applied::First(vec![]), vec![])));
            }
            Ok(Once::Again(items)) => return Ok(Ok((Applied::Again(items), vec![]))),
            Err(why) => return Ok(Err(why)),
        };
        self.refresh()?;
        let shown = items.clone();
        (self.shared.news)(News::Changed {
            thread: who,
            items: shown,
        });
        self.shared.poke();
        let mine = then.into_iter().filter(|(to, _)| *to == who);
        let acts = mine.map(|(_, act)| act).collect();
        Ok(Ok((Applied::First(items), acts)))
    }

    // ── 停止 ──

    /// 保存したら、すぐ返事をする。プロバイダが応じるのを待つと、長くて数十秒かかる。
    pub(super) fn on_stop(
        &mut self,
        by: Stopper,
        request: &Request,
        reply: &Sender<Result<Applied, TurnError>>,
    ) -> Result<(), End> {
        self.flush(true)?;
        let unwritten = None; // 送ると決めてから書くまでは、続けて行うので、ここには来ない
        let took = self.once(request, |_| Op::Stop { by, unwritten }, &With::default())?;
        let (applied, acts) = match took {
            Ok(took) => took,
            Err(why) => {
                let _ = reply.send(Err(why));
                return Ok(());
            }
        };
        self.drop_reopening();
        let turn = self.begin_stopping(&acts);
        let _ = reply.send(Ok(applied));
        if let Some(turn) = turn {
            self.stop_provider(turn);
        }
        Ok(())
    }

    /// 止めたTurnがあれば、「止めている途中」にする。画面が、返事と同時に読めるように、返事より先に行う。
    fn begin_stopping(&mut self, acts: &[Act]) -> Option<TurnNo> {
        let turn = acts.iter().find_map(|act| match act {
            Act::StopProvider { turn } => Some(*turn),
            // 捨てた準備は、戻ったときに、もう要らないと分かる
            Act::DropPrep(_) | Act::Prepare { .. } | Act::Write(_) => None,
        })?;
        self.mark_stopping();
        Some(turn)
    }

    pub(super) fn mark_stopping(&mut self) {
        if let Some(live) = &mut self.live {
            live.stopping = Some(Instant::now() + self.shared.waits.stop);
        }
        self.show_link();
    }

    /// やめるよう求めてから、裏の許可に拒否を返す。先に返すと、応答が進んでしまう。
    pub(super) fn stop_provider(&mut self, turn: TurnNo) {
        let asked = match &self.live {
            Some(live) if live.closing.is_none() => live.link.interrupt(),
            _ => Wrote::Written,
        };
        match asked {
            // もう応答していないなら、終わりの合図が届く途中。どちらも、終わりを待つ
            Wrote::Written | Wrote::NotWritten(Unwritten::NotAnswering) => {}
            Wrote::NotWritten(_) | Wrote::Unclear(_) => self.start_closing(),
        }
        self.refuse_rest(turn);
    }

    /// 作業場所が凍結された。応答をやめさせ、CLIを閉じる。動いているプロセスは、前から開いているファイルへ書き
    /// 続けられるため。何度呼んでもよい。
    pub(super) fn halt(&mut self) -> Result<(), End> {
        self.flush(true)?;
        if self.now.is_some() {
            let who = self.who;
            if let Done::Changed(acts) = self.saved(|writer| writer.stop_frozen(who))?
                && let Some(turn) = self.begin_stopping(&acts)
            {
                self.stop_provider(turn);
            }
        }
        // DBのTurnはもう終わっているのに、プロバイダが終えていない
        let going = |live: &Live| !live.running.is_empty() && live.until().is_none();
        if self.live.as_ref().is_some_and(going) {
            self.mark_stopping();
        }
        self.drop_reopening();
        // 開いている途中のものも、開いたら閉じる
        self.letting_go = self.live.is_some() || self.prep.is_some();
        Ok(())
    }

    /// 停止している会話で、裏の処理が終わって、自分から応答を始めた。続けさせず、そのことを知らせる。
    pub(super) fn stop_self_began(&mut self) -> Result<(), End> {
        let (Some(by), Some(turn)) = (self.stopped, self.now.as_ref().map(|now| now.no)) else {
            return Ok(());
        };
        self.flush(true)?;
        let words = "裏の処理が終わりましたが、停止中なので、続けていません";
        let records = Records {
            events: vec![said("self_stopped", Some(words.into()), None)],
            ..Records::default()
        };
        let notice = Notice {
            kind: "self_stopped".into(),
            thread: Some(self.who),
            body: json!({ "turn": turn.0 }),
            once: Some(format!("self_stopped:{:032x}/{}", self.who.0, turn.0)),
        };
        let with = With {
            records: Some((turn, records)),
            notices: vec![notice],
            ..With::default()
        };
        let unwritten = None;
        if let Done::Changed(acts) = self.op(|_| Op::Stop { by, unwritten }, &with)?
            && let Some(turn) = self.begin_stopping(&acts)
        {
            self.stop_provider(turn);
        }
        Ok(())
    }

    // ── 閉じる ──

    /// 閉じると決めたら、届いた入力も待たせ、終わりが届いてから開き直す。
    pub(super) fn on_close_link(
        &mut self,
        request: &Request,
    ) -> Result<Result<Applied, NotClosed>, End> {
        let answering = |live: &Live| !live.running.is_empty();
        let starting = |prep: &Prep| !prep.is_reopening();
        let busy =
            self.live.as_ref().is_some_and(answering) || self.prep.as_ref().is_some_and(starting);
        if busy {
            return Ok(Err(NotClosed::Busy));
        }
        // DBは変わらないが、送り直された頼みで、開き直した後のものを閉じないよう、受けたことを残す
        let ask = |w: &mut acz_store::Writer| {
            w.apply(&request.operation(), |_| Ok::<_, TurnError>(vec![]))
        };
        Ok(match self.shared.db.requested(ask)? {
            Ok(applied) => {
                self.letting_go = matches!(applied, Applied::First(_)) && self.live.is_some();
                self.show_link();
                Ok(applied)
            }
            Err(why) => Err(NotClosed::Store(why)),
        })
    }

    // ── 切替 ──

    /// プロバイダを替える保存を、この会話の順番の中で行う。準備と送る保存と、行き違わないように。
    ///
    /// 替えたら、前のCLIは閉じる。開いたままだと、前のプロバイダが自分から応答を始めて、前の会話のまま記録される。
    /// 会話は終わりにしないので、戻ったときに続きから開く。
    pub(super) fn on_switch(&mut self, work: SwitchWork) -> Result<(), End> {
        self.flush(true)?;
        let Some(close) = self.shared.db.raw(work) else {
            return Err(End::Fatal("DBを使っている間に落ちた".into()));
        };
        if close && self.live.is_some() {
            self.letting_go = true;
            self.show_link();
        }
        self.shared.poke();
        Ok(())
    }

    /// 担当を、ほかの会話へ移す。止めた後に頼まれるので、応答が終わりしだい閉じる。
    pub(super) fn on_let_go(&mut self) {
        self.drop_reopening();
        // 開いている途中のものも、開いたら閉じる
        self.letting_go = self.live.is_some() || self.prep.is_some();
        self.show_link();
    }

    // ── 差し込み ──

    /// 差し込めなければ、同じ操作IDで、待ちに入れる。どちらかで必ず一度だけ残る。
    pub(super) fn on_steer(
        &mut self,
        steer: Steer,
        request: &Request,
    ) -> Result<Result<Steered, TurnError>, End> {
        self.flush(true)?;
        let Steer {
            source,
            content,
            input,
        } = steer;
        let with = With {
            input: Some(content),
            ..With::default()
        };
        let open = self.live.as_ref();
        let open = open.filter(|live| live.closing.is_none() && !self.letting_go);
        let why = match open.map(|live| live.link.no_steer()) {
            _ if self.leaving.is_some() => Some(NotSteered::Leaving),
            None => Some(NotSteered::NotAnswering),
            Some(why) => why.map(NotSteered::from),
        };
        if let Some(why) = why {
            return self.wait_instead(source, request, &with, why);
        }
        let mut made = None;
        let op = |new: &mut Fresh<'_, '_>| {
            let input = new.input(source);
            made = Some(input.id);
            let token = new.token();
            let supported = true;
            Op::Steer {
                input,
                token,
                supported,
            }
        };
        let (items, acts) = match self.once(request, op, &with)? {
            Ok((Applied::First(items), acts)) => (items, acts),
            Ok((Applied::Again(items), _)) => return Ok(Ok(Steered::Again(items))),
            Err(TurnError::Refused(rule, why)) => {
                let why = match why {
                    Refusal::NotAnswering => NotSteered::NotAnswering,
                    Refusal::SteerUnsupported => NotSteered::Unsupported,
                    Refusal::NotSteerable => NotSteered::NotSteerable,
                    Refusal::CannotStart(_) => NotSteered::Held,
                    why => return Ok(Err(TurnError::Refused(rule, why))),
                };
                return self.wait_instead(source, request, &with, why);
            }
            Err(why) => return Ok(Err(why)),
        };
        if matches!(source, Source::Wmh | Source::Kbp) {
            // 渡すものの値を、書く前に、会話の値のファイルにも足す
            let who = self.who;
            self.shared.db.with(|writer| {
                let _ = writer.tell_given(who)?;
                Ok(())
            })?;
        }
        let permit = acts.into_iter().find_map(|act| match act {
            Act::Write(permit) => Some(permit),
            Act::Prepare { .. } | Act::DropPrep(_) | Act::StopProvider { .. } => None,
        });
        let (Some(id), Some(permit)) = (made, permit) else {
            return Err(End::Odd("差し込みを保存したのに、書く権利がない".into()));
        };
        // 書いた結果は、次の合図より先に規則へ渡す。書かなかったものを、読まれなかったと取り違えない
        let spent = match self.shared.db.with(|writer| writer.spend(permit))? {
            Ok(spent) => spent,
            // 保存した後に止まった
            Err(permit) => {
                self.unsteer(id, SteerResult::Unwritten(permit))?;
                let why = NotSteered::Held;
                return Ok(Ok(Steered::Waiting { items, why }));
            }
        };
        let wrote = match &self.live {
            Some(live) => live.link.steer(spent.token(), &input),
            None => Wrote::NotWritten(Unwritten::NotAnswering),
        };
        Ok(Ok(match wrote {
            Wrote::Written => Steered::Written(items),
            Wrote::NotWritten(_) => {
                self.unsteer(id, SteerResult::NotWritten(spent))?;
                let why = NotSteered::NotWritten;
                Steered::Waiting { items, why }
            }
            // 書きかけの行に続けて書けないので、このCLIはもう使えない。結果は、残った合図を読んでから決める
            Wrote::Unclear(why) => {
                if let Some(live) = &mut self.live {
                    live.unsure = Some(why);
                }
                self.start_closing();
                Steered::Unsure(items)
            }
        }))
    }

    fn unsteer(&mut self, input: InputId, result: SteerResult) -> Result<(), End> {
        let none = With::default();
        self.op(|_| Op::SteerResult { input, result }, &none)
            .map(|_| ())
    }

    fn wait_instead(
        &mut self,
        source: Source,
        request: &Request,
        with: &With,
        why: NotSteered,
    ) -> Result<Result<Steered, TurnError>, End> {
        let op = |new: &mut Fresh<'_, '_>| Op::Arrive {
            input: new.input(source),
            duplicate: false,
        };
        Ok(self
            .once(request, op, with)?
            .map(|(applied, _)| match applied {
                Applied::First(items) => Steered::Waiting { items, why },
                Applied::Again(items) => Steered::Again(items),
            }))
    }

    // ── 要らなくなった許可 ──

    /// DBではもう待っていない許可を、接続にも拒否で返す。返さないと、道具が上限の時間まで待ち続ける。
    pub(super) fn deny(&mut self, id: &AskId, reason: &str) {
        let Some(asked) = self.asks.remove(id) else {
            return;
        };
        if let Some(live) = &self.live {
            let reason = reason.into();
            // もう待っていなければ、それでよい
            let _ = live.link.answer(id, Verdict::Deny { reason });
        }
        self.ask_gone(asked.approval);
    }
}
