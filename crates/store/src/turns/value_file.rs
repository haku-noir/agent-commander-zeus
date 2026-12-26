//! 会話の値のファイル（docs/DETAIL.md 9章、ACZ-40）。エージェントが何を開いたかは、このファイルで知る。
//!
//! `run/<Thread>/ai.jsonl` の1行目は会話の値、後の行は、読んだものの参照と値。`acz`、`wmh`、`kbp` が、中身を返す前に
//! 書き足す。形は、製品間の約束の4章。
//!
//! - **読むのは、読んだものに頼る保存と同じ確定の中。** 依頼と現在地は [`take_in`]、応答の出力は、保存の直前に
//!   [`Writer::take_in`] で読む。読んだ後に書いた文章が、読む前の値で残ることはない。
//! - **ファイルは、いつも、最後に応答したTurnのもの。** Turnが替わるたびに作り直す。だから、位置を覚えていなくても、
//!   読み直した行が、別のTurnに付かない。同じTurnの中では、もう残してある分を足さない。
//! - **作り直すときも、前のファイルを上書きしない。** 名前を替えて一世代残し、読んだ所より後を、次の時に読む。開いた
//!   ままのプロセスが、名前を替えた後に書くことがある。

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use acz_rules::{ThreadId, TurnNo, TurnSet, combine};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::json;

use super::names::id;
use super::read::rows;
use super::with::{self, Checked, GivenItem, How, Notice, Records};
use super::{TurnError, guarded, handover, notes, time};
use crate::db::{WriteTx, Writer};
use crate::values::{self, from_rules, to_rules};
use crate::{Access, AiValue, DataRoot, StoreError, Ulid};

const NOW: &str = "ai.jsonl";
/// 発端
const SOURCE: &str = "source";
/// 作りかけ
const NEW: &str = "ai.jsonl.new";
/// 参照の長さの上限（バイト）
const LONGEST: usize = 4096;
/// 一つの参照で指すTurnの数の上限。これより広いと、元をたどれない（`values`）
const WIDEST: i64 = 1000;
/// 読めなかった印の、`given_items.section`
const UNREAD: &str = "value_file";

/// 会話の値のファイルの場所。会話ごとに、いつも同じ
pub fn value_file(root: &DataRoot, who: ThreadId) -> PathBuf {
    root.sky().join("run").join(id(who.0)).join(NOW)
}

/// 発端のファイルの場所（11章）。中身は、最後に応答したTurnの参照
pub fn source_file(root: &DataRoot, who: ThreadId) -> PathBuf {
    root.sky().join("run").join(id(who.0)).join(SOURCE)
}

/// すべての会話の、値のファイル
pub(crate) struct ValueFiles {
    run: PathBuf,
    /// 作ったファイルの、最後に読み終えた時の様子
    seen: HashMap<ThreadId, Seen>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Seen {
    /// 今のファイルの、読んだ所
    now: u64,
    /// 前のものも合わせた大きさ
    all: u64,
    /// 書きかけの行を、読まずに残した
    partial: bool,
}

/// ファイルから読んだもの
#[derive(Default)]
struct Told {
    /// 参照ごとの、最も厳しい値
    opened: BTreeMap<String, AiValue>,
    broken: bool,
    now: u64,
    partial: bool,
}

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "ref")]
    reference: Option<String>,
    ai: AiValue,
}

impl Told {
    /// `head` なら、初めの行は会話の値。`last` でなければ、改行のない終わりは、書いている途中とみなす
    fn read(&mut self, bytes: &[u8], head: bool, last: bool) {
        let whole = bytes.iter().rposition(|byte| *byte == b'\n');
        let (whole, tail) = bytes.split_at(whole.map_or(0, |at| at + 1));
        let mut lines = whole
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty());
        if head {
            let first = lines.next().map(serde_json::from_slice::<Line>);
            self.broken |= !matches!(
                first,
                Some(Ok(Line {
                    reference: None,
                    ..
                }))
            );
        }
        lines.for_each(|line| self.line(line));
        match last {
            _ if tail.is_empty() => {}
            true => self.line(tail),
            false => self.partial = true,
        }
    }

    fn line(&mut self, line: &[u8]) {
        let fine =
            |one: &str| !one.is_empty() && one.len() <= LONGEST && !one.contains(char::is_control);
        let read = serde_json::from_slice::<Line>(line).ok();
        let read = read.and_then(|line| Some((line.reference.filter(|one| fine(one))?, line.ai)));
        match read {
            Some((reference, ai)) => add(&mut self.opened, reference, ai),
            None => self.broken = true,
        }
    }
}

fn add(all: &mut BTreeMap<String, AiValue>, reference: String, ai: AiValue) {
    let sum = match all.get(&reference) {
        Some(known) => known.strictest(&ai),
        None => ai,
    };
    all.insert(reference, sum);
}

/// ウイルスの検査などが開いていて、少しの間だけ読めないことがある
fn read(path: &Path) -> io::Result<Vec<u8>> {
    let mut left = 3;
    loop {
        match fs::read(path) {
            Err(error) if error.kind() != ErrorKind::NotFound && left > 0 => {
                left -= 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            done => return done,
        }
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

impl ValueFiles {
    pub(crate) fn new(root: &DataRoot) -> Self {
        Self {
            run: root.sky().join("run"),
            seen: HashMap::new(),
        }
    }

    fn folder(&self, who: ThreadId) -> PathBuf {
        self.run.join(id(who.0))
    }

    /// ファイルの残っている会話
    fn all(&self) -> io::Result<Vec<ThreadId>> {
        let found = match fs::read_dir(&self.run) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(vec![]),
            found => found?,
        };
        let mut all = vec![];
        for one in found {
            let name = one?.file_name();
            let who = name.to_str().and_then(|name| name.parse::<Ulid>().ok());
            all.extend(who.map(|who| ThreadId(who.number())));
        }
        Ok(all)
    }

    /// 名前を替えた前のファイルと、そこまで読んである所
    fn olds(&self, who: ThreadId) -> io::Result<Vec<(PathBuf, u64)>> {
        let found = match fs::read_dir(self.folder(who)) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(vec![]),
            found => found?,
        };
        let mut all = vec![];
        for one in found {
            let one = one?;
            let name = one.file_name();
            let upto = name.to_str().and_then(|name| {
                let upto = name.strip_prefix("ai-")?.strip_suffix(".jsonl")?;
                upto.parse().ok()
            });
            all.extend(upto.map(|upto| (one.path(), upto)));
        }
        Ok(all)
    }

    fn size(&self, who: ThreadId) -> io::Result<u64> {
        let mut all = 0;
        let olds = self.olds(who)?.into_iter().map(|(path, _)| path);
        for path in olds.chain([self.folder(who).join(NOW)]) {
            all += match fs::metadata(path) {
                Err(error) if error.kind() == ErrorKind::NotFound => 0,
                found => found?.len(),
            };
        }
        Ok(all)
    }

    /// 前に読み終えた時から、変わっていない
    fn is_read(&self, who: ThreadId, last: bool) -> bool {
        let size = self.size(who).ok();
        match self.seen.get(&who) {
            Some(seen) => size == Some(seen.all) && !(last && seen.partial),
            None => size == Some(0),
        }
    }

    /// 読めない所があれば、壊れているとする。作ったはずのファイルがないときも同じ
    fn read(&self, who: ThreadId, last: bool) -> Told {
        let mut told = Told::default();
        match self.olds(who) {
            Err(_) => told.broken = true,
            Ok(olds) => {
                for (path, upto) in olds {
                    let found = read(&path).ok();
                    let rest = found
                        .as_deref()
                        .and_then(|all| all.get(usize::try_from(upto).ok()?..));
                    match rest {
                        Some(rest) => told.read(rest, false, last),
                        None => told.broken = true,
                    }
                }
            }
        }
        match read(&self.folder(who).join(NOW)) {
            Ok(all) => {
                told.now = all.len() as u64;
                told.read(&all, true, last);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                told.broken |= self.seen.contains_key(&who);
            }
            Err(_) => told.broken = true,
        }
        told
    }

    /// 作り直す。呼ぶ前に、読み終える。`keep` なら、前のものを、名前を替えて残す
    fn renew(&mut self, who: ThreadId, value: &AiValue, keep: bool) -> io::Result<()> {
        let folder = self.folder(who);
        fs::create_dir_all(&folder)?;
        let (now, new) = (folder.join(NOW), folder.join(NEW));
        let head = format!("{}\n", json!({ "ai": value }));
        fs::write(&new, &head)?;
        #[cfg(test)]
        crate::stop::at("value_file:new");
        for (old, _) in self.olds(who)? {
            remove(&old)?;
        }
        let mut before = 0;
        if keep {
            let upto = self.seen.get(&who).map_or(0, |seen| seen.now);
            let old = folder.join(format!("ai-{upto}.jsonl"));
            match fs::rename(&now, &old) {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
                Err(_) => {}
                Ok(()) => before = upto,
            }
        }
        // ここで一瞬、ファイルがない。書く側は、制限のあるものを返さない
        #[cfg(test)]
        crate::stop::at("value_file:moved");
        fs::rename(&new, &now)?;
        let size = head.len() as u64;
        let seen = Seen {
            now: size,
            all: size + before,
            partial: false,
        };
        self.seen.insert(who, seen);
        Ok(())
    }

    /// 一度の書き込みで足す。分けると、同時に書いたほかの行と混ざる
    fn append(&self, who: ThreadId, all: &BTreeMap<String, AiValue>) -> io::Result<()> {
        if all.is_empty() {
            return Ok(());
        }
        let lines = all
            .iter()
            .map(|(own, ai)| format!("{}\n", json!({ "ref": own, "ai": ai })));
        let lines: String = lines.collect();
        let path = self.folder(who).join(NOW);
        let size = File::options()
            .append(true)
            .open(path)?
            .write(lines.as_bytes())?;
        match size == lines.len() {
            true => Ok(()),
            false => Err(ErrorKind::WriteZero.into()),
        }
    }

    /// 発端を書き換える。書いている途中は見せない。応答したTurnがなければ、消す。古いTurnを指すより、読めない方がよい
    fn point(&self, who: ThreadId, turn: Option<i64>) -> io::Result<()> {
        let source = self.folder(who).join(SOURCE);
        let Some(turn) = turn else {
            return remove(&source);
        };
        let new = source.with_extension("new");
        let done = fs::write(&new, notes::turn_ref(&id(who.0), turn))
            .and_then(|()| fs::rename(&new, &source));
        if done.is_err() {
            let _ = remove(&source);
        }
        done
    }

    /// 消す。消し切れなくても、次に読むときに、同じ行は足さない
    fn clear(&mut self, who: ThreadId) {
        self.seen.remove(&who);
        let folder = self.folder(who);
        let olds = self.olds(who).unwrap_or_default().into_iter();
        let all = olds.map(|(path, _)| path);
        for path in all.chain([NEW, SOURCE, NOW].map(|name| folder.join(name))) {
            let _ = remove(&path);
        }
        // ほかのファイルがあれば、残る
        let _ = fs::remove_dir(folder);
    }
}

/// 控えから戻した後に、すべて消す。戻す前のTurnで読んだものを、別のTurnに付けないため
pub(crate) fn clear_value_files(root: &DataRoot) {
    let mut files = ValueFiles::new(root);
    for who in files.all().unwrap_or_default() {
        files.clear(who);
    }
}

/// 最後に応答したTurnに、もう付いているもの。渡したもの、開いたもの、届いた依頼と返信、WMHとKBPの知らせ、
/// 送らない場所
fn known(conn: &Connection, me: &str, turn: i64) -> Result<BTreeMap<String, AiValue>, TurnError> {
    let mut all = BTreeMap::new();
    let sql = "SELECT ref, enforced_ai FROM given_items
                   WHERE thread_id = ?1 AND turn = ?2 AND how <> 'omitted' AND ref NOT NULL AND enforced_ai NOT NULL
               UNION ALL SELECT origin_ref, enforced_ai FROM turn_inputs
                   WHERE thread_id = ?1 AND turn = ?2 AND withdrawn_at IS NULL
                   AND origin_ref NOT NULL AND enforced_ai NOT NULL";
    let mut find = conn.prepare_cached(sql)?;
    let mut rows = find.query(params![me, turn])?;
    while let Some(row) = rows.next()? {
        let ai: String = row.get(1)?;
        let ai = ai.parse().unwrap_or_else(|_| AiValue::closed());
        add(&mut all, row.get(0)?, ai);
    }
    let sql = "SELECT message_id FROM turn_inputs WHERE thread_id = ?1 AND turn = ?2
               AND withdrawn_at IS NULL AND kind IN ('request', 'question', 'reply', 'notice')";
    let mut find = conn.prepare_cached(sql)?;
    let mut rows = find.query(params![me, turn])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let ai = from_rules(&values::letter(conn, &id, me)?);
        add(&mut all, format!("acz:message/{id}"), ai);
    }
    // 開いた送らない場所。ファイルでは、このTurnの値として足す（[`Writer::tell_value`]）
    if let Some(ai) = guarded::value_of(conn, me, turn)? {
        add(&mut all, notes::turn_ref(me, turn), ai);
    }
    Ok(all)
}

/// 今のプロバイダのほかには、送れない値
fn only_here(conn: &Connection, me: &str, turn: i64) -> Result<AiValue, TurnError> {
    let sql = "SELECT ifnull(s.provider, h.provider) FROM turns AS t JOIN threads AS h ON h.id = t.thread_id
               LEFT JOIN sessions AS s ON s.id = t.session_id WHERE t.thread_id = ?1 AND t.number = ?2";
    let provider: Option<String> = conn.query_row(sql, params![me, turn], |row| row.get(0))?;
    let except = provider.map(|provider| (provider, Access::Allow));
    Ok(AiValue::new(Access::Deny, except).unwrap_or_else(|_| AiValue::closed()))
}

/// 今までに読んだものを、最後に応答したTurnに付ける。値も、同じ保存で厳しくなる。
///
/// `last` は、もう書き足されないはずの時（応答の終わり、中断、起動し直し）
pub(super) fn take_in(tx: &mut WriteTx<'_>, who: ThreadId, last: bool) -> Result<(), TurnError> {
    if tx.value_files.is_read(who, last) {
        return Ok(());
    }
    let told = tx.value_files.read(who, last);
    keep(tx, who, told)
}

fn keep(tx: &mut WriteTx<'_>, who: ThreadId, told: Told) -> Result<(), TurnError> {
    let me = id(who.0);
    if told.opened.is_empty() && !told.broken {
        return Ok(());
    }
    // 応答したことがなければ、読んだものもない
    let Some(turn) = notes::last_answered(tx.conn(), &me)? else {
        return Ok(());
    };
    // 残りの見直しがある間は、自分のTurnの値が、まだ緩いことがある
    if told.opened.keys().any(|one| one.starts_with("acz:")) {
        tx.follow_all()?;
    }
    let known = known(tx.conn(), &me, turn)?;
    let now = time::read(&tx.now())?;
    let mut given = vec![];
    let mut opened = vec![];
    for (reference, ai) in told.opened {
        match values::read_of_own(tx.conn(), &me, &reference)? {
            Some(read) => {
                let ai = denied_by_both(&ai, &from_rules(&read));
                opened.extend(by_turn(tx.conn(), &me, turn, reference, ai)?);
            }
            None => opened.push((reference, ai)),
        }
    }
    for (reference, ai) in opened {
        if known
            .get(&reference)
            .is_some_and(|known| to_rules(&known.strictest(&ai)) == to_rules(known))
        {
            continue;
        }
        // 相手の側で後から変わった分を見分けるために、相手から読んだ値も残す
        let of_other = !reference.starts_with("acz:");
        given.push(GivenItem {
            value: Checked {
                source: of_other.then(|| (ai.clone(), now)),
                enforced: Some(ai),
            },
            reference: Some(reference),
            ..GivenItem::new(How::Opened)
        });
    }
    if told.broken && !is_marked(tx.conn(), &me, turn)? {
        let text = "会話の値のファイルを読めないので、何を開いたか分からない";
        let mut item = GivenItem::from_acz(text.into());
        (item.how, item.section) = (How::Opened, Some(UNREAD.into()));
        item.value.enforced = Some(only_here(tx.conn(), &me, turn)?);
        given.push(item);
        let notice = Notice {
            kind: "value_file_unread".into(),
            thread: Some(who),
            body: json!({ "turn": turn }),
            once: Some(format!("value_file_unread:{me}/{turn}")),
        };
        with::notify(tx, &notice)?;
    }
    if given.is_empty() {
        return Ok(());
    }
    let records = Records {
        given,
        ..Records::default()
    };
    with::records(tx, who, TurnNo(turn.cast_unsigned()), &records)?;
    Ok(())
}

/// どちらも送れないとするプロバイダだけに、送れない値。
///
/// 自分の会話を読むと、返された値には、会話自身の値も入っている。それを読んだものの値として残すと、利用者が会話の値を
/// 緩めても戻らない。読んだTurnの値にもあるものだけを残す。抜いたTurnを読んだ分は、残る
fn denied_by_both(told: &AiValue, read: &AiValue) -> AiValue {
    denied_where(told, read, Access::Deny)
}

/// `told` が送れないとし、`found` は送れるとするプロバイダだけに、送れない値
fn denied_only(told: &AiValue, found: &AiValue) -> AiValue {
    denied_where(told, found, Access::Allow)
}

fn denied_where(told: &AiValue, read: &AiValue, is: Access) -> AiValue {
    let both = |a, b| match a == Access::Deny && b == is {
        true => Access::Deny,
        false => Access::Allow,
    };
    let names = told.except().chain(read.except()).map(|(name, _)| name);
    let except: BTreeMap<_, _> = names
        .map(|name| (name.to_owned(), both(told.of(name), read.of(name))))
        .collect();
    let all = both(told.all(), read.all());
    let except = except.into_iter().filter(|(_, access)| *access != all);
    AiValue::new(all, except).unwrap_or_else(|_| AiValue::closed())
}

/// 番号のない、自分の会話の参照（題や様子を読んだ）を、「送れない」の元になったTurnごとの行に分ける。`now` は、読んで
/// いるTurn。どのTurnから来たかが残らないと、利用者がそのTurnを許しても、外れない。
///
/// どのTurnにもない「送れない」（待っている入力など）は、番号のない行に残す。
fn by_turn(
    conn: &Connection,
    me: &str,
    now: i64,
    reference: String,
    told: AiValue,
) -> Result<Vec<(String, AiValue)>, TurnError> {
    if reference.strip_prefix("acz:thread/") != Some(me) {
        return Ok(vec![(reference, told)]);
    }
    let sql = "SELECT number, ai FROM turns
               WHERE thread_id = ?1 AND number <> ?2 AND answer_order IS NOT NULL ORDER BY number";
    let all: Vec<(i64, Option<String>)> = rows(conn, sql, params![me, now], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    let mut parts: Vec<(i64, i64, AiValue)> = vec![];
    let mut found = AiValue::open();
    for (no, ai) in all {
        let ai = ai.and_then(|ai| ai.parse().ok());
        let ai = denied_by_both(&told, &ai.unwrap_or_else(AiValue::closed));
        if !ai.denies() {
            continue;
        }
        found = found.strictest(&ai);
        match parts.last_mut() {
            Some((first, last, sum)) if *last + 1 == no && no - *first < WIDEST => {
                (*last, *sum) = (no, sum.strictest(&ai));
            }
            _ => parts.push((no, no, ai)),
        }
    }
    let mut split: Vec<(String, AiValue)> = parts
        .into_iter()
        .map(|(first, last, ai)| match first == last {
            true => (notes::turn_ref(me, first), ai),
            false => (format!("{}-{last}", notes::turn_ref(me, first)), ai),
        })
        .collect();
    split.push((reference, denied_only(&told, &found)));
    Ok(split)
}

fn is_marked(conn: &Connection, me: &str, turn: i64) -> Result<bool, TurnError> {
    let sql = "SELECT 1 FROM given_items WHERE thread_id = ?1 AND turn = ?2 AND section = ?3";
    Ok(conn
        .prepare_cached(sql)?
        .exists(params![me, turn, UNREAD])?)
}

/// 起動し直したときに、残っているものをすべて読む
pub(super) fn take_in_all(tx: &mut WriteTx<'_>) -> Result<(), TurnError> {
    for who in tx.value_files.all().map_err(StoreError::from)? {
        take_in(tx, who, true)?;
    }
    Ok(())
}

/// 会話の今の値。会話に入っているTurnの値を合わせる
fn value_now(
    conn: &Connection,
    me: &str,
    left_out: Option<&TurnSet>,
) -> Result<AiValue, TurnError> {
    let sql = "SELECT ai FROM threads WHERE id = ?1";
    let own: Option<AiValue> = conn
        .query_row(sql, [me], |row| row.get(0))
        .optional()?
        .and_then(|own: String| own.parse().ok());
    let (all, chosen) = handover::answered(conn, me)?;
    let inside: TurnSet = all.into_iter().collect();
    let inside = inside.minus(left_out.unwrap_or(&chosen));
    let mut parts = values::turns(conn, me, &inside)?;
    parts.push(to_rules(&own.unwrap_or_else(AiValue::closed)));
    Ok(from_rules(&combine(&parts)))
}

impl Writer {
    /// エージェントが開いたものを、ファイルから読んで残す。**応答の出力を保存する前に、必ず呼ぶ。** `last` は、応答か
    /// CLIが終わったとき。変わっていなければ、何もしない
    pub fn take_in(&mut self, who: ThreadId, last: bool) -> Result<(), TurnError> {
        if self.value_files.is_read(who, last) {
            return Ok(());
        }
        let all = self.value_files.size(who);
        let told = self.value_files.read(who, last);
        // 大きさは、読む前のもの。間に足された分は、次に読む。二度読んでも、二度は足さない
        let seen = Seen {
            now: told.now,
            all: all.unwrap_or(0),
            partial: told.partial,
        };
        self.change(|tx| keep(tx, who, told))?;
        self.value_files.seen.insert(who, seen);
        Ok(())
    }

    /// 読み終えてから、作り直す（ACZ-40）。Turnが替わる前後で呼ぶ。`left_out` は、会話から抜くTurn。書かなければ、今
    /// 抜いてあるもの。内側の誤りは、ファイルを作れなかったわけ
    pub fn begin_values(
        &mut self,
        who: ThreadId,
        left_out: Option<&TurnSet>,
    ) -> Result<io::Result<()>, TurnError> {
        self.renew_values(who, left_out, true)
    }

    fn renew_values(
        &mut self,
        who: ThreadId,
        left_out: Option<&TurnSet>,
        keep: bool,
    ) -> Result<io::Result<()>, TurnError> {
        self.take_in(who, true)?;
        let value = value_now(&self.conn, &id(who.0), left_out)?;
        Ok(self.value_files.renew(who, &value, keep))
    }

    /// 発端のファイルを、最後に応答したTurnに替え、そのTurnに渡したものを、エージェントが開いたものと同じ形で値のファイル
    /// に足す。送ると保存した後、書く前に呼ぶ
    pub fn tell_given(&mut self, who: ThreadId) -> Result<io::Result<()>, TurnError> {
        let me = id(who.0);
        let turn = notes::last_answered(&self.conn, &me)?;
        if let Err(why) = self.value_files.point(who, turn) {
            return Ok(Err(why));
        }
        let Some(turn) = turn else {
            return Ok(Ok(()));
        };
        let known = known(&self.conn, &me, turn)?;
        Ok(self.value_files.append(who, &known))
    }

    /// `turn` の値が `ai` まで厳しくなることを、値のファイルに足す
    pub(super) fn tell_value(&self, who: ThreadId, turn: i64, ai: AiValue) -> io::Result<()> {
        let own = notes::turn_ref(&id(who.0), turn);
        self.value_files.append(who, &BTreeMap::from([(own, ai)]))
    }

    /// CLIが終わった。残りを読んで、ファイルを消す
    pub fn end_values(&mut self, who: ThreadId) -> Result<(), TurnError> {
        self.take_in(who, true)?;
        self.value_files.clear(who);
        Ok(())
    }

    /// 起動し直した後、読み終えたものを消す。止められなかったプロセスのある会話の分は、残す
    pub(super) fn clear_read_values(&mut self) -> Result<(), TurnError> {
        for who in self.value_files.all().map_err(StoreError::from)? {
            let sql = "SELECT 1 FROM sessions WHERE thread_id = ?1 AND pid NOT NULL";
            if !self.conn.prepare_cached(sql)?.exists([id(who.0)])? {
                self.value_files.clear(who);
            }
        }
        Ok(())
    }

    /// 秘密を消す前に、残りを読んで、会話の値だけのファイルにする。参照に入っている文字列を残さず、後から読み直して、
    /// DBに戻さないため
    pub(crate) fn empty_values(&mut self) -> Result<(), TurnError> {
        for who in self.value_files.all().map_err(StoreError::from)? {
            let renewed = self.renew_values(who, None, false)?;
            renewed.map_err(StoreError::from)?;
        }
        Ok(())
    }
}
