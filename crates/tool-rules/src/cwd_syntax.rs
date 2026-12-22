//! 現在地とコマンド名に関わるシェルの語を解釈する。値を実行せず、呼び出しの外には持ち出さない。
use crate::shell::{Parsed, Separator, Syntax, Word};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(crate) struct Bindings {
    values: HashMap<String, (usize, String)>,
    // 変数で呼んだ組み込みがほかの変数を書き換えうる位置。ここより後では使わない。
    limit: Option<usize>,
}

fn unquote(raw: &str) -> Option<&str> {
    if let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return (!inner.contains('"')).then_some(inner);
    }
    (!raw.contains(['\'', '"'])).then_some(raw)
}

// 引用符とエスケープを除いた名前。似た語も拾い、書き換えを見落とさない側に倒す。
fn bare(raw: &str) -> String {
    raw.trim_start_matches('$')
        .replace(['\\', '\'', '"', '\n'], "")
}

/// 引数で渡した名前の変数を書き換えうる語。
fn mutates(name: &str) -> bool {
    matches!(
        name,
        "read"
            | "readarray"
            | "mapfile"
            | "unset"
            | "eval"
            | "source"
            | "declare"
            | "typeset"
            | "local"
            | "readonly"
            | "let"
            | "getopts"
            | "trap"
            | "alias"
            | "coproc"
    )
}

// 解析器はコメントも語に分ける。区切りや引用、代入を含むコメントは推測に使わない。
fn plain_comments(command: &str) -> bool {
    command.match_indices('#').all(|(at, _)| {
        let before = &command[..at];
        let comment = before
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || ";&|()<>".contains(c));
        // 演算子の後のコメントは、次の行のコマンドを演算子の右辺にする。
        !comment
            || !before.trim_end().ends_with(['&', '|'])
                && !command[at..]
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .contains(|c| "'\"\\;&|<>(){}=$".contains(c))
    })
}

fn fixed(raw: &str) -> Option<String> {
    let scratch = "$ACZ_SCRATCH_DIR";
    if matches!(
        raw,
        r#"$(cygpath -u "$ACZ_SCRATCH_DIR")"# | r#"$(cygpath -m "$ACZ_SCRATCH_DIR")"#
    ) {
        return Some(scratch.into());
    }
    let value = if let Some(inner) = raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        if inner.contains(['\'', '$']) {
            return None;
        }
        inner
    } else {
        unquote(raw)?
    };
    let tail = value
        .strip_prefix(scratch)
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
        .unwrap_or(value);
    if value.is_empty()
        || value.starts_with('~')
        || tail.contains(['$', '`', '\\', '*', '?', '[', '{', '!'])
    {
        return None;
    }
    Some(value.to_owned())
}

impl Bindings {
    pub fn collect(command: &str, parsed: &Parsed, syntax: Syntax) -> Self {
        let mut result = Self::default();
        if syntax != Syntax::Shell
            || !command.contains('=')
            || !parsed.balanced
            || parsed.unfinished_substitution
            || command.contains('`')
            || !plain_comments(command)
            || command.contains("$((")
            || command.contains(":=")
            || command.contains("\\\n")
        {
            return result;
        }
        let mut seen = HashSet::new();
        let mut invalid = HashSet::new();
        let mut nested = 0usize;
        let mut control = false;
        let mut ops = parsed.separators.iter().peekable();
        for (i, segment) in parsed.segments.iter().enumerate() {
            let mut conditional = false;
            while let Some((_, op)) = ops.next_if(|(at, _)| *at <= i) {
                match op {
                    Separator::Open => nested += 1,
                    Separator::Close => nested = nested.saturating_sub(1),
                    Separator::Pipe | Separator::And | Separator::Or => conditional = true,
                    _ => {}
                }
            }
            // 値を書き換える組み込みや関数があれば推測しない。制御構文より後の代入は使わない。
            if let Some(at) = segment
                .iter()
                .position(|w| matches!(bare(&w.raw).as_str(), "for" | "select"))
                && let Some(name) = segment.get(at + 1)
            {
                invalid.insert(name.text.as_str());
            }
            for word in segment {
                let name = bare(&word.raw);
                control |= matches!(
                    name.as_str(),
                    "if" | "then"
                        | "else"
                        | "elif"
                        | "while"
                        | "until"
                        | "do"
                        | "for"
                        | "select"
                        | "case"
                        | "function"
                );
                if mutates(&name)
                    || word.raw.contains("+=")
                    || word.raw.contains("]=")
                    // 添字の算術式も代入になりうる。
                    || word.raw.contains("${") && word.raw.contains('[') && word.raw.contains('=')
                {
                    return Self::default();
                }
                if let Some(name) = word.assignment() {
                    if !seen.insert(name) {
                        invalid.insert(name);
                    }
                    if matches!(name, "IFS" | "ACZ_SCRATCH_DIR") {
                        return Self::default();
                    }
                }
            }
            let has = |name: &str| segment.iter().any(|w| bare(&w.raw) == name);
            if has("printf") && segment.iter().any(|w| w.text.starts_with("-v"))
                || has("wait")
                    && segment
                        .iter()
                        .any(|w| w.text.starts_with('-') && w.text.contains('p'))
                || segment.first().is_some_and(|w| w.text == ".")
                || ops
                    .peek()
                    .is_some_and(|(at, op)| *at == i + 1 && *op == Separator::Open)
            {
                return Self::default();
            }
            if control
                || conditional
                || nested != 0
                || ops.peek().is_some_and(|(at, op)| {
                    *at == i + 1 && matches!(op, Separator::Pipe | Separator::Background)
                })
                || parsed
                    .operators
                    .iter()
                    .any(|op| op.segment == i && matches!(op.kind, '<' | '>' | '{' | '}'))
            {
                continue;
            }
            let word = match segment.as_slice() {
                [word] => word,
                [export, word] if export.raw == "export" => word,
                _ => continue,
            };
            if let Some(name) = word.assignment()
                && !matches!(
                    name,
                    "_" | "RANDOM"
                        | "SRANDOM"
                        | "SECONDS"
                        | "LINENO"
                        | "PWD"
                        | "OLDPWD"
                        | "CDPATH"
                        | "DIRSTACK"
                        | "GROUPS"
                        | "FUNCNAME"
                        | "PIPESTATUS"
                )
                && !name.starts_with("BASH")
                && !name.starts_with("EPOCH")
                && let Some(value) = fixed(word.raw.split_once('=').unwrap().1)
            {
                result.values.insert(name.to_owned(), (i, value));
            }
        }
        result
            .values
            .retain(|name, _| !invalid.contains(name.as_str()));
        result.limit = parsed.segments.iter().enumerate().position(|(i, segment)| {
            segment.iter().any(|word| {
                result.expand(i, word).is_some_and(|name| {
                    mutates(&name) || matches!(name.as_str(), "printf" | "wait")
                })
            })
        });
        result
    }

    pub fn assignment(&self, index: usize) -> bool {
        self.values.values().any(|(i, _)| *i == index)
    }

    fn expand(&self, index: usize, word: &Word) -> Option<String> {
        let value = self.value(index, word)?;
        (word.quoted || !value.contains(char::is_whitespace)).then_some(value)
    }

    pub fn command_fields(&self, index: usize, word: &Word) -> Option<Vec<String>> {
        let value = self.value(index, word)?;
        Some(if word.quoted {
            vec![value]
        } else {
            value
                .split([' ', '\t', '\n'])
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
    }

    fn value(&self, index: usize, word: &Word) -> Option<String> {
        let raw = unquote(&word.raw)?.strip_prefix('$')?;
        let (name, suffix) = raw.split_at(raw.find('/').unwrap_or(raw.len()));
        let name = name
            .strip_prefix('{')
            .and_then(|n| n.strip_suffix('}'))
            .unwrap_or(name);
        let (at, value) = self.values.get(name)?;
        if *at >= index
            || self.limit.is_some_and(|limit| index > limit)
            || suffix.contains(['$', '`', '\\', '*', '?', '[', '{', '!'])
        {
            return None;
        }
        Some(format!("{value}{suffix}"))
    }

    // 他の引数、リダイレクト、プロジェクトの照合には元の語を使う。
    pub fn segment(
        &self,
        index: usize,
        words: &[Word],
        tracked: bool,
        transition: bool,
        process_input: bool,
    ) -> Effect {
        let mut effect = Effect::default();
        let mut pos = 0;
        while let Some(word) = words.get(pos) {
            if word.redirect_target
                || word.assignment().is_some()
                || matches!(
                    word.text.as_str(),
                    "if" | "then" | "elif" | "else" | "while" | "until" | "do" | "!" | "time" | "{"
                )
            {
                pos += 1;
                continue;
            }
            // time の指定。コマンド名は - で始まらない。
            if pos > 0 && words[pos - 1].text == "time" && word.text.starts_with('-') {
                pos += 1;
                continue;
            }
            let mut program = word.text.clone();
            if tracked && let Some(name) = escaped_builtin(&word.raw) {
                program = name;
                effect.replace(words, pos, &program);
            } else if transition && word.raw.contains(['$', '`']) && !word.raw.starts_with('\'') {
                if external(word) {
                    break;
                }
                let Some(name) = self.expand(index, word) else {
                    effect.moves = true;
                    effect.early = true;
                    break;
                };
                if !special(&name) {
                    break;
                }
                program = name;
                effect.replace(words, pos, &program);
            }
            if transition {
                match program.as_str() {
                    "exit" | "exec" | "logout" | "return" => effect.early = true,
                    // 台本の中の終了も、この呼び出し全体の移動を捨てる。
                    "eval" if words[pos + 1..].iter().any(|w| ends_shell(&w.raw)) => {
                        effect.early = true
                    }
                    "set"
                        if words[pos + 1..].iter().any(|w| {
                            w.text == "noexec" || w.text.starts_with('-') && w.text.contains('n')
                        }) =>
                    {
                        effect.early = true
                    }
                    // パイプの末尾や存在しない名前での移動が、親に残るようになる。
                    "shopt"
                        if words[pos + 1..].iter().any(|w| {
                            w.raw.contains(['$', '`'])
                                || matches!(bare(&w.raw).as_str(), "lastpipe" | "cdable_vars")
                        }) =>
                    {
                        effect.unknown = true
                    }
                    "alias" if words[pos + 1..].iter().any(alias_moves) => effect.unknown = true,
                    "source" | "." if process_input => effect.moves = true,
                    "trap" if trap_moves(&words[pos + 1..]) => effect.unknown = true,
                    _ => {}
                }
            }
            if matches!(program.as_str(), "command" | "builtin" | "exec") {
                pos += 1;
                while words.get(pos).is_some_and(|w| w.text.starts_with('-')) {
                    pos += 1;
                }
                continue;
            }
            if matches!(program.as_str(), "cd" | "pushd") {
                let target =
                    pos + 1 + usize::from(words.get(pos + 1).is_some_and(|w| w.text == "--"));
                if let Some(word) = words.get(target)
                    && !word.redirect_target
                    && let Some(path) = self.expand(index, word)
                {
                    effect.replace(words, target, &path);
                    effect.resolved = true;
                }
            }
            break;
        }
        effect
    }
}

#[derive(Default)]
pub(crate) struct Effect {
    pub replacement: Option<Vec<Word>>,
    pub early: bool,
    // 後の絶対指定の移動でも解消しない（trap など）。
    pub unknown: bool,
    // このコマンドだけが移動しうる。パイプや子シェルの中なら親に残らない。
    pub moves: bool,
    pub resolved: bool,
}

impl Effect {
    fn replace(&mut self, words: &[Word], pos: usize, value: &str) {
        let word = &mut self.replacement.get_or_insert_with(|| words.to_vec())[pos];
        word.text = value.into();
        word.raw = value.into();
    }
}

fn special(name: &str) -> bool {
    matches!(
        name,
        "cd" | "pushd"
            | "popd"
            | "builtin"
            | "command"
            | "eval"
            | "source"
            | "."
            | "trap"
            | "exit"
            | "exec"
            | "logout"
            | "return"
    )
}

fn escaped_builtin(raw: &str) -> Option<String> {
    let name = if let Some(name) = raw.strip_prefix("$'").and_then(|s| s.strip_suffix('\'')) {
        name.to_owned()
    } else if raw.contains('\\') && !raw.contains(['\'', '"']) {
        raw.replace('\\', "")
    } else {
        return None;
    };
    special(&name).then_some(name)
}

/// 引用した変数の後に / が続く名前は、値によらず実行ファイルのパスになる。
fn external(word: &Word) -> bool {
    let Some(rest) = word.raw.strip_prefix("\"$") else {
        return false;
    };
    let Some((name, tail)) = rest.split_once('/') else {
        return false;
    };
    let name = name
        .strip_prefix('{')
        .and_then(|n| n.strip_suffix('}'))
        .unwrap_or(name);
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && tail
            .strip_suffix('"')
            .is_some_and(|tail| !tail.contains(['"', '$', '`', '\\']))
}

/// 引用付きヒアドキュメントを、読み手が子プロセスだと分かるときだけ取り除く。
/// 本文は承認の判定から除かない。現在地の計算だけに使う。
pub(crate) fn without_child_documents(command: &str) -> Option<String> {
    if !command.contains("<<") || command.contains(['\r', '`']) || command.contains("$'") {
        return None;
    }
    let mut out = String::new();
    let mut kept = 0;
    let mut start = 0;
    let mut depth = 0usize;
    let mut double = false;
    let mut pending: Vec<(&str, bool)> = Vec::new();
    let mut at = 0;
    while let Some(c) = command[at..].chars().next() {
        let rest = &command[at..];
        match c {
            '\\' => {
                at += 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
                continue;
            }
            '"' => double = !double,
            // 二重引用符や置換の中の入力は、本文の範囲を字面だけでは決めない。
            '<' if rest.starts_with("<<") && (double || depth > 0) => return None,
            '\n' if double && !pending.is_empty() => return None,
            _ if double => {}
            '\'' => {
                let len = rest[1..].find('\'')? + 1;
                if !pending.is_empty() && rest[..len].contains('\n') {
                    return None;
                }
                at += len;
            }
            '#' if command[..at]
                .chars()
                .next_back()
                .is_none_or(|c| c.is_whitespace() || ";&|()".contains(c)) =>
            {
                at += rest.find('\n').unwrap_or(rest.len());
                continue;
            }
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1)?,
            ';' | '&' | '|' => start = at + 1,
            '<' if rest.starts_with("<<<") => {
                at += 3;
                continue;
            }
            '<' if rest.starts_with("<<") => {
                if !child_reader(&command[start..at]) {
                    return None;
                }
                let tabs = rest[2..].starts_with('-');
                let word = rest[2 + usize::from(tabs)..].trim_start_matches([' ', '\t']);
                let quote = word.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
                let (name, tail) = word[1..].split_once(quote)?;
                if name.is_empty()
                    || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    || !tail.is_empty() && !tail.starts_with([' ', '\t', '\n', ';', '&', '|', '>'])
                {
                    return None;
                }
                pending.push((name, tabs));
                out.push_str(&command[kept..at]);
                at = command.len() - tail.len();
                kept = at;
                continue;
            }
            '\n' => {
                let mut next = at + 1;
                for (name, tabs) in pending.drain(..) {
                    loop {
                        let line = command.get(next..)?.split('\n').next()?;
                        next += line.len() + 1;
                        let line = if tabs {
                            line.trim_start_matches('\t')
                        } else {
                            line
                        };
                        if line == name {
                            break;
                        }
                        if next > command.len() {
                            return None;
                        }
                    }
                }
                if next > at + 1 {
                    out.push_str(&command[kept..=at]);
                    kept = next.min(command.len());
                }
                at = next.min(command.len());
                start = at;
                continue;
            }
            _ => {}
        }
        at += c.len_utf8();
    }
    if !pending.is_empty() || double {
        return None;
    }
    out.push_str(&command[kept..]);
    Some(out)
}

/// 入力を別のプロセスで読む、名前が固定のコマンド。組み込みと予約語は除く。
fn child_reader(text: &str) -> bool {
    let Some(name) = text
        .split_whitespace()
        .find(|w| !w.contains('=') || w.starts_with('='))
    else {
        return false;
    };
    (name.starts_with(|c: char| c.is_ascii_alphabetic()) || name.contains('/'))
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-+./:".contains(c))
        && !special(name)
        && !mutates(name)
        && !matches!(
            name,
            "if" | "then"
                | "elif"
                | "else"
                | "fi"
                | "for"
                | "while"
                | "until"
                | "do"
                | "done"
                | "case"
                | "esac"
                | "select"
                | "function"
                | "time"
                | "in"
                | "enable"
                | "set"
                | "shopt"
                | "hash"
                | "history"
                | "fc"
                | "test"
                | "wait"
        )
}

fn ends_shell(raw: &str) -> bool {
    let text = bare(raw);
    ["exit", "exec", "logout", "return"]
        .iter()
        .any(|name| text.contains(name))
}

fn alias_moves(word: &Word) -> bool {
    word.raw
        .split_once('=')
        .is_some_and(|(_, value)| script_moves(value))
}

fn trap_moves(args: &[Word]) -> bool {
    let Some(handler) = args.iter().find(|w| w.text != "--") else {
        return false;
    };
    script_moves(&handler.raw)
}

fn script_moves(raw: &str) -> bool {
    let body = if let Some(body) = raw.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        if body.contains('\'') {
            return true;
        }
        body
    } else if let Some(body) = unquote(raw)
        && !body.contains(['$', '`', '\\'])
    {
        body
    } else {
        return true;
    };
    let parsed = crate::shell::parse_with(body, Syntax::Shell);
    !parsed.balanced
        || parsed.segments.iter().any(|segment| {
            segment
                .iter()
                .any(|w| special(&w.text) || escaped_builtin(&w.raw).is_some())
                || segment.first().is_some_and(|w| w.raw.contains(['$', '`']))
        })
}
