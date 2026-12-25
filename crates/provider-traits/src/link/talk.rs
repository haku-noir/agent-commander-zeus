//! CLI との読み書きと、知らせを合図に変える部分（[`Reader`]）をつなぐ。どのプロバイダでも同じ。

use std::ops::{Deref, DerefMut};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

use super::{
    Dropped, Exit, Heard, How, LineReader, LinkProcess, ProcessId, Signal, Unwritten, Wrote,
};
use crate::ProviderError;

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

/// 開けなかったわけ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotOpened {
    pub why: String,
    /// CLI が答えて断った。返事がないのとは違う。
    pub refused: bool,
}

impl NotOpened {
    pub fn refused(why: impl Into<String>) -> Self {
        let (why, refused) = (why.into(), true);
        Self { why, refused }
    }
}

impl From<String> for NotOpened {
    fn from(why: String) -> Self {
        let refused = false;
        Self { why, refused }
    }
}

impl From<&str> for NotOpened {
    fn from(why: &str) -> Self {
        String::from(why).into()
    }
}

impl From<NotOpened> for String {
    fn from(not: NotOpened) -> Self {
        not.why
    }
}

/// 会話を開けなかった誤り。続きを開くときに、断られたか、CLI が自分で終わったなら、[`ProviderError::Resume`]。
pub fn not_opened(not: NotOpened, how: &How, signals: &Receiver<Signal>) -> ProviderError {
    let (why, ended) = with_exit(&not.why, signals);
    match how {
        How::Resume { .. } if not.refused || ended => ProviderError::Resume(why),
        _ => ProviderError::Spawn(why),
    }
}

/// 開けなかったわけに、終わり方と標準エラーを添える。わけは標準エラーに出ていることが多い。
pub fn why_not_opened(why: &str, signals: &Receiver<Signal>) -> String {
    with_exit(why, signals).0
}

/// 終わり方を添えたわけと、CLI が自分で終わったか。
fn with_exit(why: &str, signals: &Receiver<Signal>) -> (String, bool) {
    let exit = signals.iter().find_map(|signal| match signal {
        Signal::Exited {
            code,
            stderr,
            closed,
            ..
        } => Some((code, stderr, !closed)),
        _ => None,
    });
    let (code, stderr, ended) = exit.unwrap_or_default();
    (format!("{why}（終了コード {code:?}）\n{stderr}"), ended)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 続きを開けないうち、断られたときと、CLIが自分で終わったときだけが、新しい会話を試してよいもの
    #[test]
    fn only_a_refusal_or_an_exit_says_that_the_talk_is_gone() {
        let native_id = "n1".to_string();
        let resume = How::Resume { native_id };
        let error = |not: NotOpened, how: &How, closed: bool| {
            let (tell, signals) = channel();
            let exited = Signal::Exited {
                last: None,
                silent: false,
                code: Some(1),
                closed,
                stderr: "架空の誤り".into(),
            };
            tell.send(exited).unwrap();
            drop(tell);
            not_opened(not, how, &signals)
        };
        let gone =
            |error| matches!(error, ProviderError::Resume(why) if why.contains("架空の誤り"));
        assert!(gone(error(NotOpened::refused("ない"), &resume, true)));
        assert!(gone(error("書けない".into(), &resume, false)));
        // 返事がないので、こちらが閉じた
        assert!(!gone(error("返事がない".into(), &resume, true)));
        assert!(!gone(error(NotOpened::refused("ない"), &How::New, false)));
    }
}
