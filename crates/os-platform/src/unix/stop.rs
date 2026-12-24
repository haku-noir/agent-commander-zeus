use tokio::runtime::Builder;
use tokio::signal::unix::{SignalKind, signal};

use crate::StopRequest;

type Tell = Box<dyn Fn(StopRequest) + Send + Sync>;

pub(crate) fn on_stop_request(tell: Tell) -> std::io::Result<()> {
    let runtime = Builder::new_current_thread().enable_all().build()?;
    let inside = runtime.enter();
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hang_up = signal(SignalKind::hangup())?;
    drop(inside);
    let wait = move || {
        runtime.block_on(async move {
            loop {
                tell(tokio::select! {
                    _ = interrupt.recv() => StopRequest::Asked,
                    _ = terminate.recv() => StopRequest::Asked,
                    _ = hang_up.recv() => StopRequest::Ending,
                });
            }
        })
    };
    let made = std::thread::Builder::new().name("acz-stop".into());
    made.spawn(wait).map(|_| ())
}
