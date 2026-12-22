//! ACZ のドメイン型。

mod enums;
pub mod handoff;
mod model;
mod usage;

pub use enums::*;
pub use model::*;
pub use usage::*;

/// UNIX エポックからのミリ秒。保存する時刻はすべてこの形にそろえる。
pub type TimestampMs = i64;

/// 現在時刻（UNIX エポックからのミリ秒）。
pub fn now_ms() -> TimestampMs {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as TimestampMs)
        .unwrap_or(0)
}
