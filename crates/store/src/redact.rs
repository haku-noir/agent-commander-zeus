//! 会話を残したまま、書いてしまった秘密を消す（docs/DETAIL.md 11章「秘密を消す」、ACZ-46）。
//!
//! 段は八つ。どの段も「探して、あれば消す」なので、どこで落ちても、初めからもう一度行えば終わる。
//!
//! 1. 探す（[`Redactor::look`]）。何も変えない。使えない控えがあれば、承知の上かを確かめる。
//! 2. 途中の印 `sky/erasing.json` を置く。
//! 3. 消した後の大きな結果と添付を、別の名前で置く。
//! 4. DBを、一つの確定で変える（[`Writer::erase`]）。印（`backup/marks.jsonl`）も、この確定で書く。
//! 5. DBを詰め直し、WALを空にする。4と5の間だけ、会話を止める。
//! 6. 控えを一つずつ、消した中身で置き直す（[`Erasing::finish`]）。
//! 7. どこからも指されなくなった、古い結果のファイルを消す。
//! 8. `sky/` の全ファイルを確かめ、残っていなければ、途中の印を外す。
//!
//! 文字列は、どこにも残さない。続きを行うときは、もう一度渡してもらう。照合値も残さないのは、短い文字列が、
//! 照合値から当てられるため。続きで渡された文字列が前と同じかは、まだ直していない所の、当たった位置で確かめる。
//! 確かめられず、どこかで見つかれば、同じ操作IDでは何も消さない。
//!
//! 返すものにも、誤りの文にも、文字列と、その前後の文は入れない。

mod copies;
mod elsewhere;
mod files;
mod needle;
mod pending;
mod table;
mod told;
mod workspace;

pub(crate) use table::within;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::json;

use crate::attachments::owner;
use crate::backup::{BackupFault, BackupInfo, BrokenDb, Files, Plain, broken_dbs, open_plain};
use crate::db::{Writer, connect_to_read, forms};
use crate::export::{self, ExportPlace};
use crate::ledger::change_marks;
use crate::marks::{Mark, Redaction, note_erasure, note_path, note_redaction};
use crate::requests::{record, recorded};
use crate::results::{ResultStore, Sweeping};
use crate::sealed::UNFINISHED;
use crate::{Item, Operation, StoreError, TurnError, Ulid};

pub use elsewhere::{ErasingSide, Erasures, Everywhere, SideState};
pub use files::{Left, OtherAttachment};
pub use needle::{Secrets, TooPlain};
pub use pending::{Pending, pending_erasures};
pub(crate) use pending::{
    finish_on_open, mark_attachments, settle_attachments, try_to_empty_wal, unfinished,
};
pub use table::{Effect, Guard, Place};
pub use told::{Beyond, BeyondKind, Field, Spot, Told};
pub use workspace::Workspaces;

use files::{
    Check, Walk, can_look_at_bytes, in_file, in_use, is_db, look_at_attachments, look_at_results,
    lost, not_known, proof,
};
pub(crate) use pending::GONE;
use pending::{
    Entry, Packed, Stage, compact, keep_told, set, settle_rowless, stored, wait_to_empty_wal,
};
use table::{Finder, Paper, Swaps, Wide};

#[derive(Debug, thiserror::Error)]
pub enum RedactError {
    /// 使えない控えか、壊れて移したDBがあり、その中は調べられない
    #[error("調べられない控えか、壊れて移したDBがあるので、消し切れない。承知の上なら続けられる")]
    Unreachable {
        unusable: Vec<Unusable>,
        broken: Vec<BrokenDb>,
    },
    /// 短い文字列なのに、件数を渡していないか、渡した件数が、今の件数と違う
    #[error("消す前に、件数を確かめる。今は{0}件に当たる")]
    Many(u64),
    /// 同じ操作IDで始めた消去があり、前と同じ文字列かを確かめられないのに、どこかで見つかる
    #[error(
        "この操作IDの消去は、前に始めてある。渡された文字列が、違うものか、後から書かれたものかもしれないので、何も消さない。消すなら、新しい操作IDで行う。止まった消去を終えるなら、その続きとして行う"
    )]
    SentAgain {
        /// 前の消去は終わっている。偽なら、途中で止まっている
        ended: bool,
    },
    #[error("前に消し始めた文字列と違う。前と同じ文字列を渡すか、前の続きをやめる")]
    NotTheSame,
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<rusqlite::Error> for RedactError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.into())
    }
}

impl RedactError {
    /// 製品間の約束の、断る記号
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unreachable { .. } | Self::Many(_) | Self::NotTheSame => "blocked",
            Self::SentAgain { .. } => "op_mismatch",
            Self::Store(error) => error.code(),
        }
    }
}

/// 消したいこと
pub struct Wish {
    pub op: Ulid,
    pub secrets: Secrets,
    pub reason: Option<String>,
    /// 消した人の参照
    /// 消す人の担当。利用者の担当が決まっていなければ、`None` にできる
    pub by: Option<String>,
    /// 途中で止まった、前の操作の続きなら、その番号。続きにしないと、前の途中の印は残る
    pub continues: Option<Ulid>,
    /// 使えない控えと、壊れて移したDBに残ることを承知した
    pub accept_unreachable: bool,
    /// 利用者に示した件数（[`Look::total`]）。短い文字列では必ず要る。長くても、渡せば確かめる
    pub shown: Option<u64>,
    /// 中を調べられない添付のうち、消すと選んだもの
    pub attachments: Vec<Ulid>,
}

impl std::fmt::Debug for Wish {
    /// 理由には、消す文字列が書かれていることがあるので、出さない
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wish")
            .field("op", &self.op)
            .field("secrets", &self.secrets)
            .field("reason", &self.reason.as_ref().map(|_| "（出さない）"))
            .field("by", &self.by)
            .field("continues", &self.continues)
            .field("accept_unreachable", &self.accept_unreachable)
            .field("shown", &self.shown)
            .field("attachments", &self.attachments)
            .finish()
    }
}

/// 使えない控え
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unusable {
    pub id: String,
    #[serde(skip)]
    pub fault: BackupFault,
    /// 消すと、後で直してもこの控えから欠ける、大きなツールの結果の数。記録を読めなければ `None`
    pub lost_results: Option<u64>,
}

/// 探した結果。利用者に示して、消すかを決めてもらう
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Look {
    pub places: Vec<Place>,
    /// 文字列の入っている控えと、その数
    pub backups: Vec<(String, u64)>,
    /// `places` の件数の合計。控えの中の分は含めない。短い文字列を消すとき、`Wish::shown` に渡す
    pub total: u64,
    /// 見つかった会話を渡したプロバイダ。プロバイダの側に残る分は、ここからは消えない
    pub sent: Vec<Sent>,
    /// 消すと変わる守り
    pub guards: Vec<Guard>,
    pub unusable: Vec<Unusable>,
    pub broken: Vec<BrokenDb>,
    pub other_attachments: Vec<OtherAttachment>,
    /// DBと控えの列のほかで見つかった所。エージェントの一時ファイルや、書き込みの記録（WAL）など
    pub elsewhere: Vec<Left>,
    /// 終わりまで読めないファイル
    pub unread: Vec<String>,
    pub searched: Searched,
    /// ACZの決めた言葉、番号、JSONの項目の名前と重なる列。消さない
    pub fixed: Vec<(String, u64)>,
    /// 短いので、件数を見てから選んでもらう
    pub short: bool,
    /// 前に書き出した場所。ACZの外にあるので、ここからは消えない
    pub exports: Vec<ExportPlace>,
    /// 作業フォルダのファイル。見つかった会話のTurnで変わったものだけを調べる
    pub files: Vec<Beyond>,
    pub workspaces: Workspaces,
}

/// 会話を渡したプロバイダと、最後に送った時刻
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Sent {
    pub provider: String,
    pub at: String,
}

fn sent_by<'a>(
    conn: &Connection,
    threads: impl IntoIterator<Item = &'a String>,
) -> Result<Vec<Sent>, StoreError> {
    let threads = json!(threads.into_iter().collect::<Vec<_>>()).to_string();
    let sql = "SELECT s.provider, max(t.sent_at) FROM turns AS t JOIN sessions AS s ON s.id = t.session_id
               WHERE t.sent_at IS NOT NULL AND t.thread_id IN (SELECT value FROM json_each(?1))
               GROUP BY s.provider ORDER BY s.provider";
    let mut read = conn.prepare(sql)?;
    let all = read.query_map([threads], |row| {
        let (provider, at) = (row.get(0)?, row.get(1)?);
        Ok(Sent { provider, at })
    })?;
    Ok(all.collect::<Result<_, _>>()?)
}

/// どう探したか
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Searched {
    /// ファイルのバイト列でも確かめたか。番号や決まった言葉と重なる文字列では、列ごとにだけ確かめる
    pub raw_checked: bool,
    /// 渡された文字列の、終わりの改行を取り除いた
    pub trimmed: bool,
    /// つないでいる。その製品の中は、調べも消しもしていない
    pub wmh: bool,
    pub kbp: bool,
}

/// 消した結果
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Erased {
    pub op: String,
    /// 同じ操作IDで、前の回にDBから消してあった分。`places` には、その後に見つかったものだけが入る
    pub before: Option<Past>,
    pub places: Vec<Place>,
    /// 変わった守り
    pub guards: Vec<Guard>,
    /// 中を直した控えの数
    pub backups: u64,
    pub unusable: Vec<Unusable>,
    pub broken: Vec<BrokenDb>,
    /// 消した後に、まだあった所。残っているものと、また書かれたものがある
    pub left: Vec<Left>,
    /// 確かめられなかったファイル
    pub unread: Vec<String>,
    pub searched: Searched,
    pub other_attachments: Vec<OtherAttachment>,
    /// ACZの決めた言葉、番号、項目の名前と重なる列。消していない
    pub fixed: Vec<(String, u64)>,
    /// 前の続きとして行ったが、同じ文字列かは確かめられなかった。もうどこにもなかったため
    pub unsure: bool,
    /// 前に書き出した場所。ACZの外にあるので、ここからは消えていない。利用者が自分で消す
    pub exports: Vec<ExportPlace>,
    /// 消した会話を渡したプロバイダ。プロバイダの側に残る分は、ここからは消えていない
    pub sent: Vec<Sent>,
    pub workspaces: Workspaces,
    /// ほかの製品に返す形。同じ操作IDの前の回の分も合わせてある
    pub told: Told,
    /// まだ消し切れていない所がある
    pub pending: bool,
}

fn masked(mut all: Vec<ExportPlace>, secrets: &Secrets) -> Vec<ExportPlace> {
    for one in &mut all {
        one.place = secrets.masked(&one.place);
    }
    all
}

/// 一つの控えの中
struct InBackup {
    info: BackupInfo,
    count: u64,
    /// 列にはないが、ファイルのバイト列に残っている
    raw: bool,
    /// 文字列か、消す照合値がある
    needs: bool,
    /// 当たった所の並びの照合値。DBの列に当たっていなければ `None`
    proof: Option<String>,
    /// 中の行が指している添付
    papers: BTreeSet<String>,
}

impl InBackup {
    /// 文字列が入っている
    fn has_it(&self) -> bool {
        self.count > 0 || self.raw
    }
}

/// 探した結果の、中で使う分
struct Survey {
    look: Look,
    /// 今のDBの列で当たった数と、当たった所ごとの照合値
    in_data: (u64, Vec<String>),
    swaps: Swaps,
    papers: BTreeMap<String, Paper>,
    backups: Vec<InBackup>,
    /// 見つかった会話
    threads: BTreeSet<String>,
}

/// 探す口。`Writer` とは別に持てるので、探している間も会話を続けられる。残っている間は、鍵を放さない
#[derive(Clone)]
pub struct Redactor(ResultStore);

impl Redactor {
    /// 消す前に示すものを集める。何も変えない（`--dry-run`）
    pub fn look(&self, secrets: &Secrets) -> Result<Look, StoreError> {
        // 掃除に消されないように、控えを作るときと同じ印を立てる
        let _working = self.0.start_working()?;
        let mut survey = self.survey(secrets, &[], &[])?;
        survey.look_at_files(&connect_to_read(&self.0.root().db())?, secrets)?;
        Ok(survey.look)
    }

    fn survey(
        &self,
        secrets: &Secrets,
        chosen: &[Ulid],
        known: &[String],
    ) -> Result<Survey, StoreError> {
        let root = self.0.root();
        let mut swaps = Swaps::default();
        let mut unread = look_at_results(&self.0, secrets, &mut swaps, self.0.all()?, false)?;
        let conn = connect_to_read(&root.db())?;
        conn.execute_batch("BEGIN")?;
        let (papers, other_attachments) =
            look_at_attachments(root, &conn, secrets, chosen, known, false)?;
        let finder = Finder::new(secrets, &swaps, &papers);
        let found = finder.scan(&conn)?;
        let mut places = found.places();
        let in_data = places.iter().map(|place| place.count).sum();
        let in_data = (in_data, finder.proofs(&conn, &found)?);
        // 書き出した場所の名前にも、入っていることがある
        let exports = export::places(root)?;
        let named = exports.iter().map(|one| secrets.count(&one.place, false));
        let named = named.sum();
        let mut outside = |table: &str, column: &str, row: &str, count| {
            if count > 0 {
                places.push(Place {
                    reference: None,
                    table: table.into(),
                    column: column.into(),
                    field: Field::of(table, column, None),
                    row: row.into(),
                    count,
                });
            }
        };
        outside("exports", "place", "", named);
        // 控えの後の印に書いた、広げた「送らない場所」
        let mut marked = 0;
        change_marks(root, self.0.marks_lock(), |mark| {
            marked += u64::from(wide_of(mark).is_some_and(|wide| finder.in_mark(&wide)));
            false
        })?;
        outside("marks", "path", "", marked);
        // 前の控えから戻して、行だけがなくなった添付
        for (id, paper) in papers.iter().filter(|(_, paper)| !paper.in_row) {
            outside("attachments", "content", id, paper.count);
        }

        let raw = can_look_at_bytes(&conn, &finder)?;
        let walk = Walk {
            store: &self.0,
            secrets,
            at: "",
            raw,
        };
        let (in_db, named, marked) = (!found.is_empty(), named > 0, marked);
        let (elsewhere, more) = walk.run(|inside| {
            let paper = inside.strip_prefix("attachments/");
            let paper = paper.and_then(owner);
            let paper = paper.and_then(|id| papers.get(&id.to_string()));
            // 列で見つかったもの、別に広げて見るもの、使えないと示すもの
            (in_db && is_db(inside))
                || (named && inside == "exports.json")
                || (marked > 0 && inside == "backup/marks.jsonl")
                || paper.is_some_and(|paper| paper.count > 0)
                || (inside.starts_with("backup/") && inside.ends_with(".gz"))
                || inside.starts_with("broken-")
        })?;
        unread.extend(more);

        let files = Files::new(root);
        let (mut backups, mut unusable) = (vec![], vec![]);
        for one in files.list()? {
            let fault = match files.check(one.id)? {
                Ok(info) => match self.in_backup(&files, info, &finder, raw)? {
                    Ok(inside) => {
                        backups.push(inside);
                        continue;
                    }
                    Err(fault) => fault,
                },
                Err(fault) => fault,
            };
            let record = files.record(one.id)?;
            unusable.push(Unusable {
                id: one.id.to_string(),
                fault,
                lost_results: record.map(|info| lost(&info.results, &swaps)),
            });
        }
        let in_backups = backups.iter().filter(|one| one.count > 0);
        let in_backups: Vec<_> = in_backups
            .map(|one| (one.info.id.clone(), one.count))
            .collect();
        let threads: BTreeSet<String> = found.threads(&conn)?.into_keys().collect();
        let all = crate::turns::linked(&conn).map_err(|why| match why {
            crate::TurnError::Store(why) => why,
            _ => StoreError::Damaged,
        })?;
        let linked = |name: &str| all.iter().any(|one| one == name);
        let look = Look {
            total: places.iter().map(|place| place.count).sum(),
            sent: sent_by(&conn, &threads)?,
            guards: finder.guards(&conn, &found)?,
            fixed: finder.fixed(&conn)?,
            places,
            backups: in_backups,
            unusable,
            broken: broken_dbs(root)?,
            other_attachments,
            elsewhere,
            unread,
            searched: Searched {
                raw_checked: raw,
                trimmed: secrets.trimmed(),
                wmh: linked("wmh"),
                kbp: linked("kbp"),
            },
            short: secrets.short(),
            exports: masked(exports, secrets),
            files: vec![],
            workspaces: Workspaces::default(),
        };
        Ok(Survey {
            look,
            in_data,
            swaps,
            papers,
            backups,
            threads,
        })
    }

    fn in_backup(
        &self,
        files: &Files,
        info: BackupInfo,
        finder: &Finder<'_>,
        raw: bool,
    ) -> Result<Result<InBackup, BackupFault>, StoreError> {
        if info.form > forms().len() as u32 {
            return Ok(Err(BackupFault::NotOpen));
        }
        let folder = self.0.root().backup();
        let plain: PathBuf = folder.join(format!("{}.look.{UNFINISHED}", info.id));
        let plain = Plain(plain);
        match files.unpack(&info, &plain.0) {
            Err(StoreError::BackupUnusable(fault)) => return Ok(Err(fault)),
            done => done?,
        }
        let conn = open_plain(&plain.0)?;
        let found = finder.scan(&conn)?;
        let proofs = finder.proofs(&conn, &found)?;
        let proof = (!proofs.is_empty()).then(|| proof(&proofs)).transpose()?;
        let sql = "SELECT 1 FROM requests WHERE digest IS NOT NULL";
        let digests = conn.prepare(sql)?.exists([])?;
        let papers = {
            let mut read = conn.prepare("SELECT id FROM attachments")?;
            let all = read.query_map([], |row| row.get(0))?;
            all.collect::<Result<_, _>>()?
        };
        drop(conn);
        let raw = raw && in_file(&plain.0, &finder.secrets.raw_forms(), false)?;
        Ok(Ok(InBackup {
            info,
            count: found.places().iter().map(|place| place.count).sum(),
            raw,
            needs: !found.is_empty() || digests || raw,
            proof,
            papers,
        }))
    }

    /// 探し直して、消す用意をする。
    /// ここから [`Erasing::finish`] が終わるまで、新しい控えは作れない。会話は続けられる
    pub fn prepare(&self, wish: Wish) -> Result<Ready, RedactError> {
        let sweeping = self.0.start_sweeping()?;
        let root = self.0.root();
        let known = pending::read(root)?;
        let op = wish.op.to_string();
        let past = past(&connect_to_read(&root.db())?, &wish)?;
        let stored_before = past.is_some();
        let past = past.filter(|_| !known.iter().any(|entry| entry.op == op || entry.by == op));
        // 前に書き換えた文字列が、WALだけに残っていることがある
        let emptied = wait_to_empty_wal(root)?;
        let before = wish.continues.unwrap_or(wish.op).to_string();
        let before = known
            .into_iter()
            .find(|entry| entry.op == before || entry.by == before);
        let papers = before
            .as_ref()
            .map_or(vec![], |before| before.papers.clone());
        let mut survey = self.survey(&wish.secrets, &wish.attachments, &papers)?;
        let look = &survey.look;
        // 終わった消去の送り直し。後から書いた文章を消さないために、何も変えない（製品間の約束の3章）
        match past {
            Some((past, ended)) if ended != Ended::No => {
                return match (survey.anywhere(), ended) {
                    (true, _) => Err(RedactError::SentAgain { ended: true }),
                    (false, Ended::Nothing) => Ok(Ready::Nothing(Unfound {
                        searched: look.searched,
                        wish: None,
                    })),
                    (false, _) => Ok(Ready::Before(past)),
                };
            }
            _ => {}
        }
        let unreachable = !look.unusable.is_empty() || !look.broken.is_empty();
        if unreachable && !wish.accept_unreachable {
            return Err(RedactError::Unreachable {
                unusable: look.unusable.clone(),
                broken: look.broken.clone(),
            });
        }
        let same = match &before {
            Some(before) => self.the_same(before, &survey)?,
            None if stored_before => Same::Unsure,
            None => Same::Yes,
        };
        if same == Same::No && wish.continues.is_some() {
            return Err(RedactError::NotTheSame);
        }
        if same == Same::No || (stored_before && same == Same::Unsure && survey.anywhere()) {
            return Err(RedactError::SentAgain { ended: false });
        }
        // 全部のファイルを確かめて、何もないときだけ、ないと答える。中を調べられない添付を消すと
        // 選んだだけのときも続ける
        let nothing = emptied && !survey.anywhere() && look.unread.is_empty();
        // DBからは消してあって、終わったと書いていなければ、確かめ終えるまで行う
        if before.is_none() && !stored_before && nothing {
            let (searched, wish) = (look.searched, Some(wish));
            return Ok(Ready::Nothing(Unfound { searched, wish }));
        }

        // 前は使えなかった控えが、直っている。同じ文字列か確かめられず、そこにもなければ、前の文字列が残っている
        // かもしれないので、待つものに残す
        let doubtful = before.iter().filter(|_| same != Same::Yes);
        let doubtful = doubtful.flat_map(|before| before.unusable.iter().cloned());
        let doubtful = doubtful.filter(|id| {
            let mut all = survey.backups.iter();
            all.any(|one| one.info.id == *id && one.count == 0 && !one.raw)
        });
        let mut unusable: Vec<String> = doubtful.collect();
        unusable.extend(look.unusable.iter().map(|one| one.id.clone()));

        let conn = connect_to_read(&root.db())?;
        let with_it = survey.backups.iter().filter(|one| one.count > 0);
        // 前の回でDBを確定してあり、詰め直しがまだなら、落ちてもそれを忘れない
        let committed = before
            .as_ref()
            .is_some_and(|before| before.stage >= Stage::Stored);
        // 前に確かめて、DBから消してあれば、残りを終えるだけ
        let done = look.total == 0 && (committed || stored_before);
        if !done && !counted(&wish, look, look.total) {
            return Err(RedactError::Many(look.total));
        }
        // 同じ文字列か確かめられなければ、前の操作の分まで済ませたとは、控えに書かない
        let mut ops = before
            .as_ref()
            .filter(|_| same == Same::Yes)
            .map_or(vec![], |before| before.ops.clone());
        // 前に確定してあれば、この回の分には、確定するときに別の番号を付ける。前の番号のままだと、前の分だけを
        // 直した控えに、この回の分も済んだように見える
        if !stored_before && !ops.contains(&op) {
            ops.push(op.clone());
        }
        let hit = survey.papers.iter().filter(|(_, paper)| paper.count > 0);
        let mut papers: BTreeSet<String> = papers.into_iter().collect();
        papers.extend(hit.map(|(id, _)| id.clone()));
        let mut entry = Entry {
            op: before.map_or_else(|| wish.op.to_string(), |before| before.op),
            ops,
            papers: papers.iter().cloned().collect(),
            by: wish.op.to_string(),
            at: String::new(),
            stage: if committed {
                Stage::Stored
            } else {
                Stage::Noted
            },
            in_data: survey.in_data.1.iter().take(PROOFS).cloned().collect(),
            backups: with_it
                .map(|one| {
                    let info = &one.info;
                    (info.id.clone(), info.digest.clone(), one.proof.clone())
                })
                .collect(),
            results: survey
                .swaps
                .hits
                .iter()
                .map(|(one, swap)| (crate::digest::hex(one), swap.proof.clone()))
                .collect(),
            unusable,
            broken: look.broken.iter().map(|one| one.id.clone()).collect(),
        };
        entry.at = crate::id::rfc3339(wish.op.time_ms());
        set(root, &entry.op.clone(), Some(entry.clone()))?;
        #[cfg(test)]
        crate::stop::at("redact:noted");

        let hits: Vec<_> = survey
            .swaps
            .hits
            .drain()
            .map(|(digest, _)| digest)
            .collect();
        for digest in &hits {
            survey.swaps.known.remove(digest);
        }
        look_at_results(&self.0, &wish.secrets, &mut survey.swaps, hits, true)?;
        survey.look_at_files(&conn, &wish.secrets)?;
        let chosen = &wish.attachments;
        survey.papers =
            look_at_attachments(root, &conn, &wish.secrets, chosen, &entry.papers, true)?.0;
        #[cfg(test)]
        crate::stop::at("redact:placed");
        Ok(Ready::Go(Box::new(Prepared {
            store: self.0.clone(),
            wish,
            survey,
            entry,
            unsure: same == Same::Unsure,
            _sweeping: sweeping,
        })))
    }

    /// 前に消し始めた文字列と同じか。まだ直していない所では、同じ所に当たるはず。もう直す所がなければ、
    /// 確かめられない
    fn the_same(&self, before: &Entry, survey: &Survey) -> Result<Same, StoreError> {
        let backups = before.backups.iter().filter_map(|(id, digest, proof)| {
            let mut all = survey.backups.iter();
            let one = all.find(|one| (&one.info.id, &one.info.digest) == (id, digest))?;
            proof.as_ref().map(|_| one.proof == *proof)
        });
        let results = before.results.iter().filter_map(|(name, proof)| {
            let digest = crate::digest::from_hex(name)?;
            let hit = survey.swaps.hits.get(&digest);
            let still = hit.is_some() || survey.swaps.known.contains(&digest);
            (still && proof.is_some()).then(|| hit.is_some_and(|hit| hit.proof == *proof))
        });
        let found: Vec<bool> = backups.chain(results).collect();
        if found.contains(&false) {
            return Ok(Same::No);
        }
        if !found.is_empty() {
            return Ok(Same::Yes);
        }
        // DBを変える前に落ちて、今もDBにあれば、それも手がかりになる
        let now = &survey.in_data.1;
        if before.stage != Stage::Noted
            || now.is_empty()
            || before.in_data.is_empty()
            || stored(&connect_to_read(&self.0.root().db())?, &before.by)?
        {
            return Ok(Same::Unsure);
        }
        let same = before.in_data.iter().any(|one| now.contains(one));
        Ok(if same { Same::Yes } else { Same::No })
    }
}

impl Survey {
    fn look_at_files(&mut self, conn: &Connection, secrets: &Secrets) -> Result<(), StoreError> {
        let look = &mut self.look;
        (look.files, look.workspaces) = workspace::search(conn, secrets, self.threads.iter())?;
        Ok(())
    }

    /// どこかで見つかったか
    fn anywhere(&self) -> bool {
        self.look.total > 0
            || !self.look.backups.is_empty()
            || !self.look.elsewhere.is_empty()
            || self.papers.values().any(|paper| paper.count > 0)
            || !self.swaps.hits.is_empty()
            || self.backups.iter().any(|one| one.raw)
    }
}

/// 途中の印に残す、DBの中の照合値の数
const PROOFS: usize = 100;

/// 件数を確かめてあるか。`now` は、今の件数
fn counted(wish: &Wish, look: &Look, now: u64) -> bool {
    wish.shown.map_or(!look.short, |shown| shown == now)
}

/// 前に消し始めた文字列と、同じか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Same {
    Yes,
    No,
    /// 会話の側から消えたか、別の操作で消し終えたので、もう比べる所がない
    Unsure,
}

/// 今のDBの中で見つかった所か
fn in_data(table: &str) -> bool {
    !["exports", "marks"].contains(&table)
}

/// 印に書いた、広げた「送らない場所」
fn wide_of(mark: &Mark) -> Option<Wide> {
    let Mark::Path { key, path, ai } = mark else {
        return None;
    };
    Some(Wide {
        key: key.clone(),
        path: path.clone(),
        ai: ai.clone(),
    })
}

/// [`Redactor::prepare`] の答え
pub enum Ready {
    /// どこにもない。WALを空にし、`sky/` の全ファイルを確かめた。[`Writer::note_unfound`] に渡す
    Nothing(Unfound),
    /// この操作IDでは、前に消し終えてある。渡された文字列は、どこにもない
    Before(Past),
    Go(Box<Prepared>),
}

/// 何も当たらなかった消去。操作IDを覚えるまでは、終わっていない。覚えないと、後から書いた文章を、送り直しで消す
#[derive(Debug)]
#[must_use = "note_unfound に渡すまで、操作IDを覚えない"]
pub struct Unfound {
    pub searched: Searched,
    /// 前に覚えてあれば `None`
    wish: Option<Wish>,
}

/// [`Writer::redact`] の答え
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Redacted {
    /// どこにもない。WALを空にし、`sky/` の全ファイルを確かめた
    Nothing(Searched),
    /// この操作IDでは、前に消し終えている。返事が届かなかったときの送り直しに返す
    Before(Past),
    Done(Box<Erased>),
}

/// 前に受けた、同じ操作IDの消去
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Past {
    pub op: String,
    pub at: String,
    /// 消した場所。`events:<番号>` のように、表と番号だけ
    pub places: Vec<String>,
    /// 変わった会話
    pub items: Vec<Item>,
    /// 前に返した結果。控えから戻して失われていれば `None`
    pub told: Option<Told>,
}

/// 操作の内容。文字列そのものは入れない。照合値から当てられるため。送り直しの文字列が違っても、分からない
fn with_operation<T>(wish: &Wish, run: impl FnOnce(&Operation<'_>, Option<&str>) -> T) -> T {
    let reason = wish.reason.as_ref().map(|one| wish.secrets.masked(one));
    let input = json!({ "reason": reason });
    let operation = Operation {
        id: wish.op,
        name: "redact",
        // 担当のある人と、ない人の送り直しは、内容が違う
        caller: wish.by.as_deref().unwrap_or_default(),
        input: &input,
    };
    run(&operation, reason.as_deref())
}

/// 前に受けた消去が、終わっているか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// 途中の印がなくなっただけでは、終わったことにしない
    No,
    /// 控えを直し、確かめ終えてある
    Erased,
    /// 何も当たらなかった
    Nothing,
}

fn past(conn: &Connection, wish: &Wish) -> Result<Option<(Past, Ended)>, StoreError> {
    let sql =
        "SELECT operation, digest, r.result, r.at, places, finished_at, actor FROM requests AS r
               LEFT JOIN erasures USING (op_id) WHERE op_id = ?1";
    let mut read = conn.prepare(sql)?;
    let mut rows = read.query([wish.op.to_string()])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let digest: Option<[u8; 32]> = row.get(1)?;
    let wanted = with_operation(wish, |operation, _| operation.digest());
    if row.get::<_, String>(0)? != "redact" || digest.is_some_and(|digest| digest != wanted) {
        return Err(StoreError::OpMismatch);
    }
    let places: Option<String> = row.get(4)?;
    // 後の消去で照合値がなくなっても、人の違いは分かる。消した記録がなければ、人は残っていない
    let actor: Option<String> = row.get(6)?;
    if places.is_some() && actor != wish.by {
        return Err(StoreError::OpMismatch);
    }
    let ended = match (&places, row.get::<_, Option<String>>(5)?) {
        (None, _) => Ended::Nothing,
        (Some(_), None) => Ended::No,
        (Some(_), Some(_)) => Ended::Erased,
    };
    let past = Past {
        op: wish.op.to_string(),
        at: row.get(3)?,
        places: places.map_or(Ok(vec![]), |places| serde_json::from_str(&places))?,
        items: serde_json::from_str(&row.get::<_, String>(2)?)?,
        told: Told::read(conn, &wish.op.to_string())?,
    };
    Ok(Some((past, ended)))
}

/// 消す用意ができたもの。捨てると、途中の印は残る
pub struct Prepared {
    store: ResultStore,
    wish: Wish,
    survey: Survey,
    entry: Entry,
    /// 前と同じ文字列かを、確かめられなかった
    unsure: bool,
    _sweeping: Sweeping,
}

/// DBから消し終え、控えと確かめが残っているもの。`Writer` とは別のスレッドで仕上げられる
#[must_use = "finish を呼ぶまで、控えには残っている"]
pub struct Erasing {
    prepared: Prepared,
    /// 消した記録の番号
    op: String,
    before: Option<Past>,
    packed: Packed,
    /// 消した時刻
    at: String,
    places: Vec<Place>,
    guards: Vec<Guard>,
    /// 消したすぐ後にも残っていた所
    kept: Vec<Place>,
    told: Told,
    /// まだ保存していないものが残っていて、後から書かれ得る
    unsettled: bool,
}

impl Writer {
    pub fn redactor(&self) -> Redactor {
        Redactor(self.result_store())
    }

    /// 探すところから確かめるところまでを、続けて行う
    pub fn redact(&mut self, wish: Wish) -> Result<Redacted, RedactError> {
        Ok(match self.redactor().prepare(wish)? {
            Ready::Go(prepared) => Redacted::Done(Box::new(self.erase(*prepared)?.finish()?)),
            Ready::Before(past) => Redacted::Before(past),
            Ready::Nothing(unfound) => Redacted::Nothing(self.note_unfound(unfound)?),
        })
    }

    /// 何も当たらなかった消去の、操作IDを覚える
    pub fn note_unfound(&mut self, unfound: Unfound) -> Result<Searched, RedactError> {
        let Some(wish) = unfound.wish else {
            return Ok(unfound.searched);
        };
        let digest = with_operation(&wish, |operation, _| operation.digest());
        let mut tx = self.begin()?;
        if recorded(&tx, wish.op, &digest)?.is_none() {
            let redaction = Redaction {
                op: wish.op.to_string(),
                asked: true,
                found: false,
                by: wish.by.clone(),
                at: tx.now(),
                talks: vec![],
            };
            note_redaction(tx.conn(), &redaction)?;
            with_operation(&wish, |operation, _| {
                record(&mut tx, operation, &digest, &[])
            })?;
            tx.commit()?;
        }
        Ok(unfound.searched)
    }

    /// 途中の印を外す。文字列が分からなくなったか、残ってもよいと利用者が決めたとき
    pub fn dismiss_erasure(&mut self, op: Option<Ulid>) -> Result<(), StoreError> {
        let _sweeping = self.results.start_sweeping()?;
        let op = op.map(|op| op.to_string()).unwrap_or_default();
        set(self.results.root(), &op, None)
    }

    /// DBから消し、詰め直す。この間だけ、会話の記録を待たせる
    pub fn erase(&mut self, mut prepared: Prepared) -> Result<Erasing, RedactError> {
        // 会話の値のファイルの参照にも、文字列が入り得る
        self.empty_values().map_err(|error| match error {
            TurnError::Store(error) => error,
            error => StoreError::Io(std::io::Error::other(error.to_string())),
        })?;
        let root = self.results.root().clone();
        let Prepared {
            store,
            wish,
            survey,
            entry,
            ..
        } = &mut prepared;
        let (digest, reason) = with_operation(wish, |operation, reason| {
            (operation.digest(), reason.map(str::to_owned))
        });
        let mut tx = self.begin()?;
        let again = recorded(&tx, wish.op, &digest)?.is_some();
        let before = past(tx.conn(), wish)?.map(|(past, _)| past);
        // 探した後に置かれた、大きな結果
        let new = not_known(tx.conn(), &survey.swaps)?;
        look_at_results(store, &wish.secrets, &mut survey.swaps, new, true)?;
        let finder = Finder::new(&wish.secrets, &survey.swaps, &survey.papers);
        let found = finder.scan(tx.conn())?;
        let (places, mut names) = (found.places(), found.names());
        // 見てもらった後に、件数が変わった。消した後の続きなら、残りを終えるだけなので、確かめない
        let look = &survey.look;
        let now = places.iter().map(|place| place.count).sum::<u64>();
        let now = look.total - survey.in_data.0 + now;
        if now != look.total && !counted(wish, look, now) {
            drop(tx);
            if entry.stage == Stage::Noted && entry.op == wish.op.to_string() {
                set(&root, &entry.op, None)?;
                settle_attachments(&root, &self.conn)?;
            }
            return Err(RedactError::Many(now));
        }
        let guards = finder.guards(tx.conn(), &found)?;
        let threads = found.threads(tx.conn())?;
        let at = tx.now();
        // 前の回で確定してあれば、その後に書かれた分は、別の番号で記録する
        let op = if again {
            tx.new_id().map_err(StoreError::from)?
        } else {
            wish.op
        };
        let op = op.to_string();
        if again {
            // 控えを直すより先に残す。確定しなければ、この番号の印もない
            entry.ops.push(op.clone());
            set(&root, &entry.op, Some(entry.clone()))?;
        }
        let gate = "INSERT INTO erase_gate DEFAULT VALUES";
        tx.conn().execute(gate, [])?;
        let widened = finder.erase(tx.conn(), &found, &at)?;
        let kept = finder.scan(tx.conn())?.places();
        note_erasure(tx.conn(), &op)?;
        for wide in widened.iter().filter(|wide| !finder.in_mark(wide)) {
            note_path(tx.conn(), &wide.key, &wide.path, &wide.ai)?;
        }

        let outside = survey.look.places.iter().filter(|one| !in_data(&one.table));
        let outside: Vec<Place> = outside.cloned().collect();
        names.extend(outside.iter().map(|one| one.table.clone()));
        let rowless = |(_, paper): &(&String, &Paper)| !paper.in_row && paper.count > 0;
        let papers: Vec<String> = survey
            .papers
            .iter()
            .filter(rowless)
            .map(|(id, _)| id.clone())
            .collect();
        names.extend(papers.iter().map(|id| format!("attachments:{id}")));
        let backups = survey.backups.iter().filter(|one| one.count > 0);
        names.extend(backups.map(|one| format!("backup:{}", one.info.id)));
        let mut told = Told {
            found: told::spots(&places),
            erased: true,
            // 仕上げで決め直す。ここで止まれば、残っている
            pending: true,
            backups_erased: survey.backups.iter().filter(|one| one.has_it()).count() as u64,
            outside: told::beyond(&survey.look),
        };
        match before.as_ref().and_then(|before| before.told.clone()) {
            Some(before) => told = told.after(before),
            // DBの外の分は、直すのが後なので、前の回にも数えてある
            None => told.found = told::spots(&[outside, places.clone()].concat()),
        }
        for op in entry.ops.iter().chain([&entry.op]) {
            if let Some(first) = Told::read(tx.conn(), op)? {
                told = told.reaching(first.outside);
            }
        }
        let told = told.masked(&wish.secrets);
        let (result, beyond) = told.columns()?;
        // 場所がなくても残す。終わったかを、後で書くため
        if !again || !names.is_empty() {
            let sql = "INSERT INTO erasures (op_id, places, reason, actor, at, result, outside)
                       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
            let names = json!(names).to_string();
            let (result, beyond) = match again {
                true => (None, None),
                false => (Some(&result), Some(&beyond)),
            };
            tx.conn()
                .execute(sql, params![op, names, reason, wish.by, at, result, beyond])?;
        }
        found.raise(tx.conn())?;
        let redaction = Redaction {
            op: op.clone(),
            asked: !again,
            found: true,
            by: wish.by.clone(),
            at: at.clone(),
            talks: threads.into_iter().collect(),
        };
        note_redaction(tx.conn(), &redaction)?;
        for (thread, first) in &redaction.talks {
            let sql = "INSERT INTO changes (type, thread_id, first_turn, actor, op_id, at)
                       VALUES ('redacted', ?1, ?2, ?3, ?4, ?5)";
            tx.conn()
                .execute(sql, params![thread, first, wish.by, op, at])?;
        }
        tx.conn().execute("DELETE FROM erase_gate", [])?;
        if again {
            // 終わったと書いた後、途中の印を外す前に止まっていれば、その時の結果のまま残す
            let sql = "UPDATE erasures SET result = ?2, outside = ?3
                       WHERE op_id = ?1 AND finished_at IS NULL";
            let mine = wish.op.to_string();
            tx.conn().execute(sql, params![mine, result, beyond])?;
        }
        if !again {
            with_operation(wish, |operation, _| {
                record(&mut tx, operation, &digest, &redaction.items())
            })?;
        }
        #[cfg(test)]
        crate::stop::at("redact:changed");
        tx.commit()?;
        #[cfg(test)]
        crate::stop::at("redact:committed");

        entry.at.clone_from(&at);
        entry.stage = Stage::Stored;
        set(&root, &entry.op, Some(entry.clone()))?;
        for id in &papers {
            // 使えない控えは、中を見られないので、指しているかもしれない
            let mut backups = survey.backups.iter();
            let keep = backups.any(|one| one.papers.contains(id)) || !entry.unusable.is_empty();
            settle_rowless(&root, id, keep)?;
        }
        settle_attachments(&root, &self.conn)?;
        #[cfg(test)]
        crate::stop::at("redact:stored");
        // できなくても、もうDBからは消えている。WALだけなら、控えの後で、もう一度試す
        let packed = compact(&self.conn);
        if packed == Packed::Done {
            entry.stage = Stage::Compacted;
            set(&root, &entry.op, Some(entry.clone()))?;
        }
        #[cfg(test)]
        crate::stop::at("redact:compacted");
        Ok(Erasing {
            op,
            before,
            packed,
            prepared,
            at,
            places,
            guards,
            kept,
            told,
            unsettled: false,
        })
    }
}

impl Erasing {
    /// 保存していない文章を持ったままの会話がある。消し終えても、終わったことにせず、続きを待つ
    pub fn unsettled(self) -> Self {
        Self {
            unsettled: true,
            ..self
        }
    }

    /// 控えを直し、古い結果のファイルを消し、残っていないことを確かめる。会話は続けられる
    pub fn finish(self) -> Result<Erased, RedactError> {
        let Self {
            op: recorded,
            before,
            packed,
            prepared,
            at,
            places,
            guards,
            mut kept,
            mut told,
            unsettled,
        } = self;
        let Prepared {
            store,
            wish,
            survey,
            mut entry,
            unsure,
            _sweeping,
        } = prepared;
        let Survey {
            look,
            mut swaps,
            papers,
            backups,
            ..
        } = survey;
        let root = store.root();
        let secrets = &wish.secrets;

        let files = Files::new(root);
        let (mut done, mut used) = (0, BTreeSet::new());
        for one in backups {
            if !one.needs {
                used.extend(files.note_erased(one.info, &entry.ops)?.results);
                continue;
            }
            let finder = Finder::new(secrets, &swaps, &papers);
            let (info, clean) = files.rewrite(one.info, &entry.ops, |conn| {
                finder.erase(conn, &finder.scan(conn)?, &at)?;
                Ok(finder.scan(conn)?.is_empty())
            })?;
            if !clean {
                kept.push(Place {
                    reference: None,
                    table: "backup".into(),
                    column: "sqlite3".into(),
                    field: Field::Setting,
                    row: info.id.clone(),
                    count: 1,
                });
            }
            used.extend(info.results);
            done += 1;
            #[cfg(test)]
            crate::stop::at("redact:backup");
        }

        let conn = connect_to_read(&root.db())?;
        for digest in swaps.hits.keys() {
            // 使えない控えだけが指しているものは消す。直せても、その結果は欠ける
            if !in_use(&conn, digest)? && !used.contains(&crate::digest::hex(digest)) {
                store.discard(digest)?;
            }
        }
        drop(conn);
        #[cfg(test)]
        crate::stop::at("redact:discarded");

        // 詰め直しからやり直すと、会話の保存を止める。それは、次に開いたときか、続きを行うときにする
        if packed == Packed::WalLeft && wait_to_empty_wal(root)? {
            entry.stage = Stage::Compacted;
        }
        export::mask(root, store.marks_lock(), |place| secrets.masked(place))?;
        let finder = Finder::new(secrets, &swaps, &papers);
        change_marks(root, store.marks_lock(), |mark| {
            let Some(wide) = wide_of(mark).filter(|wide| finder.in_mark(wide)) else {
                return false;
            };
            *mark = match finder.wider_mark(&wide) {
                Some(Wide { key, path, ai }) => Mark::Path { key, path, ai },
                None => Mark::Changed {
                    table: "path_rules".into(),
                },
            };
            true
        })?;
        let accepted: Vec<String> = [&entry.unusable[..], &entry.broken[..]].concat();
        let conn: Connection = connect_to_read(&root.db())?;
        let check = Check {
            store: &store,
            conn: &conn,
            secrets,
            at: &at,
            kept: &kept,
            accepted: &accepted,
        };
        let mut checked = check.run(&mut swaps)?;
        for one in kept.iter().filter(|one| one.table == "backup") {
            let place = format!("backup/{}.sqlite3.gz", one.row);
            if !checked.left.iter().any(|left| left.place == place) {
                checked.left.push(Left {
                    place,
                    reference: None,
                    again: false,
                    at: None,
                });
            }
        }
        #[cfg(test)]
        crate::stop::at("redact:checked");

        let clean = !unsettled
            && checked.left.is_empty()
            && checked.unread.is_empty()
            && entry.stage >= Stage::Compacted;
        let pending = !clean || !accepted.is_empty();
        let op = entry.op.clone();
        // 会話の保存が続いて、書く順番が回ってこなければ、途中の印を残し、次に開いたときに書く。
        // 消し終えてはいるので、誤りにはしない
        told.pending = pending;
        let ends = (!pending).then_some([&op, &entry.by, &recorded]);
        let noted = match keep_told(root, &entry.by, &told, ends) {
            Err(StoreError::Busy) => false,
            done => done.map(|()| !pending)?,
        };
        #[cfg(test)]
        crate::stop::at("redact:finished");
        if clean {
            entry.stage = Stage::Waiting;
        }
        set(root, &op, (!noted).then_some(entry))?;
        Ok(Erased {
            op,
            before,
            places,
            guards,
            backups: done,
            unusable: look.unusable,
            broken: look.broken,
            left: checked.left,
            unread: checked.unread,
            searched: Searched {
                raw_checked: checked.raw,
                ..look.searched
            },
            other_attachments: look.other_attachments,
            fixed: look.fixed,
            unsure,
            exports: look.exports,
            sent: look.sent,
            workspaces: look.workspaces,
            told,
            pending,
        })
    }
}

#[cfg(test)]
thread_local!(static SKIP: std::cell::Cell<Option<(&'static str, &'static str)>> =
    const { std::cell::Cell::new(None) });

/// 試験のために、消し忘れる列を決める
#[cfg(test)]
pub(crate) fn skip(column: Option<(&'static str, &'static str)>) {
    SKIP.set(column);
}

#[cfg(test)]
fn skipped(table: &str, column: &str) -> bool {
    // 場所と照合キーは、どちらに当たっても、そろえて消す
    let one = |table, column| match (table, column) {
        ("workspaces", "path_key") => ("workspaces", "path"),
        other => other,
    };
    SKIP.get().map(|(table, column)| one(table, column)) == Some(one(table, column))
}
