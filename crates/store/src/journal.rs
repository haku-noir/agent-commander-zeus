//! 印のファイル `backup/marks.jsonl`。1行が、一回の確定の分（docs/DETAIL.md 11章「ACZを戻すとき」の4）。
//!
//! 並びには世代（`series`）がある。ファイルが失われたか、短い写しに替わっていたら、新しい世代で書き始め直す。
//! 番号を比べてよいのは、同じ世代の中だけ。別の世代の番号と比べると、入っていない印を、控えに入っていると
//! 取り違える。番号そのものは、ファイルの中で増え続ける。

use std::collections::{BTreeSet, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::StoreError;
use crate::marks::Mark;
use crate::sealed;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Line {
    pub(crate) n: u64,
    pub(crate) at: String,
    #[serde(flatten)]
    pub(crate) kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    /// ここから新しい世代。この世代の、番号 `n` までの印は、ここには揃っていない
    Start {
        series: String,
    },
    Marks(Vec<Mark>),
    /// 番号 `n` の印は、確定しなかった
    Void(()),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Missing,
    Whole,
    /// 終わりの一行だけが読めない。書いている途中で落ちたのかもしれない。読める所までの長さ
    Torn(u64),
    Broken,
}

/// 読めた行のすべて
pub(crate) struct Lines {
    all: Vec<Line>,
    pub(crate) state: State,
    /// 読めない行の所。その前にある、読めた行の数で示す
    unread: Vec<usize>,
}

/// 今の世代
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tail {
    pub(crate) series: String,
    /// 書き始めた番号
    pub(crate) start: u64,
    /// 無効にしていない、最後の番号と、その前の番号。書き始めた番号も数える
    pub(crate) live: u64,
    pub(crate) before: Option<u64>,
    /// 無効にしたものも含む、最後の番号
    pub(crate) max: u64,
}

impl Lines {
    pub(crate) fn read(path: &Path) -> Result<Self, StoreError> {
        let bytes = match fs::read(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let state = State::Missing;
                return Ok(Self {
                    all: vec![],
                    state,
                    unread: vec![],
                });
            }
            bytes => bytes.map_err(StoreError::CannotRead)?,
        };
        let (mut all, mut good, mut state) = (vec![], 0, State::Whole);
        let mut unread = vec![];
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            let read = std::str::from_utf8(line).ok().and_then(sealed::unseal);
            if read.is_none() {
                unread.push(all.len());
            }
            // 読めない行の後にも行があれば、書きかけではない
            state = match (read, state) {
                (Some(read), State::Whole) if line.ends_with(b"\n") => {
                    all.push(read);
                    good += line.len() as u64;
                    State::Whole
                }
                (_, State::Whole) => State::Torn(good),
                (read, _) => {
                    all.extend(read);
                    State::Broken
                }
            };
        }
        if all.is_empty() {
            state = State::Broken;
        }
        Ok(Self { all, state, unread })
    }

    fn void(&self) -> HashSet<u64> {
        let void = self.all.iter().filter(|line| line.kind == Kind::Void(()));
        void.map(|line| line.n).collect()
    }

    /// 世代ごとの、書き始めの行の位置と、名前
    fn series(&self) -> Vec<(usize, &str)> {
        let all = self.all.iter().enumerate();
        all.filter_map(|(at, line)| match &line.kind {
            Kind::Start { series } => Some((at, series.as_str())),
            _ => None,
        })
        .collect()
    }

    pub(crate) fn tail(&self) -> Option<Tail> {
        let (at, series) = self.series().pop()?;
        let (void, lines) = (self.void(), &self.all[at..]);
        let mut live = lines
            .iter()
            .map(|line| line.n)
            .filter(|n| !void.contains(n));
        Some(Tail {
            series: series.to_owned(),
            start: lines[0].n,
            live: live.next_back()?,
            before: live.next_back(),
            max: lines.iter().map(|line| line.n).max()?,
        })
    }

    /// DBが覚えている世代と番号より後にある、無効でない印の行の数。読めない行も、後ろにあれば数える。世代が
    /// ここになければ、どれが後かは分からないので、読めたすべてを後のものとする。時刻や、世代の名前の順からは、
    /// 推し量らない
    pub(crate) fn later(&self, series: Option<&str>, mark: u64) -> usize {
        let all = self.series();
        let found = all.iter().rfind(|(_, name)| Some(*name) == series);
        let next = found.and_then(|(at, _)| all.iter().find(|(start, _)| start > at));
        let void = self.void();
        let inside = |at: &usize, line: &Line| {
            found.is_some_and(|(start, _)| {
                at < start || (next.is_none_or(|(next, _)| at < next) && line.n <= mark)
            })
        };
        let all = || self.all.iter().enumerate();
        let later = all().filter(|(at, line)| {
            matches!(line.kind, Kind::Marks(_)) && !inside(at, line) && !void.contains(&line.n)
        });
        let last = all().rfind(|(at, line)| inside(at, line));
        let unread = last.map_or(0, |(last, line)| {
            let after = self.unread.iter().filter(|at| **at > last).count();
            // DBの覚えている行が読めなければ、そのうちの一つは、その行
            after.saturating_sub(usize::from(line.n != mark))
        });
        later.count() + unread
    }

    /// 行はあるのに、一つも読めない
    pub(crate) fn all_unread(&self) -> bool {
        self.all.is_empty() && !self.unread.is_empty()
    }

    /// 印の中身を直した並び。`change` は、直したら真。どれも直さないか、欠けがあれば `None`
    pub(crate) fn changed(&self, mut change: impl FnMut(&mut Mark) -> bool) -> Option<Vec<Line>> {
        let mut all = self.all.clone();
        let mut changed = false;
        for line in &mut all {
            if let Kind::Marks(marks) = &mut line.kind {
                for mark in marks {
                    changed |= change(mark);
                }
            }
        }
        (changed && self.state == State::Whole).then_some(all)
    }

    pub(crate) fn len(&self) -> usize {
        self.all.len()
    }

    pub(crate) fn max(&self) -> u64 {
        self.all.iter().map(|line| line.n).max().unwrap_or(0)
    }

    /// 控えに入っていない印。控えの世代がここになければ、どれが入っているか分からないので、すべて。
    /// `done` は、控えの中まで直し終えた、秘密を消した操作。その行は、もう済んでいるので、消去の記録だけを返す
    pub(crate) fn after(&self, backup: Option<(&str, u64)>, done: &BTreeSet<String>) -> Vec<Mark> {
        let is_done = |mark: &Mark| matches!(mark, Mark::Erasure { op } if done.contains(op));
        let found = backup.and_then(|(series, mark)| {
            let mut all = self.series().into_iter();
            Some((all.rfind(|(_, name)| *name == series)?.0, mark))
        });
        let void = self.void();
        let next = found.and_then(|(at, _)| {
            let mut all = self.series().into_iter();
            all.find(|(start, _)| *start > at)
        });
        let lines = self.all.iter().enumerate().filter(|(at, line)| {
            let inside = found.is_some_and(|(start, mark)| {
                // 同じ世代の中だけで、番号を比べる
                *at < start || (next.is_none_or(|(next, _)| *at < next) && line.n <= mark)
            });
            !inside && !void.contains(&line.n)
        });
        let marks = lines.filter_map(|(_, line)| match &line.kind {
            Kind::Marks(marks) if marks.iter().any(is_done) => {
                let told = marks.iter().filter(|one| matches!(one, Mark::Redacted(_)));
                Some(told.cloned().collect())
            }
            Kind::Marks(marks) => Some(marks.clone()),
            _ => None,
        });
        marks.flatten().collect()
    }

    /// 残っている控えのどれにも要らない行を除いた並び。`kept` は、控えの世代と、最後の印の番号。
    /// 減らないか、要らないと言い切れなければ `None`
    pub(crate) fn without_old(&self, kept: &[(Option<String>, u64)]) -> Option<Vec<Line>> {
        if self.state != State::Whole {
            return None;
        }
        let all = self.series();
        let mut floors = vec![];
        for (series, mark) in kept {
            // 世代がここになければ、その控えには、すべての印が要る
            let mut same = all.iter();
            let (at, _) = same.rfind(|(_, name)| Some(*name) == series.as_deref())?;
            floors.push((*at, *mark));
        }
        let (from, mark) = floors.into_iter().min()?;
        let next = all.iter().find(|(at, _)| *at > from).map(|(at, _)| *at);
        let void = self.void();
        let start = Line {
            n: self.all[from].n.max(mark),
            ..self.all[from].clone()
        };
        let mut left = vec![start];
        for (at, line) in self.all.iter().enumerate().skip(from + 1) {
            let old = next.is_none_or(|next| at < next) && line.n <= mark;
            if !old && !void.contains(&line.n) {
                left.push(line.clone());
            }
        }
        (left.len() < self.all.len()).then_some(left)
    }

    /// 読めた行の後に、新しい世代を足した並び
    pub(crate) fn renewed(self, start: Line) -> Vec<Line> {
        let mut all = self.all;
        all.push(start);
        all
    }
}

fn text(line: &Line) -> Result<String, StoreError> {
    Ok(format!("{}\n", sealed::seal(line)?))
}

pub(crate) fn append(path: &Path, line: &Line) -> Result<(), StoreError> {
    let mut file = OpenOptions::new().append(true).open(path)?;
    file.write_all(text(line)?.as_bytes())?;
    Ok(file.sync_data()?)
}

/// 丸ごと置き換える。途中で落ちても、元のものか新しいもののどちらかが残る
pub(crate) fn replace(path: &Path, lines: &[Line]) -> Result<(), StoreError> {
    let unfinished = sealed::unfinished(path);
    let mut all = String::new();
    for line in lines {
        all += &text(line)?;
    }
    let mut file = File::create(&unfinished)?;
    file.write_all(all.as_bytes())?;
    file.sync_all()?;
    drop(file);
    #[cfg(test)]
    crate::stop::at("marks:written");
    fs::rename(&unfinished, path)?;
    Ok(acz_os_platform::sync_dir(
        path.parent().expect("backup/ の中"),
    )?)
}

pub(crate) fn cut(path: &Path, good: u64) -> Result<(), StoreError> {
    let file = OpenOptions::new().write(true).open(path)?;
    file.set_len(good)?;
    Ok(file.sync_all()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(n: u64, series: &str) -> (u64, Kind) {
        let series = series.into();
        (n, Kind::Start { series })
    }

    fn mark(n: u64) -> (u64, Kind) {
        let thread = n.to_string();
        (n, Kind::Marks(vec![Mark::Gone { thread }]))
    }

    fn lines(all: Vec<(u64, Kind)>) -> Lines {
        let line = |(n, kind)| Line {
            n,
            at: String::new(),
            kind,
        };
        Lines {
            all: all.into_iter().map(line).collect(),
            state: State::Whole,
            unread: vec![],
        }
    }

    fn numbers(marks: Vec<Mark>) -> Vec<u64> {
        let number = |mark| match mark {
            Mark::Gone { thread } => thread.parse().unwrap(),
            other => panic!("{other:?}"),
        };
        marks.into_iter().map(number).collect()
    }

    /// 番号を比べるのは、同じ世代の中だけ。後の世代の印は、番号が小さくても入っていない
    #[test]
    fn numbers_are_compared_inside_a_generation() {
        let all = lines(vec![
            start(0, "a"),
            mark(1),
            mark(2),
            (2, Kind::Void(())),
            mark(3),
            start(4, "b"),
            mark(5),
            mark(6),
        ]);
        let after = |series, mark| numbers(all.after(Some((series, mark)), &BTreeSet::new()));
        assert_eq!(after("a", 1), [3, 5, 6]);
        assert_eq!(after("a", 9), [5, 6]);
        assert_eq!(after("b", 5), [6]);
        assert_eq!(after("other", 9), [1, 3, 5, 6]);
        assert_eq!(numbers(all.after(None, &BTreeSet::new())), [1, 3, 5, 6]);
    }

    #[test]
    fn lines_later_than_the_database_are_counted() {
        let all = lines(vec![
            start(0, "a"),
            mark(1),
            mark(2),
            (2, Kind::Void(())),
            mark(3),
            start(4, "b"),
            mark(5),
        ]);
        let later = |series, mark| all.later(series, mark);
        assert_eq!(
            [0, 1, 3, 9].map(|mark| later(Some("a"), mark)),
            [3, 2, 1, 1]
        );
        assert_eq!([4, 5].map(|mark| later(Some("b"), mark)), [1, 0]);
        // 覚えている世代がなければ、名前の順に関わらず、すべて後
        assert_eq!([later(Some("z"), 9), later(None, 9)], [3, 3]);
        assert_eq!(lines(vec![start(9, "b")]).later(Some("a"), 5), 0);

        // 読めない行は、DBの覚えている行より後ろなら数える
        let unread = |at: &[usize], mark_: u64| {
            let mut all = lines(vec![start(0, "a"), mark(1), mark(2)]);
            all.unread = at.to_vec();
            all.later(Some("a"), mark_)
        };
        assert_eq!([unread(&[2], 2), unread(&[3], 2)], [0, 1]);
        // 覚えている行そのものが読めない
        assert_eq!([unread(&[3], 3), unread(&[3, 3], 3)], [0, 1]);
    }

    /// 控えの中まで直した消去の行だけを外す。ほかの行は、後のものも前のものも当てる
    #[test]
    fn a_finished_erasure_is_left_out() {
        let erasure = |n: u64, op: &str| {
            let (_, kind) = mark(n);
            let Kind::Marks(mut marks) = kind else {
                unreachable!()
            };
            marks.push(Mark::Erasure { op: op.into() });
            (n, Kind::Marks(marks))
        };
        let all = lines(vec![
            start(0, "a"),
            mark(1),
            erasure(2, "x"),
            mark(3),
            erasure(4, "y"),
        ]);
        let after = |done: &[&str]| {
            let done = done.iter().map(|op| (*op).to_owned()).collect();
            let mut found = all.after(Some(("a", 0)), &done);
            found.retain(|mark| matches!(mark, Mark::Gone { .. }));
            numbers(found)
        };
        assert_eq!(after(&[]), [1, 2, 3, 4]);
        assert_eq!(after(&["x"]), [1, 3, 4]);
        assert_eq!(after(&["x", "y", "z"]), [1, 3]);
    }

    #[test]
    fn only_lines_older_than_every_backup_are_dropped() {
        let all = lines(vec![
            start(0, "a"),
            mark(1),
            mark(2),
            (2, Kind::Void(())),
            mark(3),
            start(4, "b"),
            mark(5),
            mark(6),
        ]);
        let left = |kept: &[(&str, u64)]| {
            let kept: Vec<_> = kept
                .iter()
                .map(|(series, mark)| (Some((*series).to_owned()), *mark))
                .collect();
            all.without_old(&kept)
                .map(|left| left.iter().map(|line| line.n).collect::<Vec<_>>())
        };
        assert_eq!(left(&[("a", 1), ("b", 6)]), Some(vec![1, 3, 4, 5, 6]));
        assert_eq!(left(&[("b", 5)]), Some(vec![5, 6]));
        // 後の世代の行は、番号が小さくても残す
        assert_eq!(left(&[("a", 9)]), Some(vec![9, 4, 5, 6]));
        // どれにも要らないとは言い切れない
        assert_eq!(left(&[("other", 9), ("b", 5)]), None);
        assert_eq!(all.without_old(&[(None, 0)]), None);
        assert_eq!(left(&[]), None);
    }
}
