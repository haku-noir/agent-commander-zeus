//! 作業場所、会話、設定、覚えたブラウザを、作る口と変える口。Turnの状態は変えない。

use acz_os_platform::workspace_path_key;
use acz_rules::{Audience, BindScene, Chooser, PushPolicy, RepositoryRule, ThreadId};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::actors::{self, ActorRefusal, Choosing};
use super::checks::MOST_WORDS;
use super::freeze::fit_holds;
use super::freeze::{self, Resized};
use super::names::{id, number};
use super::profiles::ProfileContent;
use super::push::{KnownRepository, PushFrom, known_repositories, repository};
use super::with::{self, Notice};
use super::{Standing, TurnError, limit, profiles};
use crate::ai::AiValue;
use crate::db::{WriteTx, Writer, generation};
use crate::{Applied, Item, Operation, StoreError, Ulid};

pub(crate) const APPROVAL_MODE: &str = "approval_mode";
/// 承認モードの名前。多く尋ねるものから。`acz-tool-rules` の `ApprovalMode` と、同じ並び
pub const APPROVAL_MODES: [&str; 5] = ["request_review", "default", "auto", "turbo", "full_access"];

/// 設定の値（JSON）の、[`APPROVAL_MODES`] での位置。決めていなければ `default`、読めない名前なら、最も多く尋ねるもの
pub(crate) fn mode_rank(value: Option<&str>) -> usize {
    let Some(value) = value else { return 1 };
    let name = serde_json::from_str::<String>(value).unwrap_or_default();
    let mut all = APPROVAL_MODES.iter();
    all.position(|one| *one == name).unwrap_or(0)
}
pub(crate) const PASS_NAMES: &str = "pass_names";

/// 変えられなかったわけ。何も変えていない
#[derive(Debug, thiserror::Error)]
pub enum ChangeError {
    #[error("{0}がない")]
    NotThere(&'static str),
    #[error("片付けた会話は、変えられない")]
    Closed,
    #[error("凍結したリポジトリの作業場所では、新しい会話を始められない")]
    Frozen,
    /// 渡した内容を、別のプロバイダへ送ってよいかを確かめる所がまだない（9章）
    #[error("最初の入力を送った後は、プロバイダを変えられない")]
    ProviderFixed,
    #[error("応答しているか、始めている途中なので、替えられない")]
    Busy,
    /// どこが送れないかは、確かめる口が示す
    #[error("送れないやり取りがある。どうするかを選んでから、替える")]
    Unsendable,
    #[error("この会話は、そのプロバイダに送れない設定になっている")]
    Denied,
    #[error("この許しは、もう効いていないか、今の設定ではまとめて許せない")]
    NotInEffect,
    #[error("「このPCだけ」のリポジトリでは、pushの方針は「禁止」だけ")]
    LocalOnly,
    #[error("この操作をする権限がない")]
    NotPermitted,
    /// どこが広いかは、言わない
    #[error("自分より広い役割は、起動できない")]
    Wider,
    #[error("プロバイダを決める。役割にも書いていない")]
    NoProvider,
    #[error("同じ名前の役割が、もうある")]
    Taken,
    /// 見ていたものと、今のものが違う
    #[error("見た後に変わっている。読み直してから、もう一度直す")]
    Stale,
    /// 何番目かだけを示す。語は出さない（ACZ-33）
    #[error("探す語の{}番目は、もう一方の種類で、もうある。種類を変えるなら、先に消す", .at + 1)]
    OtherKind { at: usize },
    #[error("探す語は、合わせて{MOST_WORDS}まで。今は{now}ある")]
    TooManyWords { now: u64 },
    /// 文は入れない（ACZ-21）
    #[error("現在地を直せない")]
    Note(acz_rules::NoteRefusal),
    #[error("まだ一度も応答していない会話では、エージェントは現在地を書けない")]
    NotAnswering,
    /// 今はできない。わけは、そのまま返す
    #[error("{0}")]
    Blocked(&'static str),
    #[error(transparent)]
    Actor(#[from] ActorRefusal),
    #[error(transparent)]
    Store(#[from] TurnError),
}

pub(super) fn write_setting(
    tx: &mut WriteTx<'_>,
    key: &str,
    value: &Value,
) -> Result<(), TurnError> {
    let at = tx.now();
    tx.conn().execute(
        "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT DO UPDATE SET value = ?2, updated_at = ?3",
        params![key, value.to_string(), at],
    )?;
    Ok(())
}

impl From<acz_rules::NoteRefusal> for ChangeError {
    fn from(why: acz_rules::NoteRefusal) -> Self {
        match why {
            acz_rules::NoteRefusal::Stale => Self::Stale,
            why => Self::Note(why),
        }
    }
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
    /// 見つかった、最初のコミットの全部。リポジトリを見分ける。まだコミットがなければ、空
    pub roots: Vec<String>,
    /// 履歴が途中までしかないので、ほかにも最初のコミットがあるかもしれない
    pub cut: bool,
}

#[derive(Debug, Clone)]
pub struct NewThread {
    pub title: Option<String>,
    pub workspace: Ulid,
    /// `None` なら、使えるもののうち、いちばん古いもの
    pub profile: Option<Ulid>,
    /// `None` なら、Profileの値。ここで決めた後は、Profileを直しても替わらない
    pub provider: Option<String>,
    /// 書いたものだけが、Profileの値より先に使われる
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// 会話の行で、画面から変えられるもの。書いたものだけを変える
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadChange {
    /// 書き換えの元になった、会話の更新番号とDBの世代。どちらかが違えば、何も変えずに断る
    pub seen: Option<(i64, Ulid)>,
    pub title: Option<String>,
    /// まだ題がないときだけ、題にする
    pub title_if_none: Option<String>,
    pub provider: Option<String>,
    /// `Some(None)` は、プロバイダの初めの値に戻す
    pub model: Option<Option<String>>,
    pub effort: Option<Option<String>>,
}

/// リポジトリの設定で、画面から変えられるもの。書いたものだけを変える
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepositoryChange {
    pub audience: Option<Audience>,
    pub policy: Option<PushPolicy>,
    /// 画面が見ていた区分と方針。今と違えば、何も変えずに [`ChangeError::Stale`]
    pub seen: Option<(Option<Audience>, Option<PushPolicy>)>,
}

/// 画面から変えられる設定。書いたものだけを変える
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingChange {
    /// 名前は、`acz-tool-rules` が決める
    pub approval_mode: Option<String>,
    pub auto_resume: Option<bool>,
    /// 足すのではなく、置き換える
    pub pass_names: Option<Vec<String>>,
}

/// 製品をつなぐときに結ぶ、担当。書いたものだけを変える
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkSeats {
    /// 利用者。`wmh:actor/<ID>`
    pub user: Option<String>,
    /// ACZ自身の、自動処理の担当
    pub automation: Option<String>,
    /// KBPだけで使うときの、利用者の名前。`Some(None)` なら消す
    pub kbp_user: Option<Option<String>>,
    /// KBPだけで使うときの、ACZ自身の自動処理の名前。`Some(None)` なら消す
    pub kbp_automation: Option<Option<String>>,
}

impl Writer {
    /// 設定を変える。遅れて届いた送り直しで、後の変更を元に戻さないよう、操作IDで一度だけ行う。
    ///
    /// `as_seen` には、今の承認モード（保存してある名前）と、渡す名前を渡す。`false` なら、何も変えずに
    /// [`ChangeError::Stale`]。ほかの画面で厳しくした分を、知らずに緩めないため
    pub fn change_settings(
        &mut self,
        operation: &Operation<'_>,
        change: &SettingChange,
        as_seen: impl FnOnce(Option<&str>, &[String]) -> bool,
    ) -> Result<Applied, ChangeError> {
        let all = [
            (
                APPROVAL_MODE,
                change.approval_mode.as_ref().map(|name| json!(name)),
            ),
            (limit::AUTO_RESUME, change.auto_resume.map(|on| json!(on))),
            (
                PASS_NAMES,
                change.pass_names.as_ref().map(|names| json!(names)),
            ),
        ];
        self.apply(operation, |tx| {
            let mode = super::screen::setting(tx.conn(), APPROVAL_MODE)?;
            let mode = mode.map(|value| serde_json::from_str::<String>(&value));
            let mode = mode.transpose().map_err(StoreError::from)?;
            if !as_seen(mode.as_deref(), &pass_names(tx.conn())?) {
                return Err(ChangeError::Stale);
            }
            for (key, value) in all {
                if let Some(value) = value {
                    write_setting(tx, key, &value)?;
                }
            }
            Ok::<_, ChangeError>(vec![])
        })
    }

    /// 製品をつなぐか、外す。結んだ担当も、同じ保存で決める。操作IDで一度だけ行う
    pub fn link_product(
        &mut self,
        operation: &Operation<'_>,
        product: &str,
        on: bool,
        seats: &LinkSeats,
    ) -> Result<Applied, TurnError> {
        self.apply(operation, |tx| {
            let mut linked = actors::linked(tx.conn())?;
            linked.retain(|one| one != product);
            linked.extend(on.then(|| product.to_owned()));
            linked.sort();
            write_setting(tx, actors::LINKED, &json!(linked))?;
            for (key, actor) in [
                (actors::USER, &seats.user),
                (actors::AUTOMATION, &seats.automation),
            ] {
                if let Some(actor) = actor {
                    write_setting(tx, key, &json!(actor))?;
                }
            }
            for (key, name) in [
                (actors::KBP_USER, &seats.kbp_user),
                (actors::KBP_AUTOMATION, &seats.kbp_automation),
            ] {
                match name {
                    Some(Some(name)) => write_setting(tx, key, &json!(name))?,
                    Some(None) => {
                        let sql = "DELETE FROM settings WHERE key = ?1";
                        let gone = tx.conn().execute(sql, [key]);
                        gone.map_err(StoreError::from)?;
                    }
                    None => {}
                }
            }
            Ok(vec![])
        })
    }

    /// 公開の区分とpushの方針を決める。「このPCだけ」にすると、方針は禁止になる。ほかの区分に替えても、禁止は残る。
    ///
    /// 非公開でなくなるか、禁止になると、効いているまとめての許しは、表の決まりで終わる
    pub fn change_repository(
        &mut self,
        operation: &Operation<'_>,
        repository: &str,
        change: &RepositoryChange,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let known = known_repositories(tx.conn(), &[repository.into()], &[])?;
            let mut known = known.into_iter().filter(|one| one.id == repository);
            let mut rule = known
                .next()
                .ok_or(ChangeError::NotThere("リポジトリ"))?
                .rule;
            let now = (rule.audience, rule.policy.clone());
            if change.seen.as_ref().is_some_and(|seen| *seen != now) {
                return Err(ChangeError::Stale);
            }
            rule.audience = change.audience.or(rule.audience);
            rule.policy = change.policy.clone().or(rule.policy);
            if rule.audience == Some(Audience::Local) {
                if change
                    .policy
                    .as_ref()
                    .is_some_and(|to| *to != PushPolicy::Deny)
                {
                    return Err(ChangeError::LocalOnly);
                }
                rule.policy = Some(PushPolicy::Deny);
            }
            write_rule(tx, repository, &rule)?;
            Ok(vec![item("repository", repository, None, false)])
        })
    }

    /// 作業場所を登録する。もうある場所なら、その行を返す。Gitの様子が変わっていれば、合わせる
    pub fn add_workspace(
        &mut self,
        operation: &Operation<'_>,
        new: &NewWorkspace,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let key = workspace_path_key(&new.path);
            let making = "SELECT 1 FROM workspaces WHERE path_key = ?1 AND making = 'now'";
            if tx.conn().prepare(making)?.exists([&key])? {
                let say = "その場所には、会話が、作業場所を作っている途中";
                return Err(ChangeError::Blocked(say));
            }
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
                        "UPDATE workspaces SET archived_at = NULL, making = NULL, rev = rev + 1,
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
            // 別のリポジトリに結び付け直すと、凍結が移ることがある
            fit_holds(tx)?;
            let sql = "SELECT rev FROM workspaces WHERE id = ?1";
            let rev: i64 = tx.conn().query_row(sql, [&me], |row| row.get(0))?;
            Ok(vec![item("workspace", &me, Some(rev), created)])
        })
    }

    /// 作業場所を片付ける。一覧と、新しい会話の選び先から外すだけで、フォルダとブランチは消さない。同じ場所を
    /// 登録し直すと戻る
    pub fn archive_workspace(
        &mut self,
        operation: &Operation<'_>,
        workspace: Ulid,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let (me, at) = (workspace.to_string(), tx.now());
            let sql = "UPDATE workspaces SET archived_at = ?2, rev = rev + 1
                       WHERE id = ?1 AND archived_at IS NULL AND making IS NULL RETURNING rev";
            let rev = tx.conn().query_row(sql, [&me, &at], |row| row.get(0));
            let rev = rev.optional()?.ok_or(ChangeError::NotThere("作業場所"))?;
            Ok(vec![item("workspace", &me, Some(rev), false)])
        })
    }

    /// 利用者が、担当なしの会話を作る。値は、どのプロバイダにも送れるもので始める（9章）
    pub fn add_thread(
        &mut self,
        operation: &Operation<'_>,
        new: &NewThread,
    ) -> Result<Applied, ChangeError> {
        self.add_thread_with(operation, new, &Choosing::default())
    }

    /// 担当も選んで、会話を作る。新しい担当は、利用者が登録する
    pub fn add_thread_with(
        &mut self,
        operation: &Operation<'_>,
        new: &NewThread,
        choosing: &Choosing,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let (who, items) = make_thread(tx, new, None, &AiValue::open(), |_, _| Ok(()))?;
            actors::choose(tx, who, BindScene::UserCreates, Chooser::User, choosing)?;
            Ok(items)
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
            if let Some((rev, form)) = change.seen {
                // 秘密を消すと番号が上がり、控えから戻すと世代が替わる。前に読んだ文を、書き戻さない
                let sql = "SELECT rev FROM threads WHERE id = ?1";
                let now: i64 = tx.conn().query_row(sql, [&me], |row| row.get(0))?;
                if (now, generation(tx.conn())?) != (rev, form) {
                    return Err(ChangeError::Stale);
                }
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
            let mut switched = false;
            if let Some(title) = &change.title {
                set("title", Some(title))?;
            }
            if let Some(title) = &change.title_if_none {
                let sql = "UPDATE threads SET title = ?2, rev = rev + 1 WHERE id = ?1 AND title IS NULL";
                tx.conn().execute(sql, params![me, title])?;
            }
            if let Some(provider) = &change.provider {
                switched = set("provider", Some(provider))? > 0;
            }
            if let Some(model) = &change.model {
                set("model", model.as_ref())?;
            }
            if let Some(effort) = &change.effort {
                set("effort", effort.as_ref())?;
            }
            if switched {
                freeze::try_again(tx, &Resized::Thread(&me))?;
            }
            let sql = "SELECT rev FROM threads WHERE id = ?1";
            let rev: i64 = tx.conn().query_row(sql, [&me], |row| row.get(0))?;
            Ok(vec![item("thread", &me, Some(rev), false)])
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

    /// KBPの、WMHの報告と文書の読み直しが残っているかを覚える
    pub fn set_kbp_unsearched(&mut self, left: bool) -> Result<(), TurnError> {
        self.set(actors::KBP_UNSEARCHED, &json!(left))
    }

    fn set(&mut self, key: &str, value: &Value) -> Result<(), TurnError> {
        self.change(|tx| write_setting(tx, key, value))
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

/// 会話の行を作る。`by` は、起動した会話。`ai` は、初めの「送ってよい先」で、そこに送れないプロバイダでは作らない。
/// `check` は、使うProfileを見て、作ってよいかを決める
pub(super) fn make_thread(
    tx: &mut WriteTx<'_>,
    new: &NewThread,
    by: Option<ThreadId>,
    ai: &AiValue,
    check: impl FnOnce(&Connection, &ProfileContent) -> Result<(), ChangeError>,
) -> Result<(ThreadId, Vec<Item>), ChangeError> {
    let sql = "SELECT 1 FROM workspaces WHERE id = ?1 AND archived_at IS NULL";
    if !tx
        .conn()
        .prepare(sql)?
        .exists([new.workspace.to_string()])?
    {
        return Err(ChangeError::NotThere("作業場所"));
    }
    let profile = match new.profile {
        Some(profile) => Some(profile),
        None => profiles::oldest(tx.conn())?,
    };
    let profile = profile.map(|profile| profiles::latest(tx.conn(), &profile.to_string()));
    let profile = profile.transpose()?.flatten();
    let profile = profile.filter(|profile| !profile.archived);
    let profile = profile.ok_or(ChangeError::NotThere("Profile"))?;
    check(tx.conn(), &profile.content)?;
    let provider = new.provider.clone().or(profile.content.run.provider);
    let provider = provider.ok_or(ChangeError::NoProvider)?;
    if !ai.allows(&provider) {
        return Err(ChangeError::Denied);
    }
    let sql = "SELECT 1 FROM workspaces AS w JOIN repositories AS r ON r.id = w.repository_id
               WHERE w.id = ?1 AND r.frozen_at IS NOT NULL";
    if tx
        .conn()
        .prepare(sql)?
        .exists([new.workspace.to_string()])?
    {
        return Err(ChangeError::Frozen);
    }
    let (me, at) = (tx.new_id().map_err(StoreError::from)?.to_string(), tx.now());
    tx.conn().execute(
        "INSERT INTO threads (id, title, workspace_id, profile_id, provider, model, effort, ai,
             created_at, started_by)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            me,
            new.title,
            new.workspace.to_string(),
            profile.id,
            provider,
            new.model,
            new.effort,
            ai,
            at,
            by.map(|by| id(by.0))
        ],
    )?;
    let who = ThreadId(number(&me)?);
    Ok((who, vec![item("thread", &me, Some(1), true)]))
}

/// 利用者が足した、エージェントに渡す環境変数の名前
pub(super) fn pass_names(conn: &Connection) -> Result<Vec<String>, TurnError> {
    let value = super::screen::setting(conn, PASS_NAMES)?;
    let names = value.map(|value| serde_json::from_str(&value));
    let names = names.transpose().map_err(StoreError::from)?;
    Ok(names.unwrap_or_default())
}

pub(super) fn item(kind: &str, me: &str, rev: Option<i64>, created: bool) -> Item {
    Item {
        reference: format!("acz:{kind}/{me}"),
        state: Some("active".into()),
        version: None,
        rev: rev.map(i64::cast_unsigned),
        created,
    }
}

/// 作業場所のリポジトリの行。なければ、公開の区分を決めないまま作る（ACZ-34）。
///
/// エージェントは、作業場所のGitの中身を変えられる。登録し直しで、前の行の禁止と凍結が外れないようにする。
/// 付け替えるのは、次の二つだけで、どちらも、前の行の設定を引き継ぐ。
///
/// - コミットのないときに割り当てたIDの行のほかに、同じ最初のコミットの行が、もうある。
/// - 前のコミットが一つも見つからない。別のリポジトリに置き換わったので、利用者にも知らせる。
pub(super) fn repository_of(
    tx: &mut WriteTx<'_>,
    git: &GitPlace,
    before: Option<String>,
) -> Result<String, ChangeError> {
    let first = git.roots.iter().min().cloned();
    let (before, root) = match (before, first) {
        (Some(before), None) => return Ok(before),
        (None, None) => {
            let made = tx.new_id().map_err(StoreError::from)?.to_string();
            let sql = "INSERT INTO repositories (id) VALUES (?1)";
            tx.conn().execute(sql, [&made])?;
            return Ok(made);
        }
        (before, Some(root)) => {
            let before = before.map(|id| known_repositories(tx.conn(), &[id], &[]));
            (before.transpose()?.and_then(|mut found| found.pop()), root)
        }
    };
    let holds = |known: &KnownRepository| {
        let mut ids = [Some(&known.id), known.root.as_ref()].into_iter().flatten();
        ids.any(|id| git.roots.contains(id))
    };
    // 途中までの履歴では、前のコミットが見えていないだけかもしれない
    if let Some(before) = &before
        && (holds(before) || (before.root.is_some() && git.cut))
    {
        return Ok(before.id.clone());
    }
    let same = known_repositories(tx.conn(), &git.roots, &[])?;
    let to = same.iter().min_by_key(|known| known.root.clone());
    let Some(before) = before else {
        return Ok(match to {
            Some(known) => known.id.clone(),
            None => new_repository(tx, git, root)?,
        });
    };
    let replaced = before.root.is_some();
    let to = match to {
        Some(known) => known.id.clone(),
        None if replaced => new_repository(tx, git, root)?,
        None => {
            let sql = "UPDATE repositories SET root_commit = ?2 WHERE id = ?1";
            tx.conn().execute(sql, [&before.id, &root])?;
            return Ok(before.id);
        }
    };
    let rules = same.into_iter().map(|known| known.rule);
    let rule = rules.fold(before.rule, strictest);
    write_rule(tx, &to, &rule)?;
    if replaced {
        let body = json!({ "before": before.id, "after": to });
        let notice = Notice {
            kind: "repository_replaced".into(),
            thread: None,
            body,
            once: None,
        };
        with::notify(tx, &notice)?;
    } else {
        // 同じリポジトリだと分かった。前の行を使っていた、ほかの作業場所も合わせる
        let sql =
            "UPDATE workspaces SET repository_id = ?2, rev = rev + 1 WHERE repository_id = ?1";
        tx.conn().execute(sql, [&before.id, &to])?;
    }
    Ok(to)
}

fn new_repository(tx: &mut WriteTx<'_>, git: &GitPlace, root: String) -> Result<String, TurnError> {
    let only = git.roots.len() == 1 && !git.cut;
    repository(tx, &PushFrom::New { root, only })
}

/// 二つの設定の、厳しい方。決めていない側は、決めた側に合わせる
fn strictest(a: RepositoryRule, b: RepositoryRule) -> RepositoryRule {
    let audience = |of: &RepositoryRule| match of.audience {
        None => 0,
        Some(Audience::Private) => 1,
        Some(Audience::Public) => 2,
        Some(Audience::Local) => 3,
    };
    RepositoryRule {
        frozen: a.frozen || b.frozen,
        audience: if audience(&a) >= audience(&b) {
            a.audience
        } else {
            b.audience
        },
        policy: match (a.policy, b.policy) {
            (Some(PushPolicy::Deny), _) | (_, Some(PushPolicy::Deny)) => Some(PushPolicy::Deny),
            (Some(PushPolicy::Listed(mut a)), Some(PushPolicy::Listed(b))) => {
                a.retain(|name| b.contains(name));
                Some(PushPolicy::Listed(a))
            }
            (Some(listed @ PushPolicy::Listed(_)), _)
            | (_, Some(listed @ PushPolicy::Listed(_))) => Some(listed),
            (Some(PushPolicy::Confirm), _) | (_, Some(PushPolicy::Confirm)) => {
                Some(PushPolicy::Confirm)
            }
            (None, None) => None,
        },
    }
}

/// リポジトリの行を、`rule` に合わせる。凍結の時刻は、もうあれば変えない
fn write_rule(tx: &mut WriteTx<'_>, id: &str, rule: &RepositoryRule) -> Result<(), TurnError> {
    let audience = rule.audience.map(|audience| match audience {
        Audience::Public => "public",
        Audience::Private => "private",
        Audience::Local => "local",
    });
    let (policy, refs) = match &rule.policy {
        // 「このPCだけ」は、禁止と一緒にしか書けない
        _ if audience == Some("local") => (Some("deny"), None),
        None => (None, None),
        Some(PushPolicy::Deny) => (Some("deny"), None),
        Some(PushPolicy::Confirm) => (Some("confirm"), None),
        Some(PushPolicy::Listed(refs)) => (Some("listed"), Some(json!(refs).to_string())),
    };
    let at = rule.frozen.then(|| tx.now());
    tx.conn().execute(
        "UPDATE repositories SET audience = ?2, push_policy = ?3, push_refs = ?4,
             frozen_at = ifnull(frozen_at, ?5) WHERE id = ?1",
        params![id, audience, policy, refs, at],
    )?;
    Ok(())
}
