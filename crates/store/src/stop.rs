//! 途中で止める試験で、決めた所に着いたプロセスを待たせる。試験のビルドだけにある。

use std::cell::Cell;
use std::io::Write;

/// 止める所の名前を渡す環境変数
pub const STOP_AT: &str = "ACZ_STORE_TEST_STOP_AT";
/// 止まる所に着いた合図
pub const REACHED: &str = "<<reached>>";

thread_local!(static CUT: Cell<Option<&'static str>> = const { Cell::new(None) });

/// このスレッドで次に `point` に着いたら、そこで打ち切る。プロセスを落とさずに、落ちたのと同じ所で止める。
/// `None` なら取りやめる
pub fn cut_at(point: Option<&'static str>) {
    CUT.set(point);
}

/// 打ち切った印
pub struct Cut;

/// `point` で止めるように頼まれていれば、合図を出し、強制終了されるまで待つ
#[expect(clippy::disallowed_methods, reason = "試験の子プロセスへの指示")]
pub fn at(point: &str) {
    if CUT.get() == Some(point) {
        CUT.set(None);
        std::panic::resume_unwind(Box::new(Cut));
    }
    if std::env::var(STOP_AT).is_ok_and(|wanted| wanted == point) {
        // 試験の道具が書きかけた行に続かないよう、先に改行する
        println!("\n{REACHED}");
        std::io::stdout().flush().unwrap();
        loop {
            std::thread::park();
        }
    }
}
