use std::time::Duration;

/// 待つ時間。
#[derive(Debug, Clone, Copy)]
pub struct Waits {
    /// 始めてよい会話を探し直し、固まった会話がないかを見る間隔。
    pub rescan: Duration,
    /// ためた出力を保存するまで。落ちると、この間の文章が欠ける。
    pub flush: Duration,
    /// 止めたプロセスの終わりを待つ上限。過ぎたら、番号と開始時刻で確かめて止める。
    pub exit: Duration,
    /// 準備の上限。文章の組み立てと、CLIを開くことの、それぞれに使う。
    pub prepare: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            rescan: Duration::from_secs(5),
            flush: Duration::from_secs(1),
            exit: Duration::from_secs(30),
            prepare: Duration::from_secs(5 * 60),
        }
    }
}
