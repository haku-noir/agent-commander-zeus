//! 実行係。待ちのTurnを一つずつプロバイダへ送り、合図を規則（`acz-rules`）に渡して、答えを保存する
//! （docs/DETAIL.md 4章）。HTTPには依存しない。
//!
//! 会話ごとに一つのスレッド（持ち主）が、送信、合図、許可の答えを、届いた順に一つずつ扱う。始めてよい会話は、
//! 別の一つのスレッド（探す係）が、毎回DBから探す。守っている順番とそのわけは `README.md` に示す。

mod db;
mod erase;
mod gate;
mod limits;
mod linked;
mod news;
mod orders;
mod owner;
mod quota;
mod records;
mod runner;
mod scene;
mod shared;
mod waits;

pub use erase::{Cleared, Memory};
pub use gate::{AskAlways, Gate, Heard, Ruling, Starts};
pub use linked::{Kept, LinkState, Linked};
pub use news::News;
pub use orders::{NotClosed, NotSteered, Request, Steered};
pub use quota::Told;
pub use runner::{Answered, Parts, Runner, StartError, Stopped};
pub use scene::{
    OpenAs, Opening, PrepareError, Ready, Remind, Reminder, Scene, ToPrepare, plain_text,
};
pub use waits::Waits;
