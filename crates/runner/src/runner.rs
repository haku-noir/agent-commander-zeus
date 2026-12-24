//! 実行係の始まり、終わりと、探す係。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use acz_os_platform::{ProcessId, stop_same_process};
use acz_provider_traits::TurnInput;
use acz_provider_traits::link::Connector;
use acz_rules::{
    AfterLimit, NoResume, Op, QuotaSeen, Source, Stopper, ThreadId, Time, TurnNo,
    after_limit_is_lifted,
};
use acz_store::{
    Applied, Content, Handed, Limited, Notice, Startable, Started, TurnError, Ulid, With, Writer,
};
use serde_json::json;

use crate::db::{Db, End, Fault};
use crate::owner::{LIMIT_MARGIN, Msg, Steer};
use crate::quota;
use crate::shared::{Made, Shared, Wake};
use crate::{Gate, LinkState, News, Request, Scene, Steered, Waits};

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
    shared: Arc<Shared>,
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

    /// 計画した停止。新しいものを始めず、応答が終わるのを `limit` まで待って、CLIを閉じる。終わらなければ止め、
    /// 次に始めるときに「再開」で続ける。この後に [`Runner::close`] を呼ぶ。
    ///
    /// 待っている間も、届いた入力は [`Runner::save`] で保存でき、起動した後に送られる。返すのは、待っても
    /// 閉じ終わらなかった会話の数。
    pub fn wind_down(&self, limit: Duration) -> usize {
        let until = Instant::now() + limit;
        self.shared.leave_all(until);
        let waits = &self.shared.waits;
        self.shared
            .wait_empty(until + waits.stop + waits.keep + waits.exit)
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
    let mut told = HashSet::new();
    loop {
        // 計画した停止の間は、催促も、次のTurnも始めない
        let ready = match shared.leaving() {
            Some(_) => vec![],
            None => find(shared, &mut told)?.ready,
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
        // 時刻だけで外れる理由も、間隔を超えて遅れない
        match waking.recv_timeout(rescan) {
            Ok(Wake::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Ok(Wake::Look) | Err(RecvTimeoutError::Timeout) => {}
        }
        // たまった合図は、一度にまとめて応える
        while let Ok(more) = waking.try_recv() {
            if matches!(more, Wake::Stop) {
                return Ok(());
            }
        }
        if shared.is_over() {
            return Ok(());
        }
    }
}

/// 自動では続けないと、もう知らせたTurn。
type Told = HashSet<(ThreadId, TurnNo, &'static str)>;

/// 利用上限の解除の時刻が来たTurnを、続けるか、待ち直すか、利用者に任せる。
///
/// 時刻は、毎回、今の時計と比べる。PCが眠っていても、起きて次に探すときに動く。続きを作ると止める理由が外れるので、
/// 時計が戻っても、二度は作らない。
fn go_on(
    writer: &mut Writer,
    one: &Limited,
    windows: &[QuotaSeen],
    told: &mut Told,
) -> Result<(), TurnError> {
    let now = writer.now()?;
    if now < one.until {
        return Ok(());
    }
    let none = With::default();
    let op = match after_limit_is_lifted(windows, one.limited_at, one.in_a_row, now) {
        AfterLimit::Resume => Op::Resume { switched: false },
        AfterLimit::Wait(until) => Op::MoveLimit {
            until: Some(Time(until.0.saturating_add(LIMIT_MARGIN))),
        },
        AfterLimit::Stop(why) => {
            let why = match why {
                NoResume::InARow => "in_a_row",
                NoResume::Unknown => "unknown",
            };
            if told.insert((one.thread, one.turn, why)) {
                writer.tell_user(&not_resumed(one.thread, one.turn, why))?;
            }
            return Ok(());
        }
    };
    match writer.turn(one.thread, |_| op, &none) {
        // 読んでから、ほかの操作で変わった。次に探すときに見直す
        Ok(_) | Err(TurnError::Refused(..)) => Ok(()),
        // この会話だけの食い違い。操作したときに分かる
        Err(TurnError::Mismatch(_)) => Ok(()),
        Err(error) => Err(error),
    }
}

/// 上限の後に、自動では続けない知らせ。同じわけでは一度だけ。
pub(crate) fn not_resumed(who: ThreadId, turn: TurnNo, why: &str) -> Notice {
    Notice {
        kind: "limit_not_resumed".into(),
        thread: Some(who),
        body: json!({ "turn": turn.0, "why": why }),
        once: Some(format!("limit_not_resumed:{:032x}/{}:{why}", who.0, turn.0)),
    }
}

/// 催促（M3、M4、M7）もここで行う。Turnの終わりだけで見ると、後から待ちが取り下げられたときに漏れる。
///
/// 上限の続きを、次のTurnより先に見る。後にすると、待っている入力が先に送られ、続きを作れなくなる。
fn find(shared: &Shared, told: &mut Told) -> Result<Startable, End> {
    // 鍵を二つ同時に持たないよう、先に写す
    let quotas = shared.quotas();
    let found = shared.db.ask(|writer| {
        while writer.tend()? {}
        // 設定も、同じ鍵の中で読む。先に読むと、切った後に続けることがある
        let limited = match writer.auto_resume()? {
            true => writer.limited()?,
            false => vec![],
        };
        for one in &limited {
            let provider = one.provider.as_deref().unwrap_or_default();
            let windows = quota::merged(one.quota.as_ref(), quotas.of(provider));
            go_on(writer, one, &windows, told)?;
        }
        writer.startable()
    });
    match found {
        Ok(found) => Ok(found),
        Err(Fault::End(end)) => Err(end),
        // 読んでから書くまで、同じ鍵の中にいるので、断られることはない
        Err(Fault::Refused(rule, why)) => Err(End::Fatal(format!("{rule:?} で断られた: {why:?}"))),
    }
}
