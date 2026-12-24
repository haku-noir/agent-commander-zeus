//! pushの確認の登録と、裏で続ける検査（docs/DETAIL.md 10章）。
//!
//! 見つけた値は受け取らない。種類と場所だけを受け取り、表でも確かめる（ACZ-33）。

use acz_rules::{
    ApprovalId, Audience, Input, InputId, Op, Own, PushDenied, PushPolicy, PushRuling,
    RepositoryRule, Source, ThreadId, decide_push,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::names::{id, number, unknown};
use super::pushed::{self, ToSend};
use super::with::{self, Notice, With};
use super::{Ask, Standing, TurnError, step};
use crate::db::{WriteTx, Writer};
use crate::{StoreError, Ulid};

/// 利用者が足した、知っているホスト
const HOSTS: &str = "push_hosts";
/// 作者欄で許したメールアドレス
const ADDRESSES: &str = "allowed_addresses";

/// 見つけたものか、調べていない部分
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub kind: String,
    pub place: String,
    /// 利用者が確かめた印
    pub seen: bool,
}

/// 登録したリポジトリ
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownRepository {
    pub id: String,
    pub root: Option<String>,
    /// 登録した作業場所から当たった
    pub by_place: bool,
    pub rule: RepositoryRule,
}

/// 検査に使う、利用者の決めたもの
#[derive(Clone, Default)]
pub struct ScanSettings {
    /// ほかの人の動画に由来する語なら真
    pub words: Vec<(bool, String)>,
    pub addresses: Vec<String>,
}

// 探す語は、どこにも出さない（ACZ-33）
impl std::fmt::Debug for ScanSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScanSettings")
            .field("words", &self.words.len())
            .field("addresses", &self.addresses.len())
            .finish()
    }
}

/// pushする元
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushFrom {
    Known(String),
    /// 登録がない。最初のコミットが一つなら、その番号がIDになる。二つ以上なら、IDを割り当て、`root` で見分ける
    New {
        root: String,
        only: bool,
    },
}

/// 1回のpush。`subject.refs` は、送り先での名前（`name`）と、前後の番号を持つ
#[derive(Debug, Clone)]
pub struct NewPush {
    pub from: PushFrom,
    pub remote: String,
    pub subject: Value,
    /// 送るコミットかタグの番号
    pub commits: Vec<String>,
    pub deletes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    New(Ulid),
    /// 同じ内容の確認が、もう待っている
    Same(Ulid),
    /// まとめて許した範囲の中。許可と「送信中」を保存した。これから、一度だけ送る
    Sending(ToSend),
    /// 調べている間に、禁止か凍結になった。何も保存していない
    Denied(PushDenied),
    /// 会話を片付けてあるか、まだ応答したことがない。何も保存していない
    NoThread,
}

/// 調べ終えていない確認
#[derive(Debug, Clone, PartialEq)]
pub struct Unscanned {
    pub id: Ulid,
    pub thread: ThreadId,
    pub remote: String,
    pub subject: Value,
}

impl Writer {
    /// `roots` のどれかか、`places`（作業場所の照合キー）のどれかに当たるもの
    pub fn push_repositories(
        &self,
        roots: &[String],
        places: &[String],
    ) -> Result<Vec<KnownRepository>, TurnError> {
        known_repositories(&self.conn, roots, places)
    }

    pub fn scan_settings(&self) -> Result<ScanSettings, TurnError> {
        let mut read = self
            .conn
            .prepare_cached("SELECT kind = 'video', word FROM scan_words ORDER BY id")?;
        let words = read.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(ScanSettings {
            words: words.collect::<Result<_, _>>()?,
            addresses: self.list(ADDRESSES)?,
        })
    }

    /// 利用者が設定で足したホスト
    pub fn push_hosts(&self) -> Result<Vec<String>, TurnError> {
        self.list(HOSTS)
    }

    /// 前に許可して、届いたと分かっている送り先と、そこへ送った番号
    pub fn sent_pushes(&self) -> Result<Vec<(String, Vec<String>)>, TurnError> {
        let mut read = self.conn.prepare_cached(
            "SELECT remote, json_group_array(DISTINCT c.value)
             FROM approvals LEFT JOIN json_each(commits) AS c
             WHERE kind = 'push' AND send_state = 'sent' GROUP BY remote",
        )?;
        let mut rows = read.query([])?;
        let mut found = vec![];
        while let Some(row) = rows.next()? {
            let commits: String = row.get(1)?;
            // 削除だけを送った行には、番号がない
            let commits: Vec<Option<String>> =
                serde_json::from_str(&commits).map_err(StoreError::from)?;
            found.push((row.get(0)?, commits.into_iter().flatten().collect()));
        }
        Ok(found)
    }

    /// 文字の一覧を持つ設定。なければ空
    fn list(&self, key: &str) -> Result<Vec<String>, TurnError> {
        let sql = "SELECT value FROM settings WHERE key = ?1";
        let mut read = self.conn.prepare_cached(sql)?;
        let value: Option<String> = read.query_row([key], |row| row.get(0)).optional()?;
        let list = value.map(|value| serde_json::from_str::<Option<_>>(&value));
        Ok(list
            .transpose()
            .map_err(StoreError::from)?
            .flatten()
            .unwrap_or_default())
    }

    /// 同じ内容で、まだ調べている確認
    pub fn push_being_scanned(
        &self,
        who: ThreadId,
        remote: &str,
        subject: &Value,
    ) -> Result<Option<Ulid>, TurnError> {
        let all = self.unscanned_pushes()?;
        let mut all = all.into_iter();
        let same = |push: &Unscanned| {
            push.thread == who && push.remote == remote && push.subject == *subject
        };
        Ok(all.find(same).map(|push| push.id))
    }

    /// 確認を登録する。`found` が `None` なら、まだ調べている。
    ///
    /// 今の設定と、今効いているまとめての許しで、規則に聞き直す。範囲の中で、何も見つからなければ、確認を
    /// 求めずに「送信中」を保存する。調べている間に変わった許し、区分、方針、凍結が、ここで効く（ACZ-41）
    ///
    /// 同じ会話の、同じ送り先の同じブランチの、前の待ちは取り下げる。古い確認が溜まらないように。
    /// 内容も結果も同じなら、前のものを残す
    pub fn ask_push(
        &mut self,
        who: ThreadId,
        push: &NewPush,
        found: Option<&[Found]>,
    ) -> Result<Asked, TurnError> {
        self.change(|tx| {
            let me = id(who.0);
            let turn = last_turn(tx, &me)?;
            let (Standing::Open, Some(turn)) = (with::standing(tx.conn(), &me)?, turn) else {
                return Ok(Asked::NoThread);
            };
            let repository = repository(tx, &push.from)?;
            let at = tx.now();
            let (facts, grants) =
                pushed::facts(tx.conn(), who, &push.remote, &push.subject, found, Some(&at))?;
            match decide_push(&facts) {
                PushRuling::Deny(why) => return Ok(Asked::Denied(why)),
                PushRuling::Send => {
                    return send_together(tx, who, turn, &repository, push, &grants, &at)
                        .map(Asked::Sending);
                }
                PushRuling::Inspect | PushRuling::Ask { .. } => {}
            }
            for (before, subject, scanned) in waiting(tx, &me, &repository, &push.remote)? {
                if subject == push.subject && same_result(scanned.as_deref(), found) {
                    return Ok(Asked::Same(before));
                }
                if share_a_ref(&subject, &push.subject) {
                    settle(tx, before, "withdrawn", Some("新しいpushに替わった"))?;
                }
            }
            let made = tx.new_id().map_err(StoreError::from)?;
            let commits = (!push.commits.is_empty()).then(|| json!(push.commits).to_string());
            tx.conn().execute(
                "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, repository_id, remote,
                     commits, deletes_ref, findings, created_at)
                 VALUES (?1, ?2, ?3, 'push', ?4, 'waiting', ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    made.to_string(),
                    me,
                    turn,
                    push.subject.to_string(),
                    repository,
                    push.remote,
                    commits,
                    push.deletes,
                    found.map(|found| json!(found).to_string()),
                    at
                ],
            )?;
            Ok(Asked::New(made))
        })
    }

    /// 裏で続けた検査の結果。もう待っていなければ、何も変えずに偽を返す
    pub fn finish_push_scan(&mut self, push: Ulid, found: &[Found]) -> Result<bool, TurnError> {
        self.change(|tx| {
            let changed = tx.conn().execute(
                "UPDATE approvals SET findings = ?2
                 WHERE id = ?1 AND kind = 'push' AND state = 'waiting' AND findings IS NULL",
                params![push.to_string(), json!(found).to_string()],
            )?;
            Ok(changed == 1)
        })
    }

    /// 調べ終えられなかった確認を取り下げ、利用者と会話に知らせる。もう待っていなければ偽を返す
    pub fn give_up_push(&mut self, push: Ulid, why: &str) -> Result<bool, TurnError> {
        self.change(|tx| {
            let sql = "SELECT thread_id FROM approvals
                       WHERE id = ?1 AND kind = 'push' AND state = 'waiting' AND findings IS NULL";
            let who: Option<String> = tx
                .conn()
                .query_row(sql, [push.to_string()], |row| row.get(0))
                .optional()?;
            let Some(who) = who else { return Ok(false) };
            let who = ThreadId(number(&who)?);
            settle(tx, push, "withdrawn", Some(why))?;
            let notice = Notice {
                kind: "push_not_scanned".into(),
                thread: Some(who),
                body: json!({ "approval": push.to_string() }),
                once: None,
            };
            with::notify(tx, &notice)?;
            tell(tx, who, push)?;
            Ok(true)
        })
    }

    /// 調べ終えていない確認を、古い順に。始め直した後に、検査をやり直すため
    pub fn unscanned_pushes(&self) -> Result<Vec<Unscanned>, TurnError> {
        let mut read = self.conn.prepare_cached(
            "SELECT id, thread_id, remote, subject FROM approvals
             WHERE kind = 'push' AND state = 'waiting' AND findings IS NULL ORDER BY id",
        )?;
        let mut rows = read.query([])?;
        let mut found = vec![];
        while let Some(row) = rows.next()? {
            let subject: String = row.get(3)?;
            found.push(Unscanned {
                id: Ulid::from_number(number(&row.get::<_, String>(0)?)?),
                thread: ThreadId(number(&row.get::<_, String>(1)?)?),
                remote: row.get(2)?,
                subject: serde_json::from_str(&subject).map_err(StoreError::from)?,
            });
        }
        Ok(found)
    }
}

/// `roots` のどれかか、`places` のどれかに当たるもの。作業場所から当たったものが先
pub(super) fn known_repositories(
    conn: &Connection,
    roots: &[String],
    places: &[String],
) -> Result<Vec<KnownRepository>, TurnError> {
    let mut read = conn.prepare_cached(
            "WITH placed AS (SELECT repository_id AS id FROM workspaces
                 WHERE path_key IN (SELECT value FROM json_each(?2)) AND repository_id IS NOT NULL)
             SELECT id, root_commit, id IN (SELECT id FROM placed), audience, push_policy, push_refs,
                 frozen_at IS NOT NULL
             FROM repositories WHERE id IN (SELECT value FROM json_each(?1))
             OR root_commit IN (SELECT value FROM json_each(?1)) OR id IN (SELECT id FROM placed)
             ORDER BY 3 DESC, id",
        )?;
    let mut rows = read.query(params![json!(roots).to_string(), json!(places).to_string()])?;
    let mut found = vec![];
    while let Some(row) = rows.next()? {
        let audience: Option<String> = row.get(3)?;
        let policy: Option<String> = row.get(4)?;
        let listed: Option<String> = row.get(5)?;
        let policy = match policy.as_deref() {
            None => None,
            Some("deny") => Some(PushPolicy::Deny),
            Some("confirm") => Some(PushPolicy::Confirm),
            Some("listed") => {
                let listed = listed.unwrap_or_default();
                let listed = serde_json::from_str(&listed).map_err(StoreError::from)?;
                Some(PushPolicy::Listed(listed))
            }
            Some(other) => return Err(unknown("push_policy", other)),
        };
        found.push(KnownRepository {
            id: row.get(0)?,
            root: row.get(1)?,
            by_place: row.get(2)?,
            rule: RepositoryRule {
                audience: match audience.as_deref() {
                    None => None,
                    Some("public") => Some(Audience::Public),
                    Some("private") => Some(Audience::Private),
                    Some("local") => Some(Audience::Local),
                    Some(other) => return Err(unknown("audience", other)),
                },
                policy,
                frozen: row.get(6)?,
            },
        });
    }
    Ok(found)
}

/// 応答中のTurn。なければ、最後に応答したTurn（裏の処理からのpush）
fn last_turn(tx: &WriteTx<'_>, me: &str) -> Result<Option<i64>, TurnError> {
    let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND answer_order IS NOT NULL
               ORDER BY state = 'sent' DESC, answer_order DESC LIMIT 1";
    let mut read = tx.conn().prepare_cached(sql)?;
    Ok(read.query_row([me], |row| row.get(0)).optional()?)
}

/// まとめての許しで送ると保存する。許しはブランチごとなので、ブランチごとに一行にする
fn send_together(
    tx: &mut WriteTx<'_>,
    who: ThreadId,
    turn: i64,
    repository: &str,
    push: &NewPush,
    grants: &[Option<String>],
    at: &str,
) -> Result<ToSend, TurnError> {
    let me = id(who.0);
    for (before, subject, _) in waiting(tx, &me, repository, &push.remote)? {
        if share_a_ref(&subject, &push.subject) {
            settle(tx, before, "withdrawn", Some("新しいpushに替わった"))?;
        }
    }
    let refs = push.subject["refs"].as_array().into_iter().flatten();
    let refs: Vec<_> = refs.zip(grants).collect();
    let ids = refs.iter().map(|_| tx.new_id());
    let ids: Vec<Ulid> = ids.collect::<Result<_, _>>().map_err(StoreError::from)?;
    let texts: Vec<String> = ids.iter().map(Ulid::to_string).collect();
    for ((one, grant), made) in refs.iter().zip(&texts) {
        let mut subject = push.subject.clone();
        subject["refs"] = json!([one]);
        if texts.len() > 1 {
            subject["together"] = json!(texts);
        }
        tx.conn().execute(
            "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, repository_id, remote,
                 commits, findings, grant_id, send_state, created_at, decided_at)
             VALUES (?1, ?2, ?3, 'push', ?4, 'allowed', ?5, ?6, ?7, '[]', ?8, 'sending', ?9, ?9)",
            params![
                made,
                me,
                turn,
                subject.to_string(),
                repository,
                push.remote,
                json!([one["after"]]).to_string(),
                grant,
                at
            ],
        )?;
    }
    pushed::to_send(ids, who, push.remote.clone(), &push.subject.to_string())
}

/// リポジトリの行のID。なければ、区分を決めないまま作る（ACZ-34）
pub(super) fn repository(tx: &mut WriteTx<'_>, from: &PushFrom) -> Result<String, TurnError> {
    let (root, only) = match from {
        PushFrom::Known(id) => return Ok(id.clone()),
        PushFrom::New { root, only } => (root, *only),
    };
    // 見分けてから登録するまでの間に、別のpushが作っていることがある
    let sql = "SELECT id FROM repositories WHERE id = ?1 OR root_commit = ?1";
    let known = tx.conn().query_row(sql, [root], |row| row.get(0));
    if let Some(known) = known.optional()? {
        return Ok(known);
    }
    let made = match only {
        true => root.clone(),
        false => tx.new_id().map_err(StoreError::from)?.to_string(),
    };
    tx.conn().execute(
        "INSERT INTO repositories (id, root_commit) VALUES (?1, ?2)",
        [&made, root],
    )?;
    Ok(made)
}

type Waiting = (Ulid, Value, Option<Vec<Found>>);

fn waiting(
    tx: &WriteTx<'_>,
    me: &str,
    repository: &str,
    remote: &str,
) -> Result<Vec<Waiting>, TurnError> {
    let mut read = tx.conn().prepare_cached(
        "SELECT id, subject, findings FROM approvals WHERE thread_id = ?1 AND kind = 'push'
         AND state = 'waiting' AND repository_id = ?2 AND remote = ?3 ORDER BY id",
    )?;
    let mut rows = read.query([me, repository, remote])?;
    let mut found = vec![];
    while let Some(row) = rows.next()? {
        let (subject, scanned): (String, Option<String>) = (row.get(1)?, row.get(2)?);
        let scanned = scanned.map(|text| serde_json::from_str(&text));
        found.push((
            Ulid::from_number(number(&row.get::<_, String>(0)?)?),
            serde_json::from_str(&subject).map_err(StoreError::from)?,
            scanned.transpose().map_err(StoreError::from)?,
        ));
    }
    Ok(found)
}

/// 確かめた印のほかが同じか
fn same_result(before: Option<&[Found]>, now: Option<&[Found]>) -> bool {
    match (before, now) {
        (Some(before), Some(now)) => {
            let bare = |all: &[Found]| -> Vec<(String, String)> {
                let each = all.iter().map(|f| (f.kind.clone(), f.place.clone()));
                each.collect()
            };
            bare(before) == bare(now)
        }
        (before, now) => before.is_none() && now.is_none(),
    }
}

fn share_a_ref(a: &Value, b: &Value) -> bool {
    let names = |subject: &Value| -> Vec<Value> {
        let refs = subject["refs"].as_array().into_iter().flatten();
        refs.map(|one| one["name"].clone()).collect()
    };
    let b = names(b);
    names(a).iter().any(|name| b.contains(name))
}

pub(super) fn settle(
    tx: &mut WriteTx<'_>,
    push: Ulid,
    state: &str,
    why: Option<&str>,
) -> Result<(), TurnError> {
    let at = tx.now();
    tx.conn().execute(
        "UPDATE approvals SET state = ?2, answer = ?3, decided_at = ?4
         WHERE id = ?1 AND kind = 'push' AND state = 'waiting'",
        params![push.to_string(), state, why, at],
    )?;
    Ok(())
}

/// pushがどう終わったかを、pushした会話の待ちに入れる。片付けた会話には、入れない
pub(super) fn tell(tx: &mut WriteTx<'_>, who: ThreadId, push: Ulid) -> Result<(), TurnError> {
    if with::standing(tx.conn(), &id(who.0))? != Standing::Open {
        return Ok(());
    }
    // 文は、渡すときの状態から作る。まだ渡していない知らせがあれば、それが新しい結果を伝える
    let sql = "SELECT EXISTS (SELECT 1 FROM turn_inputs AS i
                   JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
               WHERE i.approval_id = ?1 AND i.thread_id = ?2 AND i.withdrawn_at IS NULL
               AND t.state = 'waiting' AND t.prep_id IS NULL)";
    let will_tell = params![push.to_string(), id(who.0)];
    if tx.conn().query_row(sql, will_tell, |row| row.get(0))? {
        return Ok(());
    }
    let made = InputId(tx.new_id().map_err(StoreError::from)?.number());
    let source = Source::Acz(Own::Pushed(ApprovalId(push.number())));
    let arrive = Op::Arrive {
        input: Input::new(made, source),
        duplicate: false,
    };
    // 会話の中身が食い違っていて入れられなくても、待ちの確認を残さない。利用者への知らせは残る
    tx.conn().execute_batch("SAVEPOINT tell_push")?;
    match step(tx, Ask::Op(who, arrive), &With::default()) {
        Ok(_) => {}
        Err(TurnError::Mismatch(_)) => tx.conn().execute_batch("ROLLBACK TO tell_push")?,
        Err(error) => return Err(error),
    }
    tx.conn().execute_batch("RELEASE tell_push")?;
    Ok(())
}
