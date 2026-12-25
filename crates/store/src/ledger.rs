//! `backup/` に置く、使ってよい番号の上限と、印の並び（docs/DETAIL.md 11章）。
//!
//! 書くのは、変更を確定する一か所（`WriteTx::commit`）だけ。順番は、上限を伸ばす、印を足す、`place.json` に
//! 最後の印の番号を書く、DBを確定する。どれかを書けなければ、確定しない。同じ値を、同じ確定で `meta` にも
//! 残す。
//!
//! - `backup/numbers.json`：上限。上限を超える番号は使わないので、DBが読めなくなっても、その次から始めれば
//!   重ならない。
//! - `backup/marks.jsonl`：印（`journal.rs`）。確定しなかった分は、次に開いたときに無効と書き足す。
//! - `place.json`：この場所の印。`numbers.json` がここで使い続けていたものか、写したものかを見分ける。最後の
//!   印の世代と番号も持ち、印のファイルが短い写しに替わったことに気づく。
//!   フォルダごと複製して両方を使い始めた場合は、見分けられない。同じ番号が、両方で別の内容を指す。
//!
//! DBを手で古いものに替えると、`meta` の値が合わなくなる。そのまま使い続けても、控えから戻すまで、合わないまま
//! にしておく。手元の控えより後戻りしていることからも分かる。ただし、次の二つは、手元の控えがどれもDBより前の
//! ものなら、見分けられない。
//!
//! - 替えたものが、上限も印も同じだった頃のもの。初めから合ってしまう。
//! - 替えたものが、印の一つだけ前のもので、上限は合う。印を書いた後、確定する前に落ちたのと同じに見え、最後の
//!   印が無効になる。

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use acz_rules::{Ceiling, extend_ceiling};
use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::StoreError;
use crate::backup::{BackupInfo, position};
use crate::config::DataRoot;
use crate::db::generation;
use crate::digest;
use crate::id::{Ids, ms_of};
use crate::journal::{self, Kind, Line, Lines, State, Tail};
use crate::marks::{self, Mark};
use crate::restore::MarksLack;
use crate::sealed::{self, Found};

/// 使ってよい番号の上限
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Ceilings {
    pub(crate) turns: u64,
    /// 更新番号
    pub(crate) numbers: u64,
}

impl Ceilings {
    pub(crate) fn max(self, other: Self) -> Self {
        Self {
            turns: self.turns.max(other.turns),
            numbers: self.numbers.max(other.numbers),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Place {
    id: String,
    /// `sky/` の場所の照合値
    folder: String,
    /// 上限を書いた回数。`numbers.json` の方が少なければ、古い写しに替わっている
    writes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Numbers {
    place: Place,
    /// 書いた時刻
    at: String,
    ceilings: Ceilings,
    /// 一つ前の上限。書いた後、DBに確定する前に落ちたことを見分ける
    before: Ceilings,
    /// 失われたか古い写しに替わった後に、DBから作り直した。どこまで使ったかを、確かには表さない
    #[serde(default)]
    guessed: bool,
}

/// `place.json` の中身
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PlaceFile {
    place: Place,
    marks: MarkEnd,
    /// 古いと分かったDBの世代。使い続けて控えの位置を追い越すか、欠けた印を書き始め直すと、比べても分からなく
    /// なるので、控えから戻して世代が替わるまで覚えておく
    #[serde(default)]
    doubted: Option<String>,
}

/// 最後に書いた印
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct MarkEnd {
    series: String,
    last: u64,
    /// その前の番号。書いた後、DBに確定する前に落ちたことを見分ける
    before: u64,
}

/// `meta` に残した値
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Saved {
    /// 印の世代。まだ一度も開いていなければ `None`
    pub(crate) series: Option<String>,
    pub(crate) mark: u64,
    pub(crate) ceilings: Ceilings,
}

impl Saved {
    pub(crate) fn read(conn: &Connection) -> Result<Self, StoreError> {
        let sql = "SELECT mark_series, mark, turn_ceiling, number_ceiling FROM meta";
        Ok(conn.query_row(sql, [], |row| {
            let number = |at| row.get::<_, i64>(at).map(|n| n as u64);
            Ok(Self {
                series: row.get(0)?,
                mark: number(1)?,
                ceilings: Ceilings {
                    turns: number(2)?,
                    numbers: number(3)?,
                },
            })
        })?)
    }

    pub(crate) fn write(&self, conn: &Connection) -> Result<(), StoreError> {
        conn.execute(
            "UPDATE meta SET mark_series = ?1, mark = ?2, turn_ceiling = ?3, number_ceiling = ?4",
            params![
                self.series,
                self.mark as i64,
                self.ceilings.turns as i64,
                self.ceilings.numbers as i64,
            ],
        )?;
        Ok(())
    }
}

/// 印のファイルを触る間の鍵。掃除は、確定とは別のスレッドで動く
pub(crate) type MarksLock = Arc<Mutex<()>>;

pub(crate) fn locked(lock: &MarksLock) -> MutexGuard<'_, ()> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct Ledger {
    place_file: PathBuf,
    numbers_file: PathBuf,
    marks_file: PathBuf,
    folder: String,
    place: Place,
    ceilings: Ceilings,
    /// 上限を、DBから作り直した（`Numbers::guessed`）。控えから戻すまで続く
    guessed: bool,
    marks: MarkEnd,
    /// 印の、最後の番号。無効にしたものも数える
    last: u64,
    lock: MarksLock,
    /// ファイルに書いた後、DBに確定したと分かっていない
    unsettled: bool,
    /// 開いたとき、DBとファイルが合っていた。合わなければ、手で古いものに替えられたおそれがある。その間は、
    /// `meta` を合わせない。合わせると、このDBと、そこから取った控えが、入っていない印まで持つように見える
    latest: bool,
    /// `PlaceFile::doubted`
    doubted: Option<String>,
}

/// フォルダの場所の照合値
fn folder_of(root: &DataRoot) -> Result<String, StoreError> {
    let folder = fs::canonicalize(root.sky())?;
    Ok(digest::hex(&digest::of(
        folder.as_os_str().as_encoded_bytes(),
    )))
}

/// 印のファイルが、`place.json` と `meta` の覚えている所まであるか。世代はULIDなので、新しいほど大きい
fn reaches(tail: &Tail, place: Option<&MarkEnd>, saved: &Saved) -> bool {
    let same = saved.series.as_ref() == Some(&tail.series);
    let by_place = match place.map(|end| (end.series.cmp(&tail.series), end.last)) {
        Some((Ordering::Equal, last)) => tail.max >= last,
        // 書き始め直した後、`place.json` を書く前に落ちた。`meta` も新しい世代なら、そのまま使える
        Some((Ordering::Less, _)) | None => same,
        Some((Ordering::Greater, _)) => false,
    };
    by_place && (!same || tail.max >= saved.mark)
}

/// 手元の控えに、今のDBより先に進んだものがあるか。印と場所の印が失われていても、DBだけが古いものに替わった
/// ことに気づける。`place` の分からないときは、どの控えとも比べる
fn behind(
    conn: &Connection,
    place: Option<&Place>,
    kept: &[BackupInfo],
) -> Result<bool, StoreError> {
    let (saved, now) = (Saved::read(conn)?, generation(conn)?.to_string());
    let position = position(conn)?;
    let mut counts = vec![];
    for table in NEVER_FEWER {
        let sql = format!("SELECT count(*) FROM {table}");
        let count: i64 = conn.query_row(&sql, [], |row| row.get(0))?;
        counts.push((table, count.cast_unsigned()));
    }
    let mut kept = kept
        .iter()
        .filter(|info| place.is_none_or(|place| place.id == info.place));
    Ok(kept.any(|info| match info.generation.cmp(&now) {
        // 戻すたびに、手元のどの控えよりも後の世代になる
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => {
            info.position > position
                || (info.series == saved.series && info.mark > saved.mark)
                || counts
                    .iter()
                    .any(|(table, count)| info.counts.get(*table).is_some_and(|n| n > count))
        }
    }))
}

/// 行を消すことのない表
const NEVER_FEWER: [&str; 3] = ["threads", "turns", "messages"];

/// 控えから戻すときに読む、DBの外のもの。読むだけで、直さない
pub(crate) struct Outside {
    folder: String,
    place: Option<Place>,
    end: Option<MarkEnd>,
    numbers: Option<Numbers>,
    lines: Lines,
    /// 残っている控えの記録にある、世代と最後の印の番号
    kept: Vec<(Option<String>, u64)>,
}

/// 戻したDBと一緒に書く、印の終わり
#[derive(Debug, Clone)]
pub(crate) struct Planned {
    pub(crate) series: String,
    pub(crate) mark: u64,
    /// 新しい世代で書き始め直すなら、その番号
    start: Option<u64>,
}

impl Outside {
    pub(crate) fn read(root: &DataRoot, kept: &[BackupInfo]) -> Result<Self, StoreError> {
        fn good<T>(found: Found<T>) -> Option<T> {
            match found {
                Found::Good(found) => Some(found),
                _ => None,
            }
        }
        let place: Option<PlaceFile> = good(sealed::read(&root.sky().join("place.json"))?);
        let (place, end) = place.map(|file| (file.place, file.marks)).unzip();
        Ok(Self {
            folder: folder_of(root)?,
            place,
            end,
            numbers: good(sealed::read(&root.backup().join("numbers.json"))?),
            lines: Lines::read(&root.backup().join("marks.jsonl"))?,
            kept: kept
                .iter()
                .map(|info| (info.series.clone(), info.mark))
                .collect(),
        })
    }

    /// この場所で使い続けてきたものか。写したものなら偽
    fn here(&self) -> bool {
        self.place.as_ref().is_some_and(|place| {
            place.folder == self.folder
                && self.numbers.as_ref().is_none_or(|numbers| {
                    (&numbers.place.id, &numbers.place.folder) == (&place.id, &place.folder)
                        && numbers.place.writes >= place.writes
                })
        })
    }

    pub(crate) fn place(&self) -> Option<&str> {
        let numbers = self.numbers.as_ref().map(|numbers| &numbers.place);
        self.place
            .as_ref()
            .or(numbers)
            .map(|place| place.id.as_str())
    }

    pub(crate) fn ceilings(&self) -> Ceilings {
        let numbers = self.numbers.as_ref();
        numbers.map_or_else(Ceilings::default, |numbers| numbers.ceilings)
    }

    /// 上限を、DBから作り直した。DBも古いものに替わっているかもしれない
    pub(crate) fn guessed(&self) -> bool {
        self.numbers.as_ref().is_some_and(|numbers| numbers.guessed)
    }

    pub(crate) fn ceiling(&self, of: fn(Ceilings) -> u64, now: &str) -> Option<Ceiling> {
        let numbers = self.numbers.as_ref()?;
        let ceiling = of(numbers.ceilings);
        Some(if self.here() && !numbers.guessed {
            Ceiling::Here(ceiling)
        } else {
            copied(ceiling, &numbers.at, now)
        })
    }

    /// 印のファイルそのものに、欠けがあるか。続けて書いてよければ `None`
    pub(crate) fn fault(&self) -> Option<MarksLack> {
        let Some(tail) = self.lines.tail() else {
            let missing = self.lines.state == State::Missing;
            return Some(if missing {
                MarksLack::Missing
            } else {
                MarksLack::Broken
            });
        };
        if self.lines.state == State::Broken {
            return Some(MarksLack::Broken);
        }
        if !self.here() {
            return Some(MarksLack::PlaceUnknown);
        }
        let short = self
            .end
            .as_ref()
            .is_none_or(|end| match end.series.cmp(&tail.series) {
                Ordering::Equal => tail.max < end.last,
                Ordering::Less => false,
                Ordering::Greater => true,
            });
        let mut kept = self.kept.iter();
        let short = short
            || kept.any(|(series, mark)| series.as_ref() == Some(&tail.series) && *mark > tail.max);
        short.then_some(MarksLack::Short)
    }

    /// 控えの後の印に、欠けがあるか。すべて揃っていれば `None`
    pub(crate) fn lack(&self, info: &BackupInfo) -> Option<MarksLack> {
        if let Some(fault) = self.fault() {
            return Some(fault);
        }
        if self.place() != Some(&info.place) {
            return Some(MarksLack::OtherPlace);
        }
        let tail = self.lines.tail()?;
        let same = info.series.as_ref() == Some(&tail.series);
        if same && info.mark > tail.max {
            return Some(MarksLack::Short);
        }
        (!same || tail.start > info.mark).then_some(MarksLack::Renewed)
    }

    /// 控えに入っていない印
    pub(crate) fn marks(&self, info: &BackupInfo) -> Vec<Mark> {
        let series = info.series.as_deref();
        let backup = series.map(|series| (series, info.mark));
        self.lines.after(backup, &info.erased)
    }
}

/// 続けて使ってきたか分からない上限。`made` は、控えか上限を書いた時刻。読めない時刻なら、番号を決めずに
/// 断ることになる
pub(crate) fn copied(ceiling: u64, made: &str, now: &str) -> Ceiling {
    Ceiling::Copied {
        ceiling,
        made: ms_of(made).unwrap_or(u64::MAX),
        now: ms_of(now).unwrap_or(0),
    }
}

impl Ledger {
    /// DBと突き合わせて開く。鍵を取り、DBの形を整えた後に呼ぶ。`kept` は、残っている控え
    pub(crate) fn open(
        root: &DataRoot,
        lock: MarksLock,
        conn: &mut Connection,
        ids: &mut Ids,
        kept: &[BackupInfo],
    ) -> Result<Self, StoreError> {
        let sky = root.sky();
        fs::create_dir_all(root.backup())?;
        acz_os_platform::sync_dir(&sky)?;
        let folder = folder_of(root)?;
        let mut ledger = Self {
            place_file: sky.join("place.json"),
            numbers_file: root.backup().join("numbers.json"),
            marks_file: root.backup().join("marks.jsonl"),
            place: Place {
                id: ids.next()?.to_string(),
                folder: folder.clone(),
                writes: 0,
            },
            folder,
            ceilings: Ceilings::default(),
            guessed: false,
            marks: MarkEnd::default(),
            last: 0,
            lock,
            unsettled: false,
            latest: false,
            doubted: None,
        };
        let place = match sealed::read::<PlaceFile>(&ledger.place_file)? {
            Found::Good(file) => Some(file.place),
            _ => None,
        };
        if behind(conn, place.as_ref(), kept)? {
            ledger.doubted = Some(generation(conn)?.to_string());
        }
        ledger.settle(conn, ids)?;
        marks::watch(conn)?;
        Ok(ledger)
    }

    /// DBを読めないときに、上限と印を書くために開く
    pub(crate) fn without_db(
        root: &DataRoot,
        lock: MarksLock,
        outside: &Outside,
        ids: &mut Ids,
    ) -> Result<Self, StoreError> {
        let (sky, backup) = (root.sky(), root.backup());
        let writes = [
            &outside.place,
            &outside.numbers.as_ref().map(|n| n.place.clone()),
        ]
        .into_iter()
        .flatten()
        .map(|place| place.writes)
        .max();
        let id = match outside.place() {
            Some(id) => id.to_owned(),
            None => ids.next()?.to_string(),
        };
        let tail = outside.lines.tail().map(|tail| MarkEnd {
            before: tail.before.unwrap_or(tail.live),
            series: tail.series,
            last: tail.live,
        });
        let end = outside.end.clone().unwrap_or_default();
        Ok(Self {
            place_file: sky.join("place.json"),
            numbers_file: backup.join("numbers.json"),
            marks_file: backup.join("marks.jsonl"),
            place: Place {
                id,
                folder: outside.folder.clone(),
                writes: writes.unwrap_or(0),
            },
            folder: outside.folder.clone(),
            ceilings: outside.ceilings(),
            guessed: outside.guessed(),
            last: outside.lines.max().max(end.last),
            marks: tail.unwrap_or(end),
            lock,
            unsettled: false,
            latest: false,
            doubted: None,
        })
    }

    pub(crate) fn latest(&self) -> bool {
        self.latest
    }

    /// 戻したDBに書く、印の世代と番号を決める。印のファイルに欠けがあれば（`fault`）、書き始め直す。
    /// `extra` は、書き足す印があるか
    pub(crate) fn plan(
        &self,
        outside: &Outside,
        extra: bool,
        ids: &mut Ids,
    ) -> Result<Planned, StoreError> {
        if outside.fault().is_none() {
            return Ok(Planned {
                series: self.marks.series.clone(),
                mark: if extra {
                    self.last + 1
                } else {
                    self.marks.last
                },
                start: None,
            });
        }
        let known = outside.kept.iter().filter_map(|(series, _)| series.clone());
        let known = known.chain([self.marks.series.clone()]);
        Ok(Planned {
            series: new_series(known, ids)?,
            mark: self.last + 1 + u64::from(extra),
            start: Some(self.last + 1),
        })
    }

    /// 戻したDBを書き戻す前に、新しい上限と、印に揃っていなかった厳しさを書く
    pub(crate) fn before_restore(
        &mut self,
        outside: Outside,
        planned: &Planned,
        ceilings: Ceilings,
        extra: Vec<Mark>,
        at: &str,
    ) -> Result<(), StoreError> {
        // どの番号も、この上限の次から始まる
        self.guessed = false;
        self.place.folder.clone_from(&self.folder);
        self.write_numbers(ceilings, at.to_owned())?;
        let one = Arc::clone(&self.lock);
        let _one = locked(&one);
        let at = at.to_owned();
        if let Some(n) = planned.start {
            let kind = Kind::Start {
                series: planned.series.clone(),
            };
            let start = Line {
                n,
                at: at.clone(),
                kind,
            };
            if matches!(outside.lines.state, State::Broken | State::Torn(_)) {
                self.copy_aside(&planned.series)?;
            }
            journal::replace(&self.marks_file, &outside.lines.renewed(start))?;
        } else if let State::Torn(good) = outside.lines.state {
            journal::cut(&self.marks_file, good)?;
        }
        if !extra.is_empty() {
            let kind = Kind::Marks(extra);
            let n = planned.mark;
            journal::append(&self.marks_file, &Line { n, at, kind })?;
        }
        self.marks = MarkEnd {
            series: planned.series.clone(),
            last: planned.mark,
            before: planned.start.unwrap_or(self.marks.last),
        };
        self.write_place()
    }

    /// 書く前に呼ぶ。前の確定が終わったか分からなければ、突き合わせ直す
    pub(crate) fn ready(&mut self, conn: &mut Connection, ids: &mut Ids) -> Result<(), StoreError> {
        if self.unsettled {
            self.settle(conn, ids)?;
        }
        Ok(())
    }

    /// DBとファイルを突き合わせる。確定しなかった印を無効にし、失われたファイルを作り直す。
    ///
    /// 書いた後に落ちただけなら、違いは一回分しかない。それより違えば、DBかファイルが古いものに
    /// 替えられている。そのときは、印を無効にせず、`meta` も合わせない。
    fn settle(&mut self, conn: &mut Connection, ids: &mut Ids) -> Result<(), StoreError> {
        let one = Arc::clone(&self.lock);
        let _one = locked(&one);
        let saved = Saved::read(conn)?;
        let (place, end, doubted) = match sealed::read::<PlaceFile>(&self.place_file)? {
            Found::Good(file) => (Some(file.place), Some(file.marks), file.doubted),
            _ => (None, None, None),
        };
        let doubted_before = doubted == Some(generation(conn)?.to_string());
        if doubted_before {
            self.doubted = doubted;
        }
        let numbers = match sealed::read::<Numbers>(&self.numbers_file)? {
            Found::Good(numbers) => Some(numbers),
            Found::Missing => None,
            Found::Broken => {
                self.set_aside(&self.numbers_file, ids)?;
                None
            }
        };
        let lines = Lines::read(&self.marks_file)?;
        let tail = lines
            .tail()
            .filter(|tail| lines.state != State::Broken && reaches(tail, end.as_ref(), &saved));
        let first = place.is_none()
            && numbers.is_none()
            && saved == Saved::default()
            && lines.state == State::Missing;
        let one_step = numbers.as_ref().is_none_or(|numbers| {
            numbers.ceilings == saved.ceilings || numbers.before == saved.ceilings
        });
        // 上限が揃っていれば、印の一つ前で止まったDBは、書いた後に落ちたもの。揃っていなければ、一つ前の頃の
        // 古いものかもしれないので、最後の印を残す
        let sure = first || numbers.as_ref().is_some_and(|numbers| !numbers.guessed);
        let later = lines.later(saved.series.as_deref(), saved.mark);
        // DBの最後の印が、ファイルの最後か、書いた後に落ちた分の一つ前か
        let agrees = match (&tail, &end) {
            (Some(tail), _) => {
                saved.series.as_ref() == Some(&tail.series)
                    && (tail.live == saved.mark || (sure && tail.before == Some(saved.mark)))
            }
            // 印のファイルに欠けがあっても、読めた行がDBより先にあれば、DBの方が古い
            (None, Some(end)) => {
                saved.series.as_ref() == Some(&end.series)
                    && ((end.last == saved.mark && later == 0)
                        || (sure && end.before == saved.mark && later <= 1))
            }
            (None, None) => later == 0 && !lines.all_unread(),
        };
        let latest = one_step && agrees && self.doubted.is_none();
        if !latest && tail.is_none() {
            // 印を書き始め直すと、古いと分かったわけが、ファイルから消える
            self.doubted = Some(generation(conn)?.to_string());
        }
        self.latest = latest;

        if let Some(tail) = tail {
            if let State::Torn(good) = lines.state {
                journal::cut(&self.marks_file, good)?;
            }
            if latest && tail.live != saved.mark {
                let (n, at) = (tail.live, ids.now());
                let kind = Kind::Void(());
                journal::append(&self.marks_file, &Line { n, at, kind })?;
            }
            let last = if latest { saved.mark } else { tail.live };
            self.last = tail.max;
            self.marks = MarkEnd {
                series: tail.series,
                last,
                before: last,
            };
        } else {
            self.renew(lines, first, &saved, end.as_ref(), ids)?;
        }
        let written = numbers.as_ref().map(|numbers| numbers.ceilings);
        self.ceilings = saved.ceilings.max(written.unwrap_or_default());
        self.guessed = match &numbers {
            Some(numbers) => numbers.guessed || (!latest && written != Some(self.ceilings)),
            None => !first,
        };
        let agreed = Saved {
            series: Some(self.marks.series.clone()),
            mark: self.marks.last,
            ceilings: self.ceilings,
        };
        if latest && agreed != saved {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            agreed.write(&tx)?;
            tx.commit()?;
        }

        // ここで使い続けていたか。フォルダを動かしていても、DBが最新なら、今の場所に書き直す
        let here = place.as_ref().is_some_and(|place| {
            place.folder == self.folder
                && numbers.as_ref().is_some_and(|numbers| {
                    (&numbers.place.id, &numbers.place.folder) == (&place.id, &place.folder)
                        && numbers.place.writes == place.writes
                })
        });
        let known = place.is_some();
        if let Some(place) = place {
            self.place = place;
        }
        if let Some(numbers) = &numbers {
            self.place.writes = self.place.writes.max(numbers.place.writes);
        }
        if !known && !latest {
            // 場所の印は、疑ったことを残すためだけに書く。使い続けてきた場所だとは言わない
            self.place.folder = String::new();
            if let Some(numbers) = &numbers {
                self.place.id.clone_from(&numbers.place.id);
            }
        }
        if written != Some(self.ceilings) || (latest && !here) {
            self.place.folder = self.folder.clone();
            self.write_numbers(self.ceilings, ids.now())?;
            self.write_place()?;
        } else if (known && end.as_ref() != Some(&self.marks))
            || self.doubted.is_some() != doubted_before
        {
            self.write_place()?;
        }
        self.unsettled = false;
        Ok(())
    }

    /// 印を、新しい世代で書き始め直す。読めた行は残すので、後で戻すときにも当てられる。
    /// 壊れていたら、元のファイルも別の名前で残す
    fn renew(
        &mut self,
        lines: Lines,
        first: bool,
        saved: &Saved,
        end: Option<&MarkEnd>,
        ids: &mut Ids,
    ) -> Result<(), StoreError> {
        let known = [
            saved.series.clone(),
            end.map(|end| end.series.clone()),
            lines.tail().map(|tail| tail.series),
        ];
        let series = new_series(known.into_iter().flatten(), ids)?;
        let last = lines
            .max()
            .max(saved.mark)
            .max(end.map_or(0, |end| end.last));
        let n = if first { 0 } else { last + 1 };
        if matches!(lines.state, State::Broken | State::Torn(_)) {
            self.copy_aside(&series)?;
        }
        let start = Line {
            n,
            at: ids.now(),
            kind: Kind::Start {
                series: series.clone(),
            },
        };
        journal::replace(&self.marks_file, &lines.renewed(start))?;
        self.last = n;
        self.marks = MarkEnd {
            series,
            last: n,
            before: n,
        };
        #[cfg(test)]
        crate::stop::at("marks:renewed");
        Ok(())
    }

    fn copy_aside(&self, name: &str) -> Result<(), StoreError> {
        fs::copy(&self.marks_file, aside(&self.marks_file, name))?;
        Ok(())
    }

    /// 壊れたファイルを消さずに、別の名前で残す
    fn set_aside(&self, path: &Path, ids: &mut Ids) -> Result<(), StoreError> {
        Ok(fs::rename(path, aside(path, &ids.next()?.to_string()))?)
    }

    /// 上限を書く。場所の印（`write_place`）は、この後に書く。間で落ちると、上限の方が一回多い。少ないのは、
    /// 写しだけ
    fn write_numbers(&mut self, ceilings: Ceilings, at: String) -> Result<(), StoreError> {
        self.place.writes += 1;
        let numbers = Numbers {
            place: self.place.clone(),
            at,
            ceilings,
            before: self.ceilings,
            guessed: self.guessed,
        };
        sealed::write(&self.numbers_file, &numbers)?;
        self.ceilings = ceilings;
        #[cfg(test)]
        crate::stop::at("commit:ceiling");
        Ok(())
    }

    fn write_place(&self) -> Result<(), StoreError> {
        let file = PlaceFile {
            place: self.place.clone(),
            marks: self.marks.clone(),
            doubted: self.doubted.clone(),
        };
        sealed::write(&self.place_file, &file)
    }

    /// 確定する直前に呼ぶ。上限と印がどちらも要らなければ、何も書かない
    pub(crate) fn before_commit(
        &mut self,
        conn: &Connection,
        ids: &mut Ids,
    ) -> Result<(), StoreError> {
        let (turns, numbers, seen) = marks::used(conn)?;
        let extend = |upto, now| match extend_ceiling(upto, Some(now)) {
            Ok(next) => Ok(next.unwrap_or(now)),
            Err(_) => Err(StoreError::NumbersUsedUp),
        };
        let ceilings = Ceilings {
            turns: extend(turns, self.ceilings.turns)?,
            numbers: extend(numbers, self.ceilings.numbers)?,
        };
        let marks = if seen { marks::collect(conn)? } else { vec![] };
        if ceilings == self.ceilings && marks.is_empty() {
            return Ok(());
        }
        let n = self.last + 1;
        if self.latest {
            let (series, mark) = if marks.is_empty() {
                let saved = Saved::read(conn)?;
                (saved.series, saved.mark)
            } else {
                (Some(self.marks.series.clone()), n)
            };
            let saved = Saved {
                series,
                mark,
                ceilings,
            };
            saved.write(conn)?;
        }
        self.unsettled = true;
        if ceilings != self.ceilings {
            self.write_numbers(ceilings, ids.now())?;
        }
        if !marks.is_empty() {
            let (at, kind) = (ids.now(), Kind::Marks(marks));
            let one = Arc::clone(&self.lock);
            let _one = locked(&one);
            journal::append(&self.marks_file, &Line { n, at, kind })?;
            self.last = n;
            self.marks.before = self.marks.last;
            self.marks.last = n;
            #[cfg(test)]
            crate::stop::at("commit:appended");
        }
        self.write_place()?;
        #[cfg(test)]
        crate::stop::at("commit:marked");
        Ok(())
    }

    pub(crate) fn committed(&mut self) {
        self.unsettled = false;
    }

    /// 控えに書く、この場所の番号と上限
    pub(crate) fn place(&self) -> (String, Ceilings) {
        (self.place.id.clone(), self.ceilings)
    }
}

fn aside(path: &Path, name: &str) -> PathBuf {
    let mut new = path.as_os_str().to_owned();
    new.push(format!(".broken-{name}"));
    new.into()
}

/// 新しい世代の名前。時計が戻っていても、`known` のどれよりも大きくする
fn new_series(known: impl Iterator<Item = String>, ids: &mut Ids) -> Result<String, StoreError> {
    ids.start_after(known.filter_map(|one| one.parse().ok()).max());
    Ok(ids.next()?.to_string())
}

/// 印に書いた、広げた「送らない場所」を見る。`change` が真を返したら、直したものに置き換える
pub(crate) fn change_marks(
    root: &DataRoot,
    lock: &MarksLock,
    change: impl FnMut(&mut Mark) -> bool,
) -> Result<(), StoreError> {
    let _one = locked(lock);
    let file = root.backup().join("marks.jsonl");
    match Lines::read(&file)?.changed(change) {
        Some(all) => journal::replace(&file, &all),
        None => Ok(()),
    }
}

/// 残っている控えのどれにも要らない印を捨てる。捨てた行の数を返す。`kept` は、残っている控えのすべて
pub(crate) fn forget_old(
    root: &DataRoot,
    lock: &MarksLock,
    kept: &[(Option<String>, u64)],
) -> Result<usize, StoreError> {
    let _one = locked(lock);
    let file = root.backup().join("marks.jsonl");
    let lines = Lines::read(&file)?;
    let Some(left) = lines.without_old(kept) else {
        return Ok(0);
    };
    journal::replace(&file, &left)?;
    Ok(lines.len() - left.len())
}
