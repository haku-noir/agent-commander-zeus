//! 会話が作る作業場所（worktree）の登録（docs/DETAIL.md 10章「作業場所を作る」）。
//!
//! Gitを動かす前に、行を「作っている」（`making` が `now`）で入れ、終わったら使えるようにする。同じ場所を同時に
//! 作っても、行を入れられるのは一つだけ。作っている間も、禁止、凍結、送れない場所の規則が効く。途中で落ちた分は、
//! [`Writer::settle_worktrees`] が、始めるときに見つける。

use std::collections::BTreeMap;

use acz_os_platform::workspace_path_key;
use acz_rules::ThreadId;
use rusqlite::{OptionalExtension, params};
use serde_json::json;

use super::names::id;
use super::places::{item, repository_of};
use super::push::known_repositories;
use super::read::rows;
use super::with::{self, Notice};
use super::{ChangeError, GitPlace, Standing};
use crate::ai::{Access, AiValue};
use crate::db::{WriteTx, Writer};
use crate::redact::within;
use crate::{Applied, Item, Operation, StoreError, Ulid, requests};

/// 使えない場所を断る文。**どのわけでも、同じ文にする。** 送れない場所があることを、知らせないため
pub const UNFIT: &str = "その名前では、作業場所を作れない。置く先が、使えない場所に当たる。別の名前にしても\
     同じなら、利用者に、置く場所を尋ねる";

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
    /// 作り始める。操作IDは、まだ残さない。途中で落ちたら、同じ操作IDで送り直しても、作れたとは答えない
    pub fn begin_worktree(
        &mut self,
        operation: &Operation<'_>,
        me: ThreadId,
        new: &NewWorktree,
    ) -> Result<Making, ChangeError> {
        self.change(|tx| {
            if let Some(items) = requests::recorded(tx, operation.id, &operation.digest())? {
                return Ok(Making::Again(items));
            }
            let (from, provider, repository) = source(tx, me)?;
            if from != new.from.to_string() {
                return Err(ChangeError::Stale);
            }
            check_repository(tx, new, &repository)?;
            let key = workspace_path_key(&new.path);
            make_room(tx, &key, new.there)?;
            let at = tx.now();
            guard(tx, new, &key, &repository, provider.as_deref(), &at)?;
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
    provider: Option<&str>,
    at: &str,
) -> Result<(), ChangeError> {
    let denied = |ai: &AiValue| provider.is_none_or(|provider| ai.of(provider) == Access::Deny);
    let sql = "SELECT path_key, path, ai FROM path_rules";
    let rules: Vec<(String, String, AiValue)> = rows(tx.conn(), sql, [], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    let sql = "SELECT path_key FROM workspaces WHERE repository_id = ?1";
    let places: Vec<String> = rows(tx.conn(), sql, [repository], |row| row.get(0))?;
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
            let to = format!("{}{inside}", new.path);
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
