//! 送るコミットの差分を、画面に出す形にする。見つけたもののある行は、伏せて出す。何も保存しない。
//!
//! 伏せるかは、差分の切れ端ではなく、ファイルの全文で決める。鍵の本体のように、前後がないと分からない行が
//! あるため。

use std::panic::{AssertUnwindSafe, catch_unwind};

use acz_workspace_git::{Change, Objects, Oid, ReadError, Reading};
use serde::Serialize;

use crate::Push;
use crate::decode::{self, Text};
use crate::finder::Finder;

/// 出す量の上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShowLimits {
    /// 読むファイルの大きさ。
    pub file: u64,
    /// 1ファイルで出す行。
    pub lines: usize,
    /// 1行で出す文字。
    pub line: usize,
    /// 出す行の合計のバイト数。
    pub total: usize,
    pub files: usize,
    pub commits: usize,
}

impl Default for ShowLimits {
    fn default() -> Self {
        Self {
            file: 1 << 20,
            lines: 400,
            line: 2000,
            total: 512 << 10,
            files: 200,
            commits: 100,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Shown {
    /// 新しい順。
    pub commits: Vec<ShownCommit>,
    /// 送るコミットの数。出さなかった分も数える。
    pub total: usize,
    /// 注釈付きのタグの文。
    pub tags: Vec<ShownMessage>,
    /// 一覧に入れなかったファイルの数。
    pub more_files: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ShownCommit {
    pub id: String,
    pub message: ShownMessage,
    pub files: Vec<ShownFile>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ShownMessage {
    pub lines: Vec<ShownLine>,
    /// 上限で出さなかった行の数。
    pub omitted: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ShownFile {
    pub name: String,
    /// `added`、`changed`、`deleted`。
    pub change: &'static str,
    /// 中身を出さないわけか、調べていないこと。
    pub note: Option<String>,
    pub lines: Vec<ShownLine>,
    /// 上限で出さなかった行の数。
    pub omitted: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShownLine {
    /// `+`、`-`、空白。`@` は、間を省いた所。
    pub mark: char,
    pub text: String,
    /// 見つけたものがあるので、伏せた。
    pub hidden: bool,
}

const HIDDEN: &str = "［伏せた行］";
const BROKEN: &str = "中身を出せない";

/// `push` で送るコミットの差分。`push` は、調べたときと同じもの。
pub fn show(
    reading: &Reading,
    push: Push<'_>,
    finder: &Finder,
    limits: ShowLimits,
) -> Result<Shown, ReadError> {
    let mut objects = reading.objects()?;
    let mut shown = Shown::default();
    let mut tags = Vec::new();
    for (_, tip) in push.refs {
        let (chain, _, _) = objects.tags(tip)?;
        for tag in chain {
            if !push.known.contains(&tag) && !tags.contains(&tag) {
                tags.push(tag);
            }
        }
    }
    for tag in tags {
        let raw = objects.contents(&tag)?.ok_or(ReadError::Missing)?;
        shown.tags.push(message(finder, &raw, limits));
    }
    let tips: Vec<Oid> = push.refs.iter().map(|(_, tip)| tip.clone()).collect();
    let commits = reading.outgoing(&mut objects, &tips, push.known)?;
    shown.total = commits.len();
    let listed = &commits[..commits.len().min(limits.commits)];
    let mut changes = reading.changes(listed)?.peekable();
    let mut used = Used { bytes: 0, files: 0 };
    for commit in listed {
        let raw = objects.contents(commit)?.ok_or(ReadError::Missing)?;
        let mut one = ShownCommit {
            id: commit.short().into(),
            message: message(finder, &raw, limits),
            files: Vec::new(),
        };
        // 変わりのないコミットは、差分の側に出ない。
        let same = |next: &Result<(Oid, _), ReadError>| {
            next.as_ref().map_or(true, |(oid, _)| oid == commit)
        };
        if let Some(next) = changes.next_if(same) {
            for change in &next?.1 {
                if used.files == limits.files {
                    shown.more_files += 1;
                    continue;
                }
                used.files += 1;
                let file = file(&mut objects, finder, change, limits, &mut used)?;
                one.files.push(file);
            }
        }
        shown.commits.push(one);
    }
    Ok(shown)
}

struct Used {
    bytes: usize,
    files: usize,
}

/// コミットかタグの、本文。見出し（作者とアドレス）は出さない。
fn message(finder: &Finder, raw: &[u8], limits: ShowLimits) -> ShownMessage {
    let line = |text: String, hidden| ShownLine {
        mark: ' ',
        text,
        hidden,
    };
    let all = |lines| ShownMessage { lines, omitted: 0 };
    let broken = || all(vec![line(BROKEN.into(), true)]);
    let made = catch_unwind(AssertUnwindSafe(|| {
        let text = match decode::text(raw) {
            Text::Whole(text) | Text::Ascii(text) => text,
            Text::Binary => return broken(),
        };
        let body = text.split_once("\n\n").map_or("", |(_, body)| body);
        let hidden = finder.hidden_lines(body);
        let mut lines = body.split_inclusive('\n').zip(hidden);
        let shown = lines
            .by_ref()
            .take(limits.lines)
            .map(|(text, hide)| line(cut(text, hide, limits.line), hide))
            .collect();
        ShownMessage {
            lines: shown,
            omitted: lines.count(),
        }
    }));
    made.unwrap_or_else(|_| broken())
}

/// 出す一行。改行を除き、長ければ初めだけにする。
fn cut(text: &str, hidden: bool, most: usize) -> String {
    if hidden {
        return HIDDEN.into();
    }
    let text = text.strip_suffix('\n').unwrap_or(text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}…（残り{}文字）", &text[..at], text[at..].chars().count()),
        None => text.into(),
    }
}

/// 片側の中身。
enum Side {
    None,
    Text(String, Option<&'static str>),
    /// 出さないわけ。
    Not(String),
}

fn side(objects: &mut Objects, oid: Option<&Oid>, limit: u64) -> Result<Side, ReadError> {
    let Some(oid) = oid else {
        return Ok(Side::None);
    };
    let Some((kind, size)) = objects.info(oid)? else {
        return Ok(Side::Not("手元に実体がない（調べていない）".into()));
    };
    if kind != acz_workspace_git::ObjectKind::Blob {
        return Ok(Side::Not("部分モジュール（調べていない）".into()));
    }
    if size > limit {
        return Ok(Side::Not(format!("大きいので出さない（{size}バイト）")));
    }
    let Some(data) = objects.contents(oid)? else {
        return Ok(Side::Not("手元に実体がない（調べていない）".into()));
    };
    let pointer = decode::lfs_pointer(&data).map(|_| "実体はGit LFS（調べていない）");
    Ok(match decode::text(&data) {
        Text::Whole(text) => Side::Text(text, pointer),
        Text::Ascii(text) => Side::Text(text, Some("文字の種類が分からない（英数字だけを調べた）")),
        Text::Binary => Side::Not(format!("二進のファイル（{size}バイト）")),
    })
}

fn file(
    objects: &mut Objects,
    finder: &Finder,
    change: &Change,
    limits: ShowLimits,
    used: &mut Used,
) -> Result<ShownFile, ReadError> {
    let path = String::from_utf8_lossy(&change.path);
    let submodule = change
        .new
        .as_ref()
        .is_some_and(|(mode, _)| mode == "160000");
    let new = change.new.as_ref().map(|(_, oid)| oid);
    let mut file = ShownFile {
        name: finder.shown(&path).to_string(),
        change: match (new, change.old.is_empty()) {
            (None, _) => "deleted",
            (Some(_), true) => "added",
            (Some(_), false) => "changed",
        },
        note: None,
        lines: Vec::new(),
        omitted: 0,
    };
    if submodule {
        file.note = Some("部分モジュール（調べていない）".into());
        return Ok(file);
    }
    if used.bytes >= limits.total {
        file.note = Some("合計の上限を超えたので出さない".into());
        return Ok(file);
    }
    let old = side(objects, change.old.first(), limits.file)?;
    let new = side(objects, new, limits.file)?;
    let (old, new, note) = match (old, new) {
        (Side::Not(why), _) | (_, Side::Not(why)) => {
            file.note = Some(why);
            return Ok(file);
        }
        (old, new) => {
            let split = |side| match side {
                Side::Text(text, note) => (text, note),
                _ => (String::new(), None),
            };
            let ((old, before), (new, after)) = (split(old), split(new));
            (old, new, after.or(before))
        }
    };
    file.note = note.map(Into::into);
    if finder.is_conversation(&old) || finder.is_conversation(&new) {
        file.note = Some("会話の記録なので、中身は出さない".into());
        return Ok(file);
    }
    let made = catch_unwind(AssertUnwindSafe(|| lines(finder, &old, &new, limits.line)));
    let Ok(lines) = made else {
        file.note = Some(BROKEN.into());
        return Ok(file);
    };
    for line in lines {
        let over = used.bytes + line.text.len() > limits.total;
        if file.omitted > 0 || file.lines.len() == limits.lines || over {
            file.omitted += 1;
            continue;
        }
        used.bytes += line.text.len();
        file.lines.push(line);
    }
    Ok(file)
}

/// 前後3行を付けた、変わった行。
fn lines(finder: &Finder, old: &str, new: &str, most: usize) -> Vec<ShownLine> {
    const AROUND: usize = 3;
    let (before, after): (Vec<&str>, Vec<&str>) = (
        old.split_inclusive('\n').collect(),
        new.split_inclusive('\n').collect(),
    );
    let (gone, come) = (finder.hidden_lines(old), finder.hidden_lines(new));
    let all = compare(&before, &after);
    let mut near = vec![false; all.len()];
    for (at, _) in all
        .iter()
        .enumerate()
        .filter(|(_, (mark, ..))| *mark != ' ')
    {
        let from = at.saturating_sub(AROUND);
        let to = (at + AROUND + 1).min(all.len());
        near[from..to].fill(true);
    }
    let mut out = Vec::new();
    let mut skipped = true;
    for ((mark, was, is), near) in all.into_iter().zip(near) {
        if !near {
            skipped = true;
            continue;
        }
        if std::mem::take(&mut skipped) {
            out.push(ShownLine {
                mark: '@',
                text: format!("{}行目から", if mark == '-' { was } else { is } + 1),
                hidden: false,
            });
        }
        let (text, hidden) = match mark {
            '-' => (before[was], gone[was]),
            // 変わらない行は、どちらかで伏せるなら伏せる。
            ' ' => (after[is], come[is] || gone[was]),
            _ => (after[is], come[is]),
        };
        out.push(ShownLine {
            mark,
            text: cut(text, hidden, most),
            hidden,
        });
    }
    out
}

/// 行の並びの違い。返すのは、印と、前と後の行の番号（0から）。
fn compare(old: &[&str], new: &[&str]) -> Vec<(char, usize, usize)> {
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev());
    let tail = tail.take_while(|(a, b)| a == b).count();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let mut out: Vec<_> = (0..head).map(|at| (' ', at, at)).collect();
    // 大きすぎれば、間は、全部を消して全部を足した形にする。
    let fits = a.len().saturating_mul(b.len()) <= 4_000_000;
    let wide = b.len() + 1;
    let mut most = vec![0u32; if fits { (a.len() + 1) * wide } else { 0 }];
    if fits {
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                most[i * wide + j] = match a[i] == b[j] {
                    true => most[(i + 1) * wide + j + 1] + 1,
                    false => most[(i + 1) * wide + j].max(most[i * wide + j + 1]),
                };
            }
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if fits && i < a.len() && j < b.len() && a[i] == b[j] {
            out.push((' ', head + i, head + j));
            (i, j) = (i + 1, j + 1);
        } else if i < a.len()
            && (!fits || j == b.len() || most[(i + 1) * wide + j] >= most[i * wide + j + 1])
        {
            out.push(('-', head + i, head + j));
            i += 1;
        } else {
            out.push(('+', head + i, head + j));
            j += 1;
        }
    }
    let ends = (old.len() - tail..old.len()).zip(new.len() - tail..new.len());
    out.extend(ends.map(|(was, is)| (' ', was, is)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WordKind;

    fn marks(old: &str, new: &str) -> Vec<String> {
        let words = [(WordKind::Personal, "Zorb".to_string())];
        let finder = Finder::new(words, []).unwrap();
        let all = lines(&finder, old, new, 100);
        all.iter()
            .map(|l| format!("{}{}", l.mark, l.text))
            .collect()
    }

    #[test]
    fn changed_lines_come_with_three_around_and_found_ones_are_hidden() {
        let old: String = (1..=20).map(|n| format!("l{n}\n")).collect();
        let new = old.replace("l10\n", "Zorb here\n").replace("l18\n", "");
        assert_eq!(
            marks(&old, &new),
            [
                "@7行目から",
                " l7",
                " l8",
                " l9",
                "-l10",
                "+［伏せた行］",
                " l11",
                " l12",
                " l13",
                "@15行目から",
                " l15",
                " l16",
                " l17",
                "-l18",
                " l19",
                " l20",
            ]
        );
    }

    /// 鍵の本体の途中だけを変えても、全文で決めるので、伏せる。消した側も同じ
    #[test]
    fn the_middle_of_a_key_is_hidden_on_both_sides() {
        let begin = ["-----BEGIN RSA PRIVATE", " KEY-----\n"].concat();
        let body: String = (1..=12).map(|n| format!("AAAA{n}\n")).collect();
        let old = format!("{begin}{body}-----END RSA PRIVATE KEY-----\n");
        let new = old.replace("AAAA8\n", "BBBB\n");
        let shown = marks(&old, &new).join("\n");
        assert!(
            !shown.contains("AAAA") && !shown.contains("BBBB"),
            "{shown}"
        );
        assert!(shown.contains("-［伏せた行］\n+［伏せた行］"), "{shown}");
    }

    #[test]
    fn a_removed_secret_that_is_not_key_shaped_is_hidden() {
        let old = "a\npassword = hunter2hunter2\n";
        let shown = marks(old, "a\n").join("\n");
        assert!(!shown.contains("hunter2"), "{shown}");
    }

    #[test]
    fn a_long_message_says_how_many_lines_are_left_out() {
        let finder = Finder::new([], []).unwrap();
        let limits = ShowLimits {
            lines: 2,
            ..ShowLimits::default()
        };
        let shown = message(&finder, b"tree x\n\none\ntwo\nthree\nfour\n", limits);
        assert_eq!((shown.lines.len(), shown.omitted), (2, 2));
        let shown = message(&finder, b"tree x\n\none\ntwo\n", limits);
        assert_eq!((shown.lines.len(), shown.omitted), (2, 0));
    }

    #[test]
    fn the_same_text_has_no_lines_and_long_lines_are_cut() {
        assert!(marks("a\nb\n", "a\nb\n").is_empty());
        assert_eq!(cut("abcdef\r\n", false, 3), "abc…（残り3文字）");
    }
}
