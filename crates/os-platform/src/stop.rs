//! 止めるよう求められるのを待つ口。

use crate::imp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopRequest {
    /// 利用者が、端末で止めるよう求めた。片付けを待てる。
    Asked,
    /// 端末が閉じられたか、PCが終わろうとしている。数秒で、OSがプロセスを止める。
    Ending,
}

/// 作った後の求めは、受け取るまで残る。作る前は、OSがすぐにプロセスを止める。
pub struct StopRequests(imp::StopRequests);

impl StopRequests {
    /// Tokioの中で呼ぶ。
    pub fn listen() -> std::io::Result<Self> {
        imp::StopRequests::listen().map(Self)
    }

    pub async fn next(&mut self) -> StopRequest {
        self.0.next().await
    }
}
