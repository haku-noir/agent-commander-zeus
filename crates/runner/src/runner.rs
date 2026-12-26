//! 実行係の始まり、終わりと、探す係。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use acz_os_platform::{ProcessId, stop_same_process};
use acz_provider_traits::TurnInput;
use acz_provider_traits::link::Connector;
use acz_rules::{Source, Stopper, ThreadId};
use acz_store::{Applied, Content, Handed, Startable, Started, TurnError, Ulid, Writer};

use crate::db::{Db, End, Fault};
use crate::limits::Limits;
use crate::owner::{Msg, Steer};
use crate::shared::{Made, Shared, Wake};
use crate::{Gate, LinkState, News, NotClosed, Request, Scene, Steered, Told, Waits};

/// 外から渡すもの。
pub struct Parts {
    /// 名前は `OpenAs::provider` と `sessions.provider` に使う。
    pub connectors: HashMap<String, Arc<dyn Connector>>,
    pub scene: Arc<dyn Scene>,
    pub gate: Arc<dyn Gate>,
    /// 画面への知らせ。どのスレッドからも呼ばれるので、待たずに返す。
    pub news: Box<dyn Fn(News) + Send + Sync>,
    pub waits: Waits,
}

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error(transparent)]
    Store(#[from] TurnError),
    #[error("スレッドを作れない: {0}")]
    Thread(std::io::Error),
    /// 接続が自分で止める前に、CLIごと止めてしまう。
    #[error("停止を待つ上限（{stop:?}）が、{provider} の接続の上限（{link:?}）より長くない")]
    StopTooShort {
        provider: String,
        stop: Duration,
        link: Duration,
    },
}

/// 実行係が止まっているか、会話の持ち主が、答える前に異常に終わった。行われたかは分からないので、同じ操作IDで
/// もう一度頼む。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("実行係は止まっている")]
pub struct Stopped;

/// 許可への答えの行方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answered {
    /// 答えを保存した。プロバイダに返せたか。
    Saved(Handed),
    /// もう答えを待っていない。何も変えていない。
    NotWaiting,
}

pub struct Runner {
    pub(crate) shared: Arc<Shared>,
    looking: Option<JoinHandle<()>>,
}

impl Runner {
    /// 残ったプロセスを止め、後始末（T10）をしてから始める。
    pub fn start(mut writer: Writer, parts: Parts) -> Result<(Self, Started), StartError> {
        for (provider, connector) in &parts.connectors {
            let (stop, link) = (parts.waits.stop, connector.interrupt_limit());
            if stop <= link {
                let provider = provider.clone();
                return Err(StartError::StopTooShort {
                    provider,
                    stop,
                    link,
                });
            }
        }
        let mut remaining = vec![];
        for session in writer.processes()? {
            let stopped = session.process.map(|(pid, started)| {
                // 番号と開始時刻の両方が合うものだけが止まる
                stop_same_process(ProcessId { pid, started })
            });
            if let Some(Err(_)) = stopped {
                remaining.push(session.id);
            }
        }
        let started = writer.start_run(&remaining)?;

        let (wake, waking) = channel();
        let shared = Arc::new(Shared::new(Made {
            results: writer.result_store(),
            db: Db::new(writer),
            connectors: parts.connectors,
            scene: parts.scene,
            gate: parts.gate,
            news: parts.news,
            waits: parts.waits,
            wake,
        }));
        let looking = shared.clone();
        let looking = std::thread::Builder::new()
            .name("acz-look".into())
            .spawn(move || look(&looking, &waking))
            .map_err(StartError::Thread)?;
        let looking = Some(looking);
        Ok((Self { shared, looking }, started))
    }

    /// DBを使う。終わったら、始めてよい会話を探し直す。
    ///
    /// **送信済みのTurnと差し込みを変える操作は、ここで行わない**（T3〜T10、T13、T14）。会話の持ち主だけが行う。
    /// 停止（`Op::Stop`）は、応答中かどうかが呼ぶ側に分からないので、いつも [`Runner::stop`] で行う。ほかの操作（T1、T11、T15、止める理由、メッセージ）は、どこから行ってもよい。
    pub fn save<T>(&self, work: impl FnOnce(&mut Writer) -> T) -> Result<T, Stopped> {
        if self.shared.is_over() {
            return Err(Stopped);
        }
        let done = self.shared.db.raw(work).ok_or(Stopped)?;
        self.shared.poke();
        Ok(done)
    }

    /// 止める（T12、T7）。保存したら返る。プロバイダの応答は、その後で終わる。終わるまでの間は
    /// [`Linked::Stopping`](crate::Linked::Stopping) で、次は送らない。
    pub fn stop(
        &self,
        who: ThreadId,
        by: Stopper,
        request: Request,
    ) -> Result<Result<Applied, TurnError>, Stopped> {
        self.ask(who, |reply| Msg::Stop { by, request, reply })
    }

    /// 応答中の会話に差し込む（T13）。差し込めなければ、同じ操作IDで待ちに入れ、そのわけを返す。
    ///
    /// `content` は保存する中身、`input` はプロバイダに渡す形。送ってよいかは、呼ぶ前に確かめる。
    pub fn steer(
        &self,
        who: ThreadId,
        source: Source,
        content: Content,
        input: TurnInput,
        request: Request,
    ) -> Result<Result<Steered, TurnError>, Stopped> {
        let steer = Box::new(Steer {
            source,
            content,
            input,
        });
        self.ask(who, |reply| Msg::Steer {
            steer,
            request,
            reply,
        })
    }

    /// 使っていないCLIを閉じる。裏の処理と予約は失われるので、呼ぶ前に [`LinkState::kept`] を示す。次の入力は、
    /// 同じ会話の続きから開き直して送る。
    ///
    /// 応答の直後なら、最後の発言が保存されるのを少し待ってから閉じる。
    pub fn close_link(
        &self,
        who: ThreadId,
        request: Request,
    ) -> Result<Result<Applied, NotClosed>, Stopped> {
        self.ask(who, |reply| Msg::CloseLink { request, reply })
    }

    /// プロバイダを替える。`work` は、DBを変えて、答えと、開いているCLIを閉じるかを返す。
    pub fn switch<T: Send + 'static>(
        &self,
        who: ThreadId,
        work: impl FnOnce(&mut Writer) -> (T, bool) + Send + 'static,
    ) -> Result<T, Stopped> {
        self.ask(who, |reply| {
            Msg::Switch(Box::new(move |writer: &mut Writer| {
                let (done, close) = work(writer);
                let _ = reply.send(done);
                close
            }))
        })
    }

    /// 止めた会話のCLIを、応答の終わりを待って閉じる。終わるのを待つのは [`Runner::still_going`]。
    ///
    /// 閉じ終わるまで、次を始めない。裏の処理と予約は失われる。
    pub fn let_go(&self, who: ThreadId) {
        if self.shared.seated().contains(&who) {
            self.shared.tell(who, Msg::LetGo);
        }
    }

    /// 会話の持ち主がいなければ、`work` を行う。いれば、行わずに `None`。
    ///
    /// 持ち主がいない間は、応答も、準備も、CLIもない。確かめるのと `work` を、DBの同じ鍵の中で行うので、間に動き
    /// 出すことはない。後から着く持ち主は、`work` の後の様子を読む。
    pub fn save_alone<T>(
        &self,
        who: ThreadId,
        work: impl FnOnce(&mut Writer) -> T,
    ) -> Result<Option<T>, Stopped> {
        self.save(|writer| (!self.shared.seated().contains(&who)).then(|| work(writer)))
    }

    /// プロバイダごとの利用枠の、最後に知らされた値。プロバイダへは読みに行かない。起動し直すと空になる。
    pub fn told_quotas(&self) -> BTreeMap<String, Vec<Told>> {
        self.shared.quotas().told()
    }

    /// 開いているCLIの、今の様子。ない会話は、開いていない。
    pub fn links(&self) -> HashMap<ThreadId, LinkState> {
        self.shared.links()
    }

    /// 持ち主に頼み、答えを待つ。
    fn ask<T>(&self, who: ThreadId, msg: impl FnOnce(Sender<T>) -> Msg) -> Result<T, Stopped> {
        let (reply, answered) = channel();
        match self.shared.tell(who, msg(reply)) {
            true => answered.recv().map_err(|_| Stopped),
            false => Err(Stopped),
        }
    }

    /// 利用者の答えを保存し、プロバイダに返す。返し終えるまで待つ。
    pub fn answer(
        &self,
        who: ThreadId,
        approval: Ulid,
        allow: bool,
        text: Option<String>,
    ) -> Result<Answered, Stopped> {
        self.ask(who, |reply| Msg::Answer {
            approval,
            allow,
            text,
            reply,
        })
    }

    /// 実行係の全部が止まっていれば、そのわけ。
    pub fn failure(&self) -> Option<String> {
        self.shared.fatal_reason().map(str::to_string)
    }

    /// 計画した停止を始める。新しいものを始めず、応答が終わるのを `limit` まで待って、CLIを閉じる。終わらなければ
    /// 止め、次に始めるときに「再開」で続ける。[`Runner::left`] で閉じ終わるのを待ち、[`Runner::close`] を呼ぶ。
    ///
    /// 待っている間も、届いた入力は [`Runner::save`] で保存でき、起動した後に送られる。もう一度呼ぶと、待つ上限を
    /// 縮められる。返すのは、遅くとも閉じ終わるはずの時刻。
    pub fn leave(&self, limit: Duration) -> Instant {
        let until = Instant::now() + limit;
        self.shared.leave_all(until);
        let waits = &self.shared.waits;
        until + waits.stop + waits.keep + waits.exit
    }

    /// まだ閉じ終わっていない会話の数。なくなるのを `wait` まで待つ。
    pub fn left(&self, wait: Duration) -> usize {
        self.shared.wait_empty(Instant::now() + wait)
    }

    /// 凍結した会話の持ち主に、すぐ見直させる。応答をやめさせ、CLIを閉じる。頼まなくても、次の見張りで行う。
    pub fn halt_frozen(&self, who: &[ThreadId]) {
        let seated = self.shared.seated();
        for who in who.iter().filter(|who| seated.contains(who)) {
            self.shared.tell(*who, Msg::Check);
        }
    }

    /// これらのうち、応答、準備、CLIのどれかが、まだ終わっていない会話。なくなるのを `wait` まで待つ。
    pub fn still_going(&self, who: &[ThreadId], wait: Duration) -> Vec<ThreadId> {
        self.shared.wait_gone(who, Instant::now() + wait)
    }

    /// 計画した停止を始め、閉じ終わるまで待つ。返すのは、待っても閉じ終わらなかった会話の数。
    pub fn wind_down(&self, limit: Duration) -> usize {
        let end = self.leave(limit);
        self.left(end.saturating_duration_since(Instant::now()))
    }

    /// 待たずに止める。応答中のTurnは送信済みのまま残り、次に始めるときの後始末（T10）で決まる。
    /// 応答中のTurnがなければ、落ちずに終えたと記録する。
    pub fn close(mut self) {
        self.finish();
    }

    fn finish(&mut self) {
        let Some(looking) = self.looking.take() else {
            return;
        };
        let seats = self.shared.close_desk(true);
        let _ = self.shared.wake.send(Wake::Stop);
        let _ = looking.join();
        for seat in seats {
            if let Some(thread) = seat.thread {
                let _ = thread.join();
            }
        }
        if self.shared.fatal_reason().is_none() {
            let _ =
                self.shared.db.with(
                    |writer| match writer.watched()?.iter().any(|w| w.answering) {
                        true => Ok(()),
                        false => writer.end_run(),
                    },
                );
        }
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.finish();
    }
}

/// 探す係。合図はきっかけにすぎず、始めてよい会話は、毎回DBから探す。
fn look(shared: &Arc<Shared>, waking: &Receiver<Wake>) {
    let run = std::panic::AssertUnwindSafe(|| looking(shared, waking));
    let why = match std::panic::catch_unwind(run) {
        Ok(Ok(())) => return,
        Ok(Err(end)) => format!("{end:?}"),
        Err(_) => "探す係が、異常に終わった".into(),
    };
    shared.stop_all(why);
}

fn looking(shared: &Arc<Shared>, waking: &Receiver<Wake>) -> Result<(), End> {
    let rescan = shared.waits.rescan;
    let mut watched = Instant::now();
    let mut limits = Limits::default();
    loop {
        // 計画した停止の間は、催促も、次のTurnも始めない
        let ready = match shared.leaving() {
            Some(_) => vec![],
            None => find(shared, &mut limits)?.ready,
        };
        for (who, _) in &ready {
            shared.tell(*who, Msg::Start);
        }
        if watched.elapsed() >= rescan {
            watched = Instant::now();
            // 席のある会話も見る。片付けた会話には、もう待つものがないので、DBからは見つからない
            let watched = shared.db.with(|writer| writer.watched())?;
            let watched = watched.into_iter().map(|one| one.thread);
            // 閉じていくだけなので、新しい席は作らない
            let watched = watched.filter(|_| shared.leaving().is_none());
            for who in watched.chain(shared.seated()).collect::<BTreeSet<_>>() {
                shared.tell(who, Msg::Check);
            }
        }
        // 値の見直しの残り。一回ごとに鍵を放し、ほかの保存を待たせない
        let more = shared.db.with(|writer| Ok(writer.follow_on()?))?;
        let wait = if more { Duration::ZERO } else { rescan };
        // 時刻だけで外れる理由も、間隔を超えて遅れない
        let first = match waking.recv_timeout(wait) {
            Ok(wake) => Some(wake),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        // たまった合図は、一度にまとめて応える
        for wake in first.into_iter().chain(waking.try_iter()) {
            match wake {
                Wake::Stop => return Ok(()),
                Wake::Look => {}
                Wake::Quota { provider, read } => limits.heard(shared, provider, read),
            }
        }
        if shared.is_over() {
            return Ok(());
        }
    }
}

/// 催促（M3、M4、M7）もここで行う。Turnの終わりだけで見ると、後から待ちが取り下げられたときに漏れる。
///
/// 上限の続きを、次のTurnより先に見る。後にすると、待っている入力が先に送られ、続きを作れなくなる。
fn find(shared: &Arc<Shared>, limits: &mut Limits) -> Result<Startable, End> {
    // 鍵を二つ同時に持たないよう、先に写す
    let quotas = shared.quotas();
    let found = shared.db.ask(|writer| limits.look(writer, &quotas));
    // 代わりの候補への切替は、鍵を放して確かめる。替えた会話は、ここで始められるようになる。
    // 時計は読み直さず、探したときと同じ時刻で見直す
    let found = found.and_then(|found| match limits.switch_wanted(shared)? {
        Some(now) => shared.db.ask(|writer| writer.startable_at(now)),
        None => Ok(found),
    });
    limits.read_wanted(shared);
    match found {
        Ok(mut found) => {
            limits.hold_back(&mut found);
            Ok(found)
        }
        Err(Fault::End(end)) => Err(end),
        // 読んでから書くまで、同じ鍵の中にいるので、断られることはない
        Err(Fault::Refused(rule, why)) => Err(End::Fatal(format!("{rule:?} で断られた: {why:?}"))),
    }
}
