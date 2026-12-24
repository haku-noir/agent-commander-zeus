use tokio::signal::windows::{
    CtrlBreak, CtrlC, CtrlClose, CtrlLogoff, CtrlShutdown, ctrl_break, ctrl_c, ctrl_close,
    ctrl_logoff, ctrl_shutdown,
};

use crate::StopRequest;

pub(crate) struct StopRequests {
    c: CtrlC,
    // Ctrl-Cが効かない形で起動されていても、これは届く
    pause: CtrlBreak,
    close: CtrlClose,
    logoff: CtrlLogoff,
    shutdown: CtrlShutdown,
}

impl StopRequests {
    pub(crate) fn listen() -> std::io::Result<Self> {
        Ok(Self {
            c: ctrl_c()?,
            pause: ctrl_break()?,
            close: ctrl_close()?,
            logoff: ctrl_logoff()?,
            shutdown: ctrl_shutdown()?,
        })
    }

    pub(crate) async fn next(&mut self) -> StopRequest {
        tokio::select! {
            _ = self.c.recv() => StopRequest::Asked,
            _ = self.pause.recv() => StopRequest::Asked,
            _ = self.close.recv() => StopRequest::Ending,
            _ = self.logoff.recv() => StopRequest::Ending,
            _ = self.shutdown.recv() => StopRequest::Ending,
        }
    }
}
