//! 実行係の始まり、終わりと、探す係。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread::JoinHandle;
use std::time::Instant;

use acz_os_platform::{ProcessId, stop_same_process};
use acz_provider_traits::link::Connector;
use acz_rules::ThreadId;
use acz_store::{Handed, Startable, Started, TurnError, Ulid, Writer};

use crate::db::{Db, End, Fault};
use crate::owner::Msg;
use crate::shared::{Made, Shared, Wake};
use crate::{Gate, News, Scene, Waits};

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
}

/// 実行係は、もう止まっている。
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
    /// **送信済みのTurnと差し込みを変える操作は、ここで行わない**（T3〜T10、T13、T14と、応答中の停止）。
    /// 会話の持ち主だけが行う。ほかの操作（T1、T11、T15、止める理由、メッセージ）は、どこから行ってもよい。
    pub fn save<T>(&self, work: impl FnOnce(&mut Writer) -> T) -> Result<T, Stopped> {
        if self.shared.is_over() {
            return Err(Stopped);
        }
        let done = self.shared.db.raw(work).ok_or(Stopped)?;
        self.shared.poke();
        Ok(done)
    }

    /// 利用者の答えを保存し、プロバイダに返す。返し終えるまで待つ。
    pub fn answer(
        &self,
        who: ThreadId,
        approval: Ulid,
        allow: bool,
        text: Option<String>,
    ) -> Result<Answered, Stopped> {
        let (reply, answered) = channel();
        let msg = Msg::Answer {
            approval,
            allow,
            text,
            reply,
        };
        match self.shared.tell(who, msg) {
            true => answered.recv().map_err(|_| Stopped),
            false => Err(Stopped),
        }
    }

    /// 実行係の全部が止まっていれば、そのわけ。
    pub fn failure(&self) -> Option<String> {
        self.shared.fatal_reason().map(str::to_string)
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
    loop {
        let found = find(shared)?;
        for (who, _) in &found.ready {
            shared.tell(*who, Msg::Start);
        }
        if watched.elapsed() >= rescan {
            watched = Instant::now();
            for one in shared.db.with(|writer| writer.watched())? {
                shared.tell(one.thread, Msg::Check);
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

/// 催促（M3、M4、M7）もここで行う。Turnの終わりだけで見ると、後から待ちが取り下げられたときに漏れる。
fn find(shared: &Shared) -> Result<Startable, End> {
    let found = shared.db.ask(|writer| {
        while writer.tend()? {}
        writer.startable()
    });
    match found {
        Ok(found) => Ok(found),
        Err(Fault::End(end)) => Err(end),
        // 読んでから書くまで、同じ鍵の中にいるので、断られることはない
        Err(Fault::Refused(rule, why)) => Err(End::Fatal(format!("{rule:?} で断られた: {why:?}"))),
    }
}
