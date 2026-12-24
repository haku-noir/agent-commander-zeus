use std::io::Error;
use std::sync::OnceLock;
use std::time::Duration;

use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};

use crate::StopRequest;

type Tell = Box<dyn Fn(StopRequest) + Send + Sync>;

static TELL: OnceLock<Tell> = OnceLock::new();

/// OSが、求められるたびに新しいスレッドで呼ぶ。
unsafe extern "system" fn heard(kind: u32) -> i32 {
    let Some(tell) = TELL.get() else { return 0 };
    match kind {
        // Ctrl-Cが効かない形で起動されていても、Ctrl-Breakは届く
        CTRL_C_EVENT | CTRL_BREAK_EVENT => {
            tell(StopRequest::Asked);
            1
        }
        // 端末を閉じた、サインアウト、PCを終える。返ると、OSがすぐにプロセスを止める
        _ => {
            tell(StopRequest::Ending);
            loop {
                std::thread::sleep(Duration::from_secs(60));
            }
        }
    }
}

pub(crate) fn on_stop_request(tell: Tell) -> std::io::Result<()> {
    let again = |_| Error::other("止める求めは、もう受けている");
    TELL.set(tell).map_err(again)?;
    // SAFETY: 渡すのは、プロセスが終わるまである関数。
    match unsafe { SetConsoleCtrlHandler(Some(heard), 1) } {
        0 => Err(Error::last_os_error()),
        _ => Ok(()),
    }
}
