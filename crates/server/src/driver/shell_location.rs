//! 呼び出し ID と起点はセッション内だけで保持する。
use crate::providers::ActiveSession;
use acz_provider_traits::NormalizedStreamEvent as Event;
use acz_tool_rules::{Cwds, EvalContext, FsPathResolver, ShellTransition, shell_after};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

struct Pending {
    before: Cwds,
    success: Cwds,
    command: String,
    serial: bool,
}

pub(crate) struct ShellLocation {
    pub(super) ctx: EvalContext,
    current: Cwds,
    pending: HashMap<String, Pending>,
    other: HashSet<String>,
}

struct Probe<'a> {
    call_id: &'a str,
    command: &'a str,
    ctx: EvalContext,
    before: Cwds,
    serial: bool,
}

impl ActiveSession {
    // 呼び出しの順序は events の受信側が保証する。ファイルの確認中は
    // セッションの現在地をロックせず、遅い場合は失敗経路を残す。
    pub(super) async fn observe_shell(&self, event: &mut Event) {
        let location = || self.shell.lock().unwrap_or_else(|p| p.into_inner());
        let Some(Probe {
            call_id,
            command,
            ctx,
            before,
            serial,
        }) = location().observe(event)
        else {
            return;
        };
        let probe = {
            let (ctx, before, command) = (ctx.clone(), before.clone(), command.to_owned());
            tokio::task::spawn_blocking(move || {
                shell_after(&ctx, &before, &command, &FsPathResolver)
            })
        };
        let transition = match tokio::time::timeout(Duration::from_millis(250), probe).await {
            Ok(Ok(result)) => result,
            _ => ShellTransition::unconfirmed(&ctx, &before, command),
        };
        let mut state = location();
        state.current = transition.pending;
        state.pending.insert(
            call_id.to_owned(),
            Pending {
                before,
                success: transition.success,
                command: command.to_owned(),
                serial,
            },
        );
    }
}

impl ShellLocation {
    pub(super) fn new(ctx: EvalContext, resumed: bool) -> Self {
        let mut current = Cwds::start(ctx.worktree_root.clone());
        if resumed {
            current.mark_unknown();
        }
        Self {
            ctx,
            current,
            pending: HashMap::new(),
            other: HashSet::new(),
        }
    }

    pub(super) fn root(&self) -> Cwds {
        Cwds::start(self.ctx.worktree_root.clone())
    }

    fn gap(&mut self) {
        self.current.mark_unknown();
        self.current.merge(self.root());
        for call in self.pending.values_mut() {
            call.serial = false;
            call.before.mark_unknown();
        }
    }

    pub(super) fn retain_alternatives(&mut self, id: Option<&str>) {
        for (key, call) in &mut self.pending {
            if id.is_none_or(|id| id == key) {
                call.serial = false;
            }
        }
    }

    fn observe<'a>(&mut self, event: &'a mut Event) -> Option<Probe<'a>> {
        match event {
            Event::StreamGap => self.gap(),
            Event::ToolCall { call_id, shell, .. } => {
                if self.pending.len() + self.other.len() >= 128 {
                    self.gap();
                    self.pending.clear();
                    self.other.clear();
                }
                if call_id.is_empty()
                    || self.pending.remove(call_id).is_some()
                    || self.other.remove(call_id)
                {
                    self.gap();
                }
                let Some(shell) = shell else {
                    self.other.insert(call_id.clone());
                    return None;
                };
                let Some(command) = &shell.command else {
                    self.gap();
                    return None;
                };
                let serial = !shell.uncertain && self.pending.is_empty() && !call_id.is_empty();
                self.retain_alternatives(None);
                let mut before = self.current.clone();
                if shell.uncertain {
                    before.merge(self.root());
                }
                return Some(Probe {
                    call_id,
                    command,
                    ctx: self.ctx.clone(),
                    before,
                    serial,
                });
            }
            Event::ToolResult {
                call_id, is_error, ..
            } => {
                if let Some(call) = self.pending.remove(call_id) {
                    if call.serial && *is_error == Some(false) {
                        self.current = call.success;
                    }
                } else if self.other.remove(call_id) {
                    is_error.get_or_insert(false);
                } else {
                    self.gap();
                }
            }
            Event::TurnCompleted { .. } if !self.pending.is_empty() => {
                self.gap();
                self.pending.clear();
            }
            _ => {}
        }
        None
    }

    pub(super) fn origin(&mut self, id: Option<&str>, command: &str) -> Cwds {
        if let Some(call) = id
            .filter(|id| !id.is_empty())
            .and_then(|key| self.pending.get(key))
            && call.command == command
        {
            return call.before.clone();
        }
        // 対応が取れない場合は、未完了のどの呼び出しより前でもあり得る。
        let mut origin = self.current.clone();
        for call in self.pending.values_mut() {
            origin.merge(call.before.clone());
            call.serial = false;
        }
        if !self.pending.values().any(|c| c.command == command) {
            self.gap();
            origin.merge(self.current.clone());
            self.current = ShellTransition::unconfirmed(&self.ctx, &origin, command).pending;
        }
        origin
    }
}
