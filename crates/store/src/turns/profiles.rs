//! Profileと共通の指示（docs/DETAIL.md 7章）。直すたびに版を足し、前の版は変えない。
//!
//! 直すときは、見ていたものを一緒に受け取り、違えば断る。ほかの画面で直した分と、秘密を消した分を、古い文で上書き
//! しないため。

use std::collections::BTreeMap;

use acz_rules::Permissions;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize, Serializer};

use super::freeze::{self, Resized};
use super::names::{self, id, number};
use super::places::{ChangeError, item};
use super::read::rows;
use super::worktrees::holder;
use super::{Mismatch, TurnError};
use crate::db::{Reader, WriteTx, Writer};
use crate::{Applied, Operation, StoreError, Ulid, digest};

/// 実行設定
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RunAs {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// 代わりの候補。先のものから
    pub others: Vec<RunChoice>,
    /// エージェントに渡す環境変数の名前のうち、このProfileの会話だけに足すもの
    pub env: Vec<String>,
    /// Webの検索。プロバイダが、使うかを起動のときに決められるものだけに効く
    pub web_search: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunChoice {
    pub provider: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

impl RunAs {
    /// このプロバイダで使う、モデルと努力度。ほかのプロバイダ向けの値は使わない
    pub fn on(&self, provider: &str) -> (Option<String>, Option<String>) {
        if self.provider.as_deref() == Some(provider) {
            return (self.model.clone(), self.effort.clone());
        }
        let other = self.others.iter().find(|one| one.provider == provider);
        other.map_or((None, None), |one| (one.model.clone(), one.effort.clone()))
    }
}

/// Contextの方針。使うのは、文章の組み立て（8章）
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContextPolicy {
    /// 知識の見出しを渡すか。書かなければ渡す
    pub knowledge: Option<bool>,
    /// 上限の上書き。まとまりの名前と、バイト数
    pub limits: BTreeMap<String, u64>,
}

/// Profileの、一つの版の中身
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ProfileContent {
    pub instructions: String,
    /// KBPにつないだときだけ渡す、指示の続き
    pub with_kbp: String,
    pub run: RunAs,
    #[serde(serialize_with = "write_permissions")]
    pub permissions: Permissions,
    pub skills: Vec<String>,
    pub context: ContextPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewProfile {
    pub name: String,
    pub content: ProfileContent,
}

/// 直すところ。書いたものだけを変える
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileChange {
    pub name: Option<String>,
    pub instructions: Option<String>,
    pub with_kbp: Option<String>,
    pub run: Option<RunAs>,
    pub permissions: Option<Permissions>,
    pub skills: Option<Vec<String>>,
    pub context: Option<ContextPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProfileRow {
    pub id: String,
    pub name: String,
    /// 直すときに、見ていたものとして渡す
    pub rev: i64,
    pub version: i64,
    /// この版を保存した時刻
    pub at: String,
    pub archived: bool,
    #[serde(flatten)]
    pub content: ProfileContent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VersionRow {
    pub version: i64,
    pub at: String,
}

/// 共通の指示の、今の版。まだ書いていなければ、版は0で、文は空
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SharedRow {
    /// `None` なら、全体の指示
    pub workspace: Option<String>,
    pub version: i64,
    pub text: String,
    pub at: Option<String>,
    /// 直すときに、見ていたものとして渡す。秘密を消すと、版が同じでも変わる
    pub seen: String,
}

impl SharedRow {
    /// 作業場所の指示の、どこのものかと版。まだ書いていなければ `None`
    pub fn origin(&self) -> Option<(String, i64)> {
        let written = self.version > 0;
        self.workspace
            .clone()
            .filter(|_| written)
            .zip(Some(self.version))
    }

    /// まだ書いていないもの
    pub fn unwritten() -> Self {
        Self::new(None, 0, String::new(), None)
    }

    fn new(workspace: Option<String>, version: i64, text: String, at: Option<String>) -> Self {
        let mut seen = digest::hex(&digest::of(format!("{version}:{text}").as_bytes()));
        seen.truncate(16);
        Self {
            workspace,
            version,
            text,
            at,
            seen,
        }
    }
}

/// 権限を、名前の表にする。`{"start": ["same_workspace"]}`
fn permission_names(permissions: &Permissions) -> BTreeMap<&'static str, Vec<&'static str>> {
    let mut all: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (act, range) in permissions.iter() {
        let ranges = all.entry(names::permit(act)).or_default();
        ranges.push(names::range(range));
    }
    all
}

fn write_permissions<S: Serializer>(all: &Permissions, to: S) -> Result<S::Ok, S::Error> {
    permission_names(all).serialize(to)
}

/// 名前の表から、権限を作る。知らない名前があれば、その名前を返す
pub fn permissions_named(all: &BTreeMap<String, Vec<String>>) -> Result<Permissions, String> {
    let mut pairs = vec![];
    for (act, ranges) in all {
        let act = names::read_permit(act).map_err(|_| act.clone())?;
        for range in ranges {
            let range = names::read_range(range).map_err(|_| range.clone())?;
            pairs.push((act, range));
        }
    }
    Ok(pairs.into_iter().collect())
}

/// 保存した権限を読む。読めない名前は、許していないものとする。秘密を消すと、名前が置き換わることがあるため
fn read_permissions(text: &str) -> Result<Permissions, TurnError> {
    let all: BTreeMap<String, Vec<String>> = json("権限", text)?;
    let pairs = all.iter().flat_map(|(act, ranges)| {
        let act = names::read_permit(act).ok();
        let ranges = ranges.iter().map(|range| names::read_range(range).ok());
        ranges.filter_map(move |range| act.zip(range))
    });
    Ok(pairs.collect())
}

/// 控えから戻すときに、二つの版の、実行設定と権限の両方にある許しだけを残す。`copy` のままでよければ `None`。
///
/// `now` を読めなければ、何も許していないものとする
pub(crate) fn narrowed(copy: (&str, &str), now: (&str, &str)) -> Option<(String, String)> {
    let mut run: RunAs = json("実行設定", copy.0).ok()?;
    let permissions = read_permissions(copy.1).ok()?;
    let allowed: RunAs = json("実行設定", now.0).unwrap_or_default();
    let now = read_permissions(now.1).unwrap_or_default();
    let left: Permissions = permissions
        .iter()
        .filter(|(act, range)| now.has(*act, *range))
        .collect();
    let was = run.clone();
    run.env = common_names(&run.env, &allowed.env);
    run.web_search &= allowed.web_search;
    if left == permissions && run == was {
        return None;
    }
    let left = serde_json::to_string(&permission_names(&left)).ok()?;
    Some((serde_json::to_string(&run).ok()?, left))
}

/// 両方にある、環境変数の名前。大文字と小文字は区別しない
pub(crate) fn common_names(one: &[String], other: &[String]) -> Vec<String> {
    let known = |name: &&String| other.iter().any(|one| one.eq_ignore_ascii_case(name));
    one.iter().filter(known).cloned().collect()
}

/// 誤りに、中身を入れない
fn json<T: serde::de::DeserializeOwned>(what: &str, text: &str) -> Result<T, TurnError> {
    let read = serde_json::from_str(text);
    read.map_err(|_| Mismatch::Row(format!("Profileの{what}を読めない")).into())
}

const COLUMNS: &str = "p.id, p.name, p.rev, p.archived_at IS NOT NULL, v.version, v.at,
    v.instructions, v.with_kbp, v.run, v.permissions, v.skills, v.context";
const LATEST: &str =
    "v.version = (SELECT max(version) FROM profile_versions WHERE profile_id = p.id)";

fn profiles(
    conn: &Connection,
    which: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<ProfileRow>, TurnError> {
    let sql = format!(
        "SELECT {COLUMNS} FROM profiles AS p JOIN profile_versions AS v ON v.profile_id = p.id
         WHERE {which} ORDER BY p.id"
    );
    let mut read = conn.prepare_cached(&sql)?;
    let mut rows = read.query(params)?;
    let mut found = vec![];
    while let Some(row) = rows.next()? {
        found.push(profile(row)?);
    }
    Ok(found)
}

fn profile(row: &Row<'_>) -> Result<ProfileRow, TurnError> {
    let text = |at: usize| row.get::<_, String>(at);
    Ok(ProfileRow {
        id: text(0)?,
        name: text(1)?,
        rev: row.get(2)?,
        archived: row.get(3)?,
        version: row.get(4)?,
        at: text(5)?,
        content: ProfileContent {
            instructions: text(6)?,
            with_kbp: text(7)?,
            run: json("実行設定", &text(8)?)?,
            permissions: read_permissions(&text(9)?)?,
            skills: json("スキル", &text(10)?)?,
            context: json("Contextの方針", &text(11)?)?,
        },
    })
}

/// 今の版
pub(super) fn latest(conn: &Connection, me: &str) -> Result<Option<ProfileRow>, TurnError> {
    let mut found = profiles(conn, &format!("p.id = ?1 AND {LATEST}"), [me])?;
    Ok(found.pop())
}

/// 使える、いちばん古いもの
pub(super) fn oldest(conn: &Connection) -> Result<Option<Ulid>, TurnError> {
    let sql = "SELECT id FROM profiles WHERE archived_at IS NULL ORDER BY id LIMIT 1";
    let found = conn.query_row(sql, [], |row| row.get::<_, String>(0));
    let found = found.optional()?.map(|id| number(&id));
    Ok(found.transpose()?.map(Ulid::from_number))
}

fn shared(conn: &Connection, workspace: Option<&str>) -> Result<SharedRow, TurnError> {
    let sql = "SELECT version, text, at FROM shared_instructions
               WHERE ifnull(workspace_id, '') = ifnull(?1, '') ORDER BY version DESC LIMIT 1";
    let mut read = conn.prepare_cached(sql)?;
    let found = read.query_row([workspace], |row| {
        Ok((row.get(0)?, row.get(1)?, Some(row.get(2)?)))
    });
    let (version, text, at) = found.optional()?.unwrap_or_default();
    Ok(SharedRow::new(workspace.map(Into::into), version, text, at))
}

fn add_version(
    tx: &mut WriteTx<'_>,
    me: &str,
    version: i64,
    content: &ProfileContent,
) -> Result<(), TurnError> {
    let write = |value: serde_json::Result<String>| value.map_err(StoreError::from);
    let run = write(serde_json::to_string(&content.run))?;
    let permissions = write(serde_json::to_string(&permission_names(
        &content.permissions,
    )))?;
    let skills = write(serde_json::to_string(&content.skills))?;
    let context = write(serde_json::to_string(&content.context))?;
    let at = tx.now();
    tx.conn().execute(
        "INSERT INTO profile_versions (profile_id, version, instructions, with_kbp, run, permissions,
             skills, context, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            me,
            version,
            content.instructions,
            content.with_kbp,
            run,
            permissions,
            skills,
            context,
            at
        ],
    )?;
    Ok(())
}

fn add(tx: &mut WriteTx<'_>, new: &NewProfile) -> Result<String, TurnError> {
    let (me, at) = (tx.new_id().map_err(StoreError::from)?.to_string(), tx.now());
    let sql = "INSERT INTO profiles (id, name, created_at) VALUES (?1, ?2, ?3)";
    tx.conn().execute(sql, params![me, new.name, at])?;
    add_version(tx, &me, 1, &new.content)?;
    Ok(me)
}

fn add_shared(
    tx: &mut WriteTx<'_>,
    workspace: Option<&str>,
    version: i64,
    text: &str,
) -> Result<(), TurnError> {
    let at = tx.now();
    let sql =
        "INSERT INTO shared_instructions (workspace_id, version, text, at) VALUES (?1, ?2, ?3, ?4)";
    let row = params![workspace, version, text, at];
    tx.conn().execute(sql, row)?;
    Ok(())
}

/// 名前は、使っているものの間で一つだけ
fn is_free(tx: &WriteTx<'_>, name: &str, me: Option<&str>) -> Result<(), ChangeError> {
    let sql = "SELECT 1 FROM profiles WHERE name = ?1 AND archived_at IS NULL AND id IS NOT ?2";
    match tx.conn().prepare(sql)?.exists(params![name, me])? {
        true => Err(ChangeError::Taken),
        false => Ok(()),
    }
}

fn rev_of(tx: &WriteTx<'_>, me: &str) -> Result<i64, TurnError> {
    let sql = "SELECT rev FROM profiles WHERE id = ?1";
    Ok(tx.conn().query_row(sql, [me], |row| row.get(0))?)
}

impl Writer {
    /// Profileを一度も作っていないデータに、初めの全体の指示とProfileを、一つの保存で入れる。入れたら真
    pub fn begin_profiles(
        &mut self,
        instructions: &str,
        first: &[NewProfile],
    ) -> Result<bool, TurnError> {
        self.change(|tx| {
            if tx.conn().prepare("SELECT 1 FROM profiles")?.exists([])? {
                return Ok(false);
            }
            for new in first {
                add(tx, new)?;
            }
            if shared(tx.conn(), None)?.version == 0 {
                add_shared(tx, None, 1, instructions)?;
            }
            Ok(true)
        })
    }

    pub fn add_profile(
        &mut self,
        operation: &Operation<'_>,
        new: &NewProfile,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            is_free(tx, &new.name, None)?;
            let me = add(tx, new)?;
            Ok(vec![item("profile", &me, Some(1), true)])
        })
    }

    /// 中身が変わったときだけ、版を足す。`rev` は、見ていた更新番号
    pub fn change_profile(
        &mut self,
        operation: &Operation<'_>,
        profile: Ulid,
        rev: i64,
        change: &ProfileChange,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let me = profile.to_string();
            let found = latest(tx.conn(), &me)?;
            let was = found.ok_or(ChangeError::NotThere("Profile"))?;
            if was.archived {
                return Err(ChangeError::Closed);
            }
            if was.rev != rev {
                return Err(ChangeError::Stale);
            }
            let old = &was.content;
            let text = |new: &Option<String>, old: &String| new.as_ref().unwrap_or(old).clone();
            let content = ProfileContent {
                instructions: text(&change.instructions, &old.instructions),
                with_kbp: text(&change.with_kbp, &old.with_kbp),
                run: change.run.as_ref().unwrap_or(&old.run).clone(),
                permissions: {
                    let new = change.permissions.as_ref();
                    new.unwrap_or(&old.permissions).clone()
                },
                skills: change.skills.as_ref().unwrap_or(&old.skills).clone(),
                context: change.context.as_ref().unwrap_or(&old.context).clone(),
            };
            let name = text(&change.name, &was.name);
            if name != was.name {
                is_free(tx, &name, Some(&me))?;
            }
            if content != *old {
                add_version(tx, &me, was.version + 1, &content)?;
                freeze::try_again(tx, &Resized::Profile(&me))?;
            }
            if content != *old || name != was.name {
                let sql = "UPDATE profiles SET name = ?2, rev = rev + 1 WHERE id = ?1";
                tx.conn().execute(sql, params![me, name])?;
            }
            let rev = rev_of(tx, &me)?;
            Ok(vec![item("profile", &me, Some(rev), false)])
        })
    }

    /// 片付ける。新しい会話では選べなくなる。使っている会話は、そのまま続く
    pub fn archive_profile(
        &mut self,
        operation: &Operation<'_>,
        profile: Ulid,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let (me, at) = (profile.to_string(), tx.now());
            let known = "SELECT 1 FROM profiles WHERE id = ?1";
            if !tx.conn().prepare(known)?.exists([&me])? {
                return Err(ChangeError::NotThere("Profile"));
            }
            let sql = "UPDATE profiles SET archived_at = ?2, rev = rev + 1
                       WHERE id = ?1 AND archived_at IS NULL";
            tx.conn().execute(sql, params![me, at])?;
            let mut done = item("profile", &me, Some(rev_of(tx, &me)?), false);
            done.state = Some("archived".into());
            Ok(vec![done])
        })
    }

    /// 共通の指示を直す。`seen` は、見ていたもの（[`SharedRow::seen`]）。文が同じなら、版を足さない
    pub fn change_instructions(
        &mut self,
        operation: &Operation<'_>,
        workspace: Option<Ulid>,
        seen: &str,
        text: &str,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let place = workspace.map(|place| id(place.number()));
            if let Some(place) = &place {
                let sql = "SELECT 1 FROM workspaces WHERE id = ?1 AND archived_at IS NULL";
                if !tx.conn().prepare(sql)?.exists([place])? {
                    return Err(ChangeError::NotThere("作業場所"));
                }
            }
            let was = shared(tx.conn(), place.as_deref())?;
            if was.seen != seen {
                return Err(ChangeError::Stale);
            }
            if was.text != text {
                add_shared(tx, place.as_deref(), was.version + 1, text)?;
                let of = place.as_deref().map_or(Resized::All, Resized::Workspace);
                freeze::try_again(tx, &of)?;
            }
            Ok(vec![])
        })
    }
}

impl Reader {
    /// 作った順。`archived` が偽なら、使っているものだけ
    pub fn profiles(&self, archived: bool) -> Result<Vec<ProfileRow>, TurnError> {
        let which = format!("(?1 OR p.archived_at IS NULL) AND {LATEST}");
        profiles(&self.conn, &which, [archived])
    }

    /// 今の版
    pub fn profile(&self, profile: Ulid) -> Result<Option<ProfileRow>, TurnError> {
        latest(&self.conn, &profile.to_string())
    }

    /// 前の版の中身
    pub fn profile_at(&self, profile: Ulid, version: i64) -> Result<Option<ProfileRow>, TurnError> {
        let which = "p.id = ?1 AND v.version = ?2";
        let mut found = profiles(&self.conn, which, params![profile.to_string(), version])?;
        Ok(found.pop())
    }

    /// 新しい順
    pub fn profile_versions(&self, profile: Ulid) -> Result<Vec<VersionRow>, TurnError> {
        let sql = "SELECT version, at FROM profile_versions WHERE profile_id = ?1
                   ORDER BY version DESC";
        rows(&self.conn, sql, [profile.to_string()], |row| {
            let (version, at) = (row.get(0)?, row.get(1)?);
            Ok(VersionRow { version, at })
        })
    }

    /// 全体の指示と、書いてある作業場所の指示
    pub fn all_instructions(&self) -> Result<Vec<SharedRow>, TurnError> {
        let sql = "SELECT DISTINCT workspace_id FROM shared_instructions
                   WHERE workspace_id IS NOT NULL ORDER BY workspace_id";
        let places: Vec<String> = rows(&self.conn, sql, [], |row| row.get(0))?;
        let places = places.iter().map(|place| Some(place.as_str()));
        let all = std::iter::once(None).chain(places);
        all.map(|place| shared(&self.conn, place)).collect()
    }

    /// 会話に渡す指示。作業場所に自分の指示がなければ、元の作業場所のもの。どこのものかは、返す行に入っている
    pub fn instructions(&self, workspace: Option<Ulid>) -> Result<SharedRow, TurnError> {
        let place = workspace.map(|place| place.to_string());
        let of = match &place {
            Some(place) => holder(&self.conn, place, "shared_instructions")?,
            None => None,
        };
        shared(&self.conn, of.or(place).as_deref())
    }
}
