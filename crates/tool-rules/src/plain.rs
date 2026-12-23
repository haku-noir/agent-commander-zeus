//! コマンドから、注記とヒアドキュメントの本文を取り分ける。
//!
//! 本文は、シェルが読む文ではない。混ぜたまま読むと、コミット文の中の引用符で全体が「閉じていない」と
//! なったり、文章の一行をコマンドと取り違えたりする。取り分けた本文は捨てず、渡す先に合わせて調べる。

use crate::shell::Syntax;

/// 取り分けた本文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Body {
    pub text: String,
    /// 終わりの印が引用されている。引用がなければ、本文の中の `$(…)` が動く。
    pub quoted: bool,
    /// 本文を受け取るコマンドの、`<<` より前。
    pub head: String,
    /// 印の後ろの、行の残り。
    pub tail: String,
    /// `$(…)` の中なら、その外側のコマンドの、手前までの文。
    pub enclosing: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plain {
    pub outer: String,
    pub bodies: Vec<Body>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Inside {
    Command,
    /// `((…))`。`<<` は、桁をずらす計算。
    Arithmetic,
    Double,
}

struct Pending {
    tag: String,
    tabs: bool,
    body: Body,
}

struct Reader<'a> {
    chars: &'a [char],
    at: usize,
    out: String,
    /// 今いる場所と、そこのコマンドの始まり（`out` の中の位置）。
    stack: Vec<(Inside, usize)>,
    pending: Vec<Pending>,
    bodies: Vec<Body>,
}

/// 最後まで読めなければ `None`。引用が閉じない、終わりの印がない、など。
pub(crate) fn read(command: &str, syntax: Syntax) -> Option<Plain> {
    let chars: Vec<char> = command.chars().collect();
    let mut reader = Reader {
        chars: &chars,
        at: 0,
        out: String::with_capacity(command.len()),
        stack: vec![(Inside::Command, 0)],
        pending: Vec::new(),
        bodies: Vec::new(),
    };
    reader.run(syntax == Syntax::PowerShell)?;
    Some(Plain {
        outer: reader.out,
        bodies: reader.bodies,
    })
}

impl Reader<'_> {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    /// `count` 文字を、そのまま写す。
    fn copy(&mut self, count: usize) {
        let end = (self.at + count).min(self.chars.len());
        self.out.extend(&self.chars[self.at..end]);
        self.at = end;
    }

    /// 次の `close` までを、そのまま写す。
    fn copy_through(&mut self, close: char, escape: Option<char>) -> Option<()> {
        loop {
            let c = self.peek(0)?;
            if Some(c) == escape {
                self.copy(2);
                continue;
            }
            self.copy(1);
            if c == close {
                return Some(());
            }
        }
    }

    fn run(&mut self, ps: bool) -> Option<()> {
        let escape = if ps { '`' } else { '\\' };
        while let Some(c) = self.peek(0) {
            let next = self.peek(1);
            let (inside, _) = *self.stack.last()?;
            if c == escape {
                if ps && inside != Inside::Double {
                    self.backtick();
                } else {
                    self.copy(2);
                }
                continue;
            }
            if c == '$' && next == Some('(') {
                self.copy(2);
                let arithmetic = !ps && self.peek(0) == Some('(');
                self.enter(arithmetic);
                continue;
            }
            if c == '`' && !ps {
                self.copy(1);
                self.copy_through('`', Some('\\'))?;
                continue;
            }
            if inside == Inside::Double {
                self.copy(1);
                if c == '"' {
                    self.stack.pop();
                }
                continue;
            }
            match c {
                '\'' => {
                    let ansi = !ps && self.out.ends_with('$');
                    self.copy(1);
                    self.copy_through('\'', ansi.then_some('\\'))?;
                }
                '@' if ps && matches!(next, Some('\'' | '"')) => self.here_string(next?)?,
                '"' => {
                    self.copy(1);
                    let start = self.out.len();
                    self.stack.push((Inside::Double, start));
                }
                '(' => {
                    self.copy(1);
                    self.enter(!ps && next == Some('('));
                }
                ')' => {
                    self.copy(1);
                    // `case` の選択肢の `)` は、開いていない。
                    if self.stack.len() > 1 {
                        self.stack.pop();
                    }
                }
                '<' if ps && next == Some('#') => {
                    let rest = &self.chars[self.at..];
                    let end = rest.windows(2).position(|w| w == ['#', '>'])?;
                    self.at += end + 2;
                }
                '#' if inside == Inside::Command && self.starts_word() => {
                    while self.peek(0).is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                '<' if !ps && next == Some('<') && inside == Inside::Command => {
                    if self.peek(2) == Some('<') {
                        self.copy(3);
                    } else {
                        self.document()?;
                    }
                }
                '\n' => {
                    self.copy(1);
                    self.take_bodies()?;
                    self.begin();
                }
                ';' | '|' | '&' => {
                    self.copy(1);
                    self.begin();
                }
                _ => self.copy(1),
            }
        }
        (self.stack.len() == 1 && self.pending.is_empty()).then_some(())
    }

    /// 引用の外の逆引用符。行の終わりでは続きの行につなぎ、字の前では字だけを残す。
    fn backtick(&mut self) {
        match self.peek(1) {
            Some('\r' | '\n') => {
                self.at += 1;
                while matches!(self.peek(0), Some('\r' | '\n')) {
                    self.at += 1;
                }
                self.out.push(' ');
            }
            Some(c) if c.is_alphanumeric() => {
                self.at += 1;
                self.copy(1);
            }
            _ => self.copy(2),
        }
    }

    fn enter(&mut self, arithmetic: bool) {
        let within = self
            .stack
            .last()
            .is_some_and(|(i, _)| *i == Inside::Arithmetic);
        let inside = if arithmetic || within {
            Inside::Arithmetic
        } else {
            Inside::Command
        };
        self.stack.push((inside, self.out.len()));
    }

    /// 次のコマンドの始まりを覚える。
    fn begin(&mut self) {
        let start = self.out.len();
        if let Some(top) = self.stack.last_mut() {
            top.1 = start;
        }
    }

    fn starts_word(&self) -> bool {
        self.out
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || ";|&()".contains(c))
    }

    /// PowerShellのヒア文字列。中身は文字列なので、そのまま写す。
    fn here_string(&mut self, quote: char) -> Option<()> {
        let rest = &self.chars[self.at..];
        if !matches!(rest.get(2), Some('\n' | '\r')) {
            self.copy(1);
            return Some(());
        }
        let end = rest
            .windows(3)
            .position(|w| matches!(w[0], '\n' | '\r') && w[1] == quote && w[2] == '@')?;
        self.copy(end + 3);
        Some(())
    }

    /// `<<` の後の印を読む。
    fn document(&mut self) -> Option<()> {
        self.at += 2;
        let tabs = self.peek(0) == Some('-');
        self.at += usize::from(tabs);
        while matches!(self.peek(0), Some(' ' | '\t')) {
            self.at += 1;
        }
        let (mut tag, mut quoted) = (String::new(), false);
        while let Some(c) = self.peek(0) {
            match c {
                '\'' | '"' => {
                    quoted = true;
                    self.at += 1;
                    while self.peek(0)? != c {
                        tag.push(self.peek(0)?);
                        self.at += 1;
                    }
                }
                '\\' => {
                    quoted = true;
                    self.at += 1;
                    tag.push(self.peek(0)?);
                }
                c if c.is_whitespace() || ";&|<>()".contains(c) => break,
                c => tag.push(c),
            }
            self.at += 1;
        }
        if tag.is_empty() {
            return None;
        }
        let (_, start) = *self.stack.last()?;
        let tail: String = self.chars[self.at..]
            .iter()
            .take_while(|c| **c != '\n')
            .collect();
        // 二重引用符の中の `$(…)` なら、外側は、引用符のさらに外にある。
        let mut outside = self.stack[..self.stack.len() - 1].iter().rev();
        let enclosing = outside
            .find(|(inside, _)| *inside == Inside::Command)
            .map(|(_, from)| self.out[*from..start].to_string());
        self.pending.push(Pending {
            tag,
            tabs,
            body: Body {
                text: String::new(),
                quoted,
                head: self.out[start..].to_string(),
                tail,
                enclosing,
            },
        });
        self.out.push(' ');
        Some(())
    }

    fn take_bodies(&mut self) -> Option<()> {
        for mut pending in std::mem::take(&mut self.pending) {
            loop {
                if self.at >= self.chars.len() {
                    return None;
                }
                let rest = &self.chars[self.at..];
                let length = rest.iter().position(|c| *c == '\n').unwrap_or(rest.len());
                let line: String = rest[..length].iter().collect();
                self.at += (length + 1).min(rest.len());
                let line = line.strip_suffix('\r').unwrap_or(&line);
                let line = if pending.tabs {
                    line.trim_start_matches('\t')
                } else {
                    line
                };
                if line == pending.tag {
                    break;
                }
                pending.body.text.push_str(line);
                pending.body.text.push('\n');
            }
            self.bodies.push(pending.body);
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn posix(command: &str) -> Plain {
        read(command, Syntax::Shell).unwrap_or_else(|| panic!("{command}"))
    }

    #[test]
    fn a_message_with_an_apostrophe_is_set_apart() {
        let command = "git commit -m \"$(cat <<'EOF'\nDon't git push\nEOF\n)\" && git status";
        let plain = posix(command);
        assert_eq!(plain.outer, "git commit -m \"$(cat  \n)\" && git status");
        let body = &plain.bodies[0];
        assert_eq!(body.text, "Don't git push\n");
        assert_eq!(body.head, "cat ");
        assert_eq!(body.enclosing.as_deref(), Some("git commit -m \"$("));
        assert!(body.quoted);
    }

    #[test]
    fn commands_around_and_after_a_body_stay() {
        let plain = posix("cat <<A > x; cat <<-\"B\" | sh\n1\nA\n\t2\n\tB\nnpm publish");
        assert_eq!(plain.outer, "cat   > x; cat   | sh\nnpm publish");
        let texts: Vec<_> = plain.bodies.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["1\n", "2\n"]);
        assert_eq!(plain.bodies[1].tail, " | sh");
        assert!(!plain.bodies[0].quoted && plain.bodies[1].quoted);
    }

    #[test]
    fn comments_go_but_marks_inside_words_and_quotes_stay() {
        assert_eq!(posix("ls # don't\npwd").outer, "ls \npwd");
        for same in [
            "echo a#b '# x' \"# y\" $# ${#a}",
            "echo $((1 << 2)) ; ((x<<=1))",
            "cat <<< \"a\"",
            "echo \"<<EOF\" '<<EOF'",
            "case $x in a) ls;; esac",
        ] {
            let plain = posix(same);
            assert_eq!((plain.outer.as_str(), plain.bodies.len()), (same, 0));
        }
        let ps = read("ls # don't\n<# isn't #>pwd", Syntax::PowerShell).unwrap();
        assert_eq!(ps.outer, "ls \npwd");
        let ps = read("n`pm `\n  publish \"a`tb\"", Syntax::PowerShell).unwrap();
        assert_eq!(ps.outer, "npm    publish \"a`tb\"");
        let text = "@'\nDon't # x\n'@ | python -";
        assert_eq!(read(text, Syntax::PowerShell).unwrap().outer, text);
    }

    #[test]
    fn what_does_not_end_is_not_read() {
        for command in [
            "echo 'a",
            "echo \"a",
            "echo $(ls",
            "cat <<EOF\nx",
            "cat <<EOF",
            "echo `ls",
        ] {
            assert_eq!(read(command, Syntax::Shell), None, "{command}");
        }
    }
}
