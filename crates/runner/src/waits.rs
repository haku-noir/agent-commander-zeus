use std::time::Duration;

use acz_store::Settings;

/// 待つ時間。
#[derive(Debug, Clone, Copy)]
pub struct Waits {
    /// 始めてよい会話を探し直し、固まった会話がないかを見る間隔。
    pub rescan: Duration,
    /// ためた出力を保存するまで。落ちると、この間の文章が欠ける。
    pub flush: Duration,
    /// 止めたプロセスの終わりを待つ上限。過ぎたら、番号と開始時刻で確かめて止める。
    pub exit: Duration,
    /// 停止を求めてから、応答が終わるのを待つ上限。過ぎたら、CLIごと止める。接続も自分で止めるので、その備え。
    /// 接続の上限（[`Connector::interrupt_limit`]）より長くする。
    ///
    /// [`Connector::interrupt_limit`]: acz_provider_traits::link::Connector::interrupt_limit
    pub stop: Duration,
    /// 準備の上限。文章の組み立てと、CLIを開くことの、それぞれに使う。
    pub prepare: Duration,
    /// 応答が終わってから、CLIを閉じるまでの最短。開き方が変わったときも待つ。早いと、最後の発言をCLIが保存して
    /// いないことがある。
    pub keep: Duration,
    /// 使わないCLIを閉じるまで。
    pub unused: Duration,
    /// 中に残っているか分からないCLIを、使わないまま閉じるまで。
    pub vague: Duration,
    /// 秘密を消すときに、会話の持ち主が、メモリの分を書き出すのを待つ上限。
    pub pour: Duration,
}

/// 範囲は、設定を読むときに確かめてある。
impl From<&Settings> for Waits {
    fn from(settings: &Settings) -> Self {
        let process = &settings.process;
        Self {
            rescan: settings.intervals.rescan,
            flush: process.save_output,
            exit: process.exit_limit,
            stop: process.stop_limit,
            prepare: process.prepare_limit,
            keep: process.keep_after_answer,
            unused: process.close_unused,
            vague: process.close_unknown,
            pour: Duration::from_secs(10),
        }
    }
}

impl Default for Waits {
    fn default() -> Self {
        Self::from(&Settings::default())
    }
}
