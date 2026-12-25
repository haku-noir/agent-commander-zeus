//! 秘密を消すときに、メモリに持っているものを書き出す（`Runner::redact`）。
//!
//! 保存していないものは、DBを探しても見つからず、消した後に保存されて戻る。頼みは受け箱に並ぶので、それより前に
//! 届いた合図は、すべて扱い終えている。

use super::*;

/// 書き出した後の様子。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Told {
    /// 鍵の途中に見えるので、まだ持っているものがある。
    pub held: bool,
    /// 応答している。この後も、同じ文字列を書くことがある。
    pub answering: bool,
}

impl Owner {
    pub(super) fn on_pour(&mut self, erased: bool) -> Result<Told, End> {
        let poured = self.pending.pour(&self.env);
        if let Some((turn, records, shown)) = poured.records {
            self.show(turn, shown);
            self.record(turn, &records)?;
        }
        if erased && let Some(prep) = &mut self.prep {
            // 消す前に読んだ文章を、送るときに保存させない。別のスレッドが動いているので、戻ってから捨てる
            prep.stale = true;
        }
        let running = |live: &Live| !live.running.is_empty();
        Ok(Told {
            held: poured.held,
            answering: self.now.is_some() || self.live.as_ref().is_some_and(running),
        })
    }

    /// 消す前に読んだ準備なら、DBの準備中も外す。止める理由は付けないので、探す係が、すぐ作り直す。
    pub(super) fn drop_stale(&mut self) -> Result<bool, End> {
        let Some(prep) = self.prep.as_ref().filter(|prep| prep.stale) else {
            return Ok(false);
        };
        let prep = prep.id;
        // 先に外れていれば、断られるだけ
        self.op(|_| Op::AbandonPrep { prep, hold: None }, &With::default())?;
        Ok(true)
    }
}
