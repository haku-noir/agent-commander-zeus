//! どの承認モードでも確認するもの（docs/DETAIL.md 10章）。
//!
//! 公開と課金の操作、検査を通らないpush、文として読めないコマンドを見つける。別のプログラムを動かす
//! ことそのものは数えない。ただし、渡している文の中に当たるものが文字として見えれば、数える。

use crate::products;
use crate::publish::{self, Found, tokens};
use crate::shell::Word;
use crate::{EvalContext, NoPushList, RuleHit, Verdict, ask, hit, rule};

/// どのモードでも確認する。
pub(crate) fn surely(rule: &'static str, detail: impl Into<String>) -> RuleHit {
    RuleHit {
        always: true,
        ..ask(rule, detail)
    }
}

/// 公開か課金に見つけたもの。認証の変更は、承認モードに従う。
pub(crate) fn outward((rule, detail): Found) -> RuleHit {
    RuleHit {
        always: rule != rule::AUTH_CHANGE,
        ..ask(rule, detail)
    }
}

/// 引数を文字として扱うだけのコマンド。引数に公開の操作の名前があっても、動かさない。
pub(crate) fn only_text(program: &str) -> bool {
    const NAMES: &str = "echo printf print write-output write-host grep egrep fgrep rg ag findstr select-string sls \
        sed gsed cat bat head tail less more ls dir tree jq yq diff cmp cp mv rm mkdir rmdir touch \
        ln test [ [[ which where whereis type man help get-help get-command get-content \
        get-childitem get-item test-path set-content add-content out-file basename dirname realpath \
        wc sort uniq cut tr tee cd pushd set-location printenv code true false : export set unset \
        declare local readonly read for case acz wmh kbp";
    publish::listed(NAMES, program)
}

/// 受け取った文字を、そのままシェルのコマンドとして動かすもの。
pub(crate) fn is_shell(program: &str) -> bool {
    matches!(
        program,
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "pwsh" | "powershell" | "cmd"
    )
}

/// 受け取った文字を、台本として動かし得るもの。
fn runs_text(program: &str) -> bool {
    const NAMES: &str = "py node deno bun ruby perl php lua osascript awk gawk xargs parallel eval source . iex \
        invoke-expression tclsh expect";
    is_shell(program) || program.starts_with("python") || publish::listed(NAMES, program)
}

/// 仲介役の設定が届かない場所で動かすもの。
fn elsewhere(program: &str) -> bool {
    matches!(
        program,
        "docker" | "podman" | "wsl" | "ssh" | "kubectl" | "nerdctl" | "vagrant" | "lxc"
    )
}

/// 名前の最後の部分を、シェルが実行のときに作るか。`$HOME/bin/cargo` は、名前を読める。
pub(crate) fn computed_name(raw: &str) -> bool {
    let chars: Vec<char> = raw.chars().collect();
    let (mut depth, mut computed, mut at) = (0usize, false, 0);
    let mut single = false;
    while let Some(&c) = chars.get(at) {
        let next = chars.get(at + 1);
        match c {
            '\'' => single = !single,
            _ if single => {}
            '$' if matches!(next, Some('{' | '(')) => {
                depth += 1;
                computed = true;
                at += 1;
            }
            '$' => {
                computed |= next.is_some_and(|n| {
                    n.is_ascii_alphanumeric() || matches!(n, '_' | '@' | '*' | '!')
                });
            }
            '`' | '*' | '?' => computed = true,
            '{' | '(' if depth > 0 => depth += 1,
            '}' | ')' if depth > 0 => depth -= 1,
            '/' | '\\' if depth == 0 => computed = false,
            _ => {}
        }
        at += 1;
    }
    computed
}

/// cmd の `%X%` と `!X!`。
pub(crate) fn computed_in_cmd(raw: &str) -> bool {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    base.contains('^')
        || ['%', '!']
            .iter()
            .any(|mark| base.matches(*mark).count() >= 2)
}

/// 仲介役に渡した設定を担う環境変数か。
fn broker_variable(text: &str) -> bool {
    let upper = text.to_ascii_uppercase();
    [
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_KEY_",
        "GIT_CONFIG_VALUE_",
        "--LOCAL-ENV-VARS",
    ]
    .iter()
    .any(|name| upper.contains(name))
}

fn unscanned(detail: &str) -> RuleHit {
    surely(rule::GIT_PUSH_UNSCANNED, detail)
}

/// 仲介役を外す書き方。`program` は、代入と前置きを除いた、動かすコマンド。
pub(crate) fn environment(
    ctx: &EvalContext,
    segment: &[Word],
    program: &str,
    hits: &mut Vec<RuleHit>,
) {
    if !ctx.push_broker {
        return;
    }
    let words = || segment.iter().filter(|w| !w.redirect_target);
    let changes = matches!(program, "export" | "set" | "unset" | "declare" | "readonly");
    let named = words().any(|w| {
        let place = w.assignment().is_some() || w.text.to_ascii_lowercase().starts_with("env:");
        (place || changes || !only_text(program)) && broker_variable(&w.text)
    });
    let cleared = words()
        .skip_while(|w| publish::name(&w.text) != "env")
        .skip(1)
        .take_while(|w| w.text.starts_with('-') || w.assignment().is_some())
        .any(|w| matches!(w.text.as_str(), "-" | "-i" | "--ignore-environment"));
    if named || cleared {
        hits.push(unscanned(
            "pushの検査に使う環境変数を変えるか外す（この後のpushは、検査していない）",
        ));
    }
}

/// 台本や、別の道具に渡す文章。`program` は、受け取る側。
pub(crate) fn script(ctx: &EvalContext, program: &str, text: &str, hits: &mut Vec<RuleHit>) {
    hits.extend(publish::mentioned(text).into_iter().map(outward));
    if ctx.push_broker && broker_variable(text) {
        hits.push(unscanned("台本の中で、pushの検査に使う環境変数に触れる"));
    }
    if let Some(given) = &ctx.given {
        hits.extend(products::calls_screen(given, text));
        hits.extend(products::environment_in_text(text));
    }
    for line in text.lines() {
        if let Some(given) = &ctx.given {
            hits.extend(products::check_text(given, line));
        }
        let words = tokens(line);
        for (at, word) in words.iter().enumerate() {
            if publish::named(word) == "git" {
                let rest: Vec<&str> = words[at + 1..].iter().map(String::as_str).collect();
                hits.extend(git_in_text(ctx, &rest, elsewhere(program)));
            }
        }
    }
}

fn git_in_text(ctx: &EvalContext, args: &[&str], elsewhere: bool) -> Option<RuleHit> {
    let mut skip = false;
    let mut at = args.iter().position(|arg| {
        if std::mem::take(&mut skip) {
            return false;
        }
        skip = matches!(*arg, "-C" | "-c" | "--git-dir" | "--work-tree");
        !arg.starts_with('-')
    })?;
    if matches!(args[at], "subtree" | "lfs") {
        at += 1;
    }
    let sub = args.get(at)?;
    if !matches!(*sub, "push" | "send-pack" | "http-push") {
        return None;
    }
    let dodges = elsewhere
        || *sub != "push"
        || args[at - usize::from(at > 0)] == "lfs"
        || args.iter().any(|a| dodges_broker(a));
    match &ctx.no_push {
        NoPushList::Unreadable => Some(RuleHit {
            hard: true,
            ..hit(
                rule::GIT_PUSH_FORBIDDEN,
                Verdict::Deny,
                "pushを禁じるリポジトリの一覧を読めないため、pushはできない",
            )
        }),
        _ if ctx.push_broker && !dodges => None,
        _ if ctx.push_broker => Some(unscanned("台本の中の、検査を通らないpush")),
        _ => Some(surely(rule::GIT_PUSH, "台本の中のpush")),
    }
}

/// `git push` の引数のうち、仲介役かフックを外し得るもの。
pub(crate) fn dodges_broker(arg: &str) -> bool {
    let lower = arg.to_ascii_lowercase();
    lower == "--no-verify"
        || lower.starts_with("--config-env")
        || lower.starts_with("--receive-pack")
        || lower.starts_with("--exec=")
        || broker_setting(lower.strip_prefix("-c").unwrap_or(&lower))
}

/// 送り先の読み替えと、フックを変える設定。
pub(crate) fn broker_setting(setting: &str) -> bool {
    let lower = setting.to_ascii_lowercase();
    ["url.", "hook.", "remote.", "include.", "includeif."]
        .iter()
        .any(|section| lower.starts_with(section))
        && (!lower.starts_with("remote.") || lower.contains(".pushurl"))
}

/// 取り分けた本文を、どう調べるか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reading {
    /// 文章のまま使う。
    Text,
    /// 台本として渡る。文字として見えるものだけを拾う。
    Script,
    /// シェルのコマンドとして動く。
    Commands,
}

/// 本文を受け取るものから、読み方を決める。
pub(crate) fn reading(body: &crate::plain::Body, outer: &str) -> Reading {
    let names =
        |text: &str| -> Vec<String> { tokens(text).iter().map(|t| publish::name(t)).collect() };
    let first = |text: &str| {
        names(text)
            .into_iter()
            .find(|n| {
                !n.contains('=') && !matches!(n.as_str(), "env" | "sudo" | "then" | "do" | "$")
            })
            .unwrap_or_default()
    };
    let piped = body
        .tail
        .split_once('|')
        .map(|(_, rest)| names(rest))
        .unwrap_or_default();
    let around = body.enclosing.as_deref().map(names).unwrap_or_default();
    let receiver = first(&body.head);
    let shell = |name: &String| is_shell(name) || matches!(name.as_str(), "eval" | "iex");
    if is_shell(&receiver) || piped.iter().any(shell) || around.iter().any(shell) {
        return Reading::Commands;
    }
    let texts = only_text(&receiver) || receiver == "git";
    let runs = |name: &String| runs_text(name);
    // ファイルに書いた後、同じコマンドの中で動かすことがある。
    let local = |name: &str| name.starts_with("./");
    let elsewhere = names(outer).iter().any(runs) || tokens(outer).iter().any(|t| local(t));
    if texts && !elsewhere {
        Reading::Text
    } else {
        Reading::Script
    }
}

/// 標準入力から台本を読むか。`args` に、台本のファイルも `-c` の文もない。
pub(crate) fn reads_script_from_input(program: &str, args: &[&str]) -> bool {
    runs_text(program)
        && (matches!(program, "xargs" | "parallel")
            || args
                .iter()
                .all(|a| a.starts_with('-') && !matches!(*a, "-c" | "-e" | "-m" | "-p")))
}
