//! 送る差分の検査（docs/DETAIL.md 10章、ACZ-32、ACZ-33）。
//!
//! 送り先にまだないコミットの全部から、絶対パス、鍵、DBのファイル、会話の記録、探す語を見つけ、
//! **種類と場所だけ**を返す。見つけた値と探す語は、返す型、`Debug`、誤りの文のどれにも入らない。
//! 値を持つのは [`Finder`] だけで、その `Debug` は数だけを出す。

mod decode;
mod finder;
mod report;
mod scan;
mod show;

pub use finder::{BadWord, Finder, WordKind};
pub use report::{Finding, Kind, Name, Place, Scanned, Sent, Unscanned, Why};
pub use scan::{Limits, Push, scan};
pub use show::{ShowLimits, Shown, ShownCommit, ShownFile, ShownLine, show};
