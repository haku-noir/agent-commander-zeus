//! リポジトリの凍結の印（docs/DETAIL.md 10章）。OSの設定は、`acz-broker` が組み合わせる。
//!
//! 効いているまとめての許しは、印を付けると、表の決まりで終わる。
//!
//! 会話を止める理由「凍結」は、印と同じ確定で付け外しする。どこで落ちても、片方だけが残ることはない。

use acz_rules::{Hold, Op, ReleasedBy, Save, Stopper, ThreadId};
use rusqlite::{OptionalExtension, params};

use super::names::{id, number};
use super::push::{settle, tell};
use super::read::rows;
use super::{Answer, Ask, ChangeError, TurnError, With, save, step};
use crate::db::{WriteTx, Writer};
use crate::{Applied, Operation, Ulid};

const REPOSITORY: ChangeError = ChangeError::NotThere("リポジトリ");

/// 登録してある作業場所の、リポジトリと場所
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryPlace {
    pub repository: String,
    pub path: String,
}

impl Writer {
    /// 凍結の印を付け、その作業場所を使っている会話を「凍結」で止める。待っているpushの確認は取り下げて、会話に
    /// 知らせる。もう凍結していても、同じに行う。
    ///
    /// 応答しているものは、次を始めないだけで、まだ動いている。やめさせるのは、実行係
    pub fn freeze_repository(
        &mut self,
        operation: &Operation<'_>,
        repository: &str,
    ) -> Result<Applied, ChangeError> {
        self.apply(operation, |tx| {
            let at = tx.now();
            let sql = "UPDATE repositories SET frozen_at = ifnull(frozen_at, ?2) WHERE id = ?1";
            if tx.conn().execute(sql, params![repository, at])? == 0 {
                return Err(REPOSITORY);
            }
            // 履歴が混じったpushは、別のリポジトリに登録してあることがある
            let sql = "SELECT id, thread_id FROM approvals
                       WHERE kind = 'push' AND state = 'waiting' AND (repository_id = ?1 OR EXISTS (
                           SELECT 1 FROM json_each(subject, '$.repositories'), repositories AS r
                           WHERE r.id = ?1 AND value IN (r.id, r.root_commit)))
                       ORDER BY id";
            let waiting: Vec<(String, String)> = rows(tx.conn(), sql, [repository], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
            for (push, who) in waiting {
                let push = Ulid::from_number(number(&push)?);
                settle(tx, push, "withdrawn", Some("リポジトリを凍結した"))?;
                tell(tx, ThreadId(number(&who)?), push)?;
            }
            fit_holds(tx)?;
            Ok(vec![])
        })
    }

    /// 凍結の印を消し、その作業場所を使っている会話を、続けられるようにする
    pub fn thaw_repository(&mut self, repository: &str) -> Result<(), ChangeError> {
        self.change(|tx| {
            let sql = "UPDATE repositories SET frozen_at = NULL WHERE id = ?1";
            if tx.conn().execute(sql, [repository])? == 0 {
                return Err(REPOSITORY);
            }
            Ok(fit_holds(tx)?)
        })
    }

    /// その作業場所を使っている会話。片付けたものは入らない
    pub fn repository_threads(&self, repository: &str) -> Result<Vec<ThreadId>, TurnError> {
        let sql = "SELECT t.id FROM threads AS t JOIN workspaces AS w ON w.id = t.workspace_id
                   WHERE w.repository_id = ?1 AND t.archived_at IS NULL AND t.deleted_at IS NULL
                   ORDER BY t.id";
        let found: Vec<String> = rows(&self.conn, sql, [repository], |row| row.get(0))?;
        found.iter().map(|id| Ok(ThreadId(number(id)?))).collect()
    }

    /// 凍結したので、応答をやめさせる。止める理由は「凍結」だけにし、解除すると続けられるようにする。
    ///
    /// 会話の持ち主だけが呼ぶ
    pub fn stop_frozen(&mut self, who: ThreadId) -> Result<Answer, TurnError> {
        self.change(|tx| {
            let sql = "SELECT 1 FROM thread_holds WHERE thread_id = ?1 AND reason = 'stopped'
                       AND peer IS NULL";
            let stopped = tx.conn().prepare_cached(sql)?.exists([id(who.0)])?;
            let (by, unwritten) = (Stopper::User, None);
            let with = With {
                end_note: Some("作業場所を凍結したので、応答をやめさせた".into()),
                ..With::default()
            };
            let answer = step(tx, Ask::Op(who, Op::Stop { by, unwritten }), &with)?;
            if !stopped {
                let release = Op::Release {
                    hold: Hold::Stopped(by),
                    by: ReleasedBy::User,
                };
                step(tx, Ask::Op(who, release), &With::default())?;
            }
            Ok(answer)
        })
    }

    /// 凍結の印があるか。リポジトリがなければ `None`
    pub fn is_frozen(&self, repository: &str) -> Result<Option<bool>, TurnError> {
        let sql = "SELECT frozen_at IS NOT NULL FROM repositories WHERE id = ?1";
        let mut read = self.conn.prepare_cached(sql)?;
        Ok(read.query_row([repository], |row| row.get(0)).optional()?)
    }

    pub fn frozen_repositories(&self) -> Result<Vec<String>, TurnError> {
        let sql = "SELECT id FROM repositories WHERE frozen_at IS NOT NULL ORDER BY id";
        rows(&self.conn, sql, [], |row| row.get(0))
    }

    /// 登録してある作業場所。片付けたものも入る。フォルダは残っているため
    pub fn repository_places(&self) -> Result<Vec<RepositoryPlace>, TurnError> {
        let sql = "SELECT repository_id, path FROM workspaces
                   WHERE repository_id IS NOT NULL ORDER BY repository_id, id";
        rows(&self.conn, sql, [], |row| {
            Ok(RepositoryPlace {
                repository: row.get(0)?,
                path: row.get(1)?,
            })
        })
    }

    /// リポジトリを見分ける番号。最初のコミットがまだ結び付いていなければ `None`
    pub fn repository_root(&self, repository: &str) -> Result<Option<String>, TurnError> {
        let sql = "SELECT root_commit FROM repositories WHERE id = ?1";
        let mut read = self.conn.prepare_cached(sql)?;
        let root = read.query_row([repository], |row| row.get(0)).optional()?;
        Ok(root.flatten())
    }
}

/// 「凍結」の理由を、凍結したリポジトリの作業場所を使う会話だけに付ける。片付けた会話には、始めるものがない
pub(super) fn fit_holds(tx: &mut WriteTx<'_>) -> Result<(), TurnError> {
    let sql = "SELECT t.id, r.frozen_at IS NOT NULL FROM threads AS t
               JOIN workspaces AS w ON w.id = t.workspace_id
               LEFT JOIN repositories AS r ON r.id = w.repository_id
               WHERE t.archived_at IS NULL AND t.deleted_at IS NULL AND (r.frozen_at IS NOT NULL)
                   <> EXISTS (SELECT 1 FROM thread_holds WHERE thread_id = t.id AND reason = 'frozen')
               ORDER BY t.id";
    let differ: Vec<(String, bool)> =
        rows(tx.conn(), sql, [], |row| Ok((row.get(0)?, row.get(1)?)))?;
    for (who, frozen) in differ {
        let who = ThreadId(number(&who)?);
        let (hold, by) = (Hold::Frozen, ReleasedBy::Cleared);
        match frozen {
            true => fit(tx, who, Op::Hold(hold), Save::AddHold(hold))?,
            false => fit(tx, who, Op::Release { hold, by }, Save::RemoveHold(hold))?,
        }
    }
    Ok(())
}

/// 設定に合わせて、止める理由を付け外しする。記録の食い違った会話が一つあっても、設定は変えられるように、その会話
/// では、規則を通さずに `only` だけを書く
fn fit(tx: &mut WriteTx<'_>, who: ThreadId, op: Op, only: Save) -> Result<(), TurnError> {
    tx.conn().execute_batch("SAVEPOINT fit_hold")?;
    match step(tx, Ask::Op(who, op), &With::default()) {
        Ok(_) => {}
        Err(TurnError::Mismatch(_)) => {
            tx.conn().execute_batch("ROLLBACK TO fit_hold")?;
            save::only(tx, who, only)?;
        }
        Err(error) => return Err(error),
    }
    tx.conn().execute_batch("RELEASE fit_hold")?;
    Ok(())
}

/// 渡すものの大きさに関わる設定が変わった会話
pub(super) enum Resized<'a> {
    /// 全体の指示
    All,
    /// 作業場所の指示
    Workspace(&'a str),
    Profile(&'a str),
    /// 現在地か、プロバイダ
    Thread(&'a str),
}

/// 会話の作業場所と、その元。元の指示を使っていることがある
const DERIVED: &str = "WITH RECURSIVE line (id) AS (SELECT threads.workspace_id UNION
    SELECT w.made_from FROM workspaces AS w JOIN line USING (id) WHERE w.made_from NOTNULL) SELECT id FROM line";

/// 「上限に収まらない」で止まっていれば外し、もう一度だけ試させる。まだ収まらなければ、次の準備でまた止まる。
/// 変わったときにだけ呼ぶので、同じものを繰り返し試すことはない
pub(super) fn try_again(tx: &mut WriteTx<'_>, of: &Resized<'_>) -> Result<(), TurnError> {
    let (column, value) = match of {
        Resized::All => ("''", ""),
        Resized::Workspace(id) => (DERIVED, *id),
        Resized::Profile(id) => ("profile_id", *id),
        Resized::Thread(id) => ("id", *id),
    };
    let sql = format!(
        "SELECT id FROM threads WHERE ?1 IN ({column}) AND archived_at IS NULL AND deleted_at IS NULL
         AND id IN (SELECT thread_id FROM thread_holds WHERE reason = 'too_large') ORDER BY id"
    );
    let held: Vec<String> = rows(tx.conn(), &sql, [value], |row| row.get(0))?;
    let (hold, by) = (Hold::TooLarge, ReleasedBy::Cleared);
    for who in held {
        let who = ThreadId(number(&who)?);
        fit(tx, who, Op::Release { hold, by }, Save::RemoveHold(hold))?;
    }
    Ok(())
}
