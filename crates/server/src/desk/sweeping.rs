//! 使わなかった添付の片付け。起動したときと、その後は1時間ごと。

use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

use acz_store::Writer;

use super::http::record_internal;
use super::talks::Users;

const EVERY: Duration = Duration::from_secs(60 * 60);

/// 片付けて、できなければ記録に残す。次の回に、もう一度行う
pub fn sweep(writer: &mut Writer) {
    if let Err(error) = writer.sweep_attachments() {
        record_internal(&format!("添付の片付け {}", error.code()));
    }
}

/// 捨てると、片付けの係が終わる
pub struct Sweeper(#[expect(dead_code, reason = "捨てたことだけを、係が見る")] Sender<()>);

impl Sweeper {
    /// 実行係を強く持つと、始め直せなくなるので、`users` を受ける
    pub fn start(users: Users) -> std::io::Result<Self> {
        let (held, stopped) = channel();
        let run = move || {
            while stopped.recv_timeout(EVERY) == Err(RecvTimeoutError::Timeout) {
                if users.ask(|runner| runner.save(sweep)).is_none() {
                    return;
                }
            }
        };
        std::thread::Builder::new()
            .name("acz-sweep".into())
            .spawn(run)?;
        Ok(Self(held))
    }
}
