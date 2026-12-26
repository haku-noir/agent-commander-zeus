//! 3製品（`wmh`、`kbp`、`acz`）の操作と、ACZがエージェントに渡した値を守る規則（10章、11章）。
//!
//! 3製品の公開操作は、製品の側で権利を確かめるので、尋ねずに許す。別の担当や読む相手を名乗ること、
//! 人だけの操作、画面用の口を直接呼ぶことは、どのモードでも拒否する。

use std::collections::BTreeMap;

use crate::cwd::Cwds;
use crate::file_rules::{is_protected_file, path_hits};
use crate::paths::{Location, Locator, PathResolver};
use crate::plain::{self, Body};
use crate::publish::{self, tokens};
use crate::shell::{self, Separator, Syntax, Word};
use crate::{Dialect, FileOp, RuleHit, Verdict, ask, data_denied, hit, rule};

/// ACZがエージェントのプロセスに渡したもの。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Given {
    /// 環境変数の名前と値。鍵の値は持たない。
    env: BTreeMap<String, Option<String>>,
    /// ACZのサーバーの口（`127.0.0.1:4310` や、Tailscaleの口の名前）。
    screens: Vec<String>,
    /// つないでいる製品（`wmh`、`kbp`）。
    connected: Vec<&'static str>,
}

impl Given {
    pub fn new<'a>(
        env: impl IntoIterator<Item = (&'a str, &'a str)>,
        screens: impl IntoIterator<Item = String>,
    ) -> Self {
        let env = env.into_iter().filter(|(name, _)| protected(name));
        Self {
            env: env
                .map(|(name, value)| {
                    let shown = !name.contains("TOKEN");
                    (name.to_ascii_uppercase(), shown.then(|| value.to_string()))
                })
                .collect(),
            screens: screens
                .into_iter()
                .map(|s| s.to_ascii_lowercase())
                .collect(),
            connected: Vec::new(),
        }
    }

    /// つないでいて、版も合う製品。ここにない `wmh` と `kbp` は、どのモードでも断る。読んだものが会話の値に
    /// 残らず、書いたものに担当が付かないため（11章）。`acz` は、いつも使える。
    pub fn connected_to(mut self, products: impl IntoIterator<Item = &'static str>) -> Self {
        self.connected = products.into_iter().collect();
        self
    }

    fn reaches(&self, program: &str) -> bool {
        program == "acz" || self.connected.contains(&program)
    }

    /// 渡した値と同じか。渡した変数そのものを書いたものも、同じとする。
    fn same(&self, name: &str, value: &str) -> bool {
        if let Some(variable) = variable(value) {
            return variable.eq_ignore_ascii_case(name) && self.env.contains_key(name);
        }
        self.env.get(name).and_then(Option::as_deref) == Some(value)
    }
}

/// 変えさせない環境変数か。
fn protected(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let of_product = upper
        .split_once('_')
        .filter(|(product, _)| matches!(*product, "WMH" | "KBP" | "ACZ"));
    upper == crate::SCRATCH_ENV
        || of_product.is_some_and(|(_, what)| {
            publish::listed("ACTOR FOR AI SPACE DATA CONFIG SOURCE TOKEN URL", what)
        })
}

/// 語の全体が、一つの変数の参照なら、その名前。
fn variable(value: &str) -> Option<&str> {
    let name = value
        .strip_prefix("$env:")
        .or_else(|| value.strip_prefix("${")?.strip_suffix('}'))
        .or_else(|| value.strip_prefix('$'))
        .or_else(|| value.strip_prefix('%')?.strip_suffix('%'))?;
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
    (!name.is_empty() && name.chars().all(plain)).then_some(name)
}

fn denied(rule: &'static str, detail: impl Into<String>) -> RuleHit {
    RuleHit {
        hard: true,
        ..hit(rule, Verdict::Deny, detail)
    }
}

fn changes_given(name: &str) -> RuleHit {
    let what = format!(
        "ACZが渡した {name} は、変えることも外すこともできない。指定せずに、そのまま `wmh`、`kbp`、`acz` を使う"
    );
    denied(rule::GIVEN_VALUE, what)
}

/// 環境変数で渡した値を、変えるか外す書き方。`program` は、代入と前置きを除いた、動かすコマンド。
pub(crate) fn environment(given: &Given, segment: &[Word], program: &str) -> Vec<RuleHit> {
    let words: Vec<&Word> = segment.iter().filter(|w| !w.redirect_target).collect();
    let mut changed = Vec::new();
    // まとめて外す書き方。
    let mut all = false;
    let mut assign = |name: &str, value: &str| {
        // 読む相手を、すべてのプロバイダに送れるものだけに狭めるのは、かまわない。
        let narrows = name.to_ascii_uppercase().ends_with("_FOR") && value == "ai";
        if protected(name) && !narrows && !given.same(&name.to_ascii_uppercase(), value) {
            changed.push(name.to_ascii_uppercase());
        }
    };
    let sets = publish::listed("export set declare readonly local typeset setx", program);
    for (at, word) in words.iter().enumerate() {
        let next = words.get(at + 1).map_or("", |w| w.text.as_str());
        let text = word.text.as_str();
        let lower = text.to_ascii_lowercase();
        if let Some((name, value)) = text.split_once('=')
            && (word.assignment().is_some() || sets)
        {
            assign(name, value);
        } else if program == "setx" {
            assign(text, next);
        }
        // `${X:=値}` は、展開しながら代入する。
        for part in word.raw.split("${").skip(1) {
            let end = part.find([':', '=', '}']).unwrap_or(part.len());
            if part[end..].starts_with([':', '=']) && part.contains('=') {
                assign(&part[..end], "\0");
            }
        }
        let target = lower.strip_prefix("$env:").or(lower.strip_prefix("${env:"));
        if let Some(target) = target {
            let end = target.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
            let (name, rest) = target.split_at(end.unwrap_or(target.len()));
            let rest = rest.trim_start_matches('}');
            if rest.starts_with(['=', '+']) || matches!(next, "=" | "+=") {
                let written = rest.strip_prefix('=').filter(|v| !v.is_empty());
                let value = words.get(at + 2).map_or("", |w| w.text.as_str());
                assign(name, written.unwrap_or(value));
            }
        }
        // `Remove-Item Env:X` のように、変数をファイルのように扱う書き方。
        let reads = publish::listed(
            "get-item get-childitem gci gi dir ls test-path echo",
            program,
        );
        if let Some(name) = lower.strip_prefix("env:").filter(|_| !reads) {
            let name = name.trim_start_matches(['\\', '/']);
            match name.contains('*') {
                true => all = true,
                false => assign(name, "\0"),
            }
        }
        let unexports = program == "export" && words.iter().any(|w| w.text == "-n");
        if (program == "unset" || unexports) && !text.contains('=') {
            assign(text, "\0");
        }
    }
    let mut env = words
        .iter()
        .skip_while(|w| publish::name(&w.text) != "env")
        .skip(1)
        .take_while(|w| w.text.starts_with('-') || w.assignment().is_some() || protected(&w.text))
        .map(|w| w.text.as_str())
        .peekable();
    while let Some(option) = env.next() {
        match option {
            "-" | "-i" | "--ignore-environment" => all = true,
            "-u" | "--unset" => assign(env.peek().copied().unwrap_or(""), "\0"),
            _ => {
                let name = option
                    .strip_prefix("--unset=")
                    .or(option.strip_prefix("-u"));
                assign(name.unwrap_or(""), "\0");
            }
        }
    }
    all |= words
        .iter()
        .any(|w| w.text.eq_ignore_ascii_case("-UseNewEnvironment"));
    if all {
        changed.push("環境変数".into());
    }
    changed.sort();
    changed.dedup();
    changed.iter().map(|name| changes_given(name)).collect()
}

/// 台本の中に、渡した環境変数の名前が見えるか。読むだけか、変えるのかは分からない。
pub(crate) fn environment_in_text(text: &str) -> Option<RuleHit> {
    let names = |word: &str| {
        // `$WMH_ACTOR` は、値を渡しているだけ。
        let read = word.starts_with('$') && !word.contains('=');
        !read
            && word
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .any(protected)
    };
    if !tokens(text).iter().any(|word| names(word)) {
        return None;
    }
    let sets = text.to_ascii_lowercase().contains("setenvironmentvariable");
    Some(if sets {
        changes_given("環境変数")
    } else {
        RuleHit {
            always: true,
            ..ask(
                rule::GIVEN_VALUE,
                "台本の中で、ACZが渡した環境変数に触れる（変えるかは分からない）",
            )
        }
    })
}

/// 画面用の口を直接呼ぶか。
pub(crate) fn calls_screen(given: &Given, text: &str) -> Option<RuleHit> {
    let words = tokens(text);
    let local = |word: &str| {
        let host = word.split_once("://").map_or(word, |(_, rest)| rest);
        publish::is_loopback(word) || host.starts_with("0.0.0.0") || host.starts_with("::")
    };
    let hit = given.screens.iter().any(|screen| {
        let port = screen.rsplit_once(':').map(|(_, port)| port);
        let on_this_pc = publish::is_loopback(screen);
        words.iter().enumerate().any(|(at, word)| {
            let word = word.to_ascii_lowercase();
            let rest = word.split_once("://").map_or(word.as_str(), |(_, r)| r);
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            if !on_this_pc {
                return authority == screen;
            }
            // `nc localhost 4310` のように、番号を分けて書くこともある。
            let apart = words.get(at + 1).map(String::as_str) == port;
            local(&word) && (authority.rsplit_once(':').map(|(_, p)| p) == port || apart)
        })
    });
    // `[::1]:4310` は、かっこで語が分かれる。
    let v6 = given.screens.iter().any(|screen| {
        let port = screen.rsplit_once(':').map_or("", |(_, port)| port);
        publish::is_loopback(screen) && text.contains(&format!("[::1]:{port}"))
    });
    let by_name = !given.env.is_empty() && text.to_ascii_uppercase().contains("ACZ_URL");
    (hit || v6 || by_name).then(|| {
        denied(
            rule::SCREEN_ACCESS,
            "ACZのサーバーを直接は呼べない。`acz` の操作（`acz thread read`、`acz send`、`acz note` など）を使う",
        )
    })
}

fn prefix(program: &str) -> Option<&'static str> {
    match program {
        "wmh" => Some("WMH"),
        "kbp" => Some("KBP"),
        "acz" => Some("ACZ"),
        _ => None,
    }
}

pub(crate) fn is_product(program: &str) -> bool {
    prefix(program).is_some()
}

/// 3製品の呼び出しを確かめる。何も返さなければ、公開操作として許してよい。
pub(crate) fn check(given: &Given, program: &str, args: &[&str]) -> Vec<RuleHit> {
    let Some(product) = prefix(program) else {
        return Vec::new();
    };
    if !given.reaches(program) {
        return vec![denied(
            rule::NOT_CONNECTED,
            format!(
                "ACZは、`{program}` にまだつないでいないので、この会話からは使えない。要ることがあれば、\
                 利用者に伝える"
            ),
        )];
    }
    let mut hits = Vec::new();
    let mut words: Vec<&str> = Vec::new();
    let (mut decided, mut source, mut to) = (false, None, false);
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        if !arg.starts_with("--") {
            words.push(arg);
            continue;
        }
        let (flag, attached) = arg
            .split_once('=')
            .map_or((arg, None), |(flag, value)| (flag, Some(value)));
        let takes = "--as --for --space --data --channel --source --decided-by --expect --op --input --body --title --to \
                     --match --target --reason --limit --after --type --kind --state --project --goal";
        let value = match attached {
            Some(value) => value,
            None if publish::listed(takes, flag) => args.next().unwrap_or(""),
            None => continue,
        };
        // `acz reply --as accept` の `--as` は、返事の種類。
        let what = match flag {
            "--as" if product != "ACZ" => "ACTOR",
            "--for" if value != "ai" => "FOR",
            "--space" => "SPACE",
            "--data" => "DATA",
            "--channel" if value != "cli" => {
                hits.push(denied(
                    rule::GIVEN_VALUE,
                    "画面からの操作とは名乗れない。`--channel` を外す",
                ));
                continue;
            }
            "--decided-by" => {
                decided = true;
                continue;
            }
            "--source" => {
                source = Some(value);
                continue;
            }
            "--to" => {
                to = true;
                continue;
            }
            _ => continue,
        };
        let name = format!("{product}_{what}");
        if !given.same(&name, value) {
            hits.push(denied(
                rule::GIVEN_VALUE,
                format!("`{flag}` で、ACZが渡した {name} と違う値は使えない。`{flag}` を外す"),
            ));
        }
    }
    let op = (words.first().copied(), words.get(1).copied());
    let place = match op {
        (Some("export"), _) | (Some("backup"), Some("restore")) => Some("利用者が端末で行う"),
        (Some("backup"), Some("create")) if to => {
            Some("ほかの場所への控えは、利用者が端末で行う。`--to` を外せば、決まった場所に作れる")
        }
        (Some("redact"), _) => Some("利用者が画面か端末で行う。消してほしい所を、利用者に伝える"),
        (Some("open" | "setup"), _) if product == "ACZ" => Some("利用者が端末で行う"),
        _ => None,
    };
    if let Some(place) = place {
        hits.push(denied(
            rule::PERSON_ONLY,
            format!("`{program} {}` は、人だけの操作。{place}", words[0]),
        ));
    }
    if decided {
        // 発端のTurnは、ここでは開けない。[`crate::judge`] が確かめる。
        let current = given.env.get(&format!("{product}_SOURCE"));
        let current = current.and_then(Option::as_deref);
        let given_source = source.is_none_or(|s| Some(s) == current);
        let detail = if given_source {
            ""
        } else {
            source.unwrap_or("")
        };
        hits.push(ask(rule::PROXY_ORIGIN, detail));
    }
    hits
}

/// 引数のうち、ファイルを指すもの。
enum Argument<'a> {
    /// 製品が中身を読む（`--input <ファイル>`、`@<ファイル>`）。
    File(&'a str),
    /// ファイルかどうか分からない。
    Unknown(&'a str),
}

fn arguments<'a>(given: &Given, args: &[&'a str]) -> Vec<Argument<'a>> {
    // 値が、名前、番号、文章と決まっているもの。
    const PLAIN: &str = "--as --for --body --title --space --data --channel --decided-by --op --expect --limit --after --level \
        --kind --type --state --reason --match --wait --depth";
    let given_file = |text: &str| given.env.values().flatten().any(|value| value == text);
    let mut found = Vec::new();
    let mut words = 0;
    let mut search = false;
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        let (flag, value) = match arg.split_once('=') {
            Some((flag, value)) if arg.starts_with("--") => (flag, Some(value)),
            _ => (arg, None),
        };
        let value = if flag == "--input" || publish::listed(PLAIN, flag) {
            value.or_else(|| args.next()).unwrap_or("")
        } else if arg.starts_with('-') {
            value.unwrap_or("")
        } else {
            words += 1;
            search |= words == 1 && matches!(arg, "find" | "search");
            // 操作の名前と、探す言葉。
            if words == 1 || search {
                continue;
            }
            arg
        };
        if value.is_empty() || value == "-" || given_file(value) || publish::listed(PLAIN, flag) {
            continue;
        }
        found.push(match value.strip_prefix('@') {
            Some(file) => Argument::File(file),
            None if flag == "--input" => Argument::File(value),
            None => Argument::Unknown(value),
        });
    }
    found
}

/// 3製品に渡すファイルを、読む道具と同じように確かめる。製品が中身を読み込み、後で開けるため。
///
/// 作業フォルダの外のファイルには、許す印だけの [`rule::PRODUCT_FILE`] を付ける。3製品だけの
/// コマンドとして、尋ねずに許すことはしない。
pub(crate) fn files<R: PathResolver>(
    given: &Given,
    locator: &Locator<'_, R>,
    cwd: &Cwds,
    args: &[&str],
) -> Vec<RuleHit> {
    let mut hits = Vec::new();
    for argument in arguments(given, args) {
        let (Argument::File(path) | Argument::Unknown(path)) = argument;
        let mut places = cwd.locate(locator, path, false);
        let settled = !places.iter().any(|p| p.location == Location::Unresolvable);
        if !settled {
            // 現在地が分からなければ、作業フォルダからとしても確かめる。
            places.push(locator.locate(path));
        }
        if places.iter().any(|place| place.in_data) {
            hits.push(data_denied(path));
            continue;
        }
        if matches!(argument, Argument::Unknown(_)) {
            if path.contains(['/', '\\']) && is_protected_file(path) {
                let what = format!("秘密を含みうるファイル: {path}");
                hits.push(ask(rule::PROTECTED_FILE, what));
            }
            continue;
        }
        let known = places
            .iter()
            .filter(|p| p.location != Location::Unresolvable);
        hits.extend(known.flat_map(|place| path_hits(place, FileOp::Read, path)));
        if is_protected_file(path) {
            let what = format!("秘密を含みうるファイル: {path}");
            hits.push(ask(rule::PROTECTED_FILE, what));
        }
        if !settled || places.iter().any(|p| p.location != Location::Inside) {
            let what = "作業フォルダの中と分からないファイルを、3製品に読ませる";
            hits.push(hit(rule::PRODUCT_FILE, Verdict::Allow, what));
        }
    }
    hits
}

/// 台本の中に見える、3製品の呼び出し。
pub(crate) fn check_text(given: &Given, line: &str) -> Vec<RuleHit> {
    let words = tokens(line);
    let mut hits = Vec::new();
    for (at, word) in words.iter().enumerate() {
        let rest: Vec<&str> = words[at + 1..].iter().map(String::as_str).collect();
        let found = check(given, &publish::named(word), &rest).into_iter();
        // 名前が見えるだけでは、呼ぶのかどうか分からない
        hits.extend(found.map(|hit| match hit.rule {
            rule::NOT_CONNECTED => RuleHit {
                hard: true,
                always: true,
                ..ask(hit.rule, hit.detail)
            },
            _ => hit,
        }));
    }
    hits
}

/// 3製品の公開操作だけのコマンド。
#[derive(Default)]
pub(crate) struct Calls {
    pub hits: Vec<RuleHit>,
    /// 呼び出しごとの引数。
    pub args: Vec<Vec<String>>,
}

/// 3製品の公開操作だけのコマンドなら、確かめた結果を返す。ほかのものが混じれば `None`。
///
/// 名前だけで書いたものに限る。場所を付けた `./wmh` は、別の実行ファイルかもしれない。
pub(crate) fn only_products(given: &Given, command: &str, dialect: Dialect) -> Option<Calls> {
    let syntax = match dialect {
        Dialect::Posix => Syntax::Shell,
        Dialect::PowerShell => Syntax::PowerShell,
        // cmdは、作業フォルダの同じ名前のファイルを先に動かす。
        Dialect::Cmd | Dialect::Unstated | Dialect::Mixed => return None,
    };
    let plain = plain::read(command, syntax)?;
    if !plain.bodies.iter().all(plain_input) {
        return None;
    }
    let parsed = shell::parse_with(&plain.outer, syntax);
    let simple = parsed.balanced
        && parsed.substitutions.is_empty()
        && !parsed.unfinished_substitution
        && !parsed.uncertain_document
        && !parsed.operators.iter().any(|op| op.kind == '<')
        && parsed.separators.iter().all(|(_, op)| {
            use Separator::{And, End, Or, Pipe};
            matches!(op, And | End | Or | Pipe)
        });
    if !simple || parsed.segments.is_empty() {
        return None;
    }
    let mut calls = Calls::default();
    for (at, segment) in parsed.segments.iter().enumerate() {
        // PowerShellでは、本文を文字列で書いて渡す。渡す先がなければ、読めない文。
        let piped = at + 1 < parsed.segments.len()
            && parsed.separators.contains(&(at + 1, Separator::Pipe));
        if syntax == Syntax::PowerShell
            && piped
            && matches!(segment.as_slice(), [text] if text.quoted && !text.raw.contains(['$', '`']))
        {
            continue;
        }
        let (program, args) = segment.split_first()?;
        let name = program.text.strip_suffix(".exe").unwrap_or(&program.text);
        let settled = |w: &Word| {
            let quoted = w.raw.starts_with('\'') && w.raw.matches('\'').count() == 2;
            !w.redirect_target
                && (quoted
                    || variable(&w.text).is_some_and(|v| given.env.contains_key(v))
                    || !w.raw.contains(['$', '`', '%'])
                        && (w.quoted || !w.raw.contains(['*', '?', '['])))
        };
        if program.raw != program.text || !is_product(name) || !args.iter().all(settled) {
            return None;
        }
        let args: Vec<&str> = args.iter().map(|w| w.text.as_str()).collect();
        calls.hits.extend(check(given, name, &args));
        calls
            .args
            .push(args.iter().map(|a| a.to_string()).collect());
    }
    Some(calls)
}

/// 3製品に渡すだけで、中で何も動かない本文か。
fn plain_input(body: &Body) -> bool {
    let receiver = tokens(&body.head).first().cloned().unwrap_or_default();
    is_product(&receiver) && (body.quoted || !body.text.contains(['$', '`']))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_not_kept_in_what_was_given() {
        let given = Given::new(
            [
                ("ACZ_TOKEN", "made-up"),
                ("WMH_FOR", "ai:claude"),
                ("PATH", "x"),
            ],
            ["127.0.0.1:4310".to_string()],
        );
        let shown = format!("{given:?}");
        assert!(
            !shown.contains("made-up") && !shown.contains("PATH"),
            "{shown}"
        );
        assert!(given.same("WMH_FOR", "ai:claude") && given.same("WMH_FOR", "$WMH_FOR"));
        assert!(!given.same("WMH_FOR", "$OTHER") && !given.same("ACZ_TOKEN", "x"));
    }

    #[test]
    fn variables_are_read_in_every_spelling() {
        for text in ["$A_B", "${A_B}", "$env:A_B", "%A_B%"] {
            assert_eq!(variable(text), Some("A_B"), "{text}");
        }
        for text in ["A_B", "$A_B/x", "${A_B:-x}", "$", "$(x)"] {
            assert_eq!(variable(text), None, "{text}");
        }
    }
}
