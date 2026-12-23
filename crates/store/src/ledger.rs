//! `backup/` に置く、使ってよい番号の上限と、印の並び（docs/DETAIL.md 11章）。
//!
//! 書くのは、変更を確定する一か所（`WriteTx::commit`）だけ。順番は、上限を伸ばす、印を足す、DBを確定する。
//! どちらかを書けなければ、確定しない。同じ値を、同じ確定で `meta` にも残す。
//!
//! - `backup/numbers.json`：上限。上限を超える番号は使わないので、DBが読めなくなっても、その次から始めれば
//!   重ならない。
//! - `backup/marks.jsonl`：印。1行が、一回の確定の分。確定しなかった分は、次に開いたときに無効と書き足す。
//! - `place.json`：この場所の印。`numbers.json` がここで使い続けていたものか、写したものかを見分ける。
//!   フォルダごと複製して両方を使い始めた場合は、見分けられない。同じ番号が、両方で別の内容を指す。
//!
//! DBを手で古いものに替えると、`meta` の値が合わなくなる。ただし、次の二つは見分けられない。
//!
//! - 替えたものが、上限も印も同じだった頃のもの。初めから合ってしまう。
//! - 替えた後、控えから戻す前に、ふつうに使い続けた。次に上限か印を書いた時点で、合うようになる。

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use acz_rules::{Ceiling, NumbersRefusal, extend_ceiling};
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::StoreError;
use crate::config::DataRoot;
use crate::digest;
use crate::id::{Ids, ms_of};
use crate::marks::{self, Mark};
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
    /// 書いた時刻。写した時刻は分からないので、写してからの日数は、ここから長めに数える
    at: String,
    ceilings: Ceilings,
    /// 一つ前の上限。書いた後、DBに確定する前に落ちたことを見分ける
    before: Ceilings,
}

/// 印のファイルの1行
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Line {
    n: u64,
    at: String,
    #[serde(flatten)]
    kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    /// ここから書き始めた。`n` までの印は、このファイルに揃っていない
    Start(()),
    Marks(Vec<Mark>),
    /// 番号 `n` の印は、確定しなかった
    Void(()),
}

/// `meta` に残した値
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Saved {
    pub(crate) mark: u64,
    pub(crate) ceilings: Ceilings,
}

impl Saved {
    fn read(conn: &Connection) -> Result<Self, StoreError> {
        let sql = "SELECT mark, turn_ceiling, number_ceiling FROM meta";
        Ok(conn.query_row(sql, [], |row| {
            let number = |at| row.get::<_, i64>(at).map(|n| n as u64);
            Ok(Self {
                mark: number(0)?,
                ceilings: Ceilings {
                    turns: number(1)?,
                    numbers: number(2)?,
                },
            })
        })?)
    }

    pub(crate) fn write(&self, conn: &Connection) -> Result<(), StoreError> {
        conn.execute(
            "UPDATE meta SET mark = ?1, turn_ceiling = ?2, number_ceiling = ?3",
            [
                self.mark as i64,
                self.ceilings.turns as i64,
                self.ceilings.numbers as i64,
            ],
        )?;
        Ok(())
    }
}

pub(crate) struct Ledger {
    place_file: PathBuf,
    numbers_file: PathBuf,
    marks_file: PathBuf,
    folder: String,
    place: Place,
    ceilings: Ceilings,
    /// 最後の印の番号。無効にしたものも数える
    last: u64,
    /// ファイルに書いた後、DBに確定したと分かっていない
    unsettled: bool,
    /// 開いたとき、DBとファイルが合っていた。合わなければ、手で古いものに替えられたおそれがある
    latest: bool,
}

/// フォルダの場所の照合値
fn folder_of(root: &DataRoot) -> Result<String, StoreError> {
    let folder = fs::canonicalize(root.sky())?;
    Ok(digest::hex(&digest::of(
        folder.as_os_str().as_encoded_bytes(),
    )))
}

/// 無効にしたものを除いた行
fn live(lines: &[Line]) -> impl DoubleEndedIterator<Item = &Line> {
    lines.iter().filter(|line| {
        let mut all = lines.iter();
        !all.any(|other| other.n == line.n && other.kind == Kind::Void(()))
    })
}

/// 控えから戻すときに読む、DBの外のもの。読むだけで、直さない
pub(crate) struct Outside {
    folder: String,
    place: Option<Place>,
    numbers: Option<Numbers>,
    lines: Vec<Line>,
    /// 印の行が、終わりの書きかけを除いて、欠けていない
    whole: bool,
}

impl Outside {
    pub(crate) fn read(root: &DataRoot) -> Result<Self, StoreError> {
        fn good<T>(found: Found<T>) -> Option<T> {
            match found {
                Found::Good(found) => Some(found),
                _ => None,
            }
        }
        let bytes = match fs::read(root.backup().join("marks.jsonl")) {
            Err(error) if error.kind() == ErrorKind::NotFound => vec![],
            bytes => bytes?,
        };
        let text = String::from_utf8_lossy(&bytes);
        let all: Vec<Option<Line>> = text.split_inclusive('\n').map(sealed::unseal).collect();
        // 改行まで書けていない終わりの行は、届いたと答えていないので、DBにも確定していない
        let torn = !text.ends_with('\n') && all.last().is_some_and(Option::is_none);
        let bad = all.iter().filter(|line| line.is_none()).count();
        Ok(Self {
            folder: folder_of(root)?,
            place: good(sealed::read(&root.sky().join("place.json"))?),
            numbers: good(sealed::read(&root.backup().join("numbers.json"))?),
            whole: bad == usize::from(torn) && all.len() > bad,
            lines: all.into_iter().flatten().collect(),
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

    pub(crate) fn ceiling(&self, of: fn(Ceilings) -> u64, now: &str) -> Option<Ceiling> {
        let numbers = self.numbers.as_ref()?;
        let ceiling = of(numbers.ceilings);
        Some(if self.here() {
            Ceiling::Here(ceiling)
        } else {
            copied(ceiling, &numbers.at, now)
        })
    }

    /// `place` で `mark` の後に作った印が、すべて揃っているか
    pub(crate) fn covers(&self, place: &str, mark: u64) -> bool {
        let start = |line: &&Line| line.kind == Kind::Start(());
        let started = self.lines.iter().rfind(start);
        self.whole
            && self.here()
            && self.place() == Some(place)
            && started.is_some_and(|line| line.n <= mark)
            && self.last() >= mark
    }

    /// 無効にしていない印。`after` があれば、その番号より後だけ
    pub(crate) fn marks(&self, after: Option<u64>) -> Vec<Mark> {
        let lines = live(&self.lines).filter(|line| after.is_none_or(|after| line.n > after));
        let marks = lines.filter_map(|line| match &line.kind {
            Kind::Marks(marks) => Some(marks.clone()),
            _ => None,
        });
        marks.flatten().collect()
    }

    /// 無効にしていない、最後の番号
    pub(crate) fn last(&self) -> u64 {
        live(&self.lines).next_back().map_or(0, |line| line.n)
    }
}

/// ほかの場所から写した上限。日数は、書いた時刻から数える
pub(crate) fn copied(ceiling: u64, at: &str, now: &str) -> Ceiling {
    let ms = |at| ms_of(at).unwrap_or(0);
    let days = ms(now).saturating_sub(ms(at)) / 86_400_000;
    Ceiling::Copied {
        ceiling,
        days: u32::try_from(days).unwrap_or(u32::MAX),
    }
}

impl Ledger {
    /// DBと突き合わせて開く。鍵を取り、DBの形を整えた後に呼ぶ
    pub(crate) fn open(
        root: &DataRoot,
        conn: &mut Connection,
        ids: &mut Ids,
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
            last: 0,
            unsettled: false,
            latest: false,
        };
        ledger.settle(conn, ids)?;
        marks::watch(conn)?;
        Ok(ledger)
    }

    /// DBを読めないときに、上限を書き直すために開く。印は読むだけにする
    pub(crate) fn without_db(
        root: &DataRoot,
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
            last: outside.last(),
            unsettled: false,
            latest: false,
        })
    }

    pub(crate) fn latest(&self) -> bool {
        self.latest
    }

    /// 戻したDBを書き戻す前に、新しい上限と、前のDBから読んだ厳しさを書く。最後の印の番号を返す
    pub(crate) fn before_restore(
        &mut self,
        ceilings: Ceilings,
        marks: Vec<Mark>,
        at: &str,
    ) -> Result<(), StoreError> {
        self.write_numbers(ceilings, at.to_owned())?;
        if !marks.is_empty() {
            self.append(self.last + 1, Kind::Marks(marks), at.to_owned())?;
        }
        Ok(())
    }

    /// 次の印の番号
    pub(crate) fn next_mark(&self) -> u64 {
        self.last + 1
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
        let saved = Saved::read(conn)?;
        let place = match sealed::read::<Place>(&self.place_file)? {
            Found::Good(place) => Some(place),
            _ => None,
        };
        let numbers = match sealed::read::<Numbers>(&self.numbers_file)? {
            Found::Good(numbers) => Some(numbers),
            Found::Missing => None,
            Found::Broken => {
                self.set_aside(&self.numbers_file, ids)?;
                None
            }
        };
        // 初めて開いたのでなければ、失われた印があったかもしれない。番号を一つ進めて書き始め、前の控えには、
        // その後の印が揃っていると言えないようにする
        let first = place.is_none() && numbers.is_none() && saved == Saved::default();
        let start = saved.mark + u64::from(!first);
        let lines = self.lines(saved.mark, start, ids)?;
        let renewed = !first
            && matches!(live(&lines).next_back(), Some(line) if line.kind == Kind::Start(()) && line.n == start);

        self.last = lines
            .last()
            .map_or(saved.mark, |line| line.n.max(saved.mark));
        // 末尾が、確定したはずの最後の印
        let mut live = live(&lines).map(|line| line.n);
        let (last, before) = (live.next_back(), live.next_back());
        let live = last.unwrap_or(saved.mark);
        let one_step = numbers.as_ref().is_none_or(|numbers| {
            numbers.ceilings == saved.ceilings || numbers.before == saved.ceilings
        });
        let latest = one_step && (live == saved.mark || before == Some(saved.mark) || renewed);
        self.latest = latest;

        if live < saved.mark {
            self.append(saved.mark, Kind::Start(()), ids.now())?;
        } else if latest && live > saved.mark && !renewed {
            self.append(live, Kind::Void(()), ids.now())?;
        }
        let written = numbers.as_ref().map(|numbers| numbers.ceilings);
        self.ceilings = saved.ceilings.max(written.unwrap_or_default());
        let agreed = Saved {
            mark: if renewed { start } else { saved.mark },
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
        if let Some(place) = place {
            self.place = place;
        }
        if let Some(numbers) = &numbers {
            self.place.writes = self.place.writes.max(numbers.place.writes);
        }
        if written != Some(self.ceilings) || (latest && !here) {
            self.place.folder = self.folder.clone();
            self.write_numbers(self.ceilings, ids.now())?;
        }
        self.unsettled = false;
        Ok(())
    }

    /// 印のファイルを読む。書きかけの終わりは切り取る。壊れていれば別の名前で残し、`start` から書き始め直す
    fn lines(&self, saved: u64, start: u64, ids: &mut Ids) -> Result<Vec<Line>, StoreError> {
        let bytes = match fs::read(&self.marks_file) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        if let Some(bytes) = bytes {
            let (mut lines, mut good) = (Vec::<Line>::new(), 0);
            let mut rest = &bytes[good..];
            while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
                let line = std::str::from_utf8(&rest[..end]).ok();
                let Some(line) = line.and_then(sealed::unseal) else {
                    break;
                };
                lines.push(line);
                good += end + 1;
                rest = &bytes[good..];
            }
            let ends = rest.iter().position(|byte| *byte == b'\n');
            let last_one = ends.is_none_or(|end| end + 1 == rest.len());
            // 書き終えた返事のない行なら、DBにも確定していない
            let reached = lines.last().is_some_and(|line| line.n >= saved);
            if rest.is_empty() && !lines.is_empty() {
                return Ok(lines);
            }
            if last_one && reached {
                let file = OpenOptions::new().write(true).open(&self.marks_file)?;
                file.set_len(good as u64)?;
                file.sync_all()?;
                return Ok(lines);
            }
            self.set_aside(&self.marks_file, ids)?;
        }
        let start = Line {
            n: start,
            at: ids.now(),
            kind: Kind::Start(()),
        };
        let mut file = File::create(sealed::unfinished(&self.marks_file))?;
        file.write_all(format!("{}\n", sealed::seal(&start)?).as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(sealed::unfinished(&self.marks_file), &self.marks_file)?;
        acz_os_platform::sync_dir(self.marks_file.parent().expect("backup/ の中"))?;
        Ok(vec![start])
    }

    /// 壊れたファイルを消さずに、別の名前で残す
    fn set_aside(&self, path: &Path, ids: &mut Ids) -> Result<(), StoreError> {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".broken-{}", ids.next()?));
        Ok(fs::rename(path, PathBuf::from(name))?)
    }

    fn append(&self, n: u64, kind: Kind, at: String) -> Result<(), StoreError> {
        let line = format!("{}\n", sealed::seal(&Line { n, at, kind })?);
        let mut file = OpenOptions::new().append(true).open(&self.marks_file)?;
        file.write_all(line.as_bytes())?;
        Ok(file.sync_data()?)
    }

    /// 上限を先に書き、場所の印を後に書く。間で落ちると、上限の方が一回多い。少ないのは、写しだけ
    fn write_numbers(&mut self, ceilings: Ceilings, at: String) -> Result<(), StoreError> {
        let place = Place {
            writes: self.place.writes + 1,
            ..self.place.clone()
        };
        let numbers = Numbers {
            place: place.clone(),
            at,
            ceilings,
            before: self.ceilings,
        };
        sealed::write(&self.numbers_file, &numbers)?;
        #[cfg(test)]
        crate::stop::at("commit:ceiling");
        sealed::write(&self.place_file, &place)?;
        (self.place, self.ceilings) = (place, ceilings);
        Ok(())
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
            Err(NumbersRefusal::Exhausted | NumbersRefusal::Unknown) => {
                Err(StoreError::NumbersUsedUp)
            }
        };
        let ceilings = Ceilings {
            turns: extend(turns, self.ceilings.turns)?,
            numbers: extend(numbers, self.ceilings.numbers)?,
        };
        let marks = if seen { marks::collect(conn)? } else { vec![] };
        if ceilings == self.ceilings && marks.is_empty() {
            return Ok(());
        }
        let mark = if marks.is_empty() {
            Saved::read(conn)?.mark
        } else {
            self.last + 1
        };
        Saved { mark, ceilings }.write(conn)?;
        self.unsettled = true;
        if ceilings != self.ceilings {
            self.write_numbers(ceilings, ids.now())?;
        }
        if !marks.is_empty() {
            self.append(mark, Kind::Marks(marks), ids.now())?;
            self.last = mark;
        }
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
