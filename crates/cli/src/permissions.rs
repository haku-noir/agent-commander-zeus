use acz_core_domain::ThreadRole;

use crate::AgentCommand;

/// 役割がそのコマンドを使えないこと。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("役割 {role} は {command} を使えません")]
pub struct Forbidden {
    pub role: ThreadRole,
    pub command: &'static str,
}

/// 役割がコマンドを使えるかを決める。サーバーが、トークンに結び付いた役割で呼ぶ。
///
/// - 自分のスレッドに対する操作（`ask`、`read`）は、どの役割でも使える。
/// - ほかのスレッドを起動・操作するコマンドは、統括（`coordinator`）だけが使える。
/// - ピアとの直接のやり取り（`peers`、`message`）は、統括と作業（`worker`）が使える。
///   どのスレッドとやり取りできるかは、サーバーがスレッドの間柄で決める。
pub fn authorize(role: ThreadRole, command: AgentCommand) -> Result<(), Forbidden> {
    let allowed = match command {
        AgentCommand::Ask | AgentCommand::Read => true,
        AgentCommand::Notify
        | AgentCommand::Spawn
        | AgentCommand::Send
        | AgentCommand::Status
        | AgentCommand::Wait
        | AgentCommand::Stop => role == ThreadRole::Coordinator,
        AgentCommand::Peers | AgentCommand::Message => {
            matches!(role, ThreadRole::Coordinator | ThreadRole::Worker)
        }
    };
    if allowed {
        Ok(())
    } else {
        Err(Forbidden {
            role,
            command: command.as_str(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_commands_are_for_coordinators_and_workers() {
        for command in [AgentCommand::Peers, AgentCommand::Message] {
            assert!(authorize(ThreadRole::Coordinator, command).is_ok());
            assert!(authorize(ThreadRole::Worker, command).is_ok());
            assert!(authorize(ThreadRole::Free, command).is_err());
            assert!(authorize(ThreadRole::Reviewer, command).is_err());
        }
    }

    #[test]
    fn every_role_can_use_the_commands_for_its_own_thread() {
        for role in ThreadRole::ALL {
            for command in [AgentCommand::Ask, AgentCommand::Read] {
                assert!(authorize(*role, command).is_ok(), "{role} {command:?}");
            }
        }
    }

    #[test]
    fn only_the_coordinator_can_drive_other_threads() {
        for command in [
            AgentCommand::Notify,
            AgentCommand::Spawn,
            AgentCommand::Send,
            AgentCommand::Status,
            AgentCommand::Wait,
            AgentCommand::Stop,
        ] {
            assert!(authorize(ThreadRole::Coordinator, command).is_ok());
            for role in [ThreadRole::Worker, ThreadRole::Reviewer, ThreadRole::Free] {
                let err = authorize(role, command).unwrap_err();
                assert_eq!(err.role, role);
                assert_eq!(err.command, command.as_str());
            }
        }
    }
}
