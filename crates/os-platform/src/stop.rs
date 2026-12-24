//! 止めるよう求められたのを、受ける口。

use crate::imp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopRequest {
    /// 利用者が、端末で止めるよう求めた。片付けを待てる。
    Asked,
    /// 端末が閉じられたか、PCが終わろうとしている。数秒で、OSがプロセスを止める。
    Ending,
}

/// 求められるたびに `tell` を呼ぶ。別のスレッドで呼ぶので、待たずに返す。プロセスで一度だけ使える。
///
/// これを呼ぶまでは、求められると、OSがすぐにプロセスを止める。
pub fn on_stop_request(tell: impl Fn(StopRequest) + Send + Sync + 'static) -> std::io::Result<()> {
    imp::on_stop_request(Box::new(tell))
}
