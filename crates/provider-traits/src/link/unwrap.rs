//! プロバイダがシェルで包んだコマンドから、中身を取り出す。

use super::Shell;

/// 渡された文字列の、引用の決まり。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outer {
    /// POSIX の引用で書かれていると分かっている（Codex は、どの OS でもこの形）。
    Posix,
    /// 分からない。どの決まりで読んでも同じになるときだけ、取り出す。
    Unstated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unwrapped {
    /// 包まれていない。ほかのコマンドと組み合わせたものも、全体をそのまま判断する。
    Bare(String),
    Inner {
        command: String,
        shell: Shell,
    },
    /// シェルに何かを渡しているが、中身を取り出せない。
    Unknown,
}

/// 外側の一枚だけを外す。中のコマンドが、さらにシェルを呼んでいてもそのまま返す。
pub fn unwrap_shell(command: &str, outer: Outer) -> Unwrapped {
    if command.trim().is_empty() || command.contains('\0') {
        return Unwrapped::Unknown;
    }
    let posix = match posix_words(command) {
        Split::Words(words) => peel(&words),
        // 引用が閉じていない。どこまでが引数か分からない。
        Split::Open => return Unwrapped::Unknown,
        Split::Compound => None,
    };
    let found = match outer {
        Outer::Posix => posix,
        Outer::Unstated => {
            let windows = windows_words(command).map(|words| peel(&words));
            match (posix, windows) {
                (posix, Some(windows)) if posix == windows => posix,
                (None, None) => None,
                // 読み方で、中身が変わる。
                _ => return Unwrapped::Unknown,
            }
        }
    };
    match found {
        None => Unwrapped::Bare(command.to_string()),
        Some(None) => Unwrapped::Unknown,
        Some(Some((command, shell))) => Unwrapped::Inner { command, shell },
    }
}

/// シェルの呼び出しなら `Some`。中身を取り出せなければ `Some(None)`。
fn peel(words: &[String]) -> Option<Option<(String, Shell)>> {
    let (program, args) = words.split_first()?;
    let name = program.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    let (script, shell) = match name.strip_suffix(".exe").unwrap_or(&name) {
        "powershell" | "pwsh" => (powershell(args)?, Shell::PowerShell),
        "sh" | "bash" | "zsh" | "dash" | "ksh" => (posix_shell(args)?, Shell::Posix),
        "cmd" => (cmd(args)?, Shell::Cmd),
        _ => return None,
    };
    let script = script.filter(|script| !script.trim().is_empty());
    Some(script.map(|script| (script, shell)))
}

/// `None` は、コマンドを渡していない（ファイルを動かすなど）。
fn powershell(args: &[String]) -> Option<Option<String>> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_ascii_lowercase().as_str() {
            "-noprofile" | "-nologo" | "-noninteractive" | "-sta" | "-mta" => {}
            "-executionpolicy" | "-ep" => {
                args.next();
            }
            "-command" | "-c" => {
                let script: Vec<&str> = args.map(String::as_str).collect();
                // `-` は、標準入力から読む。
                return Some((script != ["-"]).then(|| script.join(" ")));
            }
            "-file" | "-f" => return None,
            // 符号化したものと、知らない指定。
            _ => return Some(None),
        }
    }
    None
}

fn posix_shell(args: &[String]) -> Option<Option<String>> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let Some(flags) = arg.strip_prefix('-') else {
            // ファイルを動かす。
            return None;
        };
        if flags.is_empty() || !flags.bytes().all(|c| matches!(c, b'c' | b'i' | b'l')) {
            return Some(None);
        }
        if flags.contains('c') {
            // 続く引数は `$0` などになり、中身を変える。
            return Some(args.next().filter(|_| args.next().is_none()).cloned());
        }
    }
    None
}

fn cmd(args: &[String]) -> Option<Option<String>> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_ascii_lowercase().as_str() {
            "/d" | "/s" | "/q" => {}
            "/c" => {
                let script: Vec<&str> = args.map(String::as_str).collect();
                return Some(Some(script.join(" ")));
            }
            _ => return Some(None),
        }
    }
    None
}

enum Split {
    Words(Vec<String>),
    /// 引用が閉じていない。
    Open,
    /// 引用の外に、区切りや展開がある。
    Compound,
}

fn posix_words(text: &str) -> Split {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut compound = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => words.extend(word.take()),
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => word.push(c),
                        None => return Split::Open,
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('$' | '`' | '"' | '\\')) => word.push(c),
                            Some('\n') => {}
                            Some(c) => word.extend(['\\', c]),
                            None => return Split::Open,
                        },
                        Some(c) => {
                            compound |= matches!(c, '$' | '`');
                            word.push(c);
                        }
                        None => return Split::Open,
                    }
                }
            }
            '\\' => match chars.next() {
                Some('\n') => {}
                Some(c) => word.get_or_insert_default().push(c),
                None => return Split::Open,
            },
            '|' | '&' | ';' | '<' | '>' | '(' | ')' | '$' | '`' | '*' | '?' | '[' | '{' | '~'
            | '#' | '!' | '\n' | '\r' => compound = true,
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    match compound {
        true => Split::Compound,
        false => Split::Words(words),
    }
}

/// cmd と PowerShell のどちらで読んでも同じになる、二重引用符だけの形を読む。
/// 読み方が分かれる記号があれば `None`。
fn windows_words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    let mut last = ' ';
    for c in text.chars() {
        match c {
            '"' if last == '\\' => return None,
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            ' ' | '\t' if !quoted => words.extend(word.take()),
            '\'' | '`' | '^' | '%' | '!' | '$' | '\n' | '\r' => return None,
            '|' | '&' | ';' | '<' | '>' | '(' | ')' | '{' | '}' | '@' | '#' | ',' if !quoted => {
                return None;
            }
            c => word.get_or_insert_default().push(c),
        }
        last = c;
    }
    words.extend(word);
    (!quoted).then_some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inner(command: &str, shell: Shell) -> Unwrapped {
        Unwrapped::Inner {
            command: command.into(),
            shell,
        }
    }

    fn bare(command: &str) -> Unwrapped {
        Unwrapped::Bare(command.into())
    }

    #[test]
    fn a_command_wrapped_by_the_provider_is_taken_out() {
        const PS: &str = r#""C:\\WINDOWS\\System32\\WindowsPowerShell\\v1.0\\powershell.exe""#;
        for (command, want) in [
            (
                format!("{PS} -Command 'Get-Content memo.txt'"),
                inner("Get-Content memo.txt", Shell::PowerShell),
            ),
            (
                format!(r#"{PS} -NoProfile -Command ".\\tool.cmd inbox list; echo tail-part""#),
                inner(r".\tool.cmd inbox list; echo tail-part", Shell::PowerShell),
            ),
            (
                format!(r#"{PS} -Command "echo 'a'; rm \"b c\"""#),
                inner(r#"echo 'a'; rm "b c""#, Shell::PowerShell),
            ),
            (
                "/bin/bash -lc 'cat a && rm b'".into(),
                inner("cat a && rm b", Shell::Posix),
            ),
            (
                r#"/bin/zsh -lc 'echo '"'"'x'"'"''"#.into(),
                inner("echo 'x'", Shell::Posix),
            ),
            (
                "cmd.exe /d /s /c 'dir & del a'".into(),
                inner("dir & del a", Shell::Cmd),
            ),
            (
                "bash -c 'bash -c \"rm a\"'".into(),
                inner("bash -c \"rm a\"", Shell::Posix),
            ),
        ] {
            assert_eq!(unwrap_shell(&command, Outer::Posix), want, "{command}");
        }
    }

    #[test]
    fn a_command_that_is_not_wrapped_is_judged_whole() {
        for command in [
            "git status",
            "rm -rf build",
            // 中身だけを見ると、続きを見落とす。
            "bash -c 'ls' && rm a",
            "bash -c 'ls'; rm a",
            "bash -c 'ls' > a",
            "echo x | bash -c 'cat'",
            "bash script.sh",
            "pwsh -File a.ps1",
            "sudo bash -c 'ls'",
            "bash",
        ] {
            assert_eq!(unwrap_shell(command, Outer::Posix), bare(command));
        }
    }

    #[test]
    fn what_cannot_be_taken_out_is_unknown() {
        for command in [
            "",
            "  ",
            "bash -c 'ls",
            "powershell -Command \"ls",
            "powershell -EncodedCommand bABzAA==",
            "powershell -enc bABzAA==",
            "powershell -Command -",
            "powershell -Command",
            "powershell 'ls'",
            "powershell -WhatIsThis -Command 'ls'",
            "bash -c 'rm \"$0\"' a",
            "bash -c",
            "bash -xc 'ls'",
            "bash --rcfile a -c 'ls'",
            "bash -c ''",
            "cmd /k dir",
            "a\0b",
        ] {
            assert_eq!(
                unwrap_shell(command, Outer::Posix),
                Unwrapped::Unknown,
                "{command}"
            );
        }
    }

    #[test]
    fn an_unstated_quoting_is_accepted_only_when_every_reading_agrees() {
        let read = |command| unwrap_shell(command, Outer::Unstated);
        assert_eq!(read("bash -c \"ls -l\""), inner("ls -l", Shell::Posix));
        assert_eq!(read("cmd /c dir"), inner("dir", Shell::Cmd));
        assert_eq!(read("git status"), bare("git status"));
        assert_eq!(read(r"type C:\a\b"), bare(r"type C:\a\b"));
        assert_eq!(read("a && b"), bare("a && b"));
        // 逆斜線と一重引用符は、シェルごとに読み方が違う。
        for command in [
            r"powershell -Command type\ a",
            "powershell -Command 'ls'",
            r#"bash -c "a\"b""#,
        ] {
            assert_eq!(read(command), Unwrapped::Unknown, "{command}");
        }
    }
}
