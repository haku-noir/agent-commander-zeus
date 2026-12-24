//! 送るコミットの全部を調べる。

use std::collections::HashSet;

use acz_workspace_git::{Change, ObjectKind, Objects, Oid, ReadError, Reading};

use crate::decode::{self, Text};
use crate::finder::Finder;
use crate::report::{Finding, Kind, Name, Place, Scanned, Sent, Unscanned, Why};

/// 調べる量の上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// 1ファイルの大きさ。
    pub file: u64,
    /// 加わった行の合計。
    pub total: u64,
    /// 加わった行を求めるために読む、ファイルの大きさの合計。
    pub read: u64,
    /// 一覧に入れる件数。超えた分は、数だけを返す。
    pub listed: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            file: 5 << 20,
            total: 50 << 20,
            read: 2 << 30,
            listed: 500,
        }
    }
}

/// 調べるもの。
#[derive(Clone, Copy)]
pub struct Push<'a> {
    /// 送るブランチとタグの、送り先での名前と番号。
    pub refs: &'a [(String, Oid)],
    /// 送り先が持っていると分かっている番号。[`Reading::outgoing`] を参照。
    pub known: &'a [Oid],
}

// ブランチの名前に、探す語が入っていることがある。
impl std::fmt::Debug for Push<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Push")
            .field("refs", &self.refs.len())
            .field("known", &self.known.len())
            .finish()
    }
}

pub fn scan(
    reading: &Reading,
    push: Push<'_>,
    finder: &Finder,
    limits: Limits,
) -> Result<Scanned, ReadError> {
    let mut scan = Scan {
        finder,
        limits,
        objects: reading.objects()?,
        report: Scanned::default(),
        left: limits.total,
        left_to_read: limits.read,
        skipped: 0,
        skipped_bytes: 0,
        whole: HashSet::new(),
        people: HashSet::new(),
    };
    let known: HashSet<&Oid> = push.known.iter().collect();
    let mut tags = HashSet::new();
    for (at, (name, tip)) in push.refs.iter().enumerate() {
        for kind in finder.line(name) {
            scan.found(kind, Place::RefName { at }, None);
        }
        let (chain, kind, _) = scan.objects.tags(tip)?;
        for tag in chain {
            if !known.contains(&tag) && tags.insert(tag.clone()) {
                scan.tag(&tag)?;
            }
        }
        if kind != ObjectKind::Commit {
            scan.missed(Why::NotCommit, Place::Target { at }, None, None);
        }
    }
    let tips: Vec<Oid> = push.refs.iter().map(|(_, tip)| tip.clone()).collect();
    let commits = reading.outgoing(&mut scan.objects, &tips, push.known)?;
    scan.report.commits = commits.len();
    let mut changes = reading.changes(&commits)?.peekable();
    let mut raws = std::collections::VecDeque::new();
    for (at, commit) in commits.iter().enumerate() {
        if raws.is_empty() {
            let some: Vec<&Oid> = commits[at..].iter().take(32).collect();
            scan.objects.read(&some, |raw| raws.push_back(raw))?;
        }
        let raw = raws.pop_front().flatten().ok_or(ReadError::Missing)?;
        scan.commit(commit, &raw);
        // 変わりのないコミットは、差分の側に出ない。
        let same = |next: &Result<(Oid, _), ReadError>| {
            next.as_ref().map_or(true, |(oid, _)| oid == commit)
        };
        if let Some(next) = changes.next_if(same) {
            scan.files(commit, &next?.1)?;
        }
    }
    if changes.next().is_some() {
        // 順番が合わなければ、調べ漏れがある。
        return Err(ReadError::Unreadable("diff-tree"));
    }
    if scan.skipped > 0 {
        let (files, bytes) = (scan.skipped, scan.skipped_bytes);
        scan.missed(Why::OverTotal { files }, Place::Rest, None, Some(bytes));
    }
    Ok(scan.report)
}

struct Scan<'a> {
    finder: &'a Finder,
    limits: Limits,
    objects: Objects,
    report: Scanned,
    left: u64,
    left_to_read: u64,
    /// 合計の上限で、調べなかったファイル。
    skipped: usize,
    skipped_bytes: u64,
    /// 全部の行を調べ、何も見つからなかった中身。
    whole: HashSet<Oid>,
    /// もう示した、作者欄の人。
    people: HashSet<String>,
}

impl Scan<'_> {
    fn found(&mut self, kind: Kind, place: Place, at: Option<&Oid>) {
        if self.report.findings.len() >= self.limits.listed {
            self.report.more_findings += 1;
            return;
        }
        let at = at.cloned();
        self.report.findings.push(Finding { kind, place, at });
    }

    fn missed(&mut self, why: Why, place: Place, at: Option<&Oid>, size: Option<u64>) {
        // 合計の残りは、必ず一覧に入れる。
        let rest = matches!(why, Why::OverTotal { .. });
        if self.report.unscanned.len() >= self.limits.listed && !rest {
            self.report.more_unscanned += 1;
            return;
        }
        let at = at.cloned();
        self.report.unscanned.push(Unscanned {
            why,
            place,
            at,
            size,
        });
    }

    /// 作者、記録者、タグの作者。`名前 <アドレス> 時刻` の形。同じ人は、初めの一つだけを示す。
    fn person(&mut self, ident: &str, place: Place, at: &Oid) {
        let (name, rest) = ident.split_once('<').unwrap_or((ident, ""));
        let address = rest.split_once('>').map_or(rest, |(address, _)| address);
        if !self.people.insert(format!("{name}<{address}")) {
            return;
        }
        let mut kinds = self.finder.line(name);
        if !self.finder.allows(address.trim()) {
            kinds.push(Kind::AuthorAddress);
            kinds.extend(self.finder.line(address));
        }
        kinds.sort();
        kinds.dedup();
        for kind in kinds {
            self.found(kind, place.clone(), Some(at));
        }
    }

    /// コミットかタグの、見出しと本文。本文の場所は `line` で作る。
    fn document(&mut self, raw: &[u8], at: &Oid, line: fn(usize) -> Place) -> String {
        let text = match decode::text(raw) {
            Text::Whole(text) => text,
            Text::Ascii(text) => {
                self.missed(Why::UnknownEncoding, line(1), Some(at), None);
                text
            }
            Text::Binary => {
                self.missed(Why::Binary, line(1), Some(at), None);
                String::from_utf8_lossy(raw).into_owned()
            }
        };
        let (headers, body) = text.split_once("\n\n").unwrap_or((&text, ""));
        let (mut key, mut others) = ("", String::new());
        for header in headers.lines() {
            // 空白で始まる行は、前の見出しの続き。
            let value = match header.strip_prefix(' ') {
                Some(rest) => rest,
                None => {
                    let (name, value) = header.split_once(' ').unwrap_or((header, ""));
                    key = name;
                    value
                }
            };
            match key {
                "author" => self.person(value, Place::Author, at),
                "committer" => self.person(value, Place::Committer, at),
                "tagger" => self.person(value, Place::Tagger, at),
                "tree" | "parent" | "object" | "type" | "encoding" => {}
                key if key.starts_with("gpgsig") => {}
                _ => {
                    others += value;
                    others.push('\n');
                }
            }
        }
        for (kind, _) in self.finder.lines(&others) {
            self.found(kind, Place::Header, Some(at));
        }
        for (kind, at_line) in self.finder.lines(body) {
            self.found(kind, line(at_line + 1), Some(at));
        }
        body.lines().next().unwrap_or_default().to_string()
    }

    fn commit(&mut self, oid: &Oid, raw: &[u8]) {
        let subject = self.document(raw, oid, |line| Place::Message { line });
        if self.report.sent.len() < self.limits.listed {
            let subject = self.finder.shown(&subject);
            self.report.sent.push(Sent {
                oid: oid.clone(),
                subject,
            });
        }
    }

    fn tag(&mut self, oid: &Oid) -> Result<(), ReadError> {
        let raw = self.objects.contents(oid)?.ok_or(ReadError::Missing)?;
        self.document(&raw, oid, |line| Place::TagMessage { line });
        Ok(())
    }

    /// 一つのコミットで変わったファイル。
    fn files(&mut self, commit: &Oid, changes: &[Change]) -> Result<(), ReadError> {
        // このコミットで変わったか消えた、元の中身。改名しただけのファイルは、ここで除ける。
        let old: HashSet<&Oid> = changes.iter().flat_map(|c| &c.old).collect();
        let mut fresh = Vec::new();
        for change in changes {
            let Some((mode, oid)) = &change.new else {
                continue;
            };
            let readable = std::str::from_utf8(&change.path);
            let path = String::from_utf8_lossy(&change.path);
            let name = self.finder.shown(&path);
            if change.old.is_empty() {
                let place = || Place::FileName { name: name.clone() };
                for kind in self.finder.line(&path) {
                    self.found(kind, place(), Some(commit));
                }
                if readable.is_err() {
                    self.missed(Why::UnknownEncoding, place(), Some(commit), None);
                }
            }
            if mode == "160000" {
                let place = Place::File { name, line: None };
                self.missed(Why::Submodule, place, Some(commit), None);
            } else if !old.contains(oid) && !self.whole.contains(oid) {
                fresh.push((name, path.into_owned(), oid, &change.old));
            }
        }
        if fresh.is_empty() {
            return Ok(());
        }
        // ほかのファイルから移しただけの行は、見つけたものがあったときだけ、突き合わせる。
        let mut elsewhere = Before::Unread(old.into_iter().collect());
        let oids: Vec<&Oid> = fresh.iter().map(|(_, _, oid, _)| *oid).collect();
        let sizes = self.objects.infos(&oids)?;
        for ((name, path, oid, old), size) in fresh.into_iter().zip(sizes) {
            let size = size.map(|(_, size)| size);
            let old = Before::Unread(old.iter().collect());
            self.file(commit, (name, &path), (oid, size), old, &mut elsewhere)?;
        }
        Ok(())
    }

    fn file(
        &mut self,
        commit: &Oid,
        (name, path): (Name, &str),
        (oid, size): (&Oid, Option<u64>),
        mut before: Before<'_>,
        elsewhere: &mut Before<'_>,
    ) -> Result<(), ReadError> {
        let place = |line| Place::File {
            name: name.clone(),
            line,
        };
        let Some(size) = size else {
            self.missed(Why::NotHere, place(None), Some(commit), None);
            return Ok(());
        };
        if size > self.limits.file {
            self.missed(Why::TooLarge, place(None), Some(commit), Some(size));
            return Ok(());
        }
        if self.left == 0 || size > self.left_to_read {
            self.skipped += 1;
            self.skipped_bytes += size;
            return Ok(());
        }
        self.left_to_read -= size;
        let Some(data) = self.objects.contents(oid)? else {
            self.missed(Why::NotHere, place(None), Some(commit), None);
            return Ok(());
        };
        let database = data.starts_with(b"SQLite format 3\0") || database_name(path);
        if database {
            self.found(Kind::Database, place(None), Some(commit));
        }
        if let Some(size) = decode::lfs_pointer(&data) {
            self.missed(Why::StoredElsewhere, place(None), Some(commit), size);
        }
        let pointer = decode::lfs_pointer(&data).is_some();
        let (text, whole) = match decode::text(&data) {
            Text::Whole(text) => (text, !pointer),
            Text::Ascii(text) => {
                self.missed(Why::UnknownEncoding, place(None), Some(commit), Some(size));
                (text, false)
            }
            Text::Binary => {
                self.missed(Why::Binary, place(None), Some(commit), Some(size));
                return Ok(());
            }
        };
        drop(data);
        let conversation = self.finder.is_conversation(&text);
        if conversation {
            self.found(Kind::Conversation, place(None), Some(commit));
        }
        let limit = self.limits.file;
        let old = before.lines(&mut self.objects, limit, &mut self.left_to_read)?;
        // 加わった行だけを並べ、元の行の番号を覚える。
        let (mut added, mut numbers) = (String::new(), Vec::new());
        for (at, line) in text.split('\n').enumerate() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if !line.is_empty() && !old.contains(line) {
                // `\r` だけの改行でも、番号がずれないようにする。
                added.extend(line.chars().map(|c| if c == '\r' { ' ' } else { c }));
                added.push('\n');
                numbers.push(at + 1);
            }
        }
        if added.len() as u64 > self.left {
            // 残りより多い。途中まで調べても、調べたとは言えない。小さいものは、続けて調べる。
            self.skipped += 1;
            self.skipped_bytes += size;
            return Ok(());
        }
        self.left -= added.len() as u64;
        let hits = self.finder.lines(&added);
        // 何か見つかった中身は、覚えない。同じ中身が初めて入ったコミットも、この後で挙げる。
        let clean = hits.is_empty() && old.is_empty() && whole && !conversation && !database;
        if !hits.is_empty() {
            let moved = elsewhere.lines(&mut self.objects, limit, &mut self.left_to_read)?;
            let lines: Vec<&str> = added.lines().collect();
            for (kind, line) in hits {
                if !moved.contains(lines[line]) {
                    self.found(kind, place(Some(numbers[line])), Some(commit));
                }
            }
        }
        if clean {
            self.whole.insert(oid.clone());
        }
        Ok(())
    }
}

/// 親にあった行。要るときに、一度だけ読む。
enum Before<'a> {
    Unread(Vec<&'a Oid>),
    Lines(HashSet<String>),
}

impl Before<'_> {
    fn lines(
        &mut self,
        objects: &mut Objects,
        limit: u64,
        left: &mut u64,
    ) -> Result<&HashSet<String>, ReadError> {
        if let Before::Unread(oids) = self {
            let mut lines = HashSet::new();
            let sizes = objects.infos(oids)?;
            // 読まなければ、加わった行が増える。調べる量が増えるだけで、漏れない。
            let mut fits = Vec::new();
            for (oid, size) in oids.iter().zip(sizes) {
                if let Some((_, size)) = size.filter(|(_, size)| *size <= limit && *size <= *left) {
                    *left -= size;
                    fits.push(*oid);
                }
            }
            objects.read(&fits, |data| {
                let text = data.map(|data| decode::text(&data));
                if let Some(Text::Whole(text) | Text::Ascii(text)) = text {
                    let each = text.split('\n');
                    lines.extend(each.map(|l| l.strip_suffix('\r').unwrap_or(l).to_string()));
                }
            })?;
            *self = Before::Lines(lines);
        }
        match self {
            Before::Lines(lines) => Ok(lines),
            Before::Unread(_) => Err(ReadError::Unreadable("cat-file")),
        }
    }
}

/// DBのファイルらしい名前か。
fn database_name(path: &str) -> bool {
    let lower = path.to_lowercase();
    let base = ["-wal", "-shm", "-journal"]
        .iter()
        .find_map(|end| lower.strip_suffix(end))
        .unwrap_or(&lower);
    [".sqlite", ".sqlite3", ".db", ".db3"]
        .iter()
        .any(|end| base.ends_with(end))
}
