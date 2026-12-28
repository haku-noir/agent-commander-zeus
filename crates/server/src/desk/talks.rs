//! 実行係を使う、ただ一つの口。

use std::sync::{Arc, PoisonError, RwLock, Weak};

use acz_runner::Runner;

use super::changes::Changes;
use super::http::Refused;

/// 動いている実行係。終えた後は、誰が持っていても使えない。
///
/// 終えるときは、使っている呼び出しが返るのを待つ。**会話の持ち主のスレッドと、そこから呼ばれる `Gate` と `News`
/// では使わない。** 互いに待って固まる。
#[derive(Clone)]
pub struct Talks {
    runner: Arc<RwLock<Option<Runner>>>,
    pub changes: Changes,
}

impl Talks {
    pub fn new(runner: Runner, changes: Changes) -> Self {
        let runner = Arc::new(RwLock::new(Some(runner)));
        Self { runner, changes }
    }

    /// 終えていれば `None`。
    pub fn ask<T>(&self, work: impl FnOnce(&Runner) -> T) -> Option<T> {
        let runner = self.runner.read().unwrap_or_else(PoisonError::into_inner);
        runner.as_ref().map(work)
    }

    /// 待たずに終える（[`Runner::close`]）。
    pub fn close(&self) {
        let taken = {
            let mut runner = self.runner.write().unwrap_or_else(PoisonError::into_inner);
            runner.take()
        };
        if let Some(runner) = taken {
            runner.close();
        }
    }

    pub fn users(&self) -> Users {
        Users {
            runner: Arc::downgrade(&self.runner),
            changes: self.changes.clone(),
        }
    }
}

/// [`Talks`] を持っているものが、残っているか。裏で続くpushの検査と送信、答えの途中の呼び出しが当たる。
pub struct Users {
    runner: Weak<RwLock<Option<Runner>>>,
    pub changes: Changes,
}

impl Users {
    /// [`Talks::ask`] と同じ。持ち続けずに、呼ぶ間だけ使う
    pub fn ask<T>(&self, work: impl FnOnce(&Runner) -> T) -> Option<T> {
        let runner = self.runner.upgrade()?;
        let runner = runner.read().unwrap_or_else(PoisonError::into_inner);
        runner.as_ref().map(work)
    }

    pub fn are_gone(&self) -> bool {
        self.runner.strong_count() == 0
    }
}

/// 実行係の答え。外側から、終えている、止まっている、断られた。
pub fn settled<T, E: Into<Refused>, S>(
    answer: Option<Result<Result<T, E>, S>>,
) -> Result<T, Refused> {
    match answer {
        Some(Ok(done)) => done.map_err(Into::into),
        // 行われたか分からない。同じ操作IDで、もう一度頼める
        Some(Err(_)) | None => Err(Refused::unavailable()),
    }
}
