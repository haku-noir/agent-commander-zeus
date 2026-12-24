//! シェルのコマンド行を、規則の判定に足りる粗さで語に分ける。
//!
//! bash、PowerShell、cmd のどれで実行されるかは分からないので、どのシェルでも区切りに
//! なりうる記号はすべて区切りとして扱う。厳密な構文解析はしない。

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Word {
    pub text: String,
    pub quoted: bool,
    /// 引用符を取り除く前の語。部分引用と語全体の引用を区別する。
    pub raw: String,
    /// 出力のリダイレクト先なら `true`。
    pub redirect_target: bool,
}

impl Word {
    pub fn assignment(&self) -> Option<&str> {
        let (name, _) = self.raw.split_once('=')?;
        let mut bytes = name.bytes();
        (matches!(bytes.next(), Some(b'_' | b'a'..=b'z' | b'A'..=b'Z'))
            && bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_'))
        .then_some(name)
    }
}

#[derive(Debug)]
pub(crate) struct Operator {
    pub pos: usize,
    pub segment: usize,
    pub kind: char,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Separator {
    And,
    Or,
    Pipe,
    Background,
    End,
    Open,
    Close,
    Backtick,
}

#[derive(Debug, Default)]
pub(crate) struct Parsed {
    /// 空の区切りも含め、次のコマンド番号に対応させる。
    pub separators: Vec<(usize, Separator)>,
    /// 名前の位置で開いたバッククォートと、閉じた直後の引数の区切り番号。
    pub backtick_command: bool,
    pub backtick_args: Vec<usize>,
    pub brace_command: bool,
    /// `;`、`&&`、`|`、改行、括弧、コマンド置換などで分けた区切りごとの語。
    pub segments: Vec<Vec<Word>>,
    /// 引用符が閉じていれば `true`。
    pub balanced: bool,
    /// 引用・置換の外で読んだ演算子の文字位置と直前の区切り番号。
    pub operators: Vec<Operator>,
    pub unclosed_here_string: bool,
    // 本文の文字範囲（開始・終了の引用符は含めない）。
    pub here_strings: Vec<std::ops::Range<usize>>,
    /// 置換が属する区切りの番号と、展開されるコマンド。
    pub substitutions: Vec<(usize, String)>,
    pub uncertain_document: bool,
    pub scripts: Vec<(usize, String, Syntax)>,
    /// 出力の付け替え（2>&1 を含む）がある区切りの番号。出現順。
    pub redirected: Vec<usize>,
    pub unfinished_substitution: bool,
}

impl Parsed {
    // bash 側の引用を実際に抜けた区切りだけを見る。終端直前の改行は
    // 本文中の新しいコマンドを開始しない。
    pub fn exposed_command(&self, command: &str, shell: &Parsed) -> bool {
        let chars: Vec<_> = command.chars().collect();
        self.here_strings.iter().any(|body| {
            let Some(last) = chars[body.clone()].iter().rposition(|c| !c.is_whitespace()) else {
                return false;
            };
            let ops = shell.operators.partition_point(|op| op.pos < body.start);
            shell.operators[ops..]
                .iter()
                .take_while(|op| op.pos < body.start + last)
                .any(|op| matches!(op.kind, ';' | '&' | '|' | '\r' | '\n' | '`'))
        })
    }

    // 書き出し先と断定できないパイプでは、本文が実行される可能性を残す。
    pub fn executable_here_string(&self) -> bool {
        self.here_strings.iter().any(|body| {
            let start = self.operators.partition_point(|op| op.pos < body.end);
            self.operators[start..]
                .iter()
                .take_while(|op| !matches!(op.kind, ';' | '\n' | '\r'))
                .filter(|op| op.kind == '|')
                .any(|op| {
                    let sink = self.segments.get(op.segment + 1).and_then(|s| s.first());
                    !sink.is_some_and(|w| {
                        matches!(
                            w.text.to_ascii_lowercase().as_str(),
                            "set-content"
                                | "add-content"
                                | "out-file"
                                | "write-output"
                                | "tee-object"
                        )
                    })
                })
        })
    }

    // 本文を除いても引用が閉じない場合は、外側にも構文の曖昧さが残る。
    pub fn shell_balanced_without_bodies(&self, command: &str) -> bool {
        let mut chars = command.chars();
        let mut outer = String::new();
        let mut offset = 0;
        for body in &self.here_strings {
            outer.extend(chars.by_ref().take(body.start - offset));
            chars.nth(body.len() - 1);
            outer.push('\n');
            offset = body.end;
        }
        outer.extend(chars);
        let parsed = parse_with(&outer, Syntax::Shell);
        parsed.balanced && !parsed.unfinished_substitution
    }
}

#[derive(Default)]
struct Builder<'a> {
    chars: &'a [char],
    start: usize,
    pos: usize,
    segments: Vec<Vec<Word>>,
    segment: Vec<Word>,
    text: String,
    active: bool,
    quoted: bool,
    pending_redirect: bool,
}

impl Builder<'_> {
    fn push_char(&mut self, c: char) {
        self.text.push(c);
        self.active = true;
    }

    fn end_word(&mut self) {
        if self.active {
            self.segment.push(Word {
                text: std::mem::take(&mut self.text),
                quoted: self.quoted,
                raw: self.chars[self.start..self.pos].iter().collect(),
                redirect_target: self.pending_redirect,
            });
            self.pending_redirect = false;
        }
        self.active = false;
        self.quoted = false;
    }

    fn end_segment(&mut self) {
        self.end_word();
        self.pending_redirect = false;
        if !self.segment.is_empty() {
            self.segments.push(std::mem::take(&mut self.segment));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Syntax {
    Shell,
    Cmd,
    PowerShell,
}

// ANSI-C 引用内の数値エスケープ。桁数の上限を越えた文字は次の文字として残す。
fn ansi_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<char> {
    let ch = chars.next()?;
    let (radix, digits, mut value) = match ch {
        '0'..='7' => (8, 2, ch.to_digit(8)?),
        'x' => (16, 2, 0),
        'u' => (16, 4, 0),
        'U' => (16, 8, 0),
        'n' => return Some('\n'),
        't' => return Some('\t'),
        'r' => return Some('\r'),
        '\\' | '\'' | '"' | '?' => return Some(ch),
        _ => return None,
    };
    for _ in 0..digits {
        let Some(digit) = chars.peek().and_then(|c| c.to_digit(radix)) else {
            break;
        };
        chars.next();
        value = value * radix + digit;
    }
    char::from_u32(if radix == 8 { value & 255 } else { value })
}

/// 通常の語（Windows の区切りを保持）と併せて検査するシェルの名前。
pub(crate) fn command_literal(raw: &str) -> Option<String> {
    let mut chars = raw.chars().peekable();
    let mut name = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\\' => name.push(chars.next()?),
            // ロケール用の引用は直後の二重引用符から通常どおり読む。
            '$' if chars.peek() == Some(&'"') => continue,
            '$' if chars.next_if_eq(&'\'').is_some() => {
                let mut nul = false;
                loop {
                    let value = match chars.next()? {
                        '\'' => break,
                        '\\' => ansi_escape(&mut chars)?,
                        v => v,
                    };
                    nul |= value == '\0';
                    if !nul {
                        name.push(value);
                    }
                }
            }
            '\'' | '"' => loop {
                let value = chars.next()?;
                if value == c {
                    break;
                }
                if c == '"' && matches!(value, '$' | '`') {
                    return None;
                }
                if c == '"' && value == '\\' && matches!(chars.peek(), Some('"' | '\\' | '$' | '`'))
                {
                    name.push(chars.next()?);
                } else {
                    name.push(value);
                }
            },
            '$' | '`' => return None,
            _ => name.push(c),
        }
    }
    Some(name)
}

// $() 内の括弧を対応させる。引用符内の括弧は数えない。
fn substitution_end(chars: &[char], mut i: usize, syntax: Syntax) -> Option<usize> {
    let mut depth = 1;
    let mut quote = None;
    let escape = if syntax == Syntax::PowerShell {
        '`'
    } else {
        '\\'
    };
    while let Some(&c) = chars.get(i) {
        if c == escape && quote != Some('\'') {
            i += 2;
            continue;
        }
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            // コメントや複雑な複合構文で終端を早く決めない。
            (None, '#') if i == 0 || chars[i - 1].is_whitespace() => {
                while i < chars.len() && !matches!(chars[i], '\n' | '\r') {
                    i += 1;
                }
                continue;
            }
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 引用されていないヒアドキュメントの本文の中で動く、`$(…)` と逆引用符の中身。
pub(crate) fn expansions(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let (mut found, mut at) = (Vec::new(), 0);
    while at < chars.len() {
        let end = match chars[at] {
            '\\' => {
                at += 2;
                continue;
            }
            '$' if chars.get(at + 1) == Some(&'(') => {
                at += 2;
                substitution_end(&chars, at, Syntax::Shell)
            }
            '`' => {
                at += 1;
                (at..chars.len()).find(|i| chars[*i] == '`')
            }
            _ => {
                at += 1;
                continue;
            }
        };
        // 終わりが見つからなければ、残りの全部を見る。
        let end = end.unwrap_or(chars.len());
        found.push(chars[at.min(end)..end].iter().collect());
        at = end + 1;
    }
    found
}

#[cfg(test)]
fn parse(command: &str) -> Parsed {
    parse_with(command, Syntax::Shell)
}

pub(crate) struct Documents {
    /// 境界だけが分かった場合、外側は検査の追加にしか使えない。
    pub check_original: bool,
    pub outer: String,
    pub inputs: Vec<(usize, String, Option<Syntax>)>,
}

enum Receiver {
    Output,
    Script(Option<Syntax>),
}

fn receiver(program: &str) -> Option<Receiver> {
    // 任意のパスの cat / tee をデータ出力と決めつけない。
    if matches!(
        program,
        "cat" | "tee" | "/bin/cat" | "/usr/bin/cat" | "/bin/tee" | "/usr/bin/tee"
    ) {
        return Some(Receiver::Output);
    }
    if program.contains(['$', '*', '?', '[', '`']) {
        return None;
    }
    let base = program.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    let dialect = match base.strip_suffix(".exe").unwrap_or(&base) {
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" => Some(Syntax::Shell),
        "pwsh" | "powershell" => Some(Syntax::PowerShell),
        "python" | "python3" | "node" | "ruby" | "perl" => None,
        _ => return None,
    };
    Some(Receiver::Script(dialect))
}

// 代入の前置と export の両方で、探索先・起動時の設定・子プロセスの
// 実行コマンドや、規則が信頼する一時領域を変更させない。
pub(super) fn safe_assignment(word: &Word) -> bool {
    let Some(name) = word.assignment() else {
        return false;
    };
    // 単純な変数参照と、別の変数に代入できる展開を区別する。
    if word.raw.split("${").skip(1).any(|part| part.contains('=')) {
        return false;
    }
    let upper = name.to_ascii_uppercase();
    let value = word.text.split_once('=').map(|(_, value)| value);
    match upper.as_str() {
        "GIT_PAGER" | "PAGER" => return matches!(value, Some("cat" | "")),
        "TMPDIR" | "TEMP" | "TMP" => {
            return matches!(value, Some(""))
                || (value == Some("$ACZ_SCRATCH_DIR") && !word.raw.contains('\''));
        }
        _ => (),
    }
    !matches!(
        upper.as_str(),
        "PATH"
            | "PATHEXT"
            | "CDPATH"
            | "FPATH"
            | "ZDOTDIR"
            | "GCONV_PATH"
            | "ENV"
            | "IFS"
            | "SHELLOPTS"
            | "BASHOPTS"
            | "PS4"
            | "GLOBIGNORE"
            | "PROMPT_COMMAND"
            | "SHELL"
            | "COMSPEC"
            | "HOME"
            | "USERPROFILE"
            | "EDITOR"
            | "VISUAL"
            | "LESSOPEN"
            | "LESSCLOSE"
            | "RIPGREP_CONFIG_PATH"
            | "AWKPATH"
            | "AWKLIBPATH"
            | "ACZ_SCRATCH_DIR"
            | "POSIXLY_CORRECT"
            | "LOCPATH"
            | "NLSPATH"
    ) && (upper == "PYTHONUTF8"
        || ![
            "BASH_",
            "LD_",
            "DYLD_",
            "RUBY",
            "PERL",
            "NODE_",
            "PYTHON",
            "GIT_",
            "SSH_",
            "XDG_",
            "GAWK_",
            "PSMODULEPATH",
        ]
        .iter()
        .any(|prefix| upper.starts_with(prefix)))
}

// 解析した引数と実際の一語が一致する範囲に限る。一重引用内の awk の $1
// や、引用内の検索パターンは展開されない。
fn literal_word(word: &Word) -> bool {
    let mut quote = None;
    for c in word.raw.chars() {
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (Some('\''), _) => (),
            (_, '$' | '`') | (None, '*' | '?' | '[' | '~' | '\\') => return false,
            _ => (),
        }
    }
    quote.is_none()
}

// sed の全構文は解釈しない。単独の表示・削除・置換で、末尾まで
// 読み切れた式だけを許す。e, w, W や別の命令の連結を含めない。
fn simple_sed_script(script: &str) -> bool {
    let script = script.trim_start_matches(|c: char| c.is_ascii_digit() || c == ',' || c == '$');
    if matches!(script, "p" | "d" | "q" | "=") {
        return true;
    }
    let Some(rest) = script.strip_prefix('s') else {
        return false;
    };
    let Some(delimiter @ ('/' | '|' | ':' | ',' | '@' | '%')) = rest.chars().next() else {
        return false;
    };
    let mut parts = rest[1..].split(delimiter);
    !rest.contains('\\')
        && parts.next().is_some()
        && parts.next().is_some()
        && parts.next().is_some_and(|flags| {
            flags
                .bytes()
                .all(|c| c.is_ascii_digit() || b"gpiImM".contains(&c))
        })
        && parts.next().is_none()
}

fn simple_sed(args: &[&str]) -> bool {
    let mut script = false;
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        if let Some(flags) = arg.strip_prefix('-') {
            if let Some((options, expr)) = flags.split_once('e') {
                if !options.bytes().all(|c| b"nEr".contains(&c)) {
                    return false;
                }
                let expr = if expr.is_empty() {
                    args.next().unwrap_or("")
                } else {
                    expr
                };
                if !simple_sed_script(expr) {
                    return false;
                }
                script = true;
            } else if !flags.bytes().all(|c| b"niEr".contains(&c)) {
                return false;
            }
        } else if !script {
            if !simple_sed_script(arg) {
                return false;
            }
            script = true;
        }
    }
    script
}

// 先頭の NR と整数の比較だけを読み飛ばす。print NR>1 は出力先指定。
fn awk_redirects(script: &str) -> bool {
    let Some(rhs) = script
        .trim_start()
        .strip_prefix("NR")
        .and_then(|s| s.trim_start().strip_prefix('>'))
    else {
        return script.contains('>');
    };
    let rhs = rhs.trim_start();
    let tail = rhs.trim_start_matches(|c: char| c.is_ascii_digit());
    rhs.len() == tail.len()
        || !(tail.trim().is_empty() || tail.trim_start().starts_with('{'))
        || tail.contains('>')
}

fn simple_awk(args: &[&str]) -> bool {
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        if arg == "-F" || arg == "-v" {
            if args.next().is_none() {
                return false;
            }
        } else if arg.starts_with("-F") || arg.starts_with("-v") {
            continue;
        } else {
            // -f、拡張の読み込み、複数のソースや -W による別指定は扱わない。
            return !arg.starts_with('-')
                && !awk_redirects(arg)
                && !arg.contains(['|', '@', '\\'])
                && !arg.contains("system")
                && args.all(|file| !file.starts_with('-'));
        }
    }
    false
}

fn ctl(name: &str) -> bool {
    matches!(name, "acz" | "acz.cmd" | "acz.exe")
}

// 本文を標準入力に渡せるもの。パス付きの同名プログラムは含めない。
fn data_command(name: &str, args: &[&str]) -> bool {
    match name {
        "cp" | "mv" | "cut" | "uniq" | "tr" | "stat" | "dirname" | "basename" | "realpath"
        | "sha256sum" => true,
        "sed" => simple_sed(args),
        "awk" => simple_awk(args),
        "rg" => !args
            .iter()
            .any(|arg| matches!(arg.split('=').next(), Some("--pre" | "--hostname-bin"))),
        "find" => !args.iter().any(|arg| {
            arg.starts_with("-exec")
                || arg.starts_with("-ok")
                || arg.starts_with("-fprint")
                || matches!(*arg, "-delete" | "-fls")
        }),
        // GNU の長いオプションは一意な接頭辞でも指定できる。
        "sort" => !args.iter().any(|arg| {
            let opt = arg.split('=').next().unwrap_or("");
            opt.starts_with("--") && opt.len() > 2 && "--compress-program".starts_with(opt)
        }),
        "diff" => !args.iter().any(|arg| {
            (arg.starts_with("--") && arg.len() > 2 && "--paginate".starts_with(arg))
                || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('l'))
        }),
        // 入力からの追加オプションやハンドル操作を含めない。
        "cygpath" => args
            .iter()
            .all(|a| !a.starts_with('-') || a[1..].bytes().all(|c| b"auwmpsl".contains(&c))),
        _ => ctl(name),
    }
}

fn simple_git(args: &[&Word]) -> bool {
    // 通常の操作（push を含む）は外側の Git 規則に任せる。
    // 設定・実行パス・外部処理を注入する指定は分離しない。
    let mut global = true;
    let mut path = false;
    for (index, word) in args.iter().enumerate() {
        let arg = word.text.as_str();
        if path {
            if !literal_word(word) && !word.quoted {
                return false;
            }
            path = false;
            continue;
        }
        if arg == "--" && !global {
            break;
        }
        if !literal_word(word) && (global || !word.quoted || arg.starts_with('-')) {
            return false;
        }
        let option = arg.split('=').next().unwrap_or("");
        if matches!(
            option,
            "--config-env"
                | "--exec-path"
                | "--ext-diff"
                | "--upload-pack"
                | "--receive-pack"
                | "--exec"
                | "--config"
        ) || (global && arg.starts_with("-c"))
        {
            return false;
        }
        if global {
            // config の読み取りは残し、値の設定や外部ファイルの取り込みを除く。
            if arg == "config" {
                let rest = &args[index + 1..];
                return rest.iter().all(|w| literal_word(w))
                    && (rest.len() == 1 && !rest[0].text.starts_with('-')
                        || rest.first().is_some_and(|w| {
                            matches!(
                                w.text.as_str(),
                                "--get"
                                    | "--get-all"
                                    | "--get-regexp"
                                    | "--list"
                                    | "-l"
                                    | "get"
                                    | "list"
                            )
                        }));
            }
            path = matches!(arg, "-C" | "--git-dir" | "--work-tree" | "--namespace");
            global = arg.starts_with('-');
        }
    }
    true
}

fn git_settings(path: &str) -> bool {
    path.split(['/', '\\']).any(|part| {
        matches!(
            part.trim_end_matches([' ', '.'])
                .to_ascii_lowercase()
                .as_str(),
            ".git" | ".gitconfig" | ".gitattributes" | ".gitmodules"
        )
    })
}

#[derive(Default)]
struct Writes {
    any: bool,
    in_git_dir: bool,
    git_settings: bool,
}

impl Writes {
    fn record(&mut self, path: &str) {
        self.any = true;
        self.git_settings |= self.in_git_dir || git_settings(path);
    }
}

// 隣のコマンドと、本文を直接またはパイプ経由で受け取るコマンドを区別する。
#[derive(Clone, Copy, PartialEq)]
enum Input {
    None,
    Document,
    Pipe,
}

fn simple_segment(segment: &[Word], input: Input, written: &mut Writes) -> bool {
    let mut words = segment.iter().filter(|w| !w.redirect_target).peekable();
    while words.peek().is_some_and(|w| w.assignment().is_some()) {
        if !safe_assignment(words.next().unwrap()) {
            return false;
        }
    }
    let prior_write = written.any;
    for target in segment.iter().filter(|w| w.redirect_target) {
        written.record(&target.text);
    }
    let Some(program) = words.next() else {
        return input == Input::None;
    };
    let name = program.text.as_str();
    let args: Vec<_> = words.collect();
    let texts: Vec<_> = args.iter().map(|w| w.text.as_str()).collect();
    match name {
        "cd" => written.in_git_dir |= texts.iter().any(|path| git_settings(path)),
        "tee" | "/bin/tee" | "/usr/bin/tee" | "touch" | "mkdir" => {
            for path in &texts {
                written.record(path);
            }
        }
        _ => {
            for path in crate::shell_rules::extra_write_targets(name, &texts) {
                written.record(path);
            }
        }
    }
    if let Some(target) = receiver(name) {
        return match target {
            Receiver::Output => true,
            Receiver::Script(dialect) => {
                input == Input::Document || (input == Input::None && dialect.is_none())
            }
        };
    }
    if input == Input::None {
        match name {
            "git" => return !written.git_settings && simple_git(&args),
            "export" => return !args.is_empty() && args.iter().all(|w| safe_assignment(w)),
            "echo" | "true" | "false" | "cd" | "pwd" | "ls" | "head" | "tail" | "grep" | "wc"
            | "rm" | "mkdir" | "touch" | "type" | "Get-Content" | "Write-Output" => return true,
            _ => (),
        }
    }
    if !literal_word(program) || !args.iter().all(|w| literal_word(w)) {
        return false;
    }
    if input == Input::None
        && let Some((_, base)) = name.rsplit_once(['/', '\\'])
    {
        return !prior_write && ctl(base);
    }
    (input == Input::Pipe && name == "grep") || data_command(name, &texts)
}

fn simple_line(
    header: &str,
    parsed: &Parsed,
    document: Option<usize>,
    written: &mut Writes,
) -> bool {
    let mut piped = false;
    let mut separators = parsed.separators.iter().copied().peekable();
    for (i, segment) in parsed.segments.iter().enumerate() {
        let input = if document == Some(i) {
            Input::Document
        } else if piped {
            Input::Pipe
        } else {
            Input::None
        };
        if !simple_segment(segment, input, written) {
            return false;
        }
        while separators.next_if(|(n, _)| *n <= i).is_some() {}
        piped = input != Input::None && separators.peek() == Some(&(i + 1, Separator::Pipe));
    }
    if !parsed.balanced
        || parsed.unfinished_substitution
        || !parsed.substitutions.is_empty()
        || header.contains(['#', '\r', '`'])
        || header.trim_end().ends_with(['|', '\\'])
        || header
            .as_bytes()
            .windows(2)
            .any(|w| w[0] == b'\\' && b"\"'$`;&|(){}<> \t".contains(&w[1]))
    {
        return false;
    }
    let chars: Vec<_> = header.chars().collect();
    parsed.operators.iter().all(|op| {
        let next = chars.get(op.pos + 1);
        match op.kind {
            ';' => true,
            '&' => next == Some(&'&'),
            '|' => next != Some(&'|'),
            // 入力先の語が式や実行オプションに見えるコマンドには広げない。
            '<' => {
                !matches!(next, Some('&' | '(' | '>' | '<'))
                    && document != Some(op.segment)
                    && parsed
                        .segments
                        .get(op.segment)
                        .and_then(|s| s.first())
                        .is_some_and(|w| {
                            !w.redirect_target
                                && matches!(
                                    w.raw.as_str(),
                                    "tr" | "cat"
                                        | "tee"
                                        | "head"
                                        | "tail"
                                        | "grep"
                                        | "wc"
                                        | "echo"
                                        | "ls"
                                )
                        })
                    && chars[..op.pos]
                        .iter()
                        .rev()
                        .find(|c| !c.is_whitespace())
                        .is_some_and(|c| !"|;&".contains(*c))
            }
            '>' => chars[op.pos + 1..].iter().find(|&&c| c != '>') != Some(&'&'),
            _ => false,
        }
    })
}

// 全行の境界が確定したときだけ採用する。実行器の入力は文字列として
// 捨てず、開始行の区切りに対応させて子シェルで判定する。
pub(crate) fn without_literal_document(command: &str) -> Option<Documents> {
    if command.contains("@'") || command.contains("@\"") {
        return None;
    }
    let mut outer = String::new();
    let mut inputs = Vec::new();
    let mut segments = 0;
    let mut lines = command.split_inclusive('\n');
    let mut written = Writes::default();
    let mut check_original = false;
    while let Some(line) = lines.next() {
        let header = line.strip_suffix('\n').unwrap_or(line);
        let Some((before, after)) = header.split_once("<<") else {
            let parsed = parse_with(header, Syntax::Shell);
            check_original |= !simple_line(header, &parsed, None, &mut written);
            segments += parsed.segments.len();
            outer.push_str(line);
            continue;
        };
        if before.contains("<<") || after.contains("<<") || before.trim_end().ends_with('>') {
            return None;
        }
        let prefix = parse_with(before, Syntax::Shell);
        if !prefix.balanced || before.trim_end().ends_with(['|', ';', '&', '\\']) {
            return None;
        }
        let index = prefix.segments.len().checked_sub(1)?;
        // 0<< などの数字は引数ではなくファイル記述子。語の位置を推測しない。
        if !before.ends_with([' ', '\t'])
            && prefix.segments[index]
                .last()
                .is_some_and(|w| !w.quoted && w.raw.bytes().all(|c| c.is_ascii_digit()))
        {
            return None;
        }
        let mut words = prefix.segments[index].iter().filter(|w| !w.redirect_target);
        let program = words.find(|w| w.assignment().is_none())?;
        if words.any(|w| w.raw.contains('\\')) {
            return None;
        }
        let target = receiver(&program.text).unwrap_or(Receiver::Output);
        let tabs = after.starts_with('-');
        let word = after
            .strip_prefix('-')
            .unwrap_or(after)
            .trim_start_matches([' ', '\t']);
        let end = word
            .find([' ', '\t', '>', ';', '&', '|'])
            .unwrap_or(word.len());
        let (delimiter, tail) = word.split_at(end);
        let (tag, quoted) = match delimiter.as_bytes().first()? {
            b'\'' => (delimiter[1..].strip_suffix('\'')?, true),
            b'"' => (delimiter[1..].strip_suffix('"')?, true),
            b'\\' => (&delimiter[1..], true),
            _ => (delimiter, false),
        };
        if tail.contains('\\')
            || tag.is_empty()
            || !tag.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            return None;
        }

        // 終端語を引数として扱わず、後続のオプション・出力先も含めて判定する。
        let stripped = format!("{before} {tail}");
        let parsed = parse_with(&stripped, Syntax::Shell);
        let has_pipe = |at| parsed.separators.contains(&(at, Separator::Pipe));
        if has_pipe(index)
            || (has_pipe(index + 1) && matches!(target, Receiver::Script(_)))
            || (!quoted && !has_pipe(index + 1))
        {
            return None;
        }
        check_original |= !simple_line(&stripped, &parsed, Some(index), &mut written);
        let offset = segments;
        segments += parsed.segments.len();
        let mut body = String::new();
        loop {
            let part = lines.next()?;
            let part = if tabs {
                part.trim_start_matches('\t')
            } else {
                part
            };
            if part.strip_suffix('\n').unwrap_or(part) == tag {
                break;
            }
            if !quoted && part.contains(['$', '`', '\\']) {
                return None;
            }
            body.push_str(part);
        }
        match target {
            Receiver::Output => {
                outer.push_str(&stripped);
                outer.push('\n');
            }
            Receiver::Script(dialect) => {
                inputs.push((offset + index, body, dialect));
                outer.push_str(line);
            }
        }
    }
    Some(Documents {
        outer,
        inputs,
        check_original,
    })
}

// 語を切る直前なら、代入値や引数と、名前に連結する置換を区別できる。
fn command_position(words: &[Word]) -> bool {
    let mut wrapper = false;
    words.iter().all(|w| {
        if matches!(w.text.as_str(), "env" | "sudo" | "doas")
            || crate::shell_rules::WRAPPERS.contains(&w.text.as_str())
        {
            wrapper = true;
            return true;
        }
        w.redirect_target
            || w.assignment().is_some()
            || wrapper && w.text.starts_with('-')
            || matches!(
                w.text.as_str(),
                "if" | "then" | "elif" | "else" | "while" | "until" | "do" | "!" | "{"
            )
    })
}

pub(crate) fn parse_with(command: &str, syntax: Syntax) -> Parsed {
    let mut operators = Vec::new();
    let mut separators = Vec::new();
    let mut uncertain_document = false;
    let mut redirected = Vec::new();
    let mut substitutions = Vec::new();
    let mut backtick_command = false;
    let mut backtick_args = Vec::new();
    let mut backtick = None;
    let mut brace_command = false;
    let mut unfinished_substitution = false;
    let ps = syntax == Syntax::PowerShell;
    let chars: Vec<char> = command.chars().collect();
    let mut b = Builder {
        chars: &chars,
        ..Builder::default()
    };
    let mut single = false;
    let mut double = false;
    let mut here_strings = Vec::new();
    let mut unclosed_here_string = false;
    let mut here_end = None;
    let mut i = 0;

    while i < chars.len() {
        b.pos = i;
        if !b.active {
            b.start = i;
        }
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        i += 1;

        // 展開するヒア文字列では通常の二重引用符を文字として残し、
        // $() だけを通常の置換と同じ経路で取り出す。
        if here_end == Some(i - 1) {
            here_end = None;
            i += 1;
            continue;
        }
        if here_end.is_some() && !(c == '$' && next == Some('(')) {
            b.push_char(c);
            continue;
        }

        if single {
            if c == '\'' {
                single = false;
            } else {
                b.push_char(c);
            }
            continue;
        }
        if double || (c == '$' && next == Some('(')) {
            // 引用形式が混在する一語を連結してから置換を探すと、一重引用符内の
            // 台本や、閉じ括弧より後の文字列まで別コマンドとして評価してしまう。
            let sub = c == '$' && next == Some('(');
            if !unfinished_substitution && (sub || (!ps && c == '`')) {
                let start = i + usize::from(sub);
                let end = if sub {
                    substitution_end(&chars[..here_end.unwrap_or(chars.len())], start, syntax)
                } else {
                    chars[start..]
                        .iter()
                        .position(|&v| v == '`')
                        .map(|pos| start + pos)
                };
                if let Some(end) = end {
                    let mut inner: String = chars[start..end].iter().collect();
                    // $(( ... )) の単純な算術式に限り、再解析用の文字列では
                    // 左シフトを従来と同じ単語の区切りにする。元の引数は保持する。
                    if sub
                        && !ps
                        && inner.starts_with('(')
                        && inner.ends_with(')')
                        && inner.contains("<<")
                        && !inner.contains("<<<")
                        && !inner.contains("$(")
                        && inner.bytes().all(|c| {
                            c.is_ascii_alphanumeric() || b"_ \t$()+-*/%<>&|^~!=?:".contains(&c)
                        })
                    {
                        inner = inner.replace("<<", " ");
                    }
                    substitutions.push((b.segments.len(), inner));
                    b.active = true;
                    b.text.extend(&chars[i - 1..=end]);
                    i = end + 1;
                    continue;
                }
                unfinished_substitution = true;
            }
            match c {
                '"' => double = false,
                '`' if ps && matches!(next, Some('"' | '`')) => {
                    b.push_char(next.unwrap());
                    i += 1;
                }
                '\\' if !ps && matches!(next, Some('"' | '\\' | '$' | '`')) => {
                    b.push_char(next.unwrap());
                    i += 1;
                }
                _ => b.push_char(c),
            }
            continue;
        }

        if ps
            && c == '@'
            && matches!(next, Some('\'' | '"'))
            && matches!(chars.get(i + 1), Some('\n' | '\r'))
        {
            let delimiter = chars[i];
            let start = i + 1;
            let Some(pos) = chars[start..]
                .windows(3)
                .position(|w| matches!(w[0], '\r' | '\n') && w[1] == delimiter && w[2] == '@')
            else {
                unclosed_here_string = true;
                break;
            };
            let end = start + pos + 1;
            here_strings.push(start..end);
            b.active = true;
            b.quoted = true;
            if delimiter == '\'' {
                b.text.extend(&chars[start..end - 1]);
                i = end + 2;
            } else {
                here_end = Some(end);
                i = start;
            }
            continue;
        }

        if matches!(
            c,
            ';' | '&' | '|' | '(' | ')' | '{' | '}' | '>' | '<' | '\n' | '\r' | '`'
        ) {
            operators.push(Operator {
                pos: i - 1,
                segment: b.segments.len(),
                kind: c,
            });
        }
        let separator = match (c, next) {
            ('&', Some('&')) => Some(Separator::And),
            ('|', Some('|')) => Some(Separator::Or),
            ('|', _) => Some(Separator::Pipe),
            ('&', n) if n != Some('>') => Some(Separator::Background),
            ('(', _) => Some(Separator::Open),
            (')', _) => Some(Separator::Close),
            ('`', _) => Some(Separator::Backtick),
            (';' | '\n' | '\r', _) => Some(Separator::End),
            ('{', n) if !b.active && n != Some('}') => Some(Separator::End),
            ('}', _) if !b.active => Some(Separator::End),
            _ => None,
        };
        if let Some(op) = separator {
            let following = b.segments.len() + usize::from(b.active || !b.segment.is_empty());
            if syntax == Syntax::Shell {
                // 別の区切りを挟んだ次の命令は、置換の引数には含めない。
                if backtick_args.last() == Some(&following) {
                    backtick_args.pop();
                }
                if op == Separator::Backtick {
                    if let Some(is_name) = backtick.take() {
                        if is_name {
                            backtick_args.push(following);
                        }
                    } else {
                        let is_name = !b.pending_redirect
                            && command_position(&b.segment)
                            && !(b.active && b.text.contains('='));
                        backtick_command |= is_name;
                        backtick = Some(is_name);
                    }
                } else if c == '{' && !b.pending_redirect && command_position(&b.segment) {
                    brace_command |= chars[i..]
                        .iter()
                        .take_while(|c| !c.is_whitespace() && !";&|()<>}".contains(**c))
                        .any(|c| *c == ',');
                }
            }
            separators.push((following, op));
        }
        match c {
            ' ' | '\t' => b.end_word(),
            '\n' | '\r' | ';' | '(' | ')' | '`' => b.end_segment(),
            '\'' => {
                single = true;
                b.active = true;
                b.quoted = true;
            }
            '"' => {
                double = true;
                b.active = true;
                b.quoted = true;
            }
            // 行末の `\` は行の継続。それ以外は Windows のパス区切りとしてそのまま残す。
            '\\' if matches!(next, Some('\n' | '\r')) => {
                b.end_word();
                i += 1;
            }
            '|' => {
                b.end_segment();
                if next == Some('|') {
                    i += 1;
                }
            }
            '&' if next == Some('>') => b.end_word(),
            '&' => {
                b.end_segment();
                if next == Some('&') {
                    i += 1;
                }
            }
            '$' if next == Some('(') => {
                b.end_segment();
                i += 1;
            }
            '{' if !b.active && next != Some('}') => b.end_segment(),
            '}' if !b.active => b.end_segment(),
            '>' => {
                redirected.push(b.segments.len());
                // `2>` のような番号は語ではない。
                if b.active && !b.quoted && b.text.chars().all(|d| d.is_ascii_digit()) {
                    b.text.clear();
                    b.active = false;
                } else {
                    b.end_word();
                }
                while chars.get(i) == Some(&'>') {
                    i += 1;
                }
                if chars.get(i) == Some(&'&') {
                    i += 1;
                    let dup = chars
                        .get(i)
                        .is_some_and(|d| d.is_ascii_digit() || *d == '-');
                    if dup {
                        // `2>&1` は別の出力への付け替えで、ファイルには書かない。
                        while chars
                            .get(i)
                            .is_some_and(|d| d.is_ascii_digit() || *d == '-')
                        {
                            i += 1;
                        }
                        continue;
                    }
                }
                b.pending_redirect = true;
            }
            '<' => {
                // bash の <<< は次の一語を入力にする。終端行はない。
                let here_string =
                    !ps && chars.get(i + 1) == Some(&'<') && chars.get(i + 2) != Some(&'<');
                uncertain_document |= next == Some('<') && !here_string;
                b.end_word();
                while chars.get(i) == Some(&'<') {
                    i += 1;
                }
            }
            _ => b.push_char(c),
        }
    }

    b.pos = chars.len();
    b.end_segment();
    Parsed {
        separators,
        backtick_command,
        backtick_args,
        brace_command,
        operators,
        segments: b.segments,
        balanced: !single && !double && !unclosed_here_string,
        unclosed_here_string,
        here_strings,
        substitutions,
        uncertain_document,
        scripts: Vec::new(),
        redirected,
        unfinished_substitution,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(command: &str) -> Vec<Vec<String>> {
        parse(command)
            .segments
            .into_iter()
            .map(|seg| seg.into_iter().map(|w| w.text).collect())
            .collect()
    }

    #[test]
    fn document_boundaries_leave_each_command_on_its_line() {
        let command = "echo first\ncd src; cat > a <<'A' && echo next\n'\nA\ntee b <<'B'; echo end\nx\nB\necho last";
        let docs = without_literal_document(command).unwrap();
        assert_eq!(
            texts(&docs.outer),
            texts("echo first\ncd src; cat > a && echo next\ntee b; echo end\necho last")
        );
        assert_eq!(docs.outer.lines().count(), 4);
    }

    #[test]
    fn splits_on_operators() {
        assert_eq!(
            texts("cargo build && git status; echo done | cat"),
            vec![
                vec!["cargo", "build"],
                vec!["git", "status"],
                vec!["echo", "done"],
                vec!["cat"]
            ]
        );
    }

    #[test]
    fn keeps_quoted_text_together() {
        assert_eq!(
            texts(r#"git commit -m "fix; a && b" --no-edit"#),
            vec![vec!["git", "commit", "-m", "fix; a && b", "--no-edit"]]
        );
        assert!(!parse("echo 'open").balanced);
    }

    #[test]
    fn marks_redirect_targets() {
        let parsed = parse("echo hi > out.txt 2>&1");
        let seg = &parsed.segments[0];
        assert_eq!(seg.len(), 3);
        assert!(seg[2].redirect_target);
        assert_eq!(seg[2].text, "out.txt");

        let parsed = parse("cmd 2>>err.log");
        assert!(parsed.segments[0][1].redirect_target);
        assert_eq!(parsed.segments[0][1].text, "err.log");
    }

    #[test]
    fn substitution_preserves_the_outer_arguments() {
        let parsed = parse("echo $(git push origin main) tail");
        assert_eq!(
            parsed.substitutions,
            vec![(0, "git push origin main".into())]
        );
        assert_eq!(parsed.segments[0][1].text, "$(git push origin main)");
        assert_eq!(parsed.segments[0][2].text, "tail");
    }

    #[test]
    fn braces_split_script_blocks_but_not_placeholders() {
        assert_eq!(
            texts("ls | ForEach-Object { rm -rf x }"),
            vec![vec!["ls"], vec!["ForEach-Object"], vec!["rm", "-rf", "x"]]
        );
        assert_eq!(
            texts("find . -exec ls {} +"),
            vec![vec!["find", ".", "-exec", "ls", "{}", "+"]]
        );
    }

    #[test]
    fn windows_paths_survive() {
        assert_eq!(
            texts(r"type C:\work\file.txt"),
            vec![vec!["type", r"C:\work\file.txt"]]
        );
    }
}
