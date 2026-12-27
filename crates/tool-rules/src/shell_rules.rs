//! シェルコマンドのブラックリスト判定。

use crate::always::{self, Reading, surely};
use crate::cwd::{Cwds, Flow, Outcome, plain_name};
use crate::cwd_syntax::Bindings;
use crate::file_rules::{is_protected_file, path_hits};
use crate::overrides::RuleOverrides;
use crate::paths::Located;
use crate::paths::{Location, Locator, PathResolver};
use crate::shell::Separator;
use crate::shell::{self, Syntax, Word};
use crate::wards::Ward;
use crate::{
    Decision, Dialect, EvalContext, FileOp, NoPushList, RuleHit, Verdict, ask, data_denied, hit,
    rule,
};
use crate::{plain, products, publish};

mod bulk;

/// `bash -c "..."` のような入れ子をたどる深さの上限。超えたら評価不能として確認に回す。
const MAX_DEPTH: usize = 4;

#[derive(Clone, Copy)]
struct SegmentCheck<'a> {
    depth: usize,
    redirected_or_backticks: bool,
    revisions: &'a [&'a str],
    names: Option<(&'a Bindings, usize)>,
    expanded: bool,
    rest: Rest,
    syntax: Syntax,
    /// PowerShellの `&` で呼ぶ。`$x = 1` のような式と区別する。
    called: bool,
    /// 計算式や、並べた値の中。コマンドの名前ではない。
    value: bool,
    /// 前のコマンドの出力を受け取る。
    piped: bool,
    /// この区切りを含む、コマンドの全体。
    whole: &'a str,
}

/// 区切りの後ろに、このコマンドの引数の続きがあるか。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rest {
    None,
    /// 丸括弧、逆引用符、波かっこの中で、次の引数が作られる。
    Computed,
    /// 最後の語に、逆引用符の中身が続けて付く。
    Joined,
}

impl Rest {
    fn of(command: &[char], parsed: &[shell::Operator], segment: usize) -> Self {
        let last = parsed
            .iter()
            .rfind(|op| op.segment == segment && matches!(op.kind, '(' | '`' | '{'));
        match last {
            Some(op)
                if op.kind == '`'
                    && op.pos > 0
                    && command.get(op.pos - 1).is_some_and(|c| !c.is_whitespace()) =>
            {
                Rest::Joined
            }
            Some(_) => Rest::Computed,
            None => Rest::None,
        }
    }
}

fn command_fields(word: &Word, bindings: &Bindings, index: usize) -> Option<Vec<String>> {
    if word.raw.contains('$')
        && let Some(fields) = bindings.command_fields(index, word)
    {
        return Some(fields);
    }
    if word.raw.contains('\\') || word.raw.contains("$'") || word.raw.contains("$\"") {
        let literal = shell::command_literal(&word.raw)?;
        if literal != word.text {
            return Some(vec![literal]);
        }
        if literal.contains('\\') {
            return Some(vec![literal.replace('\\', "")]);
        }
    }
    None
}

pub(crate) fn evaluate<R: PathResolver>(
    ctx: &EvalContext,
    locator: &Locator<'_, R>,
    overrides: &RuleOverrides,
    command: &str,
    origin: Option<&Cwds>,
    dialect: Dialect,
) -> Decision {
    let mut hits = Vec::new();
    hits.extend(
        locator
            .data_in_text(command)
            .map(|found| data_denied(&found)),
    );
    let origins: Vec<Option<Cwds>> = match origin {
        Some(origin) => {
            let origins = origin.origins(&ctx.worktree_root, locator);
            origins.into_iter().map(Some).collect()
        }
        None => vec![None],
    };
    for cwd in origins {
        if let Some(cwd) = &cwd
            && cwd.locate(locator, ".", false).iter().any(|p| p.in_data)
        {
            hits.push(data_denied("現在地"));
        }
        let reader = Reader {
            ctx,
            locator,
            overrides,
            dialect,
            origin: cwd,
        };
        match dialect {
            Dialect::Mixed | Dialect::Posix => reader.read(command, Syntax::Shell, &mut hits),
            Dialect::PowerShell => reader.read(command, Syntax::PowerShell, &mut hits),
            Dialect::Cmd => reader.read(command, Syntax::Cmd, &mut hits),
            Dialect::Unstated => {
                reader.read(command, Syntax::Shell, &mut hits);
                // PowerShellは、`<<` のある文を動かさない。
                if !plain::read(command, Syntax::Shell).is_some_and(|p| !p.bodies.is_empty()) {
                    reader.read(command, Syntax::PowerShell, &mut hits);
                }
            }
        }
    }
    let mut unique: Vec<RuleHit> = Vec::new();
    for hit in hits {
        let same = unique.iter_mut().find(|known| {
            (known.rule, known.verdict, &known.detail) == (hit.rule, hit.verdict, &hit.detail)
        });
        match same {
            Some(known) => {
                known.hard |= hit.hard;
                known.always |= hit.always;
            }
            None => unique.push(hit),
        }
    }
    Decision::from_hits(unique)
}

/// 一つの読み方で、全体を調べる。
struct Reader<'a, R: PathResolver> {
    ctx: &'a EvalContext,
    locator: &'a Locator<'a, R>,
    overrides: &'a RuleOverrides,
    dialect: Dialect,
    origin: Option<Cwds>,
}

impl<R: PathResolver> Reader<'_, R> {
    fn run(&self, command: &str, syntax: Syntax, origin: Option<Cwds>, hits: &mut Vec<RuleHit>) {
        let loose = matches!(self.dialect, Dialect::Mixed | Dialect::Unstated);
        run(
            self.ctx,
            self.locator,
            Some(self.overrides),
            origin,
            (command, syntax, loose),
            hits,
        );
    }

    /// 注記とヒアドキュメントの本文を取り分けてから調べる。取り分けられなければ、そのまま調べる。
    fn read(&self, command: &str, syntax: Syntax, hits: &mut Vec<RuleHit>) {
        let plain = match self.dialect {
            Dialect::Mixed => None,
            _ => {
                let plain = plain::read(command, syntax);
                if plain.is_none() {
                    hits.push(surely(
                        rule::UNEVALUABLE,
                        "引用かヒアドキュメントの終わりが見つからない",
                    ));
                }
                plain
            }
        };
        // .NETの呼び出しは、コマンドの形をしていない。
        if syntax == Syntax::PowerShell
            && self.ctx.given.is_some()
            && command
                .to_ascii_lowercase()
                .contains("]::setenvironmentvariable")
        {
            hits.extend(products::environment_in_text(command));
        }
        if syntax == Syntax::PowerShell && publish::calls_out(command, publish::DOTNET_CALLS) {
            hits.push(surely(
                rule::NETWORK_SEND,
                "外部への送信（公開か課金の可能性がある）: .NET",
            ));
        }
        let Some(plain) = plain.filter(|plain| plain.outer != command) else {
            self.run(command, syntax, self.origin.clone(), hits);
            return;
        };
        if self.dialect == Dialect::Unstated {
            // 注記の決まりはシェルで違うので、元の文も調べる。読めたので、引用の乱れは数えない。
            let mut raw = Vec::new();
            self.run(command, syntax, self.origin.clone(), &mut raw);
            for hit in &mut raw {
                hit.always &= hit.rule != rule::UNEVALUABLE;
            }
            hits.extend(raw);
        }
        self.run(&plain.outer, syntax, self.origin.clone(), hits);
        for body in &plain.bodies {
            self.body(body, &plain.outer, hits);
        }
    }

    fn body(&self, body: &plain::Body, outer: &str, hits: &mut Vec<RuleHit>) {
        // 本文を受け取るまでに移っているかもしれない。
        let origin = self.origin.as_ref().map(|before| {
            let after = transition(self.ctx, self.locator, before, outer);
            let mut origin = before.clone();
            origin.merge(after.success);
            origin.merge(after.failure);
            origin
        });
        if !body.quoted {
            for inner in shell::expansions(&body.text) {
                self.run(&inner, Syntax::Shell, origin.clone(), hits);
            }
        }
        match always::reading(body, outer) {
            Reading::Text => {}
            Reading::Script => {
                always::script(self.ctx, "", &body.text, hits);
                hits.extend(self.locator.wards_in_text(&body.text));
            }
            Reading::Commands => {
                self.run(&body.text, Syntax::Shell, origin, hits);
            }
        }
    }
}

pub(crate) fn transition<R: PathResolver>(
    ctx: &EvalContext,
    locator: &Locator<'_, R>,
    before: &Cwds,
    command: &str,
) -> Outcome {
    run(
        ctx,
        locator,
        None,
        Some(before.clone()),
        (command, Syntax::Shell, true),
        &mut Vec::new(),
    )
}

fn run<R: PathResolver>(
    ctx: &EvalContext,
    locator: &Locator<'_, R>,
    overrides: Option<&RuleOverrides>,
    origin: Option<Cwds>,
    (command, syntax, loose): (&str, Syntax, bool),
    hits: &mut Vec<RuleHit>,
) -> Outcome {
    let tracked = origin.is_some();
    let cwd = origin.unwrap_or_else(|| Cwds::start(ctx.worktree_root.clone()));
    let scope = Scope {
        tracked,
        in_substitution: false,
        cdpath: cwd.cdpath,
        replaced_cd: cwd.replaced_cd,
        cwd,
        stable: true,
        failure: None,
        process_local: false,
        ctx,
        locator,
        overrides,
        loose,
        arithmetic: false,
        listed: None,
    };
    scope.eval_command(command, syntax, 0, hits)
}

struct Scope<'a, R: PathResolver> {
    tracked: bool,
    in_substitution: bool,
    cwd: Cwds,
    cdpath: bool,
    replaced_cd: bool,
    /// これまでのコマンドが経路を変更し得ないと確認できたか。
    stable: bool,
    /// 失敗時の現在地。通常のコマンドは移動前を使い、移動と台本だけが上書きする。
    failure: Option<Cwds>,
    process_local: bool,
    ctx: &'a EvalContext,
    locator: &'a Locator<'a, R>,
    /// None のときは移動だけを追跡し、操作の許可判定は行わない。
    overrides: Option<&'a RuleOverrides>,
    /// どのシェルが動かすか、決まっていない。
    loose: bool,
    /// `$((…))` の中。
    arithmetic: bool,
    /// 前のコマンドが出した名前の一覧に、守っている場所の中のものが入り得るか。一覧でなければ `None`。
    listed: Option<bool>,
}

/// 実行ファイルの名前を、場所と拡張子を落として小文字にする。
fn program_name(raw: &str) -> String {
    let name = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let lower = name.to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".ps1", ".com"] {
        if let Some(stripped) = lower.strip_suffix(ext) {
            return stripped.to_string();
        }
    }
    lower
}

/// PowerShell の引数名は、一意に決まる長さまで省略できる。
fn ps_flag(arg_lower: &str, full: &str, min_len: usize) -> bool {
    arg_lower.len() >= min_len && full.starts_with(arg_lower)
}

/// cmd の `/s` のようなスイッチか。
fn is_cmd_switch(arg: &str) -> bool {
    let mut chars = arg.chars();
    chars.next() == Some('/') && {
        let head: String = chars.take_while(|c| *c != ':').collect();
        (1..=2).contains(&head.len()) && head.chars().all(|c| c.is_ascii_alphabetic() || c == '?')
    }
}

fn is_flag(arg: &str, cmd_style: bool) -> bool {
    (arg.len() > 1 && arg.starts_with('-')) || (cmd_style && is_cmd_switch(arg))
}

fn is_env_assignment(word: &Word) -> bool {
    word.assignment().is_some()
}

// 引用の閉じた単独の -Command だけは、展開後の台本でヒア文字列を判定する。
fn powershell_wrapper(parsed: &shell::Parsed) -> bool {
    let [segment] = parsed.segments.as_slice() else {
        return false;
    };
    let [program, options @ .., flag, script] = segment.as_slice() else {
        return false;
    };
    parsed.balanced
        && parsed.operators.is_empty()
        && parsed.substitutions.is_empty()
        && !parsed.unfinished_substitution
        && matches!(
            program
                .text
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str(),
            "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe"
        )
        && options.iter().all(|w| {
            matches!(
                w.text.to_ascii_lowercase().as_str(),
                "-noprofile" | "-nologo" | "-noninteractive" | "-sta" | "-mta"
            )
        })
        && flag.text.eq_ignore_ascii_case("-command")
        && script.quoted
        && script.text != "-"
}

fn is_null_device(target: &str) -> bool {
    matches!(
        target.to_ascii_lowercase().as_str(),
        "/dev/null" | "nul" | "$null" | "/dev/stdout" | "/dev/stderr"
    )
}

pub(super) const WRAPPERS: &[&str] = &[
    "time",
    "nice",
    "nohup",
    "command",
    "exec",
    "call",
    "builtin",
    "xargs",
    "stdbuf",
    "timeout",
    "setsid",
    "ionice",
    "winpty",
    "unbuffer",
    "caffeinate",
    "chronic",
];

const OS_PROGRAMS: &[&str] = &[
    "su",
    "runas",
    "reg",
    "regedit",
    "netsh",
    "tailscale",
    "sc",
    "schtasks",
    "setx",
    "bcdedit",
    "systemctl",
    "launchctl",
    "crontab",
    "diskpart",
    "format",
    "mkfs",
    "dism",
    "shutdown",
    "reboot",
    "set-executionpolicy",
];

/// 引数のパスすべてが書き込み・削除の対象になるコマンド。
const WRITE_ALL_ARGS: &[&str] = &[
    "rm",
    "del",
    "erase",
    "rmdir",
    "rd",
    "remove-item",
    "ri",
    "mkdir",
    "md",
    "new-item",
    "ni",
    "touch",
    "tee",
    "tee-object",
    "out-file",
    "set-content",
    "add-content",
    "clear-content",
    "truncate",
    "shred",
    "unlink",
    "chmod",
    "chown",
    "chgrp",
];

/// 最後のパスが書き込み先になるコマンド。
const WRITE_LAST_ARG: &[&str] = &[
    "cp",
    "copy",
    "copy-item",
    "cpi",
    "mv",
    "move",
    "move-item",
    "mi",
    "ren",
    "rename",
    "rename-item",
    "xcopy",
    "robocopy",
    "ln",
    "mklink",
    "install",
];

/// 渡した元のファイルを、消すか、書き換えられる形で残すコマンド。
const KEEPS_SOURCE_WRITABLE: &[&str] = &[
    "move",
    "move-item",
    "mi",
    "ren",
    "rename",
    "rename-item",
    "ln",
    "mklink",
    "new-item",
    "ni",
];

/// `cp` が、写さずに別の名前を付けるか（`-l`、`-al`、`--link`）。長い指定は、PowerShellの引数の名前と取り違えない。
fn hard_links(args: &[&str]) -> bool {
    args.iter().any(|arg| match arg.strip_prefix("--") {
        Some(long) => long.len() > 1 && "link".starts_with(long),
        None => arg.strip_prefix('-').is_some_and(|short| {
            short.len() <= 4 && short.contains('l') && short.chars().all(char::is_alphabetic)
        }),
    })
}

/// ファイルを書き換えられる .NET の型（小文字。`System.` は付いていてもよい）。
const DOTNET_WRITE_TYPES: &[&str] = &[
    "io.file",
    "io.directory",
    "io.streamwriter",
    "io.filestream",
];

/// 上の型の、書き込み・削除・移動にあたる静的メソッドの頭（小文字）。
const DOTNET_WRITE_METHODS: &[&str] = &[
    "write", "append", "delete", "move", "copy", "create", "replace", "open", "set",
];

/// 文字列の中の、ドライブ名から始まる絶対パスと UNC パスを拾う。実行ファイルは除く。
fn absolute_literals(command: &str) -> Vec<String> {
    let bytes = command.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let boundary = index == 0 || !bytes[index - 1].is_ascii_alphanumeric();
        let drive = boundary
            && bytes[index].is_ascii_alphabetic()
            && bytes.get(index + 1) == Some(&b':')
            && matches!(bytes.get(index + 2), Some(b'/' | b'\\'));
        let unc = boundary
            && bytes[index] == b'\\'
            && bytes.get(index + 1) == Some(&b'\\')
            && bytes.get(index + 2).is_some_and(u8::is_ascii_alphanumeric)
            && (index == 0 || bytes[index - 1] != b'\\');
        if !(drive || unc) {
            index += 1;
            continue;
        }
        let end = command[index..]
            .find(['\'', '"', ';', ',', ')', '|', '<', '>', '\n', '\r'])
            .map_or(command.len(), |offset| index + offset);
        let literal = command[index..end].trim().to_string();
        if !literal.to_ascii_lowercase().ends_with(".exe") {
            found.push(literal);
        }
        index = end.max(index + 1);
    }
    found
}

const CMD_STYLE: &[&str] = &[
    "del", "erase", "rmdir", "rd", "copy", "move", "ren", "rename", "xcopy", "robocopy", "mklink",
    "md",
];

// Unix コマンドのパス候補。単独の - は標準入力を表す位置にも数える。
fn operands<'a>(args: &[&'a str]) -> impl Iterator<Item = &'a str> {
    let mut literal = false;
    args.iter().copied().filter(move |arg| {
        if !literal && *arg == "--" {
            literal = true;
            return false;
        }
        literal || *arg == "-" || !arg.starts_with('-')
    })
}

// 先頭の単純代入の直後に sed がある場合だけ、一時領域の別名を解決する。
// cygpath は呼び出さず、変換前と同じ場所を指す -u の固定形だけを見る。
fn sed_scratch_paths(parsed: &shell::Parsed, command: &str) -> Option<Vec<Word>> {
    let [assignment] = parsed.segments.first()?.as_slice() else {
        return None;
    };
    let name = assignment.assignment()?;
    let (_, value) = assignment.raw.split_once('=')?;
    if name == "_"
        || !shell::safe_assignment(assignment)
        || !matches!(
            value,
            r#""$ACZ_SCRATCH_DIR""# | r#"$(cygpath -u "$ACZ_SCRATCH_DIR")"#
        )
    {
        return None;
    }
    let tail = command
        .trim_start()
        .strip_prefix(&assignment.raw)?
        .trim_start();
    let next = tail
        .strip_prefix(';')
        .or_else(|| tail.strip_prefix("&&"))?
        .trim_start();
    let segment = parsed.segments.get(1)?;
    let program = segment.first()?.raw.as_str();
    if !matches!(program, "sed" | "gsed")
        || !next.starts_with(program)
        || segment
            .iter()
            .any(|w| w.raw.contains("${") || w.raw.contains("$("))
    {
        return None;
    }
    let prefix = format!("${name}/");
    let mut resolved = segment.clone();
    for word in &mut resolved {
        if (word.raw == word.text || word.raw == format!("\"{}\"", word.text))
            && let Some(rest) = word.text.strip_prefix(&prefix)
        {
            word.text = format!("${}/{rest}", crate::SCRATCH_ENV);
        }
    }
    Some(resolved)
}

// -e/-f が一つでもあれば、位置引数は先頭から入力ファイル。
// -i の直後の文字列はバックアップ用の接尾辞にもなる。
fn sed_write_targets<'a>(args: &[&'a str], scripts: &mut Vec<Option<&'a str>>) -> Vec<&'a str> {
    let mut in_place = false;
    let mut explicit = false;
    let mut uncertain = false;
    let mut files = Vec::new();
    let mut iter = args.iter().copied();
    while let Some(arg) = iter.next() {
        match arg {
            "--" => {
                files.extend(iter);
                break;
            }
            "--in-place" => in_place = true,
            "--expression" | "--file" => {
                explicit = true;
                let value = iter.next();
                scripts.push(if arg == "--expression" { value } else { None });
            }
            "--quiet" | "--silent" | "--regexp-extended" | "--posix" | "--sandbox"
            | "--follow-symlinks" | "--separate" | "--unbuffered" | "--null-data" => (),
            _ if arg.starts_with("--expression=") || arg.starts_with("--file=") => {
                explicit = true;
                scripts.push(arg.strip_prefix("--expression="));
            }
            _ if arg.starts_with("--in-place=") => in_place = true,
            _ if arg.starts_with("--") => uncertain = true,
            _ if arg.starts_with('-') && arg != "-" => {
                let mut flags = arg[1..].chars();
                while let Some(flag) = flags.next() {
                    match flag {
                        'e' | 'f' => {
                            explicit = true;
                            let value = if flags.as_str().is_empty() {
                                iter.next()
                            } else {
                                Some(flags.as_str())
                            };
                            scripts.push(if flag == 'e' { value } else { None });
                            break;
                        }
                        'i' => {
                            in_place = true;
                            uncertain |= flags.as_str().contains(['e', 'f']);
                            break;
                        }
                        'n' | 'E' | 'r' | 's' | 'u' | 'z' => (),
                        _ => uncertain = true,
                    }
                }
            }
            _ => files.push(arg),
        }
    }
    if !explicit {
        scripts.extend(files.first().copied().map(Some));
    }
    if !in_place {
        Vec::new()
    } else if uncertain {
        operands(args).collect()
    } else {
        files.into_iter().skip(usize::from(!explicit)).collect()
    }
}

// 通常の書き込み判定と、後続の Git が設定を読み直す可能性の検査で共有する。
pub(super) fn extra_write_targets<'a>(program: &str, texts: &[&'a str]) -> Vec<&'a str> {
    let mut targets = Vec::new();
    match program {
        "cp" | "mv" | "sort" => {
            let (short, long) = if program == "sort" {
                ('o', "--output")
            } else {
                ('t', "--target-directory")
            };
            for (i, arg) in texts.iter().copied().enumerate() {
                if arg == "--" {
                    break;
                }
                let value = if arg.starts_with("--") {
                    let (option, value) = arg.split_once('=').unwrap_or((arg, ""));
                    (option.len() > 2 && long.starts_with(option)).then_some(value)
                } else {
                    arg.strip_prefix('-')
                        .and_then(|s| s.split_once(short))
                        .map(|(_, value)| value)
                };
                if let Some(value) = value {
                    let path = if value.is_empty() {
                        texts.get(i + 1).copied()
                    } else {
                        Some(value)
                    };
                    if let Some(path) = path {
                        targets.push(path);
                    }
                }
            }
            // cp の -v などは PowerShell の値付きオプションではない。
            // mv は元のファイルも取り除く。
            let paths = operands(texts);
            if program == "mv" {
                targets.extend(paths);
            } else if program == "cp"
                && let Some(path) = paths.last()
            {
                targets.push(path);
            }
        }
        "sed" | "gsed" => return sed_write_targets(texts, &mut Vec::new()),
        "uniq" => targets.extend(operands(texts).skip(1)),
        "find" => {
            for pair in texts.windows(2) {
                if pair[0].starts_with("-fprint") || pair[0] == "-fls" {
                    targets.push(pair[1]);
                }
            }
        }
        _ => (),
    }

    targets
}

// -- 以降と PowerShell のパス指定は、先頭が記号でも対象として扱う。
fn path_args<'a>(args: &'a [&'a str], cmd_style: bool) -> impl Iterator<Item = &'a str> {
    let mut literal = false;
    let mut value = false;
    let mut skip_filter = false;
    args.iter().copied().filter_map(move |arg| {
        if std::mem::take(&mut skip_filter) {
            return None;
        }
        if literal || std::mem::take(&mut value) {
            return Some(arg);
        }
        if arg == "--" {
            literal = true;
            return None;
        }
        let (name, attached) = arg
            .split_once(':')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        let name = name.to_ascii_lowercase();
        if matches!(name.as_str(), "-filter" | "-include" | "-exclude") {
            skip_filter = attached.is_none();
            return None;
        }
        if ps_flag(&name, "-path", 2) || ps_flag(&name, "-literalpath", 2) || name == "-lp" {
            value = attached.is_none();
            return attached;
        }
        if cmd_style && matches!(name.as_str(), "/s" | "/q" | "/f" | "/p" | "/a") {
            return None;
        }
        (!is_flag(arg, false)).then_some(arg)
    })
}

fn dotnet_writer(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    DOTNET_WRITE_TYPES.iter().any(|ty| {
        lower.match_indices(ty).any(|(index, _)| {
            let rest = &lower[index + ty.len()..];
            match rest.strip_prefix("]::") {
                Some(method) => DOTNET_WRITE_METHODS.iter().any(|m| method.starts_with(m)),
                // `New-Object IO.StreamWriter` のように、型を作って使う形。
                None => ty.ends_with("writer") || ty.ends_with("stream"),
            }
        })
    })
}

fn looks_like_path(value: &str) -> bool {
    value.contains(['/', '\\'])
        || value.starts_with("..")
        || value.starts_with('~')
        || matches!(value.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
        || Located::db_name(value)
}

fn changes_directory(program: &str) -> bool {
    matches!(
        program,
        "cd" | "chdir"
            | "pushd"
            | "push-location"
            | "set-location"
            | "sl"
            | "popd"
            | "pop-location"
    )
}

fn directory_option<'a>(words: &[&'a Word], long: &str) -> Option<(&'a str, usize)> {
    let arg = words.first()?.text.as_str();
    if arg == "-C" || arg == long {
        return Some(words.get(1).map_or(("", 1), |word| (word.text.as_str(), 2)));
    }
    arg.strip_prefix("-C")
        .or_else(|| arg.strip_prefix(long)?.strip_prefix('='))
        .map(|target| (target, 1))
}

impl<R: PathResolver> Scope<'_, R> {
    fn eval_command(
        &self,
        command: &str,
        syntax: Syntax,
        depth: usize,
        hits: &mut Vec<RuleHit>,
    ) -> Outcome {
        if depth > MAX_DEPTH {
            hits.push(surely(rule::UNEVALUABLE, "入れ子が深すぎて評価できない"));
            let mut unknown = self.cwd.clone();
            unknown.mark_unknown();
            return Outcome::unchanged(unknown);
        }
        let outer =
            (!self.in_substitution && syntax != Syntax::PowerShell && command.contains("<<"))
                .then(|| shell::without_literal_document(command))
                .flatten();
        let (outer, inputs) = match outer {
            Some(docs) if docs.check_original => {
                // 本文の閉じない引用で後続の拒否対象が隠れることがある。
                // 全文の判定と必須の確認は残し、外側の判定を追加する。
                if depth == 0 {
                    self.dotnet_write_rules(&docs.outer, hits);
                }
                let parsed = shell::parse_with(&docs.outer, syntax);
                self.eval_parsed(&docs.outer, parsed, syntax, depth, hits);
                (None, Vec::new())
            }
            Some(docs) => (Some(docs.outer), docs.inputs),
            None => (None, Vec::new()),
        };
        let outer = outer.or_else(|| {
            (self.overrides.is_none() && !self.in_substitution && syntax == Syntax::Shell)
                .then(|| crate::cwd_syntax::without_child_documents(command))
                .flatten()
        });
        let command = outer.as_deref().unwrap_or(command);
        if depth == 0 {
            self.dotnet_write_rules(command, hits);
        }
        // 元の区切りも残す。継続行を連結するとコマンド名や前置語が変わりうる。
        if self.overrides.is_some()
            && syntax == Syntax::Shell
            && (command.contains("\\\n") || command.contains("\\\r\n"))
        {
            let joined = command.replace("\\\r\n", "").replace("\\\n", "");
            self.eval_parsed(
                &joined,
                shell::parse_with(&joined, syntax),
                syntax,
                depth,
                hits,
            );
        }
        let mut parsed = shell::parse_with(command, syntax);
        if self.overrides.is_none() && outer.is_some() {
            // 分離済みの入力は子プロセスのもの。開始行に残る << は親の移動を曖昧にしない。
            parsed.uncertain_document = false;
        }
        for (index, body, dialect) in inputs {
            if let Some(dialect) = dialect {
                parsed.scripts.push((index, body, dialect));
            } else if let Some(segment) = parsed.segments.get_mut(index) {
                // Python などの台本は -c と同じく引用された一引数として検査する。
                segment.push(Word {
                    raw: body.clone(),
                    text: body,
                    quoted: true,
                    redirect_target: false,
                });
            }
        }
        // 行をまたぐ引用で開始行自体が隠れた場合も、全行の解析結果を残して確認する。
        let hidden_header = syntax != Syntax::PowerShell
            && outer.is_none()
            && !parsed.uncertain_document
            && command.contains("<<")
            && command.contains('\n')
            && command.lines().any(|line| {
                line.contains("<<") && shell::parse_with(line, syntax).uncertain_document
            });
        if hidden_header
            || (parsed.uncertain_document && (outer.is_none() || !parsed.scripts.is_empty()))
        {
            hits.push(RuleHit {
                hard: true,
                ..ask(
                    rule::UNEVALUABLE,
                    "シェルへの入力または境界が不明なヒアドキュメント",
                )
            });
        }
        // 実行シェルが不明な入口だけで両方の解釈を調べる。本文の引用符で
        // bash の引用が途切れた後のコマンドも、元の解析結果から必ず判定する。
        if depth == 0
            && self.loose
            && syntax == Syntax::Shell
            && command.contains('@')
            && command.contains(['\n', '\r'])
        {
            let mut ps = shell::parse_with(command, Syntax::PowerShell);
            if !ps.here_strings.is_empty() || ps.unclosed_here_string {
                if powershell_wrapper(&parsed) {
                    // 生の解析も各規則に通す。二重解析に由来する境界の誤検出だけを除く。
                    if ps.unclosed_here_string {
                        ps.unclosed_here_string = false;
                        ps.balanced = true;
                    }
                } else if ps.exposed_command(command, &parsed) {
                    hits.push(RuleHit {
                        hard: true,
                        ..ask(
                            rule::UNEVALUABLE,
                            "ヒア文字列の本文が別のシェルで実行されうる",
                        )
                    });
                }
                if !parsed.balanced
                    && ps.balanced
                    && !command.contains("<<")
                    && ps.shell_balanced_without_bodies(command)
                {
                    parsed.balanced = true;
                }
                self.eval_parsed(command, ps, Syntax::PowerShell, depth, hits);
            }
        }
        let uncertain =
            !parsed.balanced || parsed.unfinished_substitution || parsed.uncertain_document;
        let mut result = self.eval_parsed(command, parsed, syntax, depth, hits);
        // 内側の解析境界が不明なら、判明した候補を残したまま不明な経路も加える。
        if uncertain {
            result.success.mark_unknown();
            result.failure.mark_unknown();
        }
        result
    }

    fn eval_parsed(
        &self,
        command: &str,
        parsed: shell::Parsed,
        syntax: Syntax,
        depth: usize,
        hits: &mut Vec<RuleHit>,
    ) -> Outcome {
        if syntax == Syntax::PowerShell && parsed.executable_here_string() {
            hits.push(RuleHit {
                hard: true,
                ..ask(
                    rule::UNEVALUABLE,
                    "ヒア文字列のパイプ先で本文が実行されうる",
                )
            });
        }
        if parsed.uncertain_document {
            hits.push(ask(rule::UNEVALUABLE, "ヒアドキュメントの入力を含む"));
        }
        if parsed.unfinished_substitution {
            hits.push(RuleHit {
                hard: !parsed.here_strings.is_empty(),
                ..surely(rule::UNEVALUABLE, "コマンド置換が閉じておらず評価できない")
            });
        }
        if !parsed.balanced {
            let reason =
                if syntax != Syntax::PowerShell && command.contains("<<") && command.contains('\n')
                {
                    "ヒアドキュメントを含む複数行の入力で引用の範囲を特定できない"
                } else if syntax == Syntax::PowerShell {
                    "PowerShell の台本で引用符またはヒア文字列が閉じていない"
                } else {
                    "引用符が閉じておらず評価できない"
                };
            hits.push(RuleHit {
                hard: parsed.unclosed_here_string,
                ..surely(rule::UNEVALUABLE, reason)
            });
        }
        // 子シェルには現在地を渡すが、子の移動は親に持ち帰らない。
        let mut scope = Scope {
            cwd: self.cwd.clone(),
            failure: None,
            ..*self
        };
        // cmd /c の既存の引数・現在地の検査を保ち、シェルの名前の展開だけを除く。
        let legacy = if syntax == Syntax::Cmd {
            Syntax::Shell
        } else {
            syntax
        };
        let revisions = revision_assignments(command, &parsed.segments, legacy);
        let sed = if legacy == Syntax::Shell && self.ctx.scratch_root.is_some() {
            sed_scratch_paths(&parsed, command)
        } else {
            None
        };
        let bindings = Bindings::collect(command, &parsed, legacy);
        let mut assignments_only = self.stable;
        let mut extra = Cwds::default();
        let transition = self.overrides.is_none() && syntax == Syntax::Shell;
        if transition && parsed.backtick_command {
            extra.mark_unknown();
        }
        if parsed.brace_command {
            hits.push(RuleHit {
                hard: true,
                ..surely(rule::UNEVALUABLE, "コマンド名の位置に波かっこの展開がある")
            });
        }
        if parsed.backtick_command && self.overrides.is_some() {
            hits.push(unnamed());
        }
        let backticks = command.contains('`');
        let chars: Vec<char> = command.chars().collect();
        let mut scripts = parsed.scripts.into_iter().peekable();
        let mut substitutions = parsed.substitutions.into_iter().peekable();
        let mut flow = Flow::new(self.cwd.clone());
        let mut parents = Vec::new();
        // ループの反復回数や関数の呼び出し時の起点は静的には分からない。
        // 定義位置で把握した候補も残して、拒否を確認に落とさない。
        let mut loop_depth = 0usize;
        let mut function = false;
        let alternative =
            self.tracked && parsed.separators.iter().any(|(_, op)| *op == Separator::Or);
        let mut separators = parsed.separators.into_iter().peekable();
        let mut backtick = false;
        let mut last = None;
        let cases = syntax == Syntax::Shell
            && parsed
                .segments
                .iter()
                .any(|s| s.first().is_some_and(|w| w.raw == "case"));
        // 末尾の閉じ括弧も処理して、eval 内の子シェルの移動を持ち帰らない。
        for index in 0..=parsed.segments.len() {
            let mut before = None;
            while let Some((_, mut op)) = separators.next_if(|(at, _)| *at <= index) {
                before = Some(op);
                if op == Separator::Backtick {
                    scope.stable = false;
                    backtick = !backtick;
                    op = if backtick {
                        Separator::Open
                    } else {
                        Separator::Close
                    };
                }
                match op {
                    Separator::Open => {
                        let definition = separators.peek() == Some(&(index, Separator::Close));
                        function |= definition;
                        scope.replaced_cd |= definition
                            && index > 0
                            && parsed.segments[index - 1]
                                .first()
                                .is_some_and(|w| w.text == "cd");
                        if transition
                            && !definition
                            && parents.is_empty()
                            && let Some(after) = flow.moved()
                        {
                            extra.merge(after.success.clone());
                            extra.merge(after.failure.clone());
                            // 後続の移動の起点は、括弧を閉じた後の流れからは分からない。
                            extra.mark_unknown();
                        }
                        let child = Flow::new(flow.input.clone());
                        parents.push((std::mem::replace(&mut flow, child), scope.cdpath));
                    }
                    Separator::Close => {
                        if let Some((parent, cdpath)) = parents.pop() {
                            flow = parent;
                            scope.cdpath = cdpath;
                            flow.finish(Outcome::unchanged(flow.input.clone()));
                        } else {
                            flow.separate(Separator::End);
                        }
                    }
                    _ => flow.separate(op),
                }
            }
            let Some(segment) = parsed.segments.get(index) else {
                break;
            };
            let first = segment.first().map(|w| w.raw.as_str()).unwrap_or_default();
            match first {
                "for" | "while" | "until" => loop_depth += 1,
                "done" => loop_depth = loop_depth.saturating_sub(1),
                "function" => function = true,
                _ => {}
            }
            scope.cwd = flow.input.clone();
            // 展開とリダイレクトは組み込みコマンドの実行より先に起こる。
            scope.stable &= parsed.redirected.binary_search(&index).is_err()
                && substitutions.peek().is_none_or(|(at, _)| *at != index)
                && !segment
                    .iter()
                    .any(|w| w.redirect_target || w.raw.contains(['<', '>']));
            while let Some((_, inner)) = substitutions.next_if(|(at, _)| *at == index) {
                // 置換の出力は呼び出し側で実行されうる。内側だけを見て本文を除かない。
                Scope {
                    in_substitution: true,
                    arithmetic: syntax == Syntax::Shell
                        && inner.starts_with('(')
                        && inner.ends_with(')'),
                    failure: None,
                    cwd: scope.cwd.clone(),
                    ..scope
                }
                .eval_command(&inner, syntax, depth + 1, hits);
            }

            // .NET のファイル操作の第 1 引数は開き括弧の次の区切りにある。
            // プロセスの現在地がシェルと異なることもあるため、従来の検査も残す。
            if segment.last().is_some_and(|w| dotnet_writer(&w.text))
                && separators.peek() == Some(&(index + 1, Separator::Open))
                && let Some(arg) = parsed.segments.get(index + 1).and_then(|s| s.first())
                && arg.quoted
            {
                scope.write_path(arg.text.split(',').next().unwrap_or_default(), hits);
            }
            let effect = bindings.segment(
                index,
                segment,
                self.tracked && syntax == Syntax::Shell,
                transition,
                command.contains("<(")
                    && parsed
                        .operators
                        .iter()
                        .any(|op| op.segment == index && op.kind == '<'),
            );
            if parents.is_empty() {
                if effect.early {
                    extra.merge(self.cwd.clone());
                    extra.merge(scope.cwd.clone());
                }
                if effect.unknown {
                    extra.merge(scope.cwd.clone());
                    extra.mark_unknown();
                }
            }
            let mut segment_hits = Vec::new();
            if self.overrides.is_some() && parsed.backtick_args.binary_search(&index).is_ok() {
                let args: Vec<_> = segment.iter().filter(|w| !w.redirect_target).collect();
                scope.dynamic_rules(&args, &mut segment_hits);
            }
            // `case` の選択肢。`*)` や `*.a|*.b)`。
            let label = cases
                && segment.len() == 1
                && match separators.peek() {
                    Some((at, Separator::Close)) => *at == index + 1,
                    Some((at, Separator::Pipe)) => {
                        *at == index + 1 && !segment[0].raw.contains(['$', '`'])
                    }
                    _ => false,
                };
            // `x=(a b)` の中は並べた値、`((…))` の中は計算式。
            let value = self.arithmetic
                || label
                || parsed.operators.iter().any(|op| {
                    let before = op.pos.checked_sub(1).map(|at| chars[at]);
                    // 開いた所では、`x=` の区切りがまだ閉じていない。
                    let listed = before == Some('=') && op.segment + 1 == index;
                    let counted = op.segment == index
                        && (before == Some('(') || chars.get(op.pos + 1) == Some(&'('));
                    op.kind == '(' && (listed || counted)
                });
            last = before.or(last);
            let mut nested = Vec::new();
            let mut local = Scope {
                cwd: scope.cwd.clone(),
                process_local: false,
                failure: None,
                ..scope
            };
            if effect.resolved
                && assignments_only
                && parsed.redirected.binary_search(&index).is_err()
            {
                local.stable = true;
            }
            assignments_only &= bindings.assignment(index);
            local.eval_segment(
                if let Some(replacement) = effect.replacement.as_deref() {
                    replacement
                } else if index == 1 {
                    sed.as_deref().unwrap_or(segment)
                } else {
                    segment
                },
                SegmentCheck {
                    depth,
                    redirected_or_backticks: parsed.redirected.binary_search(&index).is_ok()
                        || backticks,
                    revisions: if index + 1 == parsed.segments.len() {
                        &revisions
                    } else {
                        &[]
                    },
                    names: (syntax == Syntax::Shell && self.overrides.is_some())
                        .then_some((&bindings, index)),
                    expanded: false,
                    rest: Rest::of(&chars, &parsed.operators, index),
                    syntax,
                    called: before == Some(Separator::Background),
                    value,
                    piped: last == Some(Separator::Pipe),
                    whole: command,
                },
                &mut segment_hits,
                &mut nested,
            );
            if let Some(overrides) = self.overrides {
                let words: Vec<String> = segment.iter().map(|w| w.text.clone()).collect();
                hits.extend(overrides.adjust_shell_hits(&words, segment_hits));
            }
            if let Some((_, body, dialect)) = scripts.next_if(|(at, ..)| *at == index) {
                local.dotnet_write_rules(&body, hits);
                local.eval_command(&body, dialect, depth + 1, hits);
            }
            for (inner, dialect) in nested {
                local.eval_command(&inner, dialect, depth + 1, hits);
            }
            scope.listed = local.listed;
            scope.cdpath |= local.cdpath;
            scope.replaced_cd |= local.replaced_cd;
            scope.stable &= matches!(
                first,
                "cd" | "pushd"
                    | "popd"
                    | "echo"
                    | "pwd"
                    | "cat"
                    | "ls"
                    | "head"
                    | "tail"
                    | "true"
                    | "false"
                    | ":"
            );
            if effect.moves {
                local.process_local = false;
                local.cwd.mark_unknown();
                local
                    .failure
                    .get_or_insert_with(|| scope.cwd.clone())
                    .mark_unknown();
            }
            if local.process_local {
                flow.finish(Outcome::unchanged(scope.cwd.clone()));
            } else {
                if (loop_depth > 0 || function) && local.failure.is_some() {
                    local.cwd.mark_unknown();
                }
                flow.finish(Outcome {
                    success: local.cwd,
                    failure: local.failure.unwrap_or_else(|| scope.cwd.clone()),
                });
            }
        }
        let mut outcome = flow.outcome();
        for cwd in [&mut outcome.success, &mut outcome.failure] {
            if alternative && cwd.branches_from(&self.cwd) {
                cwd.mark_unknown();
            }
            cwd.merge(extra.clone());
            cwd.cdpath |= scope.cdpath;
            cwd.replaced_cd |= scope.replaced_cd;
        }
        outcome
    }

    /// PowerShell から .NET の入出力を直接呼ぶ書き込み。コマンドの形をしていないので、
    /// 文字列の中の絶対パスを拾って確かめる。書き先を特定できなければ確認へ回す。
    fn dotnet_write_rules(&self, command: &str, hits: &mut Vec<RuleHit>) {
        if !dotnet_writer(command) {
            return;
        }
        let targets = absolute_literals(command);
        if targets.is_empty() {
            hits.push(ask(
                rule::PATH_UNRESOLVABLE,
                ".NET の呼び出しによる書き込み先を特定できない",
            ));
        }
        for target in targets {
            self.write_path(&target, hits);
        }
    }

    fn eval_segment(
        &mut self,
        segment: &[Word],
        check: SegmentCheck<'_>,
        hits: &mut Vec<RuleHit>,
        nested: &mut Vec<(String, Syntax)>,
    ) {
        if self.overrides.is_some() {
            // 代入の値、台本の中の文字列など、引数の形をしていない場所も見る。
            let all: Vec<&Word> = segment.iter().collect();
            let read = all.iter().enumerate();
            let read = read.filter(|(at, _)| !bulk::left_out(&all, *at));
            let found = read.map(|(_, word)| word).find_map(|word| {
                self.cwd.known().find_map(|cwd| {
                    self.locator
                        .data_in_word(cwd, &word.text)
                        .or_else(|| self.locator.data_in_word(cwd, &word.raw))
                })
            });
            hits.extend(found.map(|found| data_denied(&found)));
        }
        for word in segment.iter().filter(|w| w.redirect_target) {
            if !is_null_device(&word.text) {
                self.write_path(&word.text, hits);
            }
        }

        let mut words: Vec<_> = segment.iter().filter(|w| !w.redirect_target).collect();
        // PowerShellの `$x = <コマンド>` は、右側を動かす。
        if check.syntax == Syntax::PowerShell
            && let [target, sign, _, ..] = words.as_slice()
            && target.raw.starts_with('$')
            && sign.raw == "="
        {
            words.drain(..2);
        }
        if self.overrides.is_some() {
            let program = moved_program(&words);
            always::environment(self.ctx, segment, &program, hits);
            if let Some(given) = &self.ctx.given {
                hits.extend(products::environment(given, segment, &program));
            }
        }
        let mut generated;
        self.cdpath |= words.iter().any(|w| w.assignment() == Some("CDPATH"));
        let mut uncertain = false;
        let mut rest = check.rest;
        let mut xargs = false;
        loop {
            let Some(first) = words.first() else { return };
            let name = program_name(&first.text);
            if matches!(
                first.raw.as_str(),
                "then" | "if" | "elif" | "else" | "while" | "until" | "do" | "!"
            ) {
                uncertain = true;
                words.remove(0);
            } else if is_env_assignment(first) {
                words.remove(0);
            } else {
                if let Some((bindings, index)) = check.names
                    && !first.raw.is_empty()
                {
                    if let Some(fields) = command_fields(first, bindings, index) {
                        // 翻訳された名前は環境依存。原文が固定でも動的な名前の検査を残す。
                        if first.raw.contains("$\"") && name != "acz" {
                            self.dynamic_rules(&words[1..], hits);
                        }
                        let mut rewritten: Vec<_> = fields
                            .into_iter()
                            .map(|text| Word {
                                // env は展開後の A=b も代入として受け取る。
                                // それ以外は原文を持たず、再び変数や引用として展開しない。
                                raw: if let Some((key, _)) = text.split_once('=')
                                    && variable_name(key)
                                {
                                    format!("{key}=")
                                } else {
                                    String::new()
                                },
                                text,
                                quoted: true,
                                redirect_target: false,
                            })
                            .collect();
                        rewritten.extend(words[1..].iter().copied().cloned());
                        if check.expanded {
                            words.clear();
                            generated = rewritten;
                            words = generated.iter().collect();
                            continue;
                        }
                        // 元の名前での判定と現在地の流れは残す。別解釈の子シェルは
                        // env -C などを反映したその解釈の現在地から検査する。
                        let mut other = Scope {
                            cwd: self.cwd.clone(),
                            failure: None,
                            ..*self
                        };
                        let mut children = Vec::new();
                        other.eval_segment(
                            &rewritten,
                            SegmentCheck {
                                expanded: true,
                                ..check
                            },
                            hits,
                            &mut children,
                        );
                        for (body, syntax) in children {
                            other.eval_command(&body, syntax, check.depth + 1, hits);
                        }
                    } else if name != "acz"
                        && first.raw.contains(['$', '`'])
                        && shell::command_literal(&first.raw).is_none()
                    {
                        self.dynamic_rules(&words[1..], hits);
                        if always::computed_name(&first.raw)
                            && !check.value
                            && !(self.loose && is_expression(&words))
                        {
                            hits.push(unnamed());
                        }
                    }
                }
                let unnamed_elsewhere = match check.syntax {
                    Syntax::PowerShell => check.called && always::computed_name(&first.raw),
                    Syntax::Cmd => always::computed_in_cmd(&first.raw),
                    Syntax::Shell => {
                        (self.loose && always::computed_in_cmd(&first.raw))
                            || (!first.quoted
                                && !first.raw.contains(['$', '`'])
                                && !first.raw.starts_with('[')
                                && always::computed_name(&first.raw))
                    }
                };
                if unnamed_elsewhere && !check.value && self.overrides.is_some() {
                    hits.push(unnamed());
                }
                if name == "sudo" || name == "doas" {
                    hits.push(ask(rule::OS_CHANGE, format!("権限を上げて実行: {name}")));
                    words.remove(0);
                    while words.first().is_some_and(|w| is_flag(&w.text, false)) {
                        words.remove(0);
                    }
                } else if name == "env" {
                    self.process_local = true;
                    words.remove(0);
                    while let Some(word) = words.first() {
                        let arg = word.text.as_str();
                        if let Some((target, used)) = directory_option(&words, "--chdir") {
                            self.change_directory(target, false, false, hits);
                            words.drain(..used);
                        } else if matches!(arg, "-u" | "--unset" | "-a" | "--argv0")
                            && words.len() > 1
                        {
                            words.drain(..2);
                        } else if is_flag(arg, false) || is_env_assignment(word) {
                            if arg.starts_with("-S") || arg.starts_with("--split-string") {
                                hits.push(RuleHit {
                                    hard: true,
                                    ..surely(rule::UNEVALUABLE, "env の引数の再分割")
                                });
                            }
                            words.remove(0);
                        } else {
                            break;
                        }
                    }
                } else if WRAPPERS.contains(&name.as_str()) {
                    xargs |= name == "xargs";
                    if name == "xargs" && rest == Rest::None {
                        rest = Rest::Computed;
                    }
                    words.remove(0);
                    while words.first().is_some_and(|w| {
                        is_flag(&w.text, false) || is_env_assignment(w) || is_wrapper_value(&w.text)
                    }) {
                        words.remove(0);
                    }
                } else {
                    break;
                }
            }
        }
        let Some((first, args)) = words.split_first() else {
            return;
        };
        let program = program_name(&first.text);

        self.replaced_cd |= match program.as_str() {
            "alias" => args.iter().any(|a| a.text.starts_with("cd=")),
            "function" => args.first().is_some_and(|a| a.text == "cd"),
            _ => false,
        };

        // 移動の追跡では通常の引数や出力先をファイルとして照会しない。
        if self.overrides.is_none()
            && !changes_directory(&program)
            && !matches!(
                program.as_str(),
                "eval" | "iex" | "invoke-expression" | "source" | "."
            )
        {
            return;
        }

        // アプリ自身の `acz`。できることは、サーバーが会話の鍵で確かめる。
        if let Some(given) = self.ctx.given.as_ref().filter(|_| self.overrides.is_some())
            && products::is_product(&program)
        {
            let args: Vec<&str> = args.iter().map(|w| w.text.as_str()).collect();
            hits.extend(products::check(given, &program, &args));
            hits.extend(products::files(given, self.locator, &self.cwd, &args));
            return;
        }
        if program == "acz" {
            return;
        }

        // ラッパーや代入を伴う移動は、単純な組み込みの成功とみなさない。
        self.stable &= segment.first().is_some_and(|word| word.raw == program);
        let before = self.cwd.clone();
        if matches!(program.as_str(), "make" | "gmake") {
            self.process_local = true;
            let mut rest = args;
            while !rest.is_empty() && rest[0].text != "--" {
                if let Some((target, used)) = directory_option(rest, "--directory") {
                    self.change_directory(target, false, false, hits);
                    rest = &rest[used..];
                } else {
                    rest = &rest[1..];
                }
            }
        }
        if self.overrides.is_some() {
            let reader = matches!(
                program.as_str(),
                "grep"
                    | "egrep"
                    | "fgrep"
                    | "cat"
                    | "ls"
                    | "head"
                    | "tail"
                    | "wc"
                    | "stat"
                    | "get-content"
                    | "get-childitem"
                    | "select-string"
            ) || program == "rg"
                && !args.iter().any(|arg| arg.text.starts_with("--pre"));
            let read = (0..args.len()).filter(|at| !bulk::left_out(&words, at + 1));
            let read: Vec<&Word> = read.map(|at| args[at]).collect();
            self.generic_arg_rules(&read, self.tracked && reader, hits);
        }
        if matches!(
            program.as_str(),
            "eval" | "iex" | "invoke-expression" | "source" | "."
        ) {
            // PowerShellの `. $x 引数` も、名前の決まらない呼び出し。
            if check.syntax == Syntax::PowerShell
                && program == "."
                && args.len() > 1
                && always::computed_name(&args[0].raw)
            {
                hits.push(unnamed());
            }
            self.inline_script(&program, args, check.depth, hits);
        } else if program == "git" {
            self.git_rules(
                args,
                rest,
                check.redirected_or_backticks,
                check.revisions,
                hits,
            );
        } else {
            self.program_rules(&program, args, hits, nested);
            if self.overrides.is_some() {
                self.ward_rules(&program, args, hits);
                let feed = bulk::Feed {
                    piped: check.piped,
                    xargs,
                    powershell: check.syntax == Syntax::PowerShell,
                };
                self.bulk_rules(&program, args, feed, hits);
                self.outward_rules(&program, args, rest, check, nested.is_empty(), hits);
            }
        }
        if uncertain && let Some(failure) = &mut self.failure {
            failure.merge(before.clone());
            self.cwd.merge(before);
        }
    }

    /// eval と Invoke-Expression は親シェルの中で実行される。
    /// source と . の入力ファイルは開かず、動的な台本と同じく現在地を不明にする。
    fn inline_script(
        &mut self,
        program: &str,
        args: &[&Word],
        depth: usize,
        hits: &mut Vec<RuleHit>,
    ) {
        let ps = matches!(program, "iex" | "invoke-expression");
        let args = match args {
            [flag, rest @ ..]
                if (ps && flag.text.eq_ignore_ascii_case("-command"))
                    || (program == "eval" && flag.text == "--") =>
            {
                rest
            }
            _ => args,
        };
        let literal = !matches!(program, "source" | ".")
            && !args.is_empty()
            && args.iter().all(|w| {
                let quoted = w.raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\''))
                    == Some(&w.text)
                    || w.raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) == Some(&w.text);
                (quoted || w.raw == w.text && !w.text.contains(['*', '?', '[', '~', '\\']))
                    && (ps || !w.text.contains('\\'))
                    && !w.text.contains(['$', '`', '%'])
            });
        if !matches!(program, "source" | ".") {
            hits.push(RuleHit {
                always: !literal,
                ..ask(
                    rule::UNEVALUABLE,
                    format!("現在のシェルで台本を実行: {program}"),
                )
            });
        }
        if !literal {
            self.cwd.mark_unknown();
            self.failure = Some(self.cwd.clone());
            self.cdpath = true;
            return;
        }
        let body = args
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let syntax = if ps {
            Syntax::PowerShell
        } else {
            Syntax::Shell
        };
        let result = self.eval_command(&body, syntax, depth + 1, hits);
        self.replaced_cd |= result.success.replaced_cd;
        self.cdpath |= body.contains("CDPATH") || result.success.unknown();
        self.cwd = result.success;
        self.failure = Some(result.failure);
    }

    /// 書かせない場所。
    fn ward_rules(&self, program: &str, args: &[&Word], hits: &mut Vec<RuleHit>) {
        let texts: Vec<&str> = args.iter().map(|w| w.text.as_str()).collect();
        let places: Vec<(&str, Vec<Located>)> = texts
            .iter()
            .filter(|t| !t.starts_with('-'))
            .map(|t| (*t, self.cwd.locate(self.locator, t, false)))
            .collect();
        hits.extend(self.locator.ward_program(program, &places));
    }

    /// 公開と課金。別の道具に渡す文章の中も見る。
    fn outward_rules(
        &self,
        program: &str,
        args: &[&Word],
        rest: Rest,
        check: SegmentCheck<'_>,
        opaque: bool,
        hits: &mut Vec<RuleHit>,
    ) {
        let texts: Vec<&str> = args.iter().map(|w| w.text.as_str()).collect();
        if matches!(program, "alias" | "set-alias" | "new-alias" | "doskey") {
            let known = |name: &String| {
                let name = publish::named(name);
                publish::is_outward(&name) || (name == "git" && !self.ctx.push_broker)
            };
            if texts.iter().any(|t| publish::tokens(t).iter().any(known)) {
                hits.push(surely(
                    rule::UNEVALUABLE,
                    "外へ書き込む道具に、別の名前を付ける",
                ));
            }
        }
        // `pub\lish` は、POSIXのシェルでは `publish` になる。
        let unescaped: Vec<String> = args
            .iter()
            .map(|w| {
                let escaped = check.syntax == Syntax::Shell && w.raw.contains(['\\', '$']);
                let literal = escaped.then(|| shell::command_literal(&w.raw)).flatten();
                literal.unwrap_or_else(|| w.text.clone())
            })
            .collect();
        let unescaped: Vec<&str> = unescaped.iter().map(String::as_str).collect();
        let more = rest == Rest::Computed;
        let found = publish::classify(program, &texts, more)
            .or_else(|| publish::classify(program, &unescaped, more));
        if let Some(given) = &self.ctx.given
            && !always::only_text(program)
        {
            hits.extend(products::calls_screen(given, &texts.join(" ")));
        }
        if let Some(found) = found {
            hits.push(always::outward(found));
        } else if !always::only_text(program)
            && !publish::is_sender(program)
            && (opaque || !always::is_shell(program))
        {
            // 引数に、別のコマンドや台本が入っていることがある。
            // このコマンド自身が権限を変えるかは、`ward_rules` で見ている。
            hits.extend(self.locator.wards_in_text(&texts.join(" ")));
            let mut words = texts;
            if !publish::is_outward(program) {
                words.insert(0, program);
            }
            always::script(self.ctx, program, &words.join(" "), hits);
        }
        if check.piped && always::reads_script_from_input(program, &unescaped) {
            always::script(self.ctx, program, check.whole, hits);
        }
    }

    /// どのコマンドでも見る規則。守るデータ領域、外の DB 実体、秘密のファイル。
    fn generic_arg_rules(&self, args: &[&Word], reader: bool, hits: &mut Vec<RuleHit>) {
        for arg in args {
            let text = arg.text.as_str();
            if is_flag(text, false) && !text.contains('=') {
                continue;
            }
            let value = match text.split_once('=') {
                Some((_, value)) if !value.is_empty() => value,
                _ => text,
            };
            let locations = self.cwd.locate(self.locator, value, false);
            self.check_argument(value, &locations, reader, hits);
        }
    }

    fn check_argument(
        &self,
        value: &str,
        locations: &[Located],
        reader: bool,
        hits: &mut Vec<RuleHit>,
    ) {
        // 検索式や読み取り引数は、現在地の不明だけで DB 操作にしない。
        // リダイレクトは別に write_path で判定する。
        if !reader {
            self.check_unknown_db(value, locations, hits);
        }
        let prior = self.root_guard(locations, value);
        for located in locations.iter().chain(&prior) {
            if located.in_data {
                hits.push(data_denied(value));
            } else if located.is_db_file()
                && located.location != Location::Inside
                && !(reader && self.cwd.unknown() && located.lexical.is_none())
            {
                hits.push(ask(
                    rule::EXTERNAL_DB_ACCESS,
                    format!("worktree の外にある DB 実体への直接の操作: {value}"),
                ));
            }
            if Self::protected(located, value) {
                hits.push(ask(
                    rule::PROTECTED_FILE,
                    format!("秘密を含みうるファイル: {value}"),
                ));
            }
        }
    }

    fn protected(located: &Located, raw: &str) -> bool {
        is_protected_file(raw)
            || located
                .lexical
                .iter()
                .chain(&located.real)
                .any(|p| is_protected_file(&p.to_string_lossy()))
    }

    fn check_unknown_db(&self, raw: &str, targets: &[Located], hits: &mut Vec<RuleHit>) {
        if self.cwd.unknown()
            && self.locator.shell_path(None, raw).is_none()
            && targets.iter().any(Located::is_db_file)
        {
            hits.push(RuleHit {
                hard: true,
                ..ask(
                    rule::PATH_UNRESOLVABLE,
                    format!("現在地が不明な相対パス: {raw}"),
                )
            });
        }
    }

    fn root_guard(&self, targets: &[Located], raw: &str) -> Option<Located> {
        // 根からの解釈で守っていたデータ領域や秘密のファイルを、曖昧な移動で見落とさない。
        if targets.iter().any(|p| p.location != Location::Inside) {
            let root = self.locator.locate(raw);
            if root.in_data || Self::protected(&root, raw) || root.location == Location::LinkEscape
            {
                return Some(root);
            }
        }
        None
    }

    fn write_path(&self, raw: &str, hits: &mut Vec<RuleHit>) {
        if self.overrides.is_none() {
            return;
        }
        let targets = self.cwd.locate(self.locator, raw, false);
        self.check_unknown_db(raw, &targets, hits);
        // 有効化スクリプトの後に作業フォルダを明示したとき、直下の通常ファイルは
        // 既知の候補がすべて範囲内なら通す。親参照・変数・DB は対象外。
        let local_output = self.cwd.has_relative_base()
            && plain_name(raw)
            && targets.iter().all(|p| {
                !p.is_db_file() && (p.location == Location::Inside || p.lexical.is_none())
            });
        let prior = self.root_guard(&targets, raw);
        for mut located in targets.into_iter().chain(prior) {
            if local_output && located.lexical.is_none() {
                continue;
            }
            if !located.is_db_file()
                && let Some(name) = located.real.as_ref().and_then(|p| p.file_name())
            {
                located.file_name = name.to_string_lossy().into_owned();
            }
            hits.extend(path_hits(&located, FileOp::Write, raw));
            hits.extend(self.locator.ward_hits(&located, FileOp::Write));
            if !is_protected_file(raw) && Self::protected(&located, raw) {
                hits.push(ask(
                    rule::PROTECTED_FILE,
                    format!("秘密を含みうるファイル: {raw}"),
                ));
            }
        }
    }

    fn check_write_targets(
        &self,
        args: &[&Word],
        last_only: bool,
        cmd_style: bool,
        hits: &mut Vec<RuleHit>,
    ) {
        // 内容や種類を渡す引数の値は、パスではない。
        let takes_plain_value = |flag: &str| {
            let flag = flag.to_ascii_lowercase();
            ["-value", "-itemtype", "-encoding", "-filter"]
                .iter()
                .any(|full| ps_flag(&flag, full, 2))
        };
        let mut targets: Vec<&str> = Vec::new();
        let mut skip_next = false;
        for text in args.iter().map(|w| w.text.as_str()) {
            if std::mem::take(&mut skip_next) {
                continue;
            }
            if let Some((option, path)) = text.split_once(':')
                && matches!(
                    option.to_ascii_lowercase().as_str(),
                    "-path" | "-literalpath" | "-lp" | "-destination" | "-filepath"
                )
            {
                targets.push(path);
            } else if is_flag(text, cmd_style) {
                skip_next = takes_plain_value(text);
            } else {
                targets.push(text);
            }
        }
        if last_only {
            targets = targets.split_off(targets.len().saturating_sub(1));
        }
        for target in targets {
            self.write_path(target, hits);
        }
    }

    // 通常の引数検査（データ領域、秘密）に加え、名前が確定しない場合の危険な形だけを拾う。
    fn dynamic_rules(&self, words: &[&Word], hits: &mut Vec<RuleHit>) {
        let args: Vec<_> = words.iter().map(|w| w.text.as_str()).collect();
        if args.iter().any(|a| a.eq_ignore_ascii_case("push")) {
            hits.push(self.possible_push("コマンド名が不明な push"));
        }
        let (recursive, force, broad) = Self::delete_flags(&args, true);
        let deletion = recursive || force;
        // 変数経由の sed かもしれない。出力先も引数として検査するが、
        // 書き込みが確定していないので拒否にはしない。
        let mut scripts = Vec::new();
        sed_write_targets(&args, &mut scripts);
        let outputs = scripts
            .into_iter()
            .flatten()
            .filter(|script| script.contains(['w', 'W']))
            .flat_map(crate::sed::parse)
            .filter_map(|effect| match effect {
                crate::sed::Effect::Write(path) if looks_like_path(path) => Some(path),
                _ => None,
            });
        let options = args
            .iter()
            .filter(|a| a.starts_with('-') && a.contains('='))
            .copied();
        for path in path_args(&args, true)
            .flat_map(|a| a.split(','))
            .chain(options)
            .chain(outputs)
        {
            let path = path.split_once('=').map_or(path, |(_, value)| value);
            let locations = self.cwd.locate(self.locator, path, deletion);
            self.check_argument(path, &locations, false, hits);
            // 外の現在地でも wait や数値をパスと決めつけない。削除では裸の名前も対象。
            let outside = (deletion || looks_like_path(path))
                && locations
                    .iter()
                    .any(|l| matches!(l.location, Location::Outside | Location::LinkEscape));
            let unknown = locations
                .iter()
                .any(|l| l.location == Location::Unresolvable);
            let hard = deletion && (outside || unknown);
            if hard
                || broad
                || recursive && force
                || outside
                || locations.iter().any(Located::is_db_file)
            {
                hits.push(RuleHit {
                    hard,
                    ..ask(
                        rule::UNEVALUABLE,
                        format!("コマンド名が不明な操作の対象: {path}"),
                    )
                });
            }
        }
    }

    fn delete_flags(args: &[&str], cmd_style: bool) -> (bool, bool, bool) {
        let mut recursive = false;
        let mut force = false;
        let mut broad_cmd = false;
        for arg in args.iter().take_while(|a| **a != "--") {
            let lower = arg.to_ascii_lowercase();
            let flag = lower.split(':').next().unwrap_or_default();
            broad_cmd |= cmd_style && flag == "/s";
            if matches!(flag, "--recursive" | "/s") || ps_flag(flag, "-recurse", 2) {
                recursive = true;
            } else if matches!(flag, "--force" | "/f") || ps_flag(flag, "-force", 2) {
                force = true;
            } else if flag.starts_with('-') && !flag.starts_with("--") && flag.len() <= 5 {
                recursive |= flag.contains('r');
                force |= flag.contains('f');
            }
        }
        (recursive, force, broad_cmd)
    }

    fn delete_rules(&self, program: &str, args: &[&str], cmd_style: bool, hits: &mut Vec<RuleHit>) {
        let (recursive, force, broad_cmd) = Self::delete_flags(args, cmd_style);
        if !(recursive && force || broad_cmd) {
            return;
        }

        let mut only_scratch = true;
        let mut found = false;
        let mut unknown = false;
        for target in path_args(args, cmd_style)
            .flat_map(|arg| arg.strip_suffix(',').unwrap_or(arg).split(','))
        {
            found = true;
            for located in self.cwd.locate(self.locator, target, true) {
                only_scratch &= located.in_scratch;
                match located.location {
                    Location::Outside | Location::LinkEscape if located.failed_cd_only => {
                        unknown = true;
                    }
                    Location::Outside | Location::LinkEscape => {
                        hits.push(RuleHit {
                            rule: rule::DESTRUCTIVE_DELETE_OUTSIDE_WORKTREE,
                            verdict: Verdict::Deny,
                            hard: true,
                            always: false,
                            detail: format!("worktree 外への破壊的な削除: {target}"),
                        });
                        return;
                    }
                    Location::Unresolvable => unknown = true,
                    Location::Inside => {}
                }
            }
        }
        if !found || unknown || !only_scratch {
            hits.push(RuleHit {
                hard: !found || unknown,
                ..ask(
                    rule::DESTRUCTIVE_DELETE,
                    format!("広い範囲を強制的に削除: {program} {}", args.join(" ")),
                )
            });
        }
    }

    fn change_directory(&mut self, target: &str, shell: bool, push: bool, hits: &mut Vec<RuleHit>) {
        let (locations, mut next) =
            self.cwd
                .resolve_move(self.locator, target, push, self.tracked && shell);
        self.check_argument(target, &locations, false, hits);
        if self.tracked
            && shell
            && (self.replaced_cd
                || target.contains("$OLDPWD")
                || target.contains("${OLDPWD}")
                || target.is_empty())
        {
            next.merge(self.cwd.history());
        }
        if shell
            && self.cdpath
            && self.locator.shell_path(None, target).is_none()
            && !matches!(target.split('/').next(), Some("." | ".."))
            && !next.unknown()
        {
            next.mark_unknown();
        }
        if locations
            .iter()
            .any(|p| p.lexical.is_some() && p.location != Location::Inside)
            || (next.unknown() && !next.has_relative_base())
        {
            hits.push(ask(
                rule::CD_OUTSIDE_WORKTREE,
                format!("移動先が worktree 内か確認できない: {target}"),
            ));
        }
        if shell {
            self.failure = Some(self.cwd.failed_move(
                self.locator,
                target,
                self.stable && !next.unknown(),
            ));
        }
        self.cwd = next;
    }

    fn program_rules(
        &mut self,
        program: &str,
        args: &[&Word],
        hits: &mut Vec<RuleHit>,
        nested: &mut Vec<(String, Syntax)>,
    ) {
        let texts: Vec<&str> = args.iter().map(|w| w.text.as_str()).collect();
        let lower: Vec<String> = texts.iter().map(|t| t.to_ascii_lowercase()).collect();
        let sub = lower
            .iter()
            .find(|a| !a.starts_with('-'))
            .map(String::as_str)
            .unwrap_or("");
        let cmd_style = CMD_STYLE.contains(&program);
        let join_from = |index: usize| texts[index..].join(" ");

        if WRITE_ALL_ARGS.contains(&program) {
            self.check_write_targets(args, false, cmd_style, hits);
        } else if WRITE_LAST_ARG.contains(&program) {
            self.check_write_targets(args, true, cmd_style, hits);
        }

        if KEEPS_SOURCE_WRITABLE.contains(&program) || (program == "cp" && hard_links(&texts)) {
            // 移す元は消え、別の名前を付けた先から書くと、元も変わる。
            for target in path_args(&texts, cmd_style) {
                let located = self.cwd.locate(self.locator, target, false);
                if located.iter().any(|located| located.read_only) {
                    hits.push(data_denied(target));
                }
            }
        }

        let mut scripts = Vec::new();
        let targets = if matches!(program, "sed" | "gsed") {
            sed_write_targets(&texts, &mut scripts)
        } else {
            extra_write_targets(program, &texts)
        };
        for target in targets {
            self.write_path(target, hits);
        }
        if !scripts.is_empty() {
            use crate::sed::Effect;
            // -e の間も改行。-f の中身は開かず、前後の式は独立して検査する。
            if scripts.contains(&None) {
                hits.push(ask(rule::UNEVALUABLE, "sed の外部の式を評価できない"));
            }
            for group in scripts.split(Option::is_none) {
                let script = group
                    .iter()
                    .flatten()
                    .copied()
                    .collect::<Vec<_>>()
                    .join("\n");
                for effect in crate::sed::parse(&script) {
                    match effect {
                        Effect::Write(path) => self.write_path(path, hits),
                        Effect::Run(body) => nested.push((body.to_owned(), Syntax::Shell)),
                        Effect::Unknown => hits.push(ask(
                            rule::UNEVALUABLE,
                            "sed の出力先または実行内容を特定できない",
                        )),
                    }
                }
            }
        }

        match program {
            // ---- 破壊的な削除と、権限の一括変更 ----
            "rm" | "del" | "erase" | "rmdir" | "rd" | "remove-item" | "ri" => {
                self.delete_rules(program, &texts, cmd_style, hits);
            }
            "chmod" | "chown" | "chgrp" => {
                let recursive = texts.iter().any(|a| {
                    *a == "--recursive"
                        || (a.starts_with('-') && !a.starts_with("--") && a.contains('R'))
                });
                if recursive {
                    hits.push(ask(
                        rule::RECURSIVE_PERMISSION_CHANGE,
                        format!("権限・所有者の一括変更: {program}"),
                    ));
                }
            }
            "icacls" | "takeown" | "cacls" => hits.push(ask(
                rule::RECURSIVE_PERMISSION_CHANGE,
                format!("権限・所有者の変更: {program}"),
            )),

            // ---- 作業ディレクトリの移動 ----
            _ if changes_directory(program) => {
                let mut paths = path_args(&texts, false).filter(|a| !a.eq_ignore_ascii_case("/d"));
                let target = paths.next().unwrap_or("");
                let ambiguous = paths.next().is_some()
                    || matches!(target, "-" | "+")
                    || (program == "pushd" && target.starts_with('+'));
                // 単純な cd と pushd のみ実在を検査する。オプションや別名の解釈は推測しない。
                self.stable &= matches!(program, "cd" | "pushd")
                    && args.len() == 1
                    && (args[0].raw == target
                        || args[0].raw == format!("\"{target}\"")
                        || !target.contains('$') && args[0].raw == format!("'{target}'"));
                if matches!(program, "popd" | "pop-location") {
                    hits.push(ask(rule::CD_OUTSIDE_WORKTREE, "移動履歴から現在地を戻す"));
                    self.cwd = if args.is_empty() {
                        self.cwd.popped(self.tracked)
                    } else {
                        let mut uncertain = self.cwd.clone();
                        uncertain.mark_unknown();
                        uncertain
                    };
                    self.failure = Some(self.cwd.clone());
                } else {
                    let push = matches!(program, "pushd" | "push-location");
                    if push && (ambiguous || target.is_empty() || args.len() != 1) {
                        self.cwd.mark_unknown();
                        self.failure = Some(self.cwd.clone());
                        hits.push(ask(
                            rule::CD_OUTSIDE_WORKTREE,
                            "移動履歴の操作を特定できない",
                        ));
                    } else {
                        self.change_directory(
                            if ambiguous { "" } else { target },
                            true,
                            push,
                            hits,
                        );
                    }
                }
            }
            "dd" => {
                for target in texts.iter().filter_map(|a| a.strip_prefix("of=")) {
                    self.write_path(target, hits);
                }
            }

            "net" if matches!(sub, "user" | "localgroup" | "share" | "use" | "accounts") => {
                hits.push(ask(rule::OS_CHANGE, format!("OS の設定変更: net {sub}")));
            }
            "set-itemproperty" | "new-itemproperty" | "remove-itemproperty" | "sp"
                if lower
                    .iter()
                    .any(|a| a.starts_with("hk") || a.starts_with("registry::")) =>
            {
                hits.push(ask(rule::OS_CHANGE, "レジストリの変更"));
            }
            "start-process" | "saps" | "start"
                if lower
                    .windows(2)
                    .any(|w| ps_flag(&w[0], "-verb", 2) && w[1] == "runas") =>
            {
                hits.push(ask(
                    rule::OS_CHANGE,
                    "権限を上げて実行: Start-Process -Verb RunAs",
                ));
            }

            // ---- 難読化と、別のシェルへの受け渡し ----
            "bash" | "sh" | "zsh" | "dash" | "ksh" | "fish" => {
                let position = texts
                    .iter()
                    .position(|a| a.starts_with('-') && !a.starts_with("--") && a.ends_with('c'));
                if let Some(script) = position.and_then(|index| texts.get(index + 1)) {
                    nested.push((script.to_string(), Syntax::Shell));
                }
            }
            "cmd" => {
                if let Some(index) = lower.iter().position(|a| a == "/c" || a == "/k") {
                    nested.push((join_from(index + 1), Syntax::Cmd));
                }
            }
            "powershell" | "pwsh" => {
                if lower.iter().any(|a| ps_flag(a, "-encodedcommand", 2)) {
                    hits.push(surely(
                        rule::UNEVALUABLE,
                        "符号化されたコマンドは評価できない: -EncodedCommand",
                    ));
                } else if let Some(index) = lower.iter().position(|a| ps_flag(a, "-command", 2)) {
                    nested.push((join_from(index + 1), Syntax::PowerShell));
                } else if !lower.iter().any(|a| ps_flag(a, "-file", 2)) {
                    let rest: Vec<&str> = texts
                        .iter()
                        .copied()
                        .filter(|a| !a.starts_with('-'))
                        .collect();
                    if !rest.is_empty() {
                        nested.push((rest.join(" "), Syntax::PowerShell));
                    }
                }
            }

            _ if OS_PROGRAMS.contains(&program) => hits.push(ask(
                rule::OS_CHANGE,
                format!("OS の設定・権限の変更: {program}"),
            )),
            "sqlite3" => {
                // DB を指す引数が無い、または解決できないときも確認に回す。
                let unresolved = texts
                    .iter()
                    .filter(|a| !a.starts_with('-'))
                    .take(1)
                    .any(|db| {
                        self.cwd
                            .locate(self.locator, db, false)
                            .iter()
                            .any(|p| p.location == Location::Unresolvable)
                    });
                if unresolved {
                    hits.push(RuleHit {
                        hard: self.cwd.unknown(),
                        ..ask(rule::PATH_UNRESOLVABLE, "sqlite3 の対象を解決できない")
                    });
                }
            }
            _ => {}
        }
    }

    /// push かもしれないが、文字列からは確かめられない操作。
    /// 禁止の一覧を読めない間は拒否し、読めるときは確認する。
    fn possible_push(&self, detail: impl Into<String>) -> RuleHit {
        match &self.ctx.no_push {
            NoPushList::Unreadable => push_denied(detail),
            NoPushList::Listed(roots) => RuleHit {
                hard: !roots.is_empty(),
                ..surely(rule::UNEVALUABLE, detail)
            },
        }
    }

    /// Gitが別のコマンドを動かす書き方と、pushの以外の送信、仲介役の設定の変更。
    fn git_scripts(
        &self,
        sub: &str,
        rest: &[&str],
        before: &[&str],
        dodges: bool,
        hits: &mut Vec<RuleHit>,
    ) {
        let executes = matches!(
            sub,
            "submodule" | "bisect" | "filter-branch" | "config" | "difftool"
        ) || (sub == "rebase"
            && rest
                .iter()
                .any(|a| a.starts_with("-x") || a.starts_with("--exec")));
        if executes {
            always::script(self.ctx, "git", &rest.join(" "), hits);
        }
        always::script(self.ctx, "git", &before.join("\n"), hits);
        if matches!(sub, "send-email" | "imap-send")
            || (matches!(sub, "svn" | "p4")
                && rest
                    .iter()
                    .any(|a| matches!(*a, "dcommit" | "submit" | "commit")))
        {
            hits.push(surely(
                rule::NETWORK_SEND,
                format!("外部への送信: git {sub}"),
            ));
        }
        if sub == "credential" && rest.contains(&"fill") {
            hits.push(surely(
                rule::SECRET_READ,
                "鍵を画面に出す操作: git credential",
            ));
        }
        let reads = rest.iter().any(|a| {
            a.starts_with("--get") || matches!(*a, "--list" | "-l" | "get" | "list" | "--unset")
        });
        if self.ctx.push_broker
            && sub == "config"
            && !reads
            && (dodges || rest.iter().any(|a| always::broker_setting(a)))
        {
            hits.push(surely(
                rule::GIT_PUSH_UNSCANNED,
                "送り先の読み替えかフックの設定を変える（この後のpushは、検査していないことがある）",
            ));
        }
    }

    fn git_rules(
        &mut self,
        words: &[&Word],
        more: Rest,
        redirected_or_backticks: bool,
        revisions: &[&str],
        hits: &mut Vec<RuleHit>,
    ) {
        let args: Vec<_> = words.iter().map(|w| w.text.as_str()).collect();
        // サブコマンドの前に置ける全体の引数を読み飛ばす。操作するリポジトリの指定は覚えておく。
        let mut index = 0;
        let mut simple = !redirected_or_backticks;
        let mut targets = Vec::new();
        let mut git_dir = false;
        // `-c alias.<名前>=<中身>` で、その場で付けた別名。
        let mut aliases = Vec::new();
        // 仲介役を外し得る、その場の設定。
        let mut dodges = false;
        self.process_local = true;
        while let Some(arg) = args.get(index) {
            if !arg.starts_with('-') {
                break;
            }
            simple &= matches!(*arg, "-C" | "--no-pager");
            dodges |= always::dodges_broker(arg)
                || (*arg == "-c"
                    && args
                        .get(index + 1)
                        .is_some_and(|s| always::broker_setting(s)));
            match *arg {
                "-C" | "--git-dir" | "--work-tree" => {
                    let target = args.get(index + 1).copied().unwrap_or("");
                    git_dir |= *arg == "--git-dir";
                    targets.push((*arg == "-C", target));
                    index += 2;
                }
                "--exec-path" if args.get(index + 1).is_some_and(|s| !s.starts_with('-')) => {
                    index += 2
                }
                "-c" => {
                    aliases.extend(args.get(index + 1).and_then(|s| inline_alias(s)));
                    index += 2;
                }
                "--namespace" | "--config-env" => index += 2,
                other if other.starts_with("--git-dir=") || other.starts_with("--work-tree=") => {
                    let target = other.split_once('=').map_or("", |(_, v)| v);
                    git_dir |= other.starts_with("--git-dir=");
                    targets.push((false, target));
                    index += 1;
                }
                other if other.starts_with("-C") => {
                    targets.push((true, &other[2..]));
                    index += 1;
                }
                other if other.starts_with('-') => {
                    aliases.extend(other.strip_prefix("-c").and_then(inline_alias));
                    index += 1;
                }
                _ => break,
            }
        }
        let read_only = simple
            && targets.len() == 1
            && words
                .get(index..)
                .is_some_and(|args| read_only_git(args, revisions));
        // 外のパスを明示した status は、承認モードに判断を委ねる。
        let status = args.get(index) == Some(&"status");
        // -C を順に適用した後で --git-dir と --work-tree を解決する。
        let mut repositories = Vec::new();
        for &(change, target) in targets
            .iter()
            .filter(|(change, _)| *change)
            .chain(targets.iter().filter(|(change, _)| !*change))
        {
            if read_only
                && shell_variable(target)
                && self.locator.shell_path(None, target).is_none()
            {
                continue;
            }
            let target = if change && target.is_empty() {
                "."
            } else {
                target
            };
            let (locations, destinations) =
                self.cwd.resolve_move(self.locator, target, false, false);
            self.check_argument(target, &locations, false, hits);
            if locations.iter().any(|located| {
                located.location != Location::Inside
                    && !(read_only
                        && self.cwd.unknown()
                        && plain_name(target)
                        && located.lexical.is_none())
                    && !(read_only
                        && !status
                        && located.location == Location::Outside
                        && !located.in_data)
            }) {
                hits.push(ask(
                    rule::GIT_OUTSIDE_WORKTREE,
                    format!("worktree の外のリポジトリを操作: {target}"),
                ));
            }
            if change {
                self.cwd = destinations;
            } else {
                repositories.extend(destinations.locate(self.locator, ".", false));
            }
            repositories.extend(locations);
        }
        if targets.iter().any(|(change, _)| *change) {
            self.generic_arg_rules(words.get(index + 1..).unwrap_or_default(), false, hits);
        }
        let Some(sub) = args.get(index).copied() else {
            if more != Rest::None {
                hits.push(self.possible_push("サブコマンドが不明な git"));
            }
            return;
        };
        let alias = |name: &str| {
            aliases
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, body)| *body)
        };
        let joined = more == Rest::Joined && index + 1 == args.len();
        if joined
            || computed(words[index])
            || alias(sub).is_some_and(|body| body.contains(['$', '`']))
        {
            hits.push(self.possible_push(format!("サブコマンドが不明な git: {sub}")));
        }
        let rest = &args[index + 1..];
        let has = |flag: &str| rest.contains(&flag);
        let short = |letter: char| {
            rest.iter()
                .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains(letter))
        };
        let forced = rest.iter().any(|a| a.starts_with("--force"));
        // `--` より後ろ、または引数そのものが作業ツリー全体を指すか。
        let whole_tree = rest.iter().any(|a| matches!(*a, "." | ":/" | "*" | "./"));
        let describe = || format!("git {sub} {}", rest.join(" "));

        // worktree の -f も --force と同じ。対象やオプションが曖昧なら確認を残す。
        let worktree = sub == "worktree";
        let scratch_remove = worktree
            && match rest {
                ["remove", "--force" | "-f", path] | ["remove", "--force" | "-f", "--", path] => {
                    self.locator.is_scratch_child(path)
                }
                _ => false,
            };
        if has("--hard") || ((forced || (worktree && short('f'))) && !scratch_remove) {
            hits.push(ask(
                rule::GIT_HISTORY_REWRITE,
                format!("強制・巻き戻しの指定: {}", describe()),
            ));
        }
        self.git_scripts(sub, rest, &args[..index], dodges, hits);
        if self.overrides.is_some() {
            self.git_bulk(sub, rest, &repositories, hits);
        }
        let here = self.cwd.locate(self.locator, ".", false);
        let frozen = repositories
            .iter()
            .chain(&here)
            .any(|place| self.locator.ward_of(place) == Some(Ward::Frozen));
        if frozen && self.overrides.is_some() && !crate::wards::git_reads(sub, rest) {
            hits.push(Ward::Frozen.denied());
        }
        // push と同じ働きをする書き方も、push として扱う。
        let is_push = |name: &str| matches!(name, "push" | "send-pack" | "http-push");
        let pushes = is_push(sub)
            // bash が引用や \ を除いた後の名前。
            || shell::command_literal(&words[index].raw).is_some_and(|name| is_push(&name))
            || (matches!(sub, "subtree" | "lfs") && has("push"))
            || alias(sub).is_some_and(|body| body.contains("push") || body.contains("send-pack"));
        match sub {
            _ if pushes => {
                // --work-tree だけではリポジトリの探索起点は変わらない。
                if !git_dir || targets.iter().any(|(change, _)| *change) {
                    repositories.extend(self.cwd.locate(self.locator, ".", false));
                }
                // 今まで根からの解釈で拒否していた push も通さない。
                if targets.is_empty() {
                    repositories.push(self.locator.locate("."));
                } else {
                    repositories.extend(
                        targets
                            .iter()
                            .filter(|(_, target)| !target.is_empty())
                            .map(|(_, target)| self.locator.locate(target)),
                    );
                }
                let mut forbidden = false;
                let mut unknown = false;
                for repo in &repositories {
                    match self.locator.in_no_push(repo) {
                        Some(true) => forbidden = true,
                        None => unknown = true,
                        Some(false) => {}
                    }
                }
                // 普通のpushは、仲介役が送る直前に受けて確かめる。
                let scanned = self.ctx.push_broker
                    && !dodges
                    && !matches!(sub, "send-pack" | "http-push" | "lfs")
                    && !alias(sub)
                        .is_some_and(|body| body.starts_with('!') || body.contains("send-pack"))
                    && !rest.iter().any(|arg| always::dodges_broker(arg));
                if unknown && !scanned {
                    hits.push(RuleHit {
                        hard: true,
                        ..ask(
                            rule::PATH_UNRESOLVABLE,
                            "push 元が禁止の場所の外か確認できない",
                        )
                    });
                }
                if forbidden {
                    hits.push(push_denied(match &self.ctx.no_push {
                        NoPushList::Unreadable => format!(
                            "push を禁じるリポジトリの一覧を読めないため、push はできない: {}",
                            describe()
                        ),
                        NoPushList::Listed(_) => {
                            format!("外へ出してはならないリポジトリからの push: {}", describe())
                        }
                    }));
                } else if self.ctx.push_broker {
                    if !scanned {
                        hits.push(surely(
                            rule::GIT_PUSH_UNSCANNED,
                            format!("検査を通らないpush（検査していない）: {}", describe()),
                        ));
                    }
                } else {
                    hits.push(surely(
                        rule::GIT_PUSH,
                        format!("外部への反映: {}", describe()),
                    ));
                }
            }
            "rebase" | "filter-branch" | "filter-repo" => {
                hits.push(ask(
                    rule::GIT_HISTORY_REWRITE,
                    format!("履歴の改変: {}", describe()),
                ));
            }
            "commit" if has("--amend") => {
                hits.push(ask(
                    rule::GIT_HISTORY_REWRITE,
                    format!("履歴の改変: {}", describe()),
                ));
            }
            "reflog" if rest.iter().any(|a| matches!(*a, "expire" | "delete")) => {
                hits.push(ask(
                    rule::GIT_HISTORY_REWRITE,
                    format!("履歴の改変: {}", describe()),
                ));
            }
            "update-ref" => {
                hits.push(ask(
                    rule::GIT_HISTORY_REWRITE,
                    format!("参照の直接の書き換え: {}", describe()),
                ));
            }
            "clean" if short('f') => {
                hits.push(ask(
                    rule::GIT_DISCARD_CHANGES,
                    format!("追跡外ファイルの削除: {}", describe()),
                ));
            }
            "checkout" | "switch" if short('f') => {
                hits.push(ask(
                    rule::GIT_DISCARD_CHANGES,
                    format!("変更の破棄: {}", describe()),
                ));
            }
            "checkout" | "restore" if whole_tree => {
                hits.push(ask(
                    rule::GIT_DISCARD_CHANGES,
                    format!("作業ツリー全体の変更の破棄: {}", describe()),
                ));
            }
            "stash" if rest.iter().any(|a| matches!(*a, "drop" | "clear")) => {
                hits.push(ask(
                    rule::GIT_DISCARD_CHANGES,
                    format!("退避した変更の破棄: {}", describe()),
                ));
            }
            "branch" => {
                let force_delete =
                    short('D') || ((short('d') || has("--delete")) && (short('f') || forced));
                if force_delete {
                    let protected = rest.iter().filter(|a| !a.starts_with('-')).any(|name| {
                        name.contains(['$', '*', '`'])
                            || self.ctx.protected_branches.iter().any(|p| p == name)
                    });
                    if protected {
                        hits.push(ask(
                            rule::GIT_PROTECTED_BRANCH_DELETE,
                            format!("保護ブランチの強制削除: {}", describe()),
                        ));
                    }
                }
            }
            "config" if has("--global") || has("--system") => {
                hits.push(ask(
                    rule::GIT_GLOBAL_CONFIG,
                    format!("worktree の外の Git 設定の変更: {}", describe()),
                ));
            }
            _ => {}
        }
    }
}

/// 名前を読めないコマンド。
fn unnamed() -> RuleHit {
    surely(rule::UNEVALUABLE, "コマンドの名前が、実行のときに決まる")
}

/// 前置きと代入を除いた、動かすコマンドの名前。
fn moved_program(words: &[&Word]) -> String {
    let mut prefixed = false;
    for word in words {
        let name = program_name(&word.text);
        if WRAPPERS.contains(&name.as_str()) || matches!(name.as_str(), "env" | "sudo" | "doas") {
            prefixed = true;
        } else if !(is_env_assignment(word)
            || prefixed && (is_flag(&word.text, false) || is_wrapper_value(&word.text)))
        {
            return name;
        }
    }
    String::new()
}

/// `timeout 60` や `xargs -I {}` の値。
fn is_wrapper_value(text: &str) -> bool {
    text == "{}"
        || text
            .strip_suffix(['s', 'm', 'h', 'd'])
            .unwrap_or(text)
            .parse::<f64>()
            .is_ok()
}

/// PowerShellの式（`$x = 1`、`$x.Name`）に見えるか。
fn is_expression(words: &[&Word]) -> bool {
    let Some(first) = words.first().filter(|w| w.raw.starts_with('$')) else {
        return false;
    };
    let sign = words.get(1).map_or("", |w| w.raw.as_str());
    matches!(sign, "=" | "+=" | "-=" | "|") || first.raw[1..].contains(['.', '[', '=', '+'])
}

/// どの承認モードでも、プロジェクトの上書きでも緩められない、push の拒否。
fn push_denied(detail: impl Into<String>) -> RuleHit {
    RuleHit {
        hard: true,
        ..hit(rule::GIT_PUSH_FORBIDDEN, Verdict::Deny, detail)
    }
}

/// 語の値を、シェルが実行のときに作るか（変数、コマンド置換、波かっこ、展開した配列）。
fn computed(word: &Word) -> bool {
    let raw = word.raw.as_str();
    (raw.contains(['$', '`']) && shell::command_literal(raw).is_none())
        || (!word.quoted && (raw.contains('{') || raw.starts_with('@')))
        || ['%', '!']
            .iter()
            .any(|mark| raw.matches(*mark).count() >= 2)
}

/// `alias.<名前>=<中身>` の形の設定から、別名の名前と中身を取り出す。
fn inline_alias(setting: &str) -> Option<(&str, &str)> {
    let (key, body) = setting.split_once('=')?;
    let (section, name) = key.split_once('.')?;
    section
        .eq_ignore_ascii_case("alias")
        .then_some((name, body))
}

// 単独の $NAME または ${NAME} に限る。置換や既定値を伴う展開は含めない。
fn shell_variable(target: &str) -> bool {
    let Some(raw) = target.strip_prefix('$') else {
        return false;
    };
    let name = raw
        .strip_prefix('{')
        .and_then(|v| v.strip_suffix('}'))
        .unwrap_or(raw);
    variable_name(name)
}

fn variable_name(name: &str) -> bool {
    let mut chars = name.bytes();
    chars
        .next()
        .is_some_and(|c| c == b'_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == b'_' || c.is_ascii_alphanumeric())
}

// 出力先指定や外部コマンドの起動、長いオプションの省略形もあるので、
// 読み取りと分かるオプションだけを列挙する。
fn read_only_git(args: &[&Word], revisions: &[&str]) -> bool {
    let Some((sub, rest)) = args.split_first() else {
        return false;
    };
    // 空白がエスケープされると、直後の -- が前の語の一部になりうる。
    if rest.iter().any(|w| w.text.contains('$')) && rest.iter().any(|w| w.raw.ends_with('\\')) {
        return false;
    }
    let mut paths = false;
    matches!(
        sub.text.as_str(),
        "status"
            | "log"
            | "diff"
            | "show"
            | "rev-parse"
            | "ls-files"
            | "rev-list"
            | "merge-base"
            | "cat-file"
            | "describe"
            | "shortlog"
            | "blame"
    ) && rest.iter().all(|word| {
        let arg = word.text.as_str();
        if arg.contains('`') {
            return false;
        }
        if arg == "--" {
            paths = true;
            return true;
        }
        if !paths
            && ["--format=", "--pretty=", "--date="]
                .iter()
                .any(|prefix| arg.starts_with(prefix))
        {
            return !arg.contains('$');
        }
        if arg.contains('$') {
            return (paths || !arg.starts_with('-')) && safe_expansions(word, paths, revisions);
        }
        if arg.contains(['*', '?']) {
            return false;
        }
        !arg.starts_with('-')
            || matches!(
                arg,
                "-s" | "-b"
                    | "-n"
                    | "-p"
                    | "-t"
                    | "-e"
                    | "-z"
                    | "-q"
                    | "-v"
                    | "--short"
                    | "--branch"
                    | "--porcelain"
                    | "--porcelain=v2"
                    | "--stat"
                    | "--name-only"
                    | "--name-status"
                    | "--numstat"
                    | "--oneline"
                    | "--graph"
                    | "--all"
                    | "--decorate"
                    | "--no-patch"
                    | "--cached"
                    | "--staged"
                    | "--verify"
                    | "--abbrev-ref"
                    | "--show-toplevel"
                    | "--count"
                    | "--tags"
                    | "--always"
                    | "--is-ancestor"
                    | "--no-color"
                    | "--no-ext-diff"
                    | "--exit-code"
            )
            || (sub.text == "rev-parse" && arg == "--git-dir")
            || (sub.text == "describe" && numeric_option(arg, "--abbrev="))
            || ["-n", "-", "--max-count="]
                .iter()
                .any(|prefix| numeric_option(arg, prefix))
    })
}

fn numeric_option(arg: &str, prefix: &str) -> bool {
    arg.strip_prefix(prefix)
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn revision_literal(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._~^@{}-".contains(&c))
}

// 再帰評価とは別に、置換の出力を引数として使える形か調べる。
fn revision_command(inner: &str) -> bool {
    if inner.contains([
        '(', ')', '`', ';', '&', '|', '<', '>', '\n', '\r', '#', '\\',
    ]) {
        return false;
    }
    let parsed = shell::parse_with(inner, Syntax::Shell);
    let [words] = parsed.segments.as_slice() else {
        return false;
    };
    if !parsed.balanced {
        return false;
    }
    let mut args = words.iter().map(|w| w.text.as_str());
    if args.next() != Some("git") {
        return false;
    }
    let mut sub = args.next();
    if sub == Some("-C") {
        let Some(path) = args.next() else {
            return false;
        };
        if path.is_empty()
            || (path.contains('$') && !shell_variable(path))
            || path.contains(['*', '?', '['])
        {
            return false;
        }
        sub = args.next();
    }
    let Some(sub @ ("rev-parse" | "merge-base" | "describe")) = sub else {
        return false;
    };
    let mut count = 0;
    for arg in args {
        if revision_literal(arg) {
            count += 1;
            continue;
        }
        let allowed = match sub {
            "rev-parse" => matches!(arg, "--verify" | "--short" | "--abbrev-ref" | "--git-dir"),
            "describe" => matches!(arg, "--tags" | "--always") || numeric_option(arg, "--abbrev="),
            _ => false,
        };
        if !allowed {
            return false;
        }
    }
    match sub {
        "rev-parse" => count > 0,
        "merge-base" => count == 2,
        _ => true,
    }
}

// 先頭から単純な代入だけが ; または && で続き、最後が git の場合だけ追跡する。
// パイプ、条件分岐、再代入、ほかの組み込みコマンドをまたいで値を推測しない。
fn revision_assignments<'a>(
    command: &str,
    segments: &'a [Vec<Word>],
    syntax: Syntax,
) -> Vec<&'a str> {
    let Some((last, prefix)) = segments.split_last() else {
        return vec![];
    };
    if syntax != Syntax::Shell || last.first().is_none_or(|w| w.raw != "git") {
        return vec![];
    }
    let mut rest = command.trim_start();
    let mut names = Vec::new();
    let mut conditional = false;
    for segment in prefix {
        let assignment = match segment.as_slice() {
            [word] => word,
            [export, word] if export.raw == "export" => {
                let Some(tail) = rest.strip_prefix("export") else {
                    return vec![];
                };
                rest = tail.trim_start();
                word
            }
            _ => return vec![],
        };
        let Some((name, value)) = assignment.raw.split_once('=') else {
            return vec![];
        };
        if !variable_name(name) || matches!(name, "IFS" | "_") || names.contains(&name) {
            return vec![];
        }
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        if !revision_literal(value)
            && !value
                .strip_prefix("'")
                .and_then(|v| v.strip_suffix("'"))
                .is_some_and(revision_literal)
            && !value
                .strip_prefix("$(")
                .and_then(|v| v.strip_suffix(')'))
                .is_some_and(revision_command)
        {
            return vec![];
        }
        names.push(name);
        let Some(tail) = rest.strip_prefix(&assignment.raw) else {
            return vec![];
        };
        let tail = tail.trim_start();
        let Some(next) = tail.strip_prefix(';').or_else(|| tail.strip_prefix("&&")) else {
            return vec![];
        };
        // A=$(...) && B=main; git ... では B の代入が飛ばされうる。
        if conditional && tail.starts_with(';') {
            return vec![];
        }
        conditional = tail.starts_with("&&");
        rest = next.trim_start();
    }
    if rest.starts_with("git") {
        names
    } else {
        vec![]
    }
}

fn safe_expansions(word: &Word, paths: bool, revisions: &[&str]) -> bool {
    let arg = word.text.as_str();
    let quoted = word.raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) == Some(arg);
    if !quoted && word.raw != arg && !(paths && !arg.contains("$(")) {
        return false;
    }
    let fixed_prefix = quoted && !arg.starts_with('$');
    let mut rest = arg;
    while let Some((literal, tail)) = rest.split_once('$') {
        if !paths && !quoted && literal.contains(['*', '?', '[', '{', ',', '\\']) {
            return false;
        }
        if let Some(command) = tail.strip_prefix('(') {
            let Some((inner, after)) = command.split_once(')') else {
                return false;
            };
            if !revision_command(inner) {
                return false;
            }
            rest = after;
        } else {
            let (name, after) = if let Some(braced) = tail.strip_prefix('{') {
                let Some(parts) = braced.split_once('}') else {
                    return false;
                };
                parts
            } else {
                tail.split_at(
                    tail.bytes()
                        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                        .count(),
                )
            };
            if !variable_name(name) || (!paths && !fixed_prefix && !revisions.contains(&name)) {
                return false;
            }
            rest = after;
        }
        // 置換が失敗して空になっても、後続部分をオプションにしない。
        if !paths && !fixed_prefix && rest.starts_with('-') {
            return false;
        }
    }
    paths || quoted || !rest.contains(['*', '?', '[', '{', ',', '\\'])
}
