//! 途中で止める試験で、決めた所に着いたプロセスを待たせる。試験のビルドだけにある。

use std::io::Write;

/// 止める所の名前を渡す環境変数
pub const STOP_AT: &str = "ACZ_STORE_TEST_STOP_AT";
/// 止まる所に着いた合図
pub const REACHED: &str = "<<reached>>";

/// `point` で止めるように頼まれていれば、合図を出し、強制終了されるまで待つ
#[expect(clippy::disallowed_methods, reason = "試験の子プロセスへの指示")]
pub fn at(point: &str) {
    if std::env::var(STOP_AT).is_ok_and(|wanted| wanted == point) {
        // 試験の道具が書きかけた行に続かないよう、先に改行する
        println!("\n{REACHED}");
        std::io::stdout().flush().unwrap();
        loop {
            std::thread::park();
        }
    }
}
