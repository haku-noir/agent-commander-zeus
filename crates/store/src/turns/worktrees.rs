//! 会話か利用者が作る作業場所（worktree）の登録と、移ること（docs/DETAIL.md 10章「作業場所を作る」）。
//!
//! Gitを動かす前に、行を「作っている」（`making` が `now`）で入れ、終わったら使えるようにする。同じ場所を同時に
//! 作っても、行を入れられるのは一つだけ。作っている間も、禁止、凍結、送れない場所の規則が効く。途中で落ちた分は、
//! [`Writer::settle_worktrees`] が、始めるときに見つける。

use std::collections::BTreeMap;

use acz_os_platform::workspace_path_key;
use acz_rules::ThreadId;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use super::freeze::{self, Resized, fit_holds};
use super::names::id;
use super::places::{item, repository_of};
use super::push::known_repositories;
use super::read::rows;
use super::with::{self, Notice};
use super::{ChangeError, GitPlace, Standing, TurnError};
use crate::ai::{Access, AiValue};
use crate::db::{WriteTx, Writer};
use crate::redact::within;
use crate::{Applied, Item, Operation, StoreError, Ulid, requests};

/// 使えない場所を断る文。**どのわけでも、同じ文にする。** 送れない場所があることを、知らせないため
pub const UNFIT: &str = "その名前では、作業場所を作れない。置く先が、使えない場所に当たる。別の名前にしても\
     同じなら、置く場所（`acz.toml` の `[worktrees]`）を、利用者が確かめる";

#[derive(Debug, Clone)]
pub struct NewWorktree {
    /// 元の作業場所。場所を調べたときのもの
    pub from: Ulid,
    /// フォルダとブランチの名前
    pub name: String,
    /// 絶対の場所
    pub path: String,
    /// そこに、もう何かがあるか
    pub there: bool,
    /// 元の作業場所のGitの、今の様子
    pub git: GitPlace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Making {
    /// 前に受けた操作の送り直し
    Again(Vec<Item>),
    /// 行を入れた。続けて作る
    Now(Ulid),
}

/// 作れないわけが、送れない場所にあっても、[`UNFIT`] のほかは返さない
fn unfit<T>() -> Result<T, ChangeError> {
    Err(ChangeError::Blocked(UNFIT))
}

impl Writer {
    /// 作り始める。操作IDは、まだ残さない。途中で落ちたら、同じ操作IDで送り直しても、作れたとは答えない。
    /// `me` は、作る会話。画面から利用者が作るときは `None`
    pub fn begin_worktree(
        &mut self,
        operation: &Operation<'_>,
        me: Option<ThreadId>,
        new: &NewWorktree,
    ) -> Result<Making, ChangeError> {
        self.change(|tx| {
            if let Some(items) = requests::recorded(tx, operation.id, &operation.digest())? {
                return Ok(Making::Again(items));
            }
            // 会話が作るなら、そのプロバイダに送れない場所では作れない。利用者には、今のプロバイダがない
            let (from, asker, repository) = match me {
                Some(me) => {
                    let (from, provider, repository) = source(tx, me)?;
                    (from, Some(provider), repository)
                }
                None => (new.from.to_string(), None, registered(tx, new.from)?),
            };
            if from != new.from.to_string() {
                return Err(ChangeError::Stale);
            }
            check_repository(tx, new, &repository)?;
            let key = workspace_path_key(&new.path);
            make_room(tx, &key, new.there)?;
            let at = tx.now();
            guard(tx, new, &key, &repository, asker.as_ref(), &at)?;
            let made = tx.new_id().map_err(StoreError::from)?;
            tx.conn().execute(
                "INSERT INTO workspaces (id, name, kind, path, path_key, repository_id, made_from, making,
                     created_at, archived_at)
                 VALUES (?1, ?2, 'worktree', ?3, ?4, ?5, ?6, 'now', ?7, ?7)",
                params![made.to_string(), new.name, new.path, key, repository, from, at],
            )?;
            Ok(Making::Now(made))
        })
    }

    /// できた。作業場所として使えるようにする
    pub fn finish_worktree(
        &mut self,
        operation: &Operation<'_>,
        made: Ulid,
    ) -> Result<Applied, ChangeError> {
        let made = made.to_string();
        self.apply(operation, |tx| {
            let sql =
                "SELECT 1 FROM workspaces AS w JOIN repositories AS r ON r.id = w.repository_id
                       WHERE w.id = ?1 AND r.frozen_at NOTNULL";
            // 作っている間に、利用者が凍結した
            if tx.conn().prepare(sql)?.exists([&made])? {
                return Err(ChangeError::Blocked(FROZEN));
            }
            let sql = "UPDATE workspaces SET making = NULL, archived_at = NULL, rev = rev + 1
                       WHERE id = ?1 AND making = 'now' RETURNING rev";
            let rev = tx.conn().query_row(sql, [&made], |row| row.get(0));
            let rev = rev.optional()?.ok_or(ChangeError::NotThere("作業場所"))?;
            Ok(vec![item("workspace", &made, Some(rev), true)])
        })
    }

    /// 会話の作業場所を替える。次に送るTurnから効く。今応答しているCLIは、前の場所のまま。`there` は、フォルダを
    /// 今も開けるか。
    ///
    /// 移れるのは、今の場所と、この会話が前にいた場所、そのどれかから作った作業場所だけ。ほかは、ないのと同じ答えに
    /// する。起動されただけの場所の、元の場所へは行けない
    pub fn use_workspace(
        &mut self,
        operation: &Operation<'_>,
        me: ThreadId,
        to: Ulid,
        there: bool,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let (me, to) = (id(me.0), to.to_string());
            if with::standing(tx.conn(), &me)? != Standing::Open {
                return Err(ChangeError::Closed);
            }
            let sql = "WITH been (id) AS (SELECT workspace_id FROM threads WHERE id = ?1
                           UNION SELECT workspace_id FROM sessions WHERE thread_id = ?1)
                       SELECT w.path_key, t.provider, EXISTS (SELECT 1 FROM repositories
                           WHERE id = w.repository_id AND frozen_at NOTNULL)
                       FROM workspaces AS w JOIN threads AS t ON t.id = ?1
                       WHERE w.id = ?2 AND w.archived_at IS NULL
                           AND (w.id IN (SELECT id FROM been) OR w.made_from IN (SELECT id FROM been))";
            let found = tx.conn().query_row(sql, [&me, &to], |row| {
                Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?))
            });
            let found: Option<(_, Option<String>, bool)> = found.optional()?;
            let (key, provider, frozen) = found.ok_or(ChangeError::NotThere("作業場所"))?;
            if frozen {
                let say = "凍結したリポジトリの作業場所には、移れない";
                return Err(ChangeError::Blocked(say));
            }
            let sql = "SELECT path_key, ai FROM path_rules";
            let rules: Vec<(String, AiValue)> =
                rows(tx.conn(), sql, [], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let mut over = rules.iter().filter(|(rule, _)| within(&key, rule));
            if !there || over.any(|(_, ai)| denied(ai, provider.as_deref())) {
                return Err(ChangeError::Blocked(CLOSED));
            }
            let sql = "UPDATE threads SET workspace_id = ?2, rev = rev + 1
                       WHERE id = ?1 AND workspace_id <> ?2";
            if tx.conn().execute(sql, [&me, &to])? > 0 {
                fit_holds(tx)?;
                freeze::try_again(tx, &Resized::Thread(&me))?;
            }
            let sql = "SELECT rev FROM threads WHERE id = ?1";
            let rev = tx.conn().query_row(sql, [&me], |row| row.get(0))?;
            Ok(vec![item("thread", &me, Some(rev), false)])
        })
    }

    /// 作れなかった。`left` なら、作りかけが残っている
    pub fn drop_worktree(&mut self, made: Ulid, left: bool) -> Result<(), ChangeError> {
        self.change(|tx| end(tx, &made.to_string(), left))
    }

    /// 始めるときに呼ぶ。作っている途中で落ちたものを片付ける。`there` は、その場所に何かが残っているか。
    /// 残っていれば、消さずに、利用者に知らせる
    pub fn settle_worktrees(&mut self, there: impl Fn(&str) -> bool) -> Result<(), ChangeError> {
        let sql = "SELECT id, path FROM workspaces WHERE making = 'now' ORDER BY id";
        let read = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?));
        let all: Vec<(String, String)> = rows(&self.conn, sql, [], read)?;
        for (made, path) in all {
            let left = there(&path);
            self.change(|tx| end(tx, &made, left))?;
        }
        Ok(())
    }
}

/// `workspace` の行が `table` になければ、元の作業場所をたどり、いちばん近い、行のある所。どこにもなければ `None`
pub(super) fn holder(
    conn: &Connection,
    workspace: &str,
    table: &str,
) -> Result<Option<String>, TurnError> {
    let sql = format!(
        "WITH RECURSIVE line (id, far) AS (
             SELECT ?1, 0 UNION SELECT w.made_from, far + 1 FROM workspaces AS w JOIN line USING (id)
             WHERE w.made_from NOTNULL AND far < 100)
         SELECT id FROM line WHERE EXISTS (SELECT 1 FROM {table} WHERE workspace_id = line.id)
         ORDER BY far LIMIT 1"
    );
    let mut read = conn.prepare_cached(&sql)?;
    Ok(read.query_row([workspace], |row| row.get(0)).optional()?)
}

/// 移れない場所を断る文。フォルダがないときと、送れない場所で、分けない
const CLOSED: &str = "その作業場所へは移れない。フォルダがないか、この会話では使えない";

/// 会話のプロバイダに、送れないか
fn denied(ai: &AiValue, provider: Option<&str>) -> bool {
    provider.is_none_or(|provider| ai.of(provider) == Access::Deny)
}

const FROZEN: &str = "凍結したリポジトリには、作業場所を作れない";

/// 作る会話の、作業場所、プロバイダ、リポジトリ
fn source(tx: &WriteTx<'_>, me: ThreadId) -> Result<(String, Option<String>, String), ChangeError> {
    let me = id(me.0);
    if with::standing(tx.conn(), &me)? != Standing::Open {
        return Err(ChangeError::Closed);
    }
    let sql = "SELECT w.id, t.provider, w.repository_id FROM threads AS t
               JOIN workspaces AS w ON w.id = t.workspace_id WHERE t.id = ?1";
    let (from, provider, repository): (_, _, Option<String>) =
        tx.conn().query_row(sql, [&me], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
    let none =
        "今の作業場所は、Gitのリポジトリとして登録していない。利用者が、画面で登録し直すと作れる";
    Ok((
        from,
        provider,
        repository.ok_or(ChangeError::Blocked(none))?,
    ))
}

/// 利用者が選んだ作業場所の、リポジトリ
fn registered(tx: &WriteTx<'_>, from: Ulid) -> Result<String, ChangeError> {
    let sql = "SELECT repository_id FROM workspaces WHERE id = ?1 AND archived_at IS NULL";
    let found = tx
        .conn()
        .query_row(sql, [from.to_string()], |row| row.get(0));
    let repository: Option<String> = found.optional()?.ok_or(ChangeError::NotThere("作業場所"))?;
    let none = "この作業場所は、Gitのリポジトリとして登録していない。登録し直すと作れる";
    repository.ok_or(ChangeError::Blocked(none))
}

/// 登録したときと同じリポジトリで、凍結していないこと。履歴が混じっていれば、混じった先の凍結も見る
fn check_repository(
    tx: &mut WriteTx<'_>,
    new: &NewWorktree,
    repository: &str,
) -> Result<(), ChangeError> {
    if repository_of(tx, &new.git, Some(repository.into()))? != repository {
        let say = "今の作業場所のリポジトリが、登録したときと替わっている。利用者が、画面で登録し直すと作れる";
        return Err(ChangeError::Blocked(say));
    }
    let mut ids = new.git.roots.clone();
    ids.push(repository.into());
    let known = known_repositories(tx.conn(), &ids, &[])?;
    match known.iter().any(|one| one.rule.frozen) {
        true => Err(ChangeError::Blocked(FROZEN)),
        false => Ok(()),
    }
}

/// 同じ場所の行がないこと。前に途中で止まり、フォルダももうなければ、行を消して、使えるようにする。
/// ほかの作業場所の中か、中にほかの作業場所がある場所も断る
fn make_room(tx: &WriteTx<'_>, key: &str, there: bool) -> Result<(), ChangeError> {
    let sql = "SELECT id, path_key, making FROM workspaces";
    let all: Vec<(String, String, Option<String>)> = rows(tx.conn(), sql, [], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    for (other, place, making) in all {
        if place == key {
            let say = match making.as_deref() {
                Some("now") => {
                    "その名前の作業場所を、今、作っている。自分の操作なら、終わるのを待って、同じ操作IDで送り直す"
                }
                Some(_) if !there => {
                    let sql = "DELETE FROM workspaces WHERE id = ?1";
                    tx.conn().execute(sql, [other])?;
                    continue;
                }
                Some(_) => {
                    "その名前の作業場所は、前に作る途中で止まり、作りかけが残っている。別の名前にするか、利用者に\
                     片付けてもらう"
                }
                None => "その名前の作業場所が、もうある",
            };
            return Err(ChangeError::Blocked(say));
        }
        if within(key, &place) || within(&place, key) {
            return unfit();
        }
    }
    Ok(())
}

/// 送れない場所の規則を確かめ、引き継ぐ。
///
/// 元のリポジトリの中に送れない場所があると、新しい作業場所には、同じ中身が、規則のない場所に出る。同じリポジトリの、
/// 登録したどの作業場所の規則も、新しい場所の同じ所に足す。重なれば、厳しい方にする
fn guard(
    tx: &WriteTx<'_>,
    new: &NewWorktree,
    key: &str,
    repository: &str,
    asker: Option<&Option<String>>,
    at: &str,
) -> Result<(), ChangeError> {
    let denied = |ai: &AiValue| asker.is_some_and(|provider| denied(ai, provider.as_deref()));
    let sql = "SELECT path_key, path, ai FROM path_rules";
    let rules: Vec<(String, String, AiValue)> = rows(tx.conn(), sql, [], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    let sql = "SELECT path_key FROM workspaces WHERE repository_id = ?1";
    let places: Vec<String> = rows(tx.conn(), sql, [repository], |row| row.get(0))?;
    // 写す所の区切りは、新しい作業場所の書き方にそろえる
    let native = new.path.contains(std::path::MAIN_SEPARATOR);
    let separator = if native {
        std::path::MAIN_SEPARATOR_STR
    } else {
        "/"
    };
    let mut found: BTreeMap<String, AiValue> = BTreeMap::new();
    for (rule, path, ai) in &rules {
        if within(key, rule) {
            if denied(ai) {
                return unfit();
            }
            continue;
        }
        for place in &places {
            // 作業場所の中の所。作業場所ごと覆う規則なら、新しい場所の全部
            let inside = match within(rule, place) {
                true => last_parts(path, depth(rule) - depth(place)),
                false if within(place, rule) => String::new(),
                false => continue,
            };
            if inside.is_empty() && denied(ai) {
                return unfit();
            }
            let to = format!("{}{}", new.path, inside.replace('/', separator));
            let ai = found.get(&to).map_or(ai.clone(), |had| had.strictest(ai));
            found.insert(to, ai);
        }
    }
    for (path, ai) in found {
        let key = workspace_path_key(&path);
        let had = rules.iter().find(|(rule, ..)| *rule == key);
        let ai = had.map_or(ai.clone(), |(_, _, had)| had.strictest(&ai));
        tx.conn().execute(
            "INSERT INTO path_rules (path_key, path, ai, added_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT DO UPDATE SET ai = ?3",
            params![key, path, ai, at],
        )?;
    }
    Ok(())
}

fn depth(key: &str) -> usize {
    key.split('/').filter(|part| !part.is_empty()).count()
}

/// 終わりの `count` 個のフォルダ。初めに `/` が付く
fn last_parts(path: &str, count: usize) -> String {
    let path = path.replace('\\', "/");
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let last = &parts[parts.len().saturating_sub(count)..];
    last.iter().map(|part| format!("/{part}")).collect()
}

/// 作るのをやめる。残っていなければ、行と、一緒に足した規則を消す
fn end(tx: &mut WriteTx<'_>, made: &str, left: bool) -> Result<(), ChangeError> {
    let sql = "SELECT path, path_key, created_at FROM workspaces WHERE id = ?1 AND making = 'now'";
    let found = tx.conn().query_row(sql, [made], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    });
    let Some((path, key, at)) = found.optional()? else {
        return Ok(());
    };
    if left {
        let sql = "UPDATE workspaces SET making = 'left', rev = rev + 1 WHERE id = ?1";
        tx.conn().execute(sql, [made])?;
        let notice = Notice {
            kind: "worktree_left".into(),
            thread: None,
            body: json!({ "workspace": made, "place": path }),
            once: None,
        };
        with::notify(tx, &notice)?;
        return Ok(());
    }
    let sql = "SELECT path_key FROM path_rules WHERE added_at = ?1";
    let rules: Vec<String> = rows(tx.conn(), sql, [&at], |row| row.get(0))?;
    for rule in rules.iter().filter(|rule| within(rule, &key)) {
        let sql = "DELETE FROM path_rules WHERE path_key = ?1";
        tx.conn().execute(sql, [rule])?;
    }
    let sql = "DELETE FROM workspaces WHERE id = ?1";
    tx.conn().execute(sql, [made])?;
    Ok(())
}
