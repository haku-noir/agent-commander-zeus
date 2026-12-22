//! sed の出力とシェル実行だけを調べる。入力ファイルや -f の台本は開かない。

pub(crate) enum Effect<'a> {
    Write(&'a str),
    Run(&'a str),
    Unknown,
}

struct Script<'a>(&'a str);

impl<'a> Script<'a> {
    fn take(&mut self) -> Option<char> {
        let c = self.0.chars().next()?;
        self.0 = &self.0[c.len_utf8()..];
        Some(c)
    }

    fn blanks(&mut self) {
        self.0 = self.0.trim_start_matches([' ', '\t']);
    }

    // ファイル名と e の引数では ; や } も行の一部。
    fn line(&mut self) -> &'a str {
        self.blanks();
        let (line, rest) = self.0.split_once('\n').unwrap_or((self.0, ""));
        self.0 = rest;
        line
    }

    fn class(&mut self) -> Option<()> {
        self.0 = self.0.strip_prefix('^').unwrap_or(self.0);
        self.0 = self.0.strip_prefix(']').unwrap_or(self.0);
        loop {
            match self.take()? {
                ']' => return Some(()),
                '\\' => {
                    self.take()?;
                }
                '[' if self.0.starts_with([':', '.', '=']) => {
                    let end = format!("{}]", self.take()?);
                    self.0 = self.0.split_once(&end)?.1;
                }
                _ => {}
            }
        }
    }

    fn field(&mut self, delim: char, regex: bool) -> Option<()> {
        loop {
            match self.take()? {
                c if c == delim => return Some(()),
                '\\' => {
                    self.take()?;
                }
                '[' if regex => self.class()?,
                _ => {}
            }
        }
    }

    // 算術展開の値は計算せず、対応する )) までを一つの行番号として扱う。
    fn arithmetic_address(&mut self) -> Option<()> {
        self.0 = self.0.strip_prefix("$((")?;
        let mut depth = 0usize;
        loop {
            match self.take()? {
                ')' if depth == 0 => {
                    self.0 = self.0.strip_prefix(')')?;
                    return Some(());
                }
                ')' => depth -= 1,
                '(' => depth += 1,
                '$' if self.0.starts_with('(') => return None,
                '`' | '\n' | ';' | '\'' | '"' | '\\' => return None,
                _ => (),
            }
        }
    }

    fn address(&mut self) -> Option<()> {
        self.blanks();
        if self.0.starts_with(['/', '\\']) {
            let delim = if self.take()? == '/' {
                '/'
            } else {
                self.take()?
            };
            self.field(delim, true)?;
            self.0 = self.0.trim_start_matches(['I', 'M']);
        } else if self.0.starts_with("$((") {
            self.arithmetic_address()?;
        } else if let Some(rest) = self.0.strip_prefix('$') {
            // 最終行の $ と、行番号だけが変数の範囲指定を区別する。
            if let Some(braced) = rest.strip_prefix('{')
                && let Some((name, tail)) = braced.split_once('}')
                && !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !tail.is_empty()
            {
                self.0 = tail;
            } else {
                let tail = rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
                self.0 = if tail.starts_with(',') { tail } else { rest };
            }
        } else {
            self.0 = self.0.trim_start_matches(|c: char| c.is_ascii_digit());
            self.blanks();
            if self.0.starts_with(['~', '+']) {
                self.take();
                self.blanks();
                self.0 = self.0.trim_start_matches(|c: char| c.is_ascii_digit());
            }
        }
        self.blanks();
        Some(())
    }

    fn write(&mut self, effects: &mut Vec<Effect<'a>>) {
        let path = self.line();
        match path {
            "/dev/stdout" | "/dev/stderr" => (),
            "" => effects.push(Effect::Unknown),
            _ => {
                effects.push(Effect::Write(path));
                if dynamic(path) {
                    effects.push(Effect::Unknown);
                }
            }
        }
    }

    fn command(&mut self, effects: &mut Vec<Effect<'a>>) -> Option<()> {
        self.address()?;
        if let Some(rest) = self.0.strip_prefix(',') {
            self.0 = rest;
            self.address()?;
        }
        if let Some(rest) = self.0.strip_prefix('!') {
            self.0 = rest;
            self.blanks();
        }
        match self.take()? {
            'w' | 'W' => self.write(effects),
            'e' => {
                let body = self.line();
                if body.is_empty() || dynamic(body) {
                    effects.push(Effect::Unknown);
                }
                if !body.is_empty() {
                    effects.push(Effect::Run(body));
                }
            }
            op @ ('s' | 'y') => {
                let delim = self.take()?;
                self.field(delim, op == 's')?;
                self.field(delim, false)?;
                if op == 's' {
                    loop {
                        self.blanks();
                        if self.0.is_empty() || self.0.starts_with([';', '\n', '}', '#']) {
                            break;
                        }
                        match self.take()? {
                            'w' => {
                                self.write(effects);
                                break;
                            }
                            'e' => effects.push(Effect::Unknown),
                            '0'..='9' | 'g' | 'p' | 'i' | 'I' | 'm' | 'M' => (),
                            _ => return None,
                        }
                    }
                }
            }
            'a' | 'i' | 'c' => loop {
                let line = self.line();
                let escapes = line.len() - line.trim_end_matches('\\').len();
                if escapes.is_multiple_of(2) || self.0.is_empty() {
                    break;
                }
            },
            '#' | 'r' | 'R' => {
                self.line();
            }
            ':' | 'b' | 't' | 'T' | 'v' => {
                self.0 = self
                    .0
                    .trim_start_matches(|c| !matches!(c, ';' | '\n' | '}' | '#'));
            }
            'q' | 'Q' | 'l' | 'L' => {
                self.blanks();
                self.0 = self.0.trim_start_matches(|c: char| c.is_ascii_digit());
            }
            '{' | '}' | '=' | 'd' | 'D' | 'p' | 'P' | 'g' | 'G' | 'h' | 'H' | 'n' | 'N' | 'x'
            | 'z' | 'F' => (),
            _ => return None,
        }
        Some(())
    }
}

fn dynamic(text: &str) -> bool {
    text.contains('`')
        || text.match_indices('$').any(|(i, _)| {
            text[i + 1..].starts_with(|c: char| c.is_ascii_alphanumeric() || "_({@*?#".contains(c))
        })
}

pub(crate) fn parse(script: &str) -> Vec<Effect<'_>> {
    let mut effects = Vec::new();
    let mut cursor = Script(script);
    loop {
        cursor.0 = cursor.0.trim_start_matches([' ', '\t', '\n', '\r', ';']);
        let start = cursor.0;
        if start.is_empty() {
            break;
        }
        // "$expr" の全体が展開されるとき、先頭の $e や $c だけを命令と読まない。
        if let Some(name) = start
            .strip_prefix('$')
            .and_then(|s| s.split([';', '\n']).next())
            && name.len() > 1
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            effects.push(Effect::Unknown);
        }
        if cursor.command(&mut effects).is_none() {
            // 読めない部分だけを確認の対象とし、後続の式の確定した出力先も拾う。
            let end = start.find([';', '\n']).unwrap_or(start.len());
            let part = &start[..end];
            if part.contains(['w', 'W', 'e']) || dynamic(part) {
                effects.push(Effect::Unknown);
            }
            cursor.0 = &start[end..];
        }
    }
    effects
}
