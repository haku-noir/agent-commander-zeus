//! 作業場所、会話、設定、覚えたブラウザを、作る口と変える口。Turnの状態は変えない。

use acz_os_platform::workspace_path_key;
use acz_rules::ThreadId;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::names::{id, number};
use super::push::{PushFrom, repository};
use super::with;
use super::{Standing, TurnError};
use crate::ai::AiValue;
use crate::db::{WriteTx, Writer};
use crate::{Applied, Item, Operation, StoreError, Ulid};

pub(super) const APPROVAL_MODE: &str = "approval_mode";
pub(super) const PASS_NAMES: &str = "pass_names";

/// 変えられなかったわけ。何も変えていない
#[derive(Debug, thiserror::Error)]
pub enum ChangeError {
    #[error("{0}がない")]
    NotThere(&'static str),
    #[error("片付けた会話は、変えられない")]
    Closed,
    /// 渡した内容を、別のプロバイダへ送ってよいかを確かめる所がまだない（9章）
    #[error("最初の入力を送った後は、プロバイダを変えられない")]
    ProviderFixed,
    #[error(transparent)]
    Store(#[from] TurnError),
}

impl From<StoreError> for ChangeError {
    fn from(error: StoreError) -> Self {
        Self::Store(error.into())
    }
}

impl From<rusqlite::Error> for ChangeError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.into())
    }
}

#[derive(Debug, Clone)]
pub struct NewWorkspace {
    pub name: String,
    /// 絶対の場所
    pub path: String,
    /// Gitのリポジトリなら
    pub git: Option<GitPlace>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitPlace {
    pub worktree: bool,
    pub root: Root,
}

/// 最初のコミット。リポジトリを見分ける
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Root {
    /// まだコミットがないか、履歴が途中までしかない。IDを割り当てる
    Unknown,
    Only(String),
    /// 二つ以上ある。その一つ
    OneOf(String),
}

#[derive(Debug, Clone)]
pub struct NewThread {
    pub title: Option<String>,
    pub workspace: Ulid,
    pub profile: Ulid,
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// 会話の行で、画面から変えられるもの。書いたものだけを変える
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadChange {
    pub title: Option<String>,
    /// まだ題がないときだけ、題にする
    pub title_if_none: Option<String>,
    pub provider: Option<String>,
    /// `Some(None)` は、プロバイダの初めの値に戻す
    pub model: Option<Option<String>>,
    pub effort: Option<Option<String>>,
}

impl Writer {
    /// 作業場所を登録する。もうある場所なら、その行を返す。Gitの様子が変わっていれば、合わせる
    pub fn add_workspace(
        &mut self,
        operation: &Operation<'_>,
        new: &NewWorkspace,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let key = workspace_path_key(&new.path);
            let sql = "SELECT id, repository_id FROM workspaces WHERE path_key = ?1";
            let known = tx.conn().query_row(sql, [&key], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            });
            let known = known.optional()?;
            let before = known.as_ref().and_then(|(_, repository)| repository.clone());
            let repository = match &new.git {
                Some(git) => Some(repository_of(tx, git, before.clone())?),
                None => None,
            };
            let kind = match &new.git {
                None => "folder",
                Some(git) if git.worktree => "worktree",
                Some(_) => "git",
            };
            let (me, created) = match known {
                Some((me, _)) => {
                    // Gitだったものが普通のフォルダに見えても、前のリポジトリの禁止を外さない
                    let changed = repository.is_some() && repository != before;
                    tx.conn().execute(
                        "UPDATE workspaces SET archived_at = NULL, rev = rev + 1,
                             kind = iif(?2, ?3, kind), repository_id = iif(?2, ?4, repository_id)
                         WHERE id = ?1 AND (?2 OR archived_at IS NOT NULL)",
                        params![me, changed, kind, repository],
                    )?;
                    (me, false)
                }
                None => {
                    let (me, at) = (tx.new_id().map_err(StoreError::from)?.to_string(), tx.now());
                    tx.conn().execute(
                        "INSERT INTO workspaces (id, name, kind, path, path_key, repository_id, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![me, new.name, kind, new.path, key, repository, at],
                    )?;
                    (me, true)
                }
            };
            let sql = "SELECT rev FROM workspaces WHERE id = ?1";
            let rev: i64 = tx.conn().query_row(sql, [&me], |row| row.get(0))?;
            Ok(vec![item("workspace", &me, rev, created)])
        })
    }

    /// 使えるProfileの、いちばん古いもの。なければ、中身の空のものを `name` で作る
    pub fn first_profile(&mut self, name: &str) -> Result<Ulid, TurnError> {
        self.change(|tx| {
            let sql = "SELECT id FROM profiles WHERE archived_at IS NULL ORDER BY id LIMIT 1";
            let known = tx.conn().query_row(sql, [], |row| row.get::<_, String>(0));
            if let Some(known) = known.optional()? {
                return Ok(Ulid::from_number(number(&known)?));
            }
            let (me, at) = (tx.new_id().map_err(StoreError::from)?, tx.now());
            let sql = "INSERT INTO profiles (id, name, created_at) VALUES (?1, ?2, ?3)";
            tx.conn().execute(sql, params![me.to_string(), name, at])?;
            tx.conn().execute(
                "INSERT INTO profile_versions (profile_id, version, instructions, run, permissions,
                     skills, context, at)
                 VALUES (?1, 1, '', '{}', '{}', '[]', '{}', ?2)",
                params![me.to_string(), at],
            )?;
            Ok(me)
        })
    }

    /// 会話を作る。値は、どのプロバイダにも送れるもので始める（9章）
    pub fn add_thread(
        &mut self,
        operation: &Operation<'_>,
        new: &NewThread,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            for (table, what, wanted) in [
                ("workspaces", "作業場所", new.workspace),
                ("profiles", "Profile", new.profile),
            ] {
                let sql = format!("SELECT 1 FROM {table} WHERE id = ?1 AND archived_at IS NULL");
                if !tx.conn().prepare(&sql)?.exists([wanted.to_string()])? {
                    return Err(ChangeError::NotThere(what));
                }
            }
            let (me, at) = (tx.new_id().map_err(StoreError::from)?.to_string(), tx.now());
            tx.conn().execute(
                "INSERT INTO threads (id, title, workspace_id, profile_id, provider, model, effort, ai,
                     created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    me,
                    new.title,
                    new.workspace.to_string(),
                    new.profile.to_string(),
                    new.provider,
                    new.model,
                    new.effort,
                    AiValue::open(),
                    at
                ],
            )?;
            Ok(vec![item("thread", &me, 1, true)])
        })
    }

    /// 会話の行を変える。変わらなければ、更新番号も進めない
    pub fn change_thread(
        &mut self,
        operation: &Operation<'_>,
        who: ThreadId,
        change: &ThreadChange,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let me = id(who.0);
            match with::standing(tx.conn(), &me)? {
                Standing::Open => {}
                Standing::Archived => return Err(ChangeError::Closed),
                Standing::Erased => return Err(ChangeError::NotThere("会話")),
            }
            let sent = "SELECT 1 FROM turns WHERE thread_id = ?1 AND sent_at IS NOT NULL
                        UNION ALL SELECT 1 FROM sessions WHERE thread_id = ?1";
            let other = "SELECT 1 FROM threads WHERE id = ?1 AND provider IS NOT ?2";
            if let Some(provider) = &change.provider
                && tx.conn().prepare(other)?.exists([&me, provider])?
                && tx.conn().prepare(sent)?.exists([&me])?
            {
                return Err(ChangeError::ProviderFixed);
            }
            let set = |column: &str, value: Option<&String>| -> rusqlite::Result<usize> {
                let sql = format!(
                    "UPDATE threads SET {column} = ?2, rev = rev + 1 WHERE id = ?1 AND {column} IS NOT ?2"
                );
                tx.conn().execute(&sql, params![me, value])
            };
            if let Some(title) = &change.title {
                set("title", Some(title))?;
            }
            if let Some(title) = &change.title_if_none {
                let sql = "UPDATE threads SET title = ?2, rev = rev + 1 WHERE id = ?1 AND title IS NULL";
                tx.conn().execute(sql, params![me, title])?;
            }
            if let Some(provider) = &change.provider {
                set("provider", Some(provider))?;
            }
            if let Some(model) = &change.model {
                set("model", model.as_ref())?;
            }
            if let Some(effort) = &change.effort {
                set("effort", effort.as_ref())?;
            }
            let sql = "SELECT rev FROM threads WHERE id = ?1";
            let rev: i64 = tx.conn().query_row(sql, [&me], |row| row.get(0))?;
            Ok(vec![item("thread", &me, rev, false)])
        })
    }

    /// 承認モード。名前は、`acz-tool-rules` が決める
    pub fn set_approval_mode(&mut self, name: &str) -> Result<(), TurnError> {
        self.set(APPROVAL_MODE, &json!(name))
    }

    /// エージェントのプロセスに、決まった一覧のほかに渡す、環境変数の名前
    pub fn set_pass_names(&mut self, names: &[String]) -> Result<(), TurnError> {
        self.set(PASS_NAMES, &json!(names))
    }

    fn set(&mut self, key: &str, value: &Value) -> Result<(), TurnError> {
        self.change(|tx| {
            let at = tx.now();
            tx.conn().execute(
                "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT DO UPDATE SET value = ?2, updated_at = ?3",
                params![key, value.to_string(), at],
            )?;
            Ok(())
        })
    }

    /// 画面を開いたブラウザを覚える。鍵そのものは受け取らず、照合値だけを置く（ACZ-54）
    pub fn add_browser(&mut self, name: &str, digest: &[u8; 32]) -> Result<Ulid, TurnError> {
        self.change(|tx| {
            let (me, at) = (tx.new_id().map_err(StoreError::from)?, tx.now());
            tx.conn().execute(
                "INSERT INTO browsers (id, name, key_digest, added_at, last_used_at)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                params![me.to_string(), name, digest, at],
            )?;
            Ok(me)
        })
    }

    /// 最後に使った時刻を、今にする
    pub fn use_browser(&mut self, browser: Ulid) -> Result<(), TurnError> {
        self.change(|tx| {
            let at = tx.now();
            let sql = "UPDATE browsers SET last_used_at = ?2 WHERE id = ?1";
            tx.conn().execute(sql, params![browser.to_string(), at])?;
            Ok(())
        })
    }

    /// 知らせを読んだことにする。`None` なら、すべて。変えた数を返す
    pub fn read_notices(&mut self, notice: Option<Ulid>) -> Result<usize, TurnError> {
        self.change(|tx| {
            let at = tx.now();
            Ok(tx.conn().execute(
                "UPDATE notifications SET read_at = ?1
                 WHERE read_at IS NULL AND (?2 IS NULL OR id = ?2)",
                params![at, notice.map(|id| id.to_string())],
            )?)
        })
    }
}

fn item(kind: &str, me: &str, rev: i64, created: bool) -> Item {
    Item {
        reference: format!("acz:{kind}/{me}"),
        state: Some("active".into()),
        version: None,
        rev: Some(rev.cast_unsigned()),
        created,
    }
}

/// 作業場所のリポジトリの行。なければ、公開の区分を決めないまま作る（ACZ-34）
fn repository_of(
    tx: &mut WriteTx<'_>,
    git: &GitPlace,
    before: Option<String>,
) -> Result<String, ChangeError> {
    let (root, only) = match (&git.root, before) {
        (Root::Unknown, Some(before)) => return Ok(before),
        (Root::Unknown, None) => {
            let made = tx.new_id().map_err(StoreError::from)?.to_string();
            let sql = "INSERT INTO repositories (id) VALUES (?1)";
            tx.conn().execute(sql, [&made])?;
            return Ok(made);
        }
        (Root::Only(root) | Root::OneOf(root), before) => {
            // 割り当てたIDに、最初のコミットを結び付ける。禁止と凍結を引き継ぐため
            if let Some(before) = before {
                let sql = "UPDATE repositories SET root_commit = ?2 WHERE id = ?1
                           AND root_commit IS NULL AND id <> ?2 AND NOT EXISTS (
                               SELECT 1 FROM repositories WHERE id = ?2 OR root_commit = ?2)";
                tx.conn().execute(sql, [&before, root])?;
            }
            (root.clone(), matches!(git.root, Root::Only(_)))
        }
    };
    Ok(repository(tx, &PushFrom::New { root, only })?)
}
