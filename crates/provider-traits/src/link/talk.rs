//! CLI との読み書きと、知らせを合図に変える部分（[`Reader`]）をつなぐ。どのプロバイダでも同じ。

use std::ops::{Deref, DerefMut};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

use super::{Dropped, Exit, Heard, LineReader, LinkProcess, ProcessId, Signal, Unwritten, Wrote};

/// 知らせを読んだ結果。
#[derive(Default)]
pub struct Out {
    pub signals: Vec<Signal>,
    /// CLI に返す行。
    pub replies: Vec<String>,
    /// このプロセスを、もう使わない。
    pub close: bool,
}

impl Out {
    pub fn tell(&mut self, signal: Signal) {
        self.signals.push(signal);
    }

    /// 尋ねた相手に、もう要らないと伝える。CLI がまだ待っていてもよいように、拒否を返す。
    pub fn drop_asks<D>(&mut self, gone: Vec<Dropped<D>>, why: &str, deny: impl Fn(D) -> String) {
        for dropped in gone {
            self.replies.extend(dropped.doors.into_iter().map(&deny));
            self.tell(Signal::AskGone {
                id: dropped.id,
                why: why.into(),
            });
        }
    }
}

/// プロバイダごとの、知らせの読み方。プロセスには触れない。
pub trait Reader: Send + 'static {
    fn line(&mut self, line: &str, now: Instant) -> Out;
    /// 次に [`tick`](Self::tick) を呼ぶ時刻。
    fn next_deadline(&self) -> Option<Instant>;
    fn tick(&mut self, now: Instant) -> Out;
    /// 最後に [`Signal::Exited`] を出す。
    fn exit(&mut self, exit: Exit) -> Out;
}

pub struct Inner<R> {
    reader: R,
    signals: Sender<Signal>,
    over: bool,
    /// もう使わない。何も書かせない。
    leaving: bool,
}

impl<R> Deref for Inner<R> {
    type Target = R;
    fn deref(&self) -> &R {
        &self.reader
    }
}

impl<R> DerefMut for Inner<R> {
    fn deref_mut(&mut self) -> &mut R {
        &mut self.reader
    }
}

pub struct Talk<R> {
    process: LinkProcess,
    inner: Mutex<Inner<R>>,
    /// 期限が変わったか、終わった。
    changed: Condvar,
}

impl<R: Reader> Talk<R> {
    /// 読み始める。
    pub fn start(
        process: LinkProcess,
        lines: LineReader,
        reader: R,
    ) -> (Arc<Self>, Receiver<Signal>) {
        let (signals, received) = channel();
        let talk = Arc::new(Self {
            process,
            inner: Mutex::new(Inner {
                reader,
                signals,
                over: false,
                leaving: false,
            }),
            changed: Condvar::new(),
        });
        let hearing = talk.clone();
        lines.start(move |heard| hearing.hear(heard));
        let watching = talk.clone();
        std::thread::spawn(move || watching.watch_time());
        (talk, received)
    }

    pub fn id(&self) -> ProcessId {
        self.process.id()
    }

    /// 読み方に触れる。持っている間は、合図が出ない。書き込みの前に放す。
    pub fn lock(&self) -> MutexGuard<'_, Inner<R>> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 口の側で分かったことを、合図の列に入れる。
    pub fn tell(&self, signal: Signal) {
        let _ = self.lock().signals.send(signal);
    }

    /// 読み方の側で片付けたことを、合図と CLI への返事にする。
    pub fn act(&self, work: impl FnOnce(&mut R) -> Out) {
        let mut inner = self.lock();
        let out = work(&mut inner);
        self.perform(inner, out);
    }

    /// 止めると決めた後は、書かずに断る。書くと、その入力は CLI と一緒に消え、答えのないまま終わる。
    pub fn write(&self, line: &str) -> Wrote {
        if self.lock().leaving {
            return Wrote::NotWritten(Unwritten::Closed("この CLI は、もう使いません".into()));
        }
        // 期限が増えているかもしれない。
        self.changed.notify_all();
        self.process.write(line)
    }

    pub fn close(&self) {
        self.process.close();
    }

    /// 合図を渡してから鍵を放し、CLI への返事を書く。
    ///
    /// 鍵を持ったまま渡すので、終わりを伝えた後の差し込みは、必ず断られる。止めるときの印も、合図より
    /// 先に付ける。受け取る側が、終わりを読んですぐに書いても、止める CLI には届かない。
    fn perform(&self, mut inner: MutexGuard<'_, Inner<R>>, out: Out) {
        inner.leaving |= out.close;
        for signal in out.signals {
            inner.over |= matches!(signal, Signal::Exited { .. });
            // 受け取る側がいなくても、読み続ける。
            let _ = inner.signals.send(signal);
        }
        drop(inner);
        self.changed.notify_all();
        for reply in out.replies {
            // 書けないのは、CLI が終わったか、読まなくなったとき。
            let _ = self.process.write(&reply);
        }
        if out.close {
            self.process.close();
        }
    }

    fn hear(&self, heard: Heard) {
        let mut inner = self.lock();
        let out = match heard {
            Heard::Line(line) => inner.line(&line, Instant::now()),
            Heard::Exit(exit) => inner.exit(exit),
        };
        self.perform(inner, out);
    }

    /// 期限の来たものを片付ける。
    fn watch_time(&self) {
        let mut inner = self.lock();
        while !inner.over {
            let now = Instant::now();
            match inner.next_deadline() {
                Some(until) if until <= now => {
                    let out = inner.tick(now);
                    self.perform(inner, out);
                    inner = self.lock();
                }
                Some(until) => {
                    let waited = self.changed.wait_timeout(inner, until - now);
                    inner = waited.unwrap_or_else(|p| p.into_inner()).0;
                }
                None => {
                    let waited = self.changed.wait(inner);
                    inner = waited.unwrap_or_else(|p| p.into_inner());
                }
            }
        }
    }
}

/// 開けなかったわけに、終わり方と標準エラーを添える。わけは標準エラーに出ていることが多い。
pub fn why_not_opened(why: &str, signals: &Receiver<Signal>) -> String {
    let exit = signals.iter().find_map(|signal| match signal {
        Signal::Exited { code, stderr, .. } => Some((code, stderr)),
        _ => None,
    });
    let (code, stderr) = exit.unwrap_or_default();
    format!("{why}（終了コード {code:?}）\n{stderr}")
}
