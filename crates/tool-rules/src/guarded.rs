//! 守るデータ領域の場所が、文字列の中に現れるかを調べる。
//!
//! 引数としてのパスは `Locator::locate` で判定する。ここでは、台本の中の文字列、URI、代入の値、
//! ヒアドキュメントの本文のように、引数の形をしていないものを拾う。ファイルには触れない。

use std::path::{Component, Path, PathBuf};

use crate::SCRATCH_ENV;
use crate::paths::{Locator, PathResolver, is_within, normalize};

/// パスの終わりとみなす文字。
fn ends_path(c: char) -> bool {
    c.is_whitespace() || "'\"`;,()[]{}<>|&?*#%=".contains(c)
}

fn name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// 区切りを `/` にそろえ、重なりを 1 つにする（`C:\\dir`、`//?/C:/dir`、`file:///C:/dir`）。
/// `\ ` は、シェルで空白を書く形とみなす。
fn unify(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&' ') => {}
            '\\' | '/' => {
                if !out.ends_with('/') {
                    out.push('/');
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// 変数の名前の、シェルごとの書き方。
fn forms(name: &str) -> [String; 4] {
    [
        format!("${{{name}}}"),
        format!("$env:{name}"),
        format!("${name}"),
        format!("%{name}%"),
    ]
}

/// `from` を `to` に置き換える。大文字と小文字は区別しない。変数の名前が続くときは、別の変数とみなす。
fn replace_name(text: &str, from: &str, to: &str) -> String {
    let (lower, from) = (text.to_ascii_lowercase(), from.to_ascii_lowercase());
    let mut out = String::with_capacity(text.len());
    let mut start = 0;
    for (at, _) in lower.match_indices(&from) {
        let end = at + from.len();
        let longer = !from.ends_with(['}', '%'])
            && text[end..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
        if longer {
            continue;
        }
        out.push_str(&text[start..at]);
        out.push_str(to);
        start = end;
    }
    out.push_str(&text[start..]);
    out
}

impl<R: PathResolver> Locator<'_, R> {
    /// スレッド自身の一時ファイルの置き場所の中か、読むことを許したファイルか。
    pub(crate) fn own(&self, path: &Path) -> bool {
        self.scratch
            .iter()
            .chain(&self.files)
            .any(|(dir, real)| is_within(dir, path) || is_within(real, path))
    }

    /// 字面の上で、守るデータ領域の中を指すか。
    fn names_data(&self, path: &Path) -> bool {
        let path = normalize(path);
        self.data_roots.iter().any(|root| is_within(root, &path)) && !self.own(&path)
    }

    /// 値を推測できる変数と `~` を、場所に置き換える。
    pub fn expand(&self, text: &str) -> String {
        let mut out = text.to_string();
        let mut put = |name: &str, dir: &Path| {
            for form in forms(name) {
                if out.contains(['$', '%']) {
                    out = replace_name(&out, &form, &dir.to_string_lossy());
                }
            }
        };
        if let Some((scratch, _)) = &self.scratch {
            put(SCRATCH_ENV, scratch);
        }
        let Some(home) = &self.home else {
            return out;
        };
        put("HOME", home);
        put("USERPROFILE", home);
        put("LOCALAPPDATA", &home.join("AppData").join("Local"));
        put("APPDATA", &home.join("AppData").join("Roaming"));
        put("XDG_DATA_HOME", &home.join(".local").join("share"));
        let home = home.to_string_lossy();
        let mut expanded = String::with_capacity(out.len());
        let mut previous = None;
        let mut chars = out.chars().peekable();
        while let Some(c) = chars.next() {
            let starts = previous.is_none_or(|p| ends_path(p) || p == ':');
            if c == '~' && starts && matches!(chars.peek(), Some('/' | '\\')) {
                expanded.push_str(&home);
            } else {
                expanded.push(c);
            }
            previous = Some(c);
        }
        expanded
    }

    /// 守るデータ領域の場所が文字列に現れれば、その部分を返す。どの位置にあっても拾う。
    pub fn data_in_text(&self, text: &str) -> Option<String> {
        self.place_in_text(&self.data_roots, text, &|path| self.names_data(path))
    }

    /// `roots` のどれかの、絶対の場所が文字列に現れるか。`counts` は、その場所を数えるか。
    pub fn place_in_text(
        &self,
        roots: &[PathBuf],
        text: &str,
        counts: &dyn Fn(&Path) -> bool,
    ) -> Option<String> {
        if roots.is_empty() {
            return None;
        }
        let text = unify(&self.expand(text));
        let lower = text.to_ascii_lowercase();
        for root in roots {
            let shown = unify(&root.to_string_lossy());
            let shown = shown.strip_prefix("/?/").unwrap_or(&shown);
            let shown = shown.trim_end_matches('/').to_ascii_lowercase();
            let mut needles = vec![shown.clone()];
            // Git Bash の `/c/dir`、WSL の `/mnt/c/dir`、管理共有の `//host/c$/dir`。
            if let Some((drive, rest)) = shown.split_once(':') {
                needles.push(format!("/{drive}{rest}"));
                needles.push(format!("/{drive}${rest}"));
            }
            for (index, needle) in needles.iter().enumerate() {
                for (at, _) in lower.match_indices(needle.as_str()) {
                    let end = at + needle.len();
                    if index == 0 && text[..at].ends_with(name_char) {
                        continue;
                    }
                    let after = &text[end..];
                    let mut next = after.chars();
                    match next.next() {
                        Some(c) if name_char(c) => continue,
                        Some('.') if next.next().is_some_and(name_char) => continue,
                        _ => {}
                    }
                    let rest = after.split(ends_path).next().unwrap_or_default();
                    let path = format!("{}{rest}", root.to_string_lossy());
                    if counts(Path::new(&path)) {
                        return Some(format!("{}{rest}", &text[at..end]));
                    }
                }
            }
        }
        None
    }

    /// 相対の場所を含む語なら、その部分を返す。`cwd` は、語を読むときの現在地。
    pub fn data_in_word(&self, cwd: &Path, word: &str) -> Option<String> {
        if self.data_roots.is_empty() {
            return None;
        }
        let names: Vec<_> = self
            .data_roots
            .iter()
            .filter_map(|root| root.file_name())
            .collect();
        unify(&self.expand(word))
            .split(|c| ends_path(c) || c == ':')
            .filter(|token| {
                // 絶対の場所は `data_in_text` で見る。
                !token.is_empty()
                    && !token.starts_with('/')
                    && (token.contains('/')
                        || names.iter().any(|name| name.eq_ignore_ascii_case(token)))
            })
            .map(PathBuf::from)
            .find(|token| {
                !matches!(token.components().next(), Some(Component::Prefix(_)))
                    && self.names_data(&cwd.join(token))
            })
            .map(|token| token.to_string_lossy().into_owned())
    }
}
