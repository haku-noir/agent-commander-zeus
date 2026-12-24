//! 道具の呼び出しを、拒否、必ず確認、承認モードに従う、に分ける（docs/DETAIL.md 10章）。

use acz_provider_traits::ShellOrigin;
use acz_provider_traits::link::{Shell, ToolAct};

use crate::{
    ApprovalMode, Cwds, Decision, Dialect, EvalContext, FileOp, RuleHit, RuleOverrides,
    ToolRequest, ToolRuleEngine, Verdict, ask, rule, verdict_under,
};

/// 利用者に尋ねることの種類。画面の分け方に使う。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskKind {
    /// 実行の許可。
    Run,
    /// 道具の分類。
    Tool,
    /// 公開か課金。
    External,
}

/// 利用者が決めた、MCPの道具の分類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpClass {
    /// 読むだけ。
    Read,
    /// 外へ書くか、課金がある。
    External,
}

/// 判断に使う事実。
pub struct Facts<'a> {
    pub ctx: &'a EvalContext,
    pub overrides: &'a RuleOverrides,
    /// シェルの現在地。追っていなければ `None`。プロバイダが場所を伝えたら、そちらを使う。
    pub cwd: Option<&'a Cwds>,
    /// 道具の分類。[`mcp_key`] の値で引く。まだ決めていなければ `None`。
    pub mcp: &'a dyn Fn(&str) -> Option<McpClass>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Judged {
    /// どのモードでも拒否する。
    Deny { reasons: Vec<String> },
    /// どのモードでも確認する。
    Always { kind: AskKind, reasons: Vec<String> },
    /// 承認モードに従う。
    ByMode(Decision),
}

impl Judged {
    /// 承認モードを当てはめた結論。
    pub fn under(&self, mode: ApprovalMode) -> Verdict {
        match self {
            Judged::Deny { .. } => Verdict::Deny,
            Judged::Always { .. } => Verdict::RequireApproval,
            Judged::ByMode(decision) => verdict_under(mode, std::slice::from_ref(decision)),
        }
    }

    fn always(kind: AskKind, reason: &str) -> Self {
        Judged::Always {
            kind,
            reasons: vec![reason.into()],
        }
    }

    fn of(decision: Decision) -> Self {
        let reasons = |pick: &dyn Fn(&RuleHit) -> bool| {
            let hits = decision.hits.iter().filter(|h| pick(h));
            hits.map(|h| h.detail.clone()).collect::<Vec<_>>()
        };
        if decision.verdict == Verdict::Deny {
            return Judged::Deny {
                reasons: reasons(&|h| h.verdict == Verdict::Deny),
            };
        }
        let mut always = decision.hits.iter().filter(|h| h.always).peekable();
        if always.peek().is_none() {
            return Judged::ByMode(decision);
        }
        let external = always.any(|h| {
            matches!(
                h.rule,
                rule::GIT_PUSH
                    | rule::GIT_PUSH_UNSCANNED
                    | rule::PACKAGE_PUBLISH
                    | rule::CLOUD_CLI
                    | rule::NETWORK_SEND
                    | rule::REMOTE_ACCESS
            )
        });
        Judged::Always {
            kind: if external {
                AskKind::External
            } else {
                AskKind::Run
            },
            reasons: reasons(&|h| h.always),
        }
    }
}

/// 道具の分類を覚える鍵。名前に区切りが入っていても、別の道具と重ならない。
pub fn mcp_key(server: &str, tool: &str) -> String {
    let server = server.replace('%', "%25").replace('/', "%2F");
    format!("{server}/{tool}")
}

/// 一つの問い合わせを判断する。読み取れないものは、許してよいことにしない。
pub fn judge(facts: &Facts<'_>, act: &ToolAct) -> Judged {
    let file = |op, path: &String| {
        let request = ToolRequest::File {
            op,
            path: path.clone(),
        };
        Judged::of(engine(facts).evaluate(facts.ctx, &request))
    };
    match act {
        ToolAct::Shell {
            command,
            shell,
            cwd,
        } => Judged::of(self::shell(facts, command, *shell, cwd)),
        ToolAct::Read { path } => file(FileOp::Read, path),
        ToolAct::Search { path } => file(FileOp::Search, path),
        ToolAct::Write { path } => file(FileOp::Write, path),
        ToolAct::Delete { path } => file(FileOp::Delete, path),
        ToolAct::Mcp { server, tool } => match (facts.mcp)(&mcp_key(server, tool)) {
            Some(McpClass::Read) => Judged::ByMode(Decision::from_hits(Vec::new())),
            Some(McpClass::External) => {
                Judged::always(AskKind::External, "外へ書くか課金があると決めた道具を使う")
            }
            None => Judged::always(AskKind::Tool, "まだ分類していない道具を使う"),
        },
        // 規則が許したことにはしない。URLや検索の語に、内容を載せて送れる。
        ToolAct::Web { .. } => {
            let read = ask(
                rule::WEB_READ,
                "外から読む（URLか検索の語が、外へ送られる）",
            );
            Judged::ByMode(Decision::from_hits(vec![read]))
        }
        ToolAct::Inner { .. } => Judged::ByMode(Decision::from_hits(Vec::new())),
        ToolAct::Many(acts) if !acts.is_empty() => {
            let judged = acts.iter().map(|act| judge(facts, act));
            judged.reduce(stricter).unwrap_or_else(unreadable)
        }
        ToolAct::Many(_) | ToolAct::Unknown => unreadable(),
    }
}

fn unreadable() -> Judged {
    Judged::always(AskKind::Run, "道具の中身を読み取れない")
}

fn engine(facts: &Facts<'_>) -> ToolRuleEngine {
    ToolRuleEngine::default().with_overrides(facts.overrides.clone())
}

fn shell(facts: &Facts<'_>, command: &str, shell: Shell, from: &ShellOrigin) -> Decision {
    let engine = engine(facts);
    let ctx = facts.overrides.apply_to_context(facts.ctx);
    let start = || Cwds::start(ctx.worktree_root.clone());
    let cwd = match (from, facts.cwd) {
        (ShellOrigin::Directory(path), _) => Cwds::from_directory(&ctx, path),
        (_, Some(tracked)) => tracked.clone(),
        (ShellOrigin::Session, None) => start(),
        (ShellOrigin::Unknown | ShellOrigin::Tracked { .. }, None) => {
            let mut cwd = start();
            cwd.mark_unknown();
            cwd
        }
    };
    let dialect = match shell {
        Shell::Posix => Dialect::Posix,
        Shell::PowerShell => Dialect::PowerShell,
        Shell::Cmd => Dialect::Cmd,
        Shell::Unstated => Dialect::Unstated,
    };
    engine.shell(&ctx, command, Some(&cwd), dialect)
}

/// 二つを合わせた、厳しい方。
fn stricter(a: Judged, b: Judged) -> Judged {
    use Judged::{Always, ByMode, Deny};
    match (a, b) {
        (Deny { reasons: mut a }, Deny { reasons: b }) => {
            a.extend(b);
            Deny { reasons: a }
        }
        (deny @ Deny { .. }, _) | (_, deny @ Deny { .. }) => deny,
        (
            Always {
                kind: first,
                reasons: mut a,
            },
            Always {
                kind: second,
                reasons: b,
            },
        ) => {
            a.extend(b);
            let kind = match (first, second) {
                (AskKind::External, _) | (_, AskKind::External) => AskKind::External,
                (AskKind::Tool, _) | (_, AskKind::Tool) => AskKind::Tool,
                _ => AskKind::Run,
            };
            Always { kind, reasons: a }
        }
        (always @ Always { .. }, _) | (_, always @ Always { .. }) => always,
        (ByMode(mut a), ByMode(b)) => {
            a.hits.extend(b.hits);
            ByMode(Decision::from_hits(a.hits))
        }
    }
}
