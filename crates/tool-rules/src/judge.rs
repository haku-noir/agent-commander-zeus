//! 道具の呼び出しを、拒否、必ず確認、承認モードに従う、に分ける（docs/DETAIL.md 10章）。

use std::path::PathBuf;

use acz_provider_traits::ShellOrigin;
use acz_provider_traits::link::{Ask, Shell, ToolAct};
use acz_rules::OriginRefusal;

use crate::{
    ApprovalMode, Cwds, Decision, Dialect, EvalContext, FileOp, RuleHit, RuleOverrides,
    ToolRequest, ToolRuleEngine, Verdict, ask, products, rule, verdict_under,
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
    /// 代理の記録の発端のTurnに、利用者の発言があるか。`acz_rules::proxy_origin` で決める。
    pub origin: &'a dyn Fn(Origin<'_>) -> Result<(), OriginRefusal>,
}

/// 代理の記録の発端。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin<'a> {
    /// 指定がない。問い合わせているTurn。
    Current,
    /// `--source acz:thread/<ID>#turn=<番号>`。
    Turn { thread: &'a str, turn: u64 },
}

impl<'a> Origin<'a> {
    fn read(source: &'a str) -> Option<Self> {
        if source.is_empty() {
            return Some(Origin::Current);
        }
        let (thread, turn) = source.strip_prefix("acz:thread/")?.split_once("#turn=")?;
        Some(Origin::Turn {
            thread,
            turn: turn.parse().ok()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Judged {
    /// どのモードでも、尋ねずに許す。3製品の公開操作だけのコマンド。
    Allow,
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
            Judged::Allow => Verdict::Allow,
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

/// 届いた問い合わせを判断する。Codexの囲いの外で動かす求めかどうかも見る。
///
/// 3製品の公開操作だけなら、囲いの外でも尋ねずに許す（11章）。ほかは、全体を規則で判断したうえで、
/// 囲いの外に出ること自体を、承認モードに従う確認として加える。囲いは、書ける場所と通信を狭めて
/// いるので、外に出れば、規則が文字から見分けられないことも起こせるため。
pub fn judge_ask(facts: &Facts<'_>, question: &Ask) -> Judged {
    let judged = judge(facts, &question.act);
    match judged {
        Judged::ByMode(mut decision) if question.outside.is_some() => {
            decision.hits.push(ask(
                rule::OUTSIDE_SANDBOX,
                "囲いの外で動かす（ほかの場所に書け、外と通信できる）",
            ));
            Judged::ByMode(Decision::from_hits(decision.hits))
        }
        judged => judged,
    }
}

/// 一つの問い合わせを判断する。読み取れないものは、許してよいことにしない。
pub fn judge(facts: &Facts<'_>, act: &ToolAct) -> Judged {
    let file = |op, path: &String| Judged::of(self::file(facts, op, path));
    match act {
        ToolAct::Shell {
            command,
            shell,
            cwd,
        } => {
            let (products, decision) = self::shell(facts, command, *shell, cwd);
            match with_origin(facts, decision) {
                decision if products && decision.hits.is_empty() => Judged::Allow,
                decision => Judged::of(decision),
            }
        }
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
        ToolAct::Web { url } => {
            let given = facts.ctx.given.as_ref();
            let screen = given
                .zip(url.as_ref())
                .and_then(|(given, url)| products::calls_screen(given, url));
            if let Some(screen) = screen {
                return Judged::of(Decision::from_hits(vec![screen]));
            }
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

fn file(facts: &Facts<'_>, op: FileOp, path: &str) -> Decision {
    let path = path.to_owned();
    engine(facts).evaluate(facts.ctx, &ToolRequest::File { op, path })
}

/// 3製品の公開操作だけのコマンドなら、真と一緒に返す。
fn shell(facts: &Facts<'_>, command: &str, shell: Shell, from: &ShellOrigin) -> (bool, Decision) {
    let ctx = facts.overrides.apply_to_context(facts.ctx);
    let cwd = start_of(&ctx, facts.cwd, from);
    let given = facts.ctx.given.as_ref();
    let dialect = dialect_of(shell);
    let products = given.and_then(|given| products::only_products(given, command, dialect));
    let Some(calls) = products else {
        let decision = engine(facts).shell(&ctx, command, Some(&cwd), dialect);
        return (false, decision);
    };
    let mut hits = engine(facts).product_files(&ctx, &cwd, &calls);
    hits.extend(calls.hits);
    (true, Decision::from_hits(hits))
}

/// `places` のうち、`act` が中に触れるか、触れたかもしれない場所の番号。`raw` は、届いたままの中身。
///
/// 守る場所を決める規則と、同じ規則で見る。別に作ると、断る場所と、値を足す場所が食い違う。
pub fn touched(
    ctx: &EvalContext,
    cwd: Option<&Cwds>,
    act: &ToolAct,
    raw: &str,
    places: &[PathBuf],
) -> Vec<usize> {
    let any = |roots: &[PathBuf]| {
        let ctx = EvalContext {
            data_roots: roots.into(),
            ..ctx.clone()
        };
        touches(&ctx, cwd, act, raw)
    };
    if places.is_empty() || !any(places) {
        return vec![];
    }
    let one = |at: &usize| any(&places[*at..=*at]);
    (0..places.len()).filter(one).collect()
}

fn touches(ctx: &EvalContext, cwd: Option<&Cwds>, act: &ToolAct, raw: &str) -> bool {
    let facts = Facts {
        ctx,
        overrides: &RuleOverrides::default(),
        cwd,
        mcp: &|_| None,
        origin: &|_| Ok(()),
    };
    let decision = match act {
        ToolAct::Shell {
            command,
            shell,
            cwd,
        } => self::shell(&facts, command, *shell, cwd).1,
        ToolAct::Read { path } => file(&facts, FileOp::Read, path),
        ToolAct::Search { path } => file(&facts, FileOp::Search, path),
        ToolAct::Write { path } => file(&facts, FileOp::Write, path),
        ToolAct::Delete { path } => file(&facts, FileOp::Delete, path),
        ToolAct::Many(acts) => return acts.iter().any(|act| touches(ctx, cwd, act, raw)),
        ToolAct::Unknown | ToolAct::Mcp { .. } => {
            return engine(&facts).evaluate_text(ctx, raw).is_some();
        }
        ToolAct::Web { .. } | ToolAct::Inner { .. } => return false,
    };
    decision.has_rule(rule::DATA_ACCESS) || decision.has_rule(rule::GUARDED_UNCLEAR)
}

/// コマンドが始まる場所。`tracked` は、追っている現在地（[`Facts::cwd`]）。
pub fn start_of(ctx: &EvalContext, tracked: Option<&Cwds>, from: &ShellOrigin) -> Cwds {
    let start = || Cwds::start(ctx.worktree_root.clone());
    match (from, tracked) {
        (ShellOrigin::Directory(path), _) => Cwds::from_directory(ctx, path),
        (_, Some(tracked)) => tracked.clone(),
        (ShellOrigin::Session, None) => start(),
        (ShellOrigin::Unknown | ShellOrigin::Tracked { .. }, None) => {
            let mut cwd = start();
            cwd.mark_unknown();
            cwd
        }
    }
}

fn dialect_of(shell: Shell) -> Dialect {
    match shell {
        Shell::Posix => Dialect::Posix,
        Shell::PowerShell => Dialect::PowerShell,
        Shell::Cmd => Dialect::Cmd,
        Shell::Unstated => Dialect::Unstated,
    }
}

/// 代理の記録の発端を確かめる。よければ印を外し、だめなら拒否に替える。
fn with_origin(facts: &Facts<'_>, decision: Decision) -> Decision {
    let mut hits = decision.hits;
    let refused = |detail: &str| RuleHit {
        verdict: Verdict::Deny,
        hard: true,
        ..ask(
            rule::PERSON_ONLY,
            format!("利用者の判断を代わりに記録できない。{detail}"),
        )
    };
    hits.retain_mut(|hit| {
        if hit.rule != rule::PROXY_ORIGIN {
            return true;
        }
        let Some(origin) = Origin::read(&hit.detail) else {
            *hit = refused(
                "`--source` は、利用者の返事があるTurnを `acz:thread/<ID>#turn=<番号>` の形で直接書く",
            );
            return true;
        };
        let why = match (facts.origin)(origin) {
            Ok(()) => return false,
            Err(OriginRefusal::NoSuchTurn) => "そのTurnが見つからない。番号を確かめる",
            Err(OriginRefusal::NotDelivered) => "そのTurnは、まだ届いたか分からない",
            Err(OriginRefusal::Undone) => "そのTurnは、巻き戻しで取り消されている",
            Err(OriginRefusal::NoUserWords) => {
                "発端のTurnに、利用者の発言がない。返事が前のTurnにあれば `--source` で示し、なければ `acz ask` で尋ねる"
            }
        };
        *hit = refused(why);
        true
    });
    Decision::from_hits(hits)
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
        (Judged::Allow, other) | (other, Judged::Allow) => other,
        (ByMode(mut a), ByMode(b)) => {
            a.hits.extend(b.hits);
            ByMode(Decision::from_hits(a.hits))
        }
    }
}
