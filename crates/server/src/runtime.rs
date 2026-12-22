//! スレッドごとの実行の状態（処理中のターン、処理待ちの入力、停止）。
//!
//! ここにあるのは、サーバーが動いている間だけ持つ状態で、DB には保存しない。プロバイダの
//! 実行を進める側は、`begin_turn` で次の入力を取り出し、終わったら `finish_turn` を呼ぶ。

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::Notify;

/// 画面と統括に見せる、スレッドの活動の状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadActivity {
    /// ターンを処理している。
    Running,
    /// 回答を待っている承認・問いがある。
    WaitingApproval,
    /// 止められた。次の入力が来るまで動かない。
    Stopped,
    /// 何もしていない。
    Idle,
}

#[derive(Debug, Default)]
struct Entry {
    active_seq: Option<i64>,
    draft: Draft,
    turn_active: bool,
    /// 処理待ちの入力（`thread_events.seq`）。
    queue: VecDeque<i64>,
    pending: std::collections::HashSet<i64>,
    priority_count: usize,
    stopped: bool,
}

#[derive(Default, Debug, Clone, Serialize)]
pub(crate) struct Draft {
    pub generation: u64,
    pub text: String,
    #[serde(skip)]
    pub offset: usize,
    #[serde(skip)]
    pub speaker: String,
    #[serde(skip)]
    pub candidate: Option<i64>,
}

impl Draft {
    pub fn clear(&mut self) {
        self.generation += 1;
        self.text = String::new();
        self.offset = 0;
        self.candidate = None;
    }
}

/// ある時点の実行の状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct RuntimeSnapshot {
    pub turn_active: bool,
    pub queued: usize,
    pub stopped: bool,
}

impl RuntimeSnapshot {
    /// 処理中のターンも、処理待ちの入力も無いか。
    pub fn is_quiescent(&self) -> bool {
        !self.turn_active && self.queued == 0
    }

    pub fn activity(&self, open_approvals: usize) -> ThreadActivity {
        if self.stopped {
            ThreadActivity::Stopped
        } else if open_approvals > 0 {
            ThreadActivity::WaitingApproval
        } else if self.turn_active {
            ThreadActivity::Running
        } else {
            ThreadActivity::Idle
        }
    }
}

#[derive(Default)]
pub struct ThreadRuntimes {
    entries: Mutex<HashMap<String, Entry>>,
    changed: Notify,
}

impl ThreadRuntimes {
    fn update<T>(&self, thread_id: &str, change: impl FnOnce(&mut Entry) -> T) -> T {
        let result = {
            let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            change(entries.entry(thread_id.to_string()).or_default())
        };
        self.changed.notify_waiters();
        result
    }

    pub(crate) fn draft(&self, id: &str) -> Draft {
        let entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        entries.get(id).map(|e| e.draft.clone()).unwrap_or_default()
    }

    // DB も使うときは必ず Store を先にロックする。差分ごとに実行係を起こさない。
    pub(crate) fn with_draft<T>(
        &self,
        id: &str,
        f: impl FnOnce(&mut Draft, Option<i64>) -> T,
    ) -> T {
        let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let entry = entries.entry(id.to_owned()).or_default();
        f(&mut entry.draft, entry.active_seq)
    }

    pub fn snapshot(&self, thread_id: &str) -> RuntimeSnapshot {
        let entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        entries
            .get(thread_id)
            .map(|entry| RuntimeSnapshot {
                turn_active: entry.turn_active,
                queued: entry.queue.len(),
                stopped: entry.stopped,
            })
            .unwrap_or_default()
    }

    /// 通信中の入力が重複して取り出されるのを防ぐ。
    pub fn reserve(&self, thread_id: &str, seq: i64, priority: bool) -> bool {
        self.update(thread_id, |entry| {
            if !entry.turn_active {
                return false;
            }
            if priority {
                entry.queue.insert(entry.priority_count, seq);
                entry.priority_count += 1;
            } else {
                entry.queue.push_back(seq);
            }
            entry.pending.insert(seq)
        })
    }
    pub fn resolve_delivery(&self, thread_id: &str, seq: i64, delivered: bool, priority: bool) {
        self.update(thread_id, |entry| {
            if !entry.pending.remove(&seq) {
                return;
            }
            if delivered {
                entry.queue.retain(|s| *s != seq);
                if priority {
                    entry.priority_count -= 1;
                }
            }
        });
    }

    pub fn enqueue(&self, thread_id: &str, event_seq: i64) {
        self.update(thread_id, |entry| {
            entry.stopped = false;
            entry.queue.push_back(event_seq);
        });
    }

    /// 入力を、処理待ちの先頭に積む。プロバイダの切替のように、先に処理すべきものに使う。
    pub fn enqueue_front(&self, thread_id: &str, event_seq: i64) {
        self.update(thread_id, |entry| {
            entry.stopped = false;
            entry.queue.push_front(event_seq);
            entry.priority_count += 1;
        });
    }

    /// 次の入力を取り出して、ターンを始める。処理中か、止まっているか、入力が無ければ `None`。
    pub fn begin_turn(&self, thread_id: &str) -> Option<i64> {
        self.update(thread_id, |entry| {
            if entry.turn_active || entry.stopped {
                return None;
            }
            if entry.pending.contains(entry.queue.front()?) {
                return None;
            }
            let next = entry.queue.pop_front()?;
            entry.priority_count = entry.priority_count.saturating_sub(1);
            entry.turn_active = true;
            entry.active_seq = Some(next);
            Some(next)
        })
    }

    /// Store のロックを先に取った呼び出し元で予約を消費し、その場でターンを確保する。
    pub(crate) fn begin_resume<E>(
        &self,
        id: &str,
        consume: impl FnOnce(bool) -> Result<acz_storage::ResumeResult, E>,
    ) -> Result<acz_storage::ResumeResult, E> {
        self.update(id, |entry| {
            let idle = !entry.stopped && !entry.turn_active && entry.queue.is_empty();
            let result = consume(idle)?;
            if let acz_storage::ResumeResult::Started(seq) = result {
                entry.turn_active = true;
                entry.active_seq = Some(seq);
            }
            Ok(result)
        })
    }

    pub fn finish_turn(&self, thread_id: &str) {
        self.finish_if_current(thread_id, None);
    }

    pub(crate) fn finish_if_current(&self, thread_id: &str, expected: Option<i64>) {
        self.update(thread_id, |entry| {
            if expected.is_none() || expected == entry.active_seq {
                entry.turn_active = false;
                entry.active_seq = None;
                entry.draft.clear();
            }
        });
    }

    /// スレッドを止める。処理中のターンと、処理待ちの入力を捨てる。
    pub fn stop(&self, thread_id: &str) {
        self.update(thread_id, |entry| {
            entry.stopped = true;
            entry.active_seq = None;
            entry.draft.clear();
            entry.turn_active = false;
            entry.queue.clear();
            entry.pending.clear();
            entry.priority_count = 0;
        });
    }

    /// 処理待ちの入力があり、ターンを始められるスレッド。
    pub fn ready_threads(&self) -> Vec<String> {
        let entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let mut ready: Vec<String> = entries
            .iter()
            .filter(|(_, entry)| {
                entry
                    .queue
                    .front()
                    .is_some_and(|s| !entry.pending.contains(s))
                    && !entry.turn_active
                    && !entry.stopped
            })
            .map(|(thread_id, _)| thread_id.clone())
            .collect();
        ready.sort();
        ready
    }

    /// 実行の状態を持っているスレッド。
    pub fn known_threads(&self) -> Vec<String> {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    /// 次の変化の知らせ。
    pub fn changed(&self) -> tokio::sync::futures::Notified<'_> {
        self.changed.notified()
    }

    /// 承認・問いの増減など、この表の外で起きた変化を、待っている側へ知らせる。
    pub fn touch(&self) {
        self.changed.notify_waiters();
    }

    /// 条件が成り立つまで待つ。成り立てば `true`、時間切れなら `false`。
    pub async fn wait_until(&self, timeout: Duration, condition: impl Fn() -> bool) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            // 条件を見る前に待ち受けを始めて、見たあとの変化を取りこぼさないようにする。
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if condition() {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return condition();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_takes_inputs_in_order_and_one_at_a_time() {
        let runtimes = ThreadRuntimes::default();
        assert!(runtimes.snapshot("t").is_quiescent());
        runtimes.enqueue("t", 10);
        runtimes.enqueue("t", 11);
        assert!(!runtimes.snapshot("t").is_quiescent());

        assert_eq!(runtimes.begin_turn("t"), Some(10));
        assert_eq!(runtimes.begin_turn("t"), None, "処理中は次を始めない");
        assert_eq!(runtimes.snapshot("t").activity(0), ThreadActivity::Running);
        runtimes.finish_turn("t");
        assert_eq!(runtimes.begin_turn("t"), Some(11));
        runtimes.finish_turn("t");
        assert!(runtimes.snapshot("t").is_quiescent());
        assert_eq!(runtimes.begin_turn("t"), None);
    }

    #[test]
    fn pending_delivery_cannot_revive_after_stop() {
        let rt = ThreadRuntimes::default();
        rt.enqueue("a", 1);
        assert_eq!(rt.begin_turn("a"), Some(1));
        assert!(rt.reserve("a", 2, false));
        rt.enqueue("a", 3);
        rt.finish_turn("a");
        assert!(rt.ready_threads().is_empty());
        assert_eq!(rt.begin_turn("a"), None);
        rt.resolve_delivery("a", 2, true, false);
        assert_eq!(rt.begin_turn("a"), Some(3));
        assert!(rt.reserve("a", 4, true));
        rt.stop("a");
        rt.resolve_delivery("a", 4, false, true);
        assert!(rt.snapshot("a").stopped);
        assert_eq!(rt.snapshot("a").queued, 0);
    }

    #[test]
    fn old_turn_cannot_clear_new_draft() {
        let rt = ThreadRuntimes::default();
        rt.enqueue("a", 1);
        rt.begin_turn("a");
        rt.stop("a");
        rt.enqueue("a", 2);
        rt.begin_turn("a");
        rt.with_draft("a", |d, _| d.text.push_str("next"));
        rt.finish_if_current("a", Some(1));
        assert_eq!(rt.draft("a").text, "next");
        rt.finish_turn("a");
        assert!(rt.draft("a").text.is_empty());
    }

    #[test]
    fn stopping_discards_work_until_the_next_input() {
        let runtimes = ThreadRuntimes::default();
        runtimes.enqueue("t", 1);
        runtimes.begin_turn("t");
        runtimes.enqueue("t", 2);
        runtimes.stop("t");
        let stopped = runtimes.snapshot("t");
        assert!(stopped.stopped && stopped.is_quiescent());
        assert_eq!(stopped.activity(3), ThreadActivity::Stopped);
        assert_eq!(runtimes.begin_turn("t"), None);

        runtimes.enqueue("t", 3);
        assert!(!runtimes.snapshot("t").stopped);
        assert_eq!(runtimes.begin_turn("t"), Some(3));
    }

    #[test]
    fn open_approvals_show_as_waiting() {
        let snapshot = RuntimeSnapshot {
            turn_active: true,
            ..RuntimeSnapshot::default()
        };
        assert_eq!(snapshot.activity(1), ThreadActivity::WaitingApproval);
        assert_eq!(RuntimeSnapshot::default().activity(0), ThreadActivity::Idle);
    }
}
