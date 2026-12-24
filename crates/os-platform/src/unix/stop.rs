use tokio::signal::unix::{Signal, SignalKind, signal};

use crate::StopRequest;

pub(crate) struct StopRequests {
    interrupt: Signal,
    terminate: Signal,
    hang_up: Signal,
}

impl StopRequests {
    pub(crate) fn listen() -> std::io::Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
            hang_up: signal(SignalKind::hangup())?,
        })
    }

    pub(crate) async fn next(&mut self) -> StopRequest {
        tokio::select! {
            _ = self.interrupt.recv() => StopRequest::Asked,
            _ = self.terminate.recv() => StopRequest::Asked,
            _ = self.hang_up.recv() => StopRequest::Ending,
        }
    }
}
