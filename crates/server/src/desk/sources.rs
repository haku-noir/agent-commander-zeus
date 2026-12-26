//! WMHとKBPから、渡す材料を読む口（8章）。ここは約束だけで、本物の `wmh` と `kbp` の呼び出しは、つなぐ側が作る。
//!
//! ## 作る側の約束
//!
//! - **`until` までに必ず返す。** 一回の準備で、WMHとKBPを合わせて2秒まで（[`LIMIT`]）。ACZは二つを同時に呼び、両方が
//!   返るのを待つので、過ぎても返さないと、送るのがその分だけ遅れる。過ぎそうなら、呼び出しを打ち切って [`Unread`]。
//! - **読めないことを、「ない」と返さない**（ACZ-20）。つないでいないか、会話に結び付いたTaskがなければ `None`、つないで
//!   いるのに読めなければ `Some(Err(…))`。`None` なら、その節は出ない。
//! - **値（`value`）は、相手が返したものをそのまま入れる。** 返さなければ、空のまま渡す。空の値は、どこにも送れないもの
//!   として扱われる（ACZ-23）。送ってよいかの判断と、題を隠すか（ACZ-47）は、ACZの側で行うので、選り分けなくてよい。
//! - 読む相手は、必ず `ai:<provider>` と名乗る。
//! - DBは読むだけにする。渡したものの記録は、送る保存（T3）と同じ確定で、ACZが行う。
//!
//! ## ACZの側の扱い
//!
//! | 読めなかったもの | 扱い |
//! |---|---|
//! | 依頼を受けた最初のTurnの、Task | 送らない。「必要な材料を取得できない」で止め、30秒、60秒、120秒と間を空けて試す |
//! | 続きのTurnの、Task | 前に渡したもの（[`Unread::last`]）を、「今は確かめられない」と添えて渡す。それもなければ、読めなかったとだけ書く |
//! | 知識 | 読めなかったとだけ書いて、送る |

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use acz_rules::{Knowledge, Task, ThreadId, Wants};
use acz_store::{Checked, Ulid};

/// 一回の準備で、WMHとKBPを待つ上限。二つを合わせた時間。
pub const LIMIT: Duration = Duration::from_secs(2);

/// 何を読むか。
#[derive(Clone, Copy, Debug)]
pub struct Ask<'a> {
    pub thread: ThreadId,
    /// 渡す相手。
    pub provider: &'a str,
    /// [`Wants::Changed`] なら、`session` に渡した後に変わったものだけ。変わっていなければ `None`。渡したものは、
    /// `given_items` の `section`（`task`、`knowledge`）と `ref` で分かる。[`Wants::Nothing`] では呼ばない。
    pub wants: Wants,
    /// 続けるSession。新しく始めるなら `None`
    pub session: Option<Ulid>,
    pub until: Instant,
    /// Taskの文。知識を探す手がかりにする。[`Sources::read`] が入れる
    pub task: Option<&'a Later>,
}

/// 同時に読んでいるTaskの文。読み終えるまで待てる。
#[derive(Debug, Default)]
pub struct Later {
    words: Mutex<Option<Option<Task>>>,
    told: Condvar,
}

impl Later {
    fn tell(&self, task: Option<Task>) {
        *self.words.lock().unwrap_or_else(PoisonError::into_inner) = Some(task);
        self.told.notify_all();
    }

    /// Taskがないか、読めないか、`until` までに読み終わらなければ `None`。
    pub fn wait(&self, until: Instant) -> Option<Task> {
        let mut words = self.words.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match &*words {
                Some(task) => return task.clone(),
                None if left.is_zero() => return None,
                None => {}
            }
            let waited = self.told.wait_timeout(words, left);
            words = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// 読んだものと、その値。
#[derive(Clone, Debug)]
pub struct Read<T> {
    pub what: T,
    pub value: Checked,
}

/// 読めなかった。
#[derive(Clone, Debug)]
pub struct Unread<T> {
    /// 利用者とエージェントに見せる。鍵や、ほかの会話のことを入れない。
    pub why: String,
    /// 前に渡したもの。覚えていなければ `None`。
    pub last: Option<Box<Read<T>>>,
}

/// 当てはまる知識。
#[derive(Clone, Debug, Default)]
pub struct Found {
    /// [`Knowledge::closes`] は、ACZが値から決めるので、空でよい。
    pub all: Vec<Read<Knowledge>>,
    /// ここに入れなかった、ほかの該当件数。
    pub more: usize,
}

pub trait Source: Send + Sync {
    /// 会話のTask。
    fn task(&self, _: &Ask<'_>) -> Option<Result<Read<Task>, Unread<Task>>> {
        None
    }

    /// 今の仕事に当てはまる知識。わけは、読めなかったとき。
    fn knowledge(&self, _: &Ask<'_>) -> Option<Result<Found, String>> {
        None
    }
}

/// 何もつないでいない。
struct Nothing;

impl Source for Nothing {}

/// つないだ口。
#[derive(Clone)]
pub struct Sources(Arc<dyn Source>);

impl Sources {
    pub fn new(source: impl Source + 'static) -> Self {
        Self(Arc::new(source))
    }

    /// 二つを同時に読む。`knowledge` が偽なら、知識は読まない（Profileの設定）。
    pub fn read(&self, ask: &Ask<'_>, knowledge: bool) -> Both {
        if ask.wants == Wants::Nothing {
            return Both::default();
        }
        let later = Later::default();
        let ask = &Ask {
            task: Some(&later),
            ..*ask
        };
        std::thread::scope(|both| {
            let known = both.spawn(|| match knowledge {
                true => self.0.knowledge(ask),
                false => None,
            });
            let task = catch_unwind(AssertUnwindSafe(|| self.0.task(ask)));
            let task = task.unwrap_or_else(|_| {
                let why = "読む間に、異常に終わった".into();
                Some(Err(Unread { why, last: None }))
            });
            later.tell(match &task {
                Some(Ok(read)) => Some(read.what.clone()),
                _ => None,
            });
            let known = known.join();
            let known = known.unwrap_or_else(|_| Some(Err("読む間に、異常に終わった".into())));
            Both { task, known }
        })
    }
}

impl Default for Sources {
    fn default() -> Self {
        Self::new(Nothing)
    }
}

impl fmt::Debug for Sources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sources")
    }
}

/// 読んだ結果。
#[derive(Default)]
pub struct Both {
    pub task: Option<Result<Read<Task>, Unread<Task>>>,
    pub known: Option<Result<Found, String>>,
}
