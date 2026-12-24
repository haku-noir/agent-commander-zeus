//! Claudeのシェルの現在地を追う。Claudeは、`cd` した場所を次のコマンドへ引き継ぐが、場所を伝えない。
//!
//! 道具の呼び出しと結果だけから追い、出力や表示名からは推し量らない。確かでなければ、あり得る場所を全部残す。
//! 規則は、そのどれで動いてもよいときだけ許す。プロセスの間だけ持つ。

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::channel;
use std::time::Duration;

use acz_provider_traits::ShellOrigin;
use acz_provider_traits::link::{Item, Permission, Shell, ToolAct};
use acz_tool_rules::{Cwds, EvalContext, FsPathResolver, ShellTransition, shell_after};

/// 移動先のフォルダを確かめるのを待つ上限。過ぎたら、移れたとも移れなかったともしない。
///
/// ふだんは数ミリ秒で終わる。短くすると、混んだPCで過ぎて、許せるはずのコマンドまで尋ねることになる。
const LOOK: Duration = Duration::from_secs(3);
/// 終わりを待つ呼び出しの数の上限。
const MOST: usize = 128;

struct Pending {
    before: Cwds,
    success: Cwds,
    command: String,
    /// ほかのシェルと重ならず、このシェルで動いた。成功したら、移った先に決めてよい。
    serial: bool,
}

pub(super) struct ShellLocation {
    ctx: EvalContext,
    current: Cwds,
    pending: HashMap<String, Pending>,
    /// シェルのほかの道具。
    other: HashSet<String>,
}

impl ShellLocation {
    /// `resumed` なら、前にどこへ移っていたか分からない。
    pub fn new(ctx: EvalContext, resumed: bool) -> Self {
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

    fn root(&self) -> Cwds {
        Cwds::start(self.ctx.worktree_root.clone())
    }

    /// 見ていないところで、移ったかもしれない。
    fn gap(&mut self) {
        self.current.mark_unknown();
        self.current.merge(self.root());
        for call in self.pending.values_mut() {
            call.serial = false;
            call.before.mark_unknown();
        }
    }

    fn overlap(&mut self) {
        for call in self.pending.values_mut() {
            call.serial = false;
        }
    }

    /// 応答が終わった。終わりを聞いていない呼び出しは、どうなったか分からない。
    pub fn answer_ended(&mut self) {
        if !self.pending.is_empty() {
            self.gap();
            self.pending.clear();
        }
    }

    pub fn heard(&mut self, item: &Item) {
        match item {
            Item::ToolCall {
                call_id,
                input,
                act,
                ..
            } => self.called(call_id, input["run_in_background"] == true, act),
            Item::ToolResult {
                call_id,
                failed,
                permission,
                ..
            } => {
                let ran = !matches!(permission, Permission::Denied | Permission::Unanswered);
                if let Some(call) = self.pending.remove(call_id) {
                    if call.serial && ran && *failed == Some(false) {
                        self.current = call.success;
                    }
                } else if !self.other.remove(call_id) {
                    self.gap();
                }
            }
            _ => {}
        }
    }

    fn called(&mut self, id: &str, background: bool, act: &ToolAct) {
        if self.pending.len() + self.other.len() >= MOST {
            self.gap();
            self.pending.clear();
            self.other.clear();
        }
        // 番号がないか、二度目なら、結果と結び付けられない
        if id.is_empty() || self.pending.remove(id).is_some() || self.other.remove(id) {
            self.gap();
        }
        let ToolAct::Shell {
            command,
            shell,
            cwd,
        } = act
        else {
            match act {
                ToolAct::Unknown => self.gap(),
                _ => drop(self.other.insert(id.into())),
            }
            return;
        };
        let aside = background || *shell != Shell::Posix || *cwd == ShellOrigin::Unknown;
        let serial = !aside && self.pending.is_empty() && !id.is_empty();
        self.overlap();
        let mut before = self.current.clone();
        if aside {
            before.merge(self.root());
        }
        let after = look(&self.ctx, &before, command);
        self.current = after.pending;
        let call = Pending {
            before,
            success: after.success,
            command: command.clone(),
            serial,
        };
        self.pending.insert(id.into(), call);
    }

    /// 問い合わせの来たコマンドが、始まる場所。
    pub fn origin(&mut self, id: &str, command: &str) -> Cwds {
        if let Some(call) = self.pending.get(id)
            && call.command == command
        {
            return call.before.clone();
        }
        // どの呼び出しのことか分からない。終わっていない、どの呼び出しの前でもあり得る
        let mut origin = self.current.clone();
        for call in self.pending.values_mut() {
            origin.merge(call.before.clone());
            call.serial = false;
        }
        if !self.pending.values().any(|call| call.command == command) {
            self.gap();
            origin.merge(self.current.clone());
            self.current = ShellTransition::unconfirmed(&self.ctx, &origin, command).pending;
        }
        origin
    }
}

/// 移った先を、フォルダの実在とリンクも見て求める。応答のない場所で、会話を待たせない。
fn look(ctx: &EvalContext, before: &Cwds, command: &str) -> ShellTransition {
    let (tell, told) = channel();
    let (ours, from, words) = (ctx.clone(), before.clone(), command.to_owned());
    let looking = move || {
        let _ = tell.send(shell_after(&ours, &from, &words, &FsPathResolver));
    };
    let made = std::thread::Builder::new()
        .name("acz-shell".into())
        .spawn(looking);
    match made.ok().and_then(|_| told.recv_timeout(LOOK).ok()) {
        Some(after) => after,
        None => ShellTransition::unconfirmed(ctx, before, command),
    }
}
