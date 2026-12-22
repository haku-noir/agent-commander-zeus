use crate::{PlatformError, imp};

/// プロセスと、その子孫をまとめて終了させる。
///
/// エージェントの CLI は子プロセスを作るので、親だけを止めても残る。
/// Windows ではプロセスツリー、Unix ではプロセスグループを対象にする。
/// Unix では、起動する側が子を独立したプロセスグループにしておくこと。
pub fn kill_process_tree(pid: u32) -> Result<(), PlatformError> {
    imp::kill_process_tree(pid)
}
