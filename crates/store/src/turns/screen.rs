//! 画面と、実行の許可の判断のために読む口。どれも [`Reader`] にあり、保存を待たせない。
//!
//! IDと時刻は、DBに書いたままの文字で返す。会話の値（送ってよいか）は、まだ返さない。

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use acz_rules::{ThreadId, Turn, TurnNo};
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::names::{self, id};
use super::places::{APPROVAL_MODE, pass_names};
use super::push::known_repositories;
use super::read::{self, Depth, rows};
use super::with::{ADDED, IN_FIELD, ON_CHANGE, RULES};
use super::{GuardedPlace, Together, TurnError, Want, guarded, limit, send_why_words};
use crate::ai::{Access, AiValue};
use crate::db::Reader;
use crate::{StoreError, Ulid};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspaceRow {
    pub id: String,
    pub name: String,
    /// `folder`、`git`、`worktree`
    pub kind: String,
    pub path: String,
    pub repository: Option<String>,
    /// 公開の区分とpushの方針。決めるまで `None`
    pub audience: Option<String>,
    pub push_policy: Option<String>,
    pub frozen: bool,
    pub archived: bool,
}

/// 会話がCLIを動かした作業場所。消した後も、ファイルは残る
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UsedPlace {
    pub name: String,
    /// `folder`、`git`、`worktree`
    pub kind: String,
    pub path: String,
}

/// 公開の区分、pushの方針、凍結を決める相手
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepositoryRow {
    pub id: String,
    pub audience: Option<String>,
    pub push_policy: Option<String>,
    /// 方針が `listed` のとき、送ってよいブランチとタグ
    pub push_refs: Option<Value>,
    pub frozen_at: Option<String>,
}

/// 途中で終わった、最後の応答
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CutTurn {
    pub number: TurnNo,
    /// `turns.why` の名前
    pub why: String,
    /// 止めた会話
    pub by: Option<String>,
}

/// 会話が書いたもの一つ
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentLetter {
    /// 依頼か質問か連絡の番号。返信では、返した先
    pub message: String,
    pub kind: String,
    pub reply_as: Option<String>,
    /// 送り先の会話
    pub to: String,
    /// 起動して送った、最初の依頼
    pub started: bool,
    pub withdrawn: bool,
}

/// 今の会話に伝えてある「守ること」
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToldRules {
    /// 部分の名前と、渡した文。まだ何も送っていなければ空
    pub parts: BTreeMap<String, String>,
    /// 会話を開いたときに、指示欄に入れた版
    pub profile: Option<(String, i64)>,
    pub shared: Option<i64>,
    /// どの作業場所のものかと、版
    pub local: Option<(String, i64)>,
}

/// 会話の一行。一覧と、開いた会話の上に出す
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThreadRow {
    pub id: String,
    pub title: Option<String>,
    pub workspace: String,
    pub profile: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub rev: i64,
    pub created_at: String,
    pub archived_at: Option<String>,
    /// 最後のTurnができた時刻
    pub last_at: Option<String>,
    /// 送った応答が、最後に終わった時刻。利用者が決めた不明のTurnは数えない
    pub answered_at: Option<String>,
    /// 送信済みのTurn
    pub sent: Option<u64>,
    pub waiting: u64,
    /// 利用者の判断が要る、不明のTurnと差し込み。決めるまで次を送れないのは、Turnの方だけ
    pub unknown: u64,
    /// 答えを待っている許可
    pub approvals: u64,
    pub holds: Vec<HoldRow>,
    /// 担当を続けるか替えた先の会話
    pub continued_by: Option<String>,
}

/// 止めている理由
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HoldRow {
    pub reason: String,
    /// 止めたThreadか、往復の相手
    pub peer: Option<String>,
    pub until: Option<String>,
    pub at: String,
    /// `recovery` だけ。続けて落ちた（`crashed`）か、控えから戻した（`restored`）か
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TurnRow {
    pub number: u64,
    pub state: String,
    pub why: Option<String>,
    pub preparing: bool,
    pub undone: bool,
    pub end_note: Option<String>,
    /// 応答した順
    pub order: Option<u64>,
    /// 待ちなら、何番目に送るか。1から。送り直したものが先になるので、番号の順とは違うことがある
    pub line: Option<u64>,
    pub model: Option<String>,
    pub actual_model: Option<String>,
    pub effort: Option<String>,
    pub created_at: String,
    pub sent_at: Option<String>,
    pub received_at: Option<String>,
    pub ended_at: Option<String>,
    pub inputs: Vec<InputRow>,
    /// ACZが添えて渡した文。利用者の入力ではない
    pub added: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InputRow {
    pub id: String,
    pub kind: String,
    /// 依頼と返信では、メッセージの本文
    pub body: Option<String>,
    pub from_thread: Option<String>,
    /// 差し込んだもの。その結果
    pub steer: Option<String>,
    pub resent_from: Option<String>,
    pub withdrawn: bool,
    pub at: String,
    pub attachments: Vec<InputFile>,
    /// `acz ask` の問いへの答え。担当を続けるときは、続きの会話へ移る
    pub answers_ask: bool,
}

/// 入力に添えたファイル。中身は、添付を読む口で取る
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputFile {
    pub id: String,
    pub name: String,
    pub media_type: String,
    pub bytes: u64,
}

/// 会話の記録の一つ
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EventRow {
    pub seq: i64,
    pub id: String,
    pub turn: u64,
    pub kind: String,
    pub at: String,
    pub text: Option<String>,
    pub data: Option<Value>,
    /// 大きな結果の、初めと終わり。全文は [`Reader::full_result`]
    pub result: Option<CutResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CutResult {
    pub head: String,
    pub tail: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApprovalRow {
    pub id: String,
    pub thread: String,
    pub turn: u64,
    pub kind: String,
    pub subject: Value,
    pub state: String,
    pub answer: Option<String>,
    pub handed: Option<String>,
    pub created_at: String,
    pub decided_at: Option<String>,
    pub push: Option<PushRow>,
}

/// pushの確認にだけあるもの
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PushRow {
    pub repository: String,
    pub remote: String,
    pub commits: Option<Value>,
    /// 見つけたものの種類と場所。まだ調べていれば `None`
    pub findings: Option<Value>,
    pub send_state: Option<String>,
    pub send_why: Option<String>,
    /// `send_why` を示す文
    pub send_words: Option<&'static str>,
    /// まとめての許しで送ったなら、その許し
    pub grant: Option<String>,
}

/// まとめての許し
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GrantRow {
    pub id: String,
    pub repository: String,
    pub remote: String,
    /// `refs/heads/main` のように、名前の全体
    pub branch: String,
    /// `None` なら、どの会話からのpushにも効く
    pub thread: Option<String>,
    pub granted_at: String,
    pub expires_at: String,
    /// 利用者が取り消したか、新しい許しに替わった時刻
    pub revoked_at: Option<String>,
    /// この許しで送ったもの。新しい順。どれも、検査で何も見つからなかった
    pub pushes: Vec<GrantedPush>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GrantedPush {
    pub approval: String,
    pub thread: String,
    pub commits: Option<Value>,
    pub at: String,
    pub send_state: Option<String>,
    pub send_why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NoticeRow {
    pub id: String,
    pub kind: String,
    pub thread: Option<String>,
    pub body: Value,
    pub at: String,
    pub read: bool,
}

/// どこから読むか。番号は含まない
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// 終わりの方
    Tail,
    Before(i64),
    After(i64),
}

/// 実行の許可を判断するのに要る、今の設定
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GateFacts {
    /// 会話の作業フォルダ
    pub place: String,
    pub provider: Option<String>,
    /// 今の担当。会話を開くときも、これを名乗らせる
    pub actor: Option<String>,
    pub approval_mode: Option<String>,
    /// 今のプロバイダに送れない場所（`path_rules`）
    pub guarded: Vec<String>,
    /// 送らないプロバイダのある場所のすべて。今のプロバイダに送れる場所も入る
    pub places: Vec<GuardedPlace>,
    /// 外へ出さないリポジトリの作業場所
    pub no_push: Vec<String>,
    /// 凍結したリポジトリの作業場所
    pub frozen: Vec<String>,
}

fn json(text: &str) -> Result<Value, TurnError> {
    Ok(serde_json::from_str(text).map_err(StoreError::from)?)
}

fn count(row: &Row<'_>, at: usize) -> rusqlite::Result<u64> {
    row.get::<_, i64>(at).map(i64::cast_unsigned)
}

fn holds(conn: &Connection, me: &str) -> Result<Vec<HoldRow>, TurnError> {
    // `recovery` を付けるのは、起動し直しと、控えから戻すことだけ。戻すと、知らせが残る
    let sql = "SELECT reason, peer, until, at, iif(reason <> 'recovery', NULL,
             iif(EXISTS (SELECT 1 FROM notifications AS told
                         WHERE told.kind = 'restored' AND told.at >= held.at), 'restored', 'crashed'))
         FROM thread_holds AS held WHERE thread_id = ?1 ORDER BY at, reason";
    rows(conn, sql, [me], |row| {
        Ok(HoldRow {
            reason: row.get(0)?,
            peer: row.get(1)?,
            until: row.get(2)?,
            at: row.get(3)?,
            why: row.get(4)?,
        })
    })
}

/// [`Reader::held`]
pub(crate) fn held(conn: &Connection, me: &str) -> Result<(Vec<HoldRow>, bool), TurnError> {
    let sql = "SELECT 1 FROM turns WHERE thread_id = ?1 AND state = 'unknown'";
    let unknown = conn.prepare_cached(sql)?.exists([me])?;
    Ok((holds(conn, me)?, unknown))
}

/// `one` があれば、その会話だけ。消した会話は入らない
fn threads(conn: &Connection, one: Option<&str>) -> Result<Vec<ThreadRow>, TurnError> {
    let (mine, turns) = match one {
        Some(_) => ("AND t.id = ?1", "WHERE thread_id = ?1"),
        None => ("AND ?1 IS NULL", ""),
    };
    let sql = format!(
        "SELECT t.id, t.title, t.workspace_id, t.profile_id, t.provider, t.model, t.effort, t.rev,
             t.created_at, t.archived_at, u.last, u.sent, ifnull(u.waiting, 0),
             ifnull(u.unknown, 0) + (SELECT count(*) FROM turn_inputs
                 WHERE thread_id = t.id AND steer_state = 'unknown'),
             (SELECT count(*) FROM approvals WHERE thread_id = t.id AND state = 'waiting'), u.answered,
             t.continued_by
         FROM threads AS t LEFT JOIN (
             SELECT thread_id, max(created_at) AS last, max(iif(state = 'sent', number, NULL)) AS sent,
                 sum(state = 'waiting') AS waiting, sum(state = 'unknown') AS unknown,
                 max(iif(sent_at IS NOT NULL AND why IS NOT 'decided', ended_at, NULL)) AS answered
             FROM turns {turns} GROUP BY thread_id) AS u ON u.thread_id = t.id
         WHERE t.deleted_at IS NULL {mine} ORDER BY ifnull(u.last, t.created_at) DESC, t.id DESC"
    );
    let mut found = rows(conn, &sql, [one], |row| {
        Ok(ThreadRow {
            id: row.get(0)?,
            title: row.get(1)?,
            workspace: row.get(2)?,
            profile: row.get(3)?,
            provider: row.get(4)?,
            model: row.get(5)?,
            effort: row.get(6)?,
            rev: row.get(7)?,
            created_at: row.get(8)?,
            archived_at: row.get(9)?,
            last_at: row.get(10)?,
            answered_at: row.get(15)?,
            sent: row.get::<_, Option<i64>>(11)?.map(i64::cast_unsigned),
            waiting: count(row, 12)?,
            unknown: count(row, 13)?,
            approvals: count(row, 14)?,
            holds: vec![],
            continued_by: row.get(16)?,
        })
    })?;
    for thread in &mut found {
        thread.holds = holds(conn, &thread.id)?;
    }
    Ok(found)
}

/// `Page` に合う行の条件と、並べる向き。終わりの方から読んだものは、後で順に戻す
fn paged(page: Page, column: &str) -> (String, i64, bool) {
    match page {
        Page::Tail => (
            format!("{column} < ?2 ORDER BY {column} DESC"),
            i64::MAX,
            true,
        ),
        Page::Before(at) => (format!("{column} < ?2 ORDER BY {column} DESC"), at, true),
        Page::After(at) => (format!("{column} > ?2 ORDER BY {column}"), at, false),
    }
}

/// `limit` までと、まだ先があるか
fn cut<T>(mut found: Vec<T>, limit: usize, back: bool) -> (Vec<T>, bool) {
    let more = found.len() > limit;
    found.truncate(limit);
    if back {
        found.reverse();
    }
    (found, more)
}

pub(super) fn setting(conn: &Connection, key: &str) -> Result<Option<String>, TurnError> {
    let sql = "SELECT value FROM settings WHERE key = ?1";
    let mut read = conn.prepare_cached(sql)?;
    Ok(read.query_row([key], |row| row.get(0)).optional()?)
}

/// 記録の行を読む。`sql` の列は、seq、id、turn、kind、at、text、data、result_head、result_tail、result_size の順
pub(super) fn event_rows(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<EventRow>, TurnError> {
    let read = |row: &Row<'_>| {
        let size: Option<i64> = row.get(9)?;
        let result = match size {
            None => None,
            Some(size) => Some(CutResult {
                head: row.get(7)?,
                tail: row.get(8)?,
                size: size.cast_unsigned(),
            }),
        };
        let event = EventRow {
            seq: row.get(0)?,
            id: row.get(1)?,
            turn: count(row, 2)?,
            kind: row.get(3)?,
            at: row.get(4)?,
            text: row.get(5)?,
            data: None,
            result,
        };
        Ok((event, row.get::<_, Option<String>>(6)?))
    };
    let found = rows(conn, sql, params, read)?;
    let found = found.into_iter().map(|(event, data)| {
        let data = data.as_deref().map(json).transpose()?;
        Ok(EventRow { data, ..event })
    });
    found.collect()
}

impl Reader {
    /// 挙げた番号のうち、本文のある入力の、本文の初めの `most` 文字。依頼、質問、返信、連絡は、送った側の本文
    pub fn input_heads(
        &self,
        ids: &[String],
        most: u32,
    ) -> Result<HashMap<String, String>, TurnError> {
        let sql = "SELECT i.id, substr(coalesce(i.body, m.body), 1, ?2) FROM turn_inputs AS i
                   LEFT JOIN messages AS m ON m.id = i.message_id
                       AND i.kind IN ('request', 'question', 'reply', 'notice')
                   WHERE coalesce(i.body, m.body) IS NOT NULL
                       AND i.id IN (SELECT value FROM json_each(?1))";
        let named = serde_json::json!(ids).to_string();
        let found: Vec<(String, String)> = rows(&self.conn, sql, params![named, most], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        Ok(found.into_iter().collect())
    }

    /// `archived` が偽なら、使っているものだけ
    pub fn workspaces(&self, archived: bool) -> Result<Vec<WorkspaceRow>, TurnError> {
        let sql = "SELECT w.id, w.name, w.kind, w.path, r.id, r.audience, r.push_policy,
                       r.frozen_at IS NOT NULL, w.archived_at IS NOT NULL
                   FROM workspaces AS w LEFT JOIN repositories AS r ON r.id = w.repository_id
                   WHERE ?1 OR w.archived_at IS NULL ORDER BY w.name, w.id";
        rows(&self.conn, sql, [archived], |row| {
            Ok(WorkspaceRow {
                id: row.get(0)?,
                name: row.get(1)?,
                kind: row.get(2)?,
                path: row.get(3)?,
                repository: row.get(4)?,
                audience: row.get(5)?,
                push_policy: row.get(6)?,
                frozen: row.get(7)?,
                archived: row.get(8)?,
            })
        })
    }

    /// 登録したリポジトリ。作業場所のないものも入る（pushで登録したもの）
    pub fn repositories(&self) -> Result<Vec<RepositoryRow>, TurnError> {
        let sql =
            "SELECT id, audience, push_policy, push_refs, frozen_at FROM repositories ORDER BY id";
        let found = rows(&self.conn, sql, [], |row| {
            let one = RepositoryRow {
                id: row.get(0)?,
                audience: row.get(1)?,
                push_policy: row.get(2)?,
                push_refs: None,
                frozen_at: row.get(4)?,
            };
            Ok((one, row.get::<_, Option<String>>(3)?))
        })?;
        let found = found.into_iter().map(|(one, refs)| {
            let push_refs = refs.as_deref().map(json).transpose()?;
            Ok(RepositoryRow { push_refs, ..one })
        });
        found.collect()
    }

    /// 登録の前に見る、場所（本当の場所）の当たる所。`roots` は、その場所の最初のコミット。何も書かない。
    /// 返すのは、登録して使っている作業場所と、登録すると当たり得るリポジトリ
    pub fn placed(
        &self,
        path: &str,
        roots: &[String],
    ) -> Result<(Option<String>, Vec<String>), TurnError> {
        let key = acz_os_platform::workspace_path_key(path);
        let sql = "SELECT id FROM workspaces WHERE path_key = ?1 AND archived_at IS NULL";
        let found = self.conn.query_row(sql, [&key], |row| row.get(0));
        let known = known_repositories(&self.conn, roots, &[key])?;
        Ok((
            found.optional()?,
            known.into_iter().map(|one| one.id).collect(),
        ))
    }

    /// 新しいTurnのある順。保管したものも入る
    pub fn threads(&self) -> Result<Vec<ThreadRow>, TurnError> {
        threads(&self.conn, None)
    }

    pub fn thread_row(&self, who: ThreadId) -> Result<Option<ThreadRow>, TurnError> {
        Ok(threads(&self.conn, Some(&id(who.0)))?.pop())
    }

    /// 次のTurnを始めない理由と、利用者が決めるまで次を送らない、不明のTurnがあるか
    pub fn held(&self, who: ThreadId) -> Result<(Vec<HoldRow>, bool), TurnError> {
        held(&self.conn, &id(who.0))
    }

    /// 会話が使った作業場所。今のものと、前に使ったもの。登録の順
    pub fn used_places(&self, who: ThreadId) -> Result<Vec<UsedPlace>, TurnError> {
        let sql = "SELECT name, kind, path FROM workspaces
                   WHERE id IN (SELECT workspace_id FROM threads WHERE id = ?1
                                UNION SELECT workspace_id FROM sessions WHERE thread_id = ?1)
                   ORDER BY id";
        rows(&self.conn, sql, [id(who.0)], |row| {
            Ok(UsedPlace {
                name: row.get(0)?,
                kind: row.get(1)?,
                path: row.get(2)?,
            })
        })
    }

    /// 控えから戻して失われた番号の範囲。番号の順。初めと終わりを含む
    pub fn lost_numbers(&self, who: ThreadId) -> Result<Vec<(u64, u64)>, TurnError> {
        let sql = "SELECT first, last FROM lost_turns WHERE thread_id = ?1 ORDER BY first";
        rows(&self.conn, sql, [id(who.0)], |row| {
            Ok((count(row, 0)?, count(row, 1)?))
        })
    }

    /// 番号の順に返す。まだ先（終わりの方から読むなら、前）があれば真
    pub fn turn_rows(
        &self,
        who: ThreadId,
        page: Page,
        limit: usize,
    ) -> Result<(Vec<TurnRow>, bool), TurnError> {
        let me = id(who.0);
        let (part, at, back) = paged(page, "number");
        let sql = format!(
            "SELECT number, state, why, prep_id IS NOT NULL, undone, end_note, answer_order, model,
                 actual_model, effort, created_at, sent_at, received_at, ended_at
             FROM turns WHERE thread_id = ?1 AND {part} LIMIT ?3"
        );
        let most = limit as i64 + 1;
        let found = rows(&self.conn, &sql, params![me, at, most], |row| {
            Ok(TurnRow {
                number: count(row, 0)?,
                state: row.get(1)?,
                why: row.get(2)?,
                preparing: row.get(3)?,
                undone: row.get(4)?,
                end_note: row.get(5)?,
                order: row.get::<_, Option<i64>>(6)?.map(i64::cast_unsigned),
                line: None,
                model: row.get(7)?,
                actual_model: row.get(8)?,
                effort: row.get(9)?,
                created_at: row.get(10)?,
                sent_at: row.get(11)?,
                received_at: row.get(12)?,
                ended_at: row.get(13)?,
                inputs: vec![],
                added: vec![],
            })
        })?;
        let (mut found, more) = cut(found, limit, back);
        let line = if found.iter().any(|turn| turn.state == "waiting") {
            self.line(who)?
        } else {
            vec![]
        };
        for turn in &mut found {
            let at = line.iter().position(|no| no.0 == turn.number);
            turn.line = at.map(|at| at as u64 + 1);
        }
        let sql = "SELECT i.id, i.kind, ifnull(i.body, m.body), i.from_thread, i.steer_state,
                       i.resent_from, i.withdrawn_at IS NOT NULL, i.created_at,
                       (SELECT json_group_array(json_object('id', f.id, 'name', f.name,
                                    'media_type', f.media_type, 'bytes', f.bytes))
                        FROM json_each(i.attachments) AS a JOIN attachments AS f ON f.id = a.value),
                       i.kind = 'user' AND i.approval_id IS NOT NULL
                   FROM turn_inputs AS i LEFT JOIN messages AS m ON m.id = i.message_id
                   WHERE i.thread_id = ?1 AND i.turn = ?2 ORDER BY i.id";
        for turn in &mut found {
            let no = turn.number.cast_signed();
            turn.inputs = rows(&self.conn, sql, params![me, no], |row| {
                let files: String = row.get(8)?;
                let files = serde_json::from_str(&files).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(8, Type::Text, Box::new(error))
                })?;
                Ok(InputRow {
                    attachments: files,
                    answers_ask: row.get(9)?,
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    body: row.get(2)?,
                    from_thread: row.get(3)?,
                    steer: row.get(4)?,
                    resent_from: row.get(5)?,
                    withdrawn: row.get(6)?,
                    at: row.get(7)?,
                })
            })?;
            // 待ちに戻して送り直すと、同じ文がもう一行できる
            let sql =
                "SELECT t.text FROM given_items AS g JOIN given_texts AS t ON t.id = g.text_id
                       WHERE g.thread_id = ?1 AND g.turn = ?2 AND (g.section = ?3
                           OR (g.section GLOB ?4 || '*' AND g.reason = ?5))
                       GROUP BY t.id ORDER BY min(g.position)";
            let which = params![me, no, ADDED, RULES, ON_CHANGE];
            turn.added = rows(&self.conn, sql, which, |row| row.get(0))?;
        }
        Ok((found, more))
    }

    /// 待ちのTurnを、送る順に。順は規則が決める。食い違って読めない会話では空
    fn line(&self, who: ThreadId) -> Result<Vec<TurnNo>, TurnError> {
        match read::thread(&self.conn, who, &Want::default(), Depth::Needed) {
            Ok(thread) => Ok(thread.map_or(vec![], |thread| {
                thread.waiting().map(|(no, ..)| no).collect()
            })),
            Err(TurnError::Mismatch(_)) => Ok(vec![]),
            Err(error) => Err(error),
        }
    }

    /// 今の会話で、最後に受領したTurnが、途中で終わったなら、そのTurn。続けて応答していれば `None`。
    ///
    /// 受領されずに終わったTurnは飛ばす。それに添えた知らせは、読まれたか分からないため
    pub fn cut_turn(&self, who: ThreadId) -> Result<Option<CutTurn>, TurnError> {
        let sql = "SELECT number, why, stopped_by FROM turns
                   WHERE thread_id = ?1 AND received_at IS NOT NULL AND undone = 0
                   ORDER BY answer_order DESC LIMIT 1";
        let mut read = self.conn.prepare_cached(sql)?;
        let last = read.query_row([id(who.0)], |row| {
            // わけがあるのは、中断したTurnだけ
            let why: Option<String> = row.get(1)?;
            let (number, by) = (TurnNo(count(row, 0)?), row.get(2)?);
            Ok(why.map(|why| CutTurn { number, why, by }))
        });
        Ok(last.optional()?.flatten())
    }

    /// このTurnで書いた、依頼、質問、連絡、返信。書いた順。本文は入れない
    pub fn letters_of(&self, who: ThreadId, turn: TurnNo) -> Result<Vec<SentLetter>, TurnError> {
        let sql = "SELECT ifnull(m.reply_to, m.id), m.kind, m.reply_as, m.to_thread,
                       m.kind = 'request' AND t.started_by IS m.from_thread AND NOT EXISTS (
                           SELECT 1 FROM messages WHERE to_thread = m.to_thread AND id < m.id),
                       ifnull(m.ending, '') = 'withdrawn'
                   FROM messages AS m JOIN threads AS t ON t.id = m.to_thread
                   WHERE m.from_thread = ?1 AND m.from_turn = ?2 ORDER BY m.id";
        rows(
            &self.conn,
            sql,
            params![id(who.0), turn.0.cast_signed()],
            |row| {
                Ok(SentLetter {
                    message: row.get(0)?,
                    kind: row.get(1)?,
                    reply_as: row.get(2)?,
                    to: row.get(3)?,
                    started: row.get(4)?,
                    withdrawn: row.get(5)?,
                })
            },
        )
    }

    /// 今の会話に、もう伝えてある「守ること」。続けるSessionがなければ `None`。
    ///
    /// 指示欄に入れたものは、会話の最初に固定される。入力に添えたものは、受領されたものだけを数える。受領されずに
    /// 終わったTurnの分は、読まれたか分からないため。`squeezed` は、圧縮で、入力に添えたものが失われたか。指示欄は、
    /// 圧縮で、最後に開いた時の版に替わる
    pub fn told_rules(
        &self,
        who: ThreadId,
        provider: &str,
        squeezed: bool,
    ) -> Result<Option<ToldRules>, TurnError> {
        let me = id(who.0);
        let sql = "SELECT id, profile_id, profile_version, shared_version, workspace_version, instructed_from,
                       opened
                   FROM sessions WHERE thread_id = ?1 AND provider = ?2 AND ended_at IS NULL
                   ORDER BY id DESC LIMIT 1";
        let mut read = self.conn.prepare_cached(sql)?;
        let found = read.query_row([&me, provider], |row| {
            let profile: Option<String> = row.get(1)?;
            let told = ToldRules {
                parts: BTreeMap::new(),
                profile: profile.zip(row.get(2)?),
                shared: row.get(3)?,
                local: row.get::<_, Option<_>>(5)?.zip(row.get(4)?),
            };
            Ok((
                row.get::<_, String>(0)?,
                told,
                row.get::<_, Option<String>>(6)?,
            ))
        });
        let Some((session, mut told, opened)) = found.optional()? else {
            return Ok(None);
        };
        // 圧縮の後の欄には、最後に開いた時の版がある。始めた時と違えば、渡した文ではなく、版で比べる
        type Versions = (Option<(String, i64)>, Option<i64>, Option<(String, i64)>);
        let opened = opened.filter(|_| squeezed);
        let opened = opened.and_then(|text| serde_json::from_str::<Versions>(&text).ok());
        let started = (told.profile.clone(), told.shared, told.local.clone());
        if let Some((profile, shared, local)) = opened.filter(|opened| *opened != started) {
            let parts = BTreeMap::new();
            return Ok(Some(ToldRules {
                parts,
                profile,
                shared,
                local,
            }));
        }
        let sql = "SELECT substr(g.section, length(?3) + 1), t.text
                   FROM turns AS u JOIN given_items AS g ON (g.thread_id, g.turn) = (u.thread_id, u.number)
                       JOIN given_texts AS t ON t.id = g.text_id
                   WHERE u.thread_id = ?1 AND u.session_id = ?2 AND g.section GLOB ?3 || '*'
                       AND (g.reason = ?4 OR (u.received_at IS NOT NULL AND NOT ?5))
                   ORDER BY u.answer_order, g.position";
        let parts: Vec<(String, String)> = rows(
            &self.conn,
            sql,
            params![me, session, RULES, IN_FIELD, squeezed],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        // 同じ部分は、後のものが残る
        told.parts = parts.into_iter().collect();
        Ok(Some(told))
    }

    /// 会話の記録を、書いた順に返す。まだ先（終わりの方から読むなら、前）があれば真
    pub fn events(
        &self,
        who: ThreadId,
        page: Page,
        limit: usize,
    ) -> Result<(Vec<EventRow>, bool), TurnError> {
        let (part, at, back) = paged(page, "seq");
        let way = if back { "DESC" } else { "" };
        // 先に索引だけで番号を選ぶ。本文を読むのは、返す分だけにする
        let sql = format!(
            "SELECT seq, id, turn, kind, at, text, data, result_head, result_tail, result_size
             FROM events WHERE seq IN (
                 SELECT seq FROM events INDEXED BY events_turn
                 WHERE thread_id = ?1 AND {part} LIMIT ?3) ORDER BY seq {way}"
        );
        let most = limit as i64 + 1;
        let found = event_rows(&self.conn, &sql, params![id(who.0), at, most])?;
        Ok(cut(found, limit, back))
    }

    /// 許可と確認を、新しい順に。`waiting` が真なら、答えを待っているものだけ
    pub fn approvals(&self, waiting: bool, limit: usize) -> Result<Vec<ApprovalRow>, TurnError> {
        self.approval_rows(
            "(NOT ?1 OR state = 'waiting') ORDER BY id DESC LIMIT ?2",
            params![waiting, limit as i64],
        )
    }

    pub fn approval(&self, approval: Ulid) -> Result<Option<ApprovalRow>, TurnError> {
        let mut found = self.approval_rows("id = ?1", [approval.to_string()])?;
        Ok(found.pop())
    }

    fn approval_rows(
        &self,
        which: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<ApprovalRow>, TurnError> {
        let sql = format!(
            "SELECT id, thread_id, turn, kind, subject, state, answer, handed, created_at, decided_at,
                 repository_id, remote, commits, findings, send_state, send_why, grant_id
             FROM approvals WHERE {which}"
        );
        let mut read = self.conn.prepare_cached(&sql)?;
        let mut rows = read.query(params)?;
        let mut found = vec![];
        while let Some(row) = rows.next()? {
            let some = |at: usize| -> Result<Option<Value>, TurnError> {
                let text: Option<String> = row.get(at)?;
                text.as_deref().map(json).transpose()
            };
            let repository: Option<String> = row.get(10)?;
            let send_why: Option<String> = row.get(15)?;
            let words = send_why.as_deref().map(names::read_send_why).transpose()?;
            let push = match repository {
                None => None,
                Some(repository) => Some(PushRow {
                    repository,
                    remote: row.get(11)?,
                    commits: some(12)?,
                    findings: some(13)?,
                    send_state: row.get(14)?,
                    send_words: words.map(send_why_words),
                    send_why,
                    grant: row.get(16)?,
                }),
            };
            found.push(ApprovalRow {
                id: row.get(0)?,
                thread: row.get(1)?,
                turn: count(row, 2)?,
                kind: row.get(3)?,
                subject: json(&row.get::<_, String>(4)?)?,
                state: row.get(5)?,
                answer: row.get(6)?,
                handed: row.get(7)?,
                created_at: row.get(8)?,
                decided_at: row.get(9)?,
                push,
            });
        }
        Ok(found)
    }

    /// まとめての許しを、新しい順に。`now` があれば、その時刻に効いているものだけ。送ったものは、許しごとに
    /// `limit` まで
    pub fn push_grants(&self, now: Option<&str>, limit: usize) -> Result<Vec<GrantRow>, TurnError> {
        let sql = "SELECT id, repository_id, remote, branch, thread_id, granted_at, expires_at, revoked_at
                   FROM push_grants WHERE ?1 IS NULL
                   OR (revoked_at IS NULL AND granted_at <= ?1 AND ?1 < expires_at)
                   ORDER BY id DESC LIMIT ?2";
        let mut found = rows(&self.conn, sql, params![now, limit as i64], |row| {
            Ok(GrantRow {
                id: row.get(0)?,
                repository: row.get(1)?,
                remote: row.get(2)?,
                branch: row.get(3)?,
                thread: row.get(4)?,
                granted_at: row.get(5)?,
                expires_at: row.get(6)?,
                revoked_at: row.get(7)?,
                pushes: vec![],
            })
        })?;
        let sql = "SELECT id, thread_id, commits, decided_at, send_state, send_why FROM approvals
                   WHERE grant_id = ?1 ORDER BY id DESC LIMIT ?2";
        for grant in &mut found {
            let sent = rows(&self.conn, sql, params![grant.id, limit as i64], |row| {
                let push = GrantedPush {
                    approval: row.get(0)?,
                    thread: row.get(1)?,
                    commits: None,
                    at: row.get(3)?,
                    send_state: row.get(4)?,
                    send_why: row.get(5)?,
                };
                Ok((push, row.get::<_, Option<String>>(2)?))
            })?;
            for (push, commits) in sent {
                let commits = commits.as_deref().map(json).transpose()?;
                grant.pushes.push(GrantedPush { commits, ..push });
            }
        }
        Ok(found)
    }

    /// このpushと一緒に作った、まとめての許し。1回だけ許したなら `None`
    pub fn granted_with(&self, push: Ulid) -> Result<Option<Together>, TurnError> {
        let sql = "SELECT CAST(round((julianday(g.expires_at) - julianday(g.granted_at)) * 86400) AS INTEGER),
                       g.thread_id IS NULL
                   FROM approvals AS a JOIN push_grants AS g
                       ON (g.repository_id, g.remote, g.granted_at) = (a.repository_id, a.remote, a.decided_at)
                       AND ifnull(g.thread_id, a.thread_id) = a.thread_id
                   WHERE a.id = ?1 AND a.grant_id IS NULL
                   AND g.branch IN (SELECT value ->> 'name' FROM json_each(a.subject, '$.refs')) LIMIT 1";
        let mut read = self.conn.prepare_cached(sql)?;
        let found = read.query_row([push.to_string()], |row| {
            Ok(Together {
                length: Duration::from_secs(count(row, 0)?),
                every_thread: row.get(1)?,
            })
        });
        Ok(found.optional()?)
    }

    /// 知らせを新しい順に。二つ目は、読んでいないものの全部の数
    pub fn notices(&self, unread: bool, limit: usize) -> Result<(Vec<NoticeRow>, u64), TurnError> {
        let sql = "SELECT id, kind, thread_id, body, at, read_at IS NOT NULL FROM notifications
                   WHERE NOT ?1 OR read_at IS NULL ORDER BY id DESC LIMIT ?2";
        let found = rows(&self.conn, sql, params![unread, limit as i64], |row| {
            let notice = NoticeRow {
                id: row.get(0)?,
                kind: row.get(1)?,
                thread: row.get(2)?,
                body: Value::Null,
                at: row.get(4)?,
                read: row.get(5)?,
            };
            Ok((notice, row.get::<_, String>(3)?))
        })?;
        let found = found.into_iter().map(|(notice, body)| {
            let body = json(&body)?;
            Ok(NoticeRow { body, ..notice })
        });
        let sql = "SELECT count(*) FROM notifications WHERE read_at IS NULL";
        let left = self.conn.query_row(sql, [], |row| count(row, 0))?;
        Ok((found.collect::<Result<_, TurnError>>()?, left))
    }

    // ── 設定 ──

    /// 利用者の選んだ承認モードの名前。決めていなければ `None`
    pub fn approval_mode(&self) -> Result<Option<String>, TurnError> {
        approval_mode(&self.conn)
    }

    /// 利用者が足した、エージェントに渡す環境変数の名前
    pub fn pass_names(&self) -> Result<Vec<String>, TurnError> {
        pass_names(&self.conn)
    }

    /// 利用上限が解けたときに、自動で続けるか
    pub fn auto_resume(&self) -> Result<bool, TurnError> {
        limit::auto_resume(&self.conn)
    }

    /// 覚えたブラウザ。IDと、最後に使った時刻
    pub fn browser(&self, digest: &[u8; 32]) -> Result<Option<(Ulid, String)>, TurnError> {
        let sql = "SELECT id, last_used_at FROM browsers WHERE key_digest = ?1";
        let mut read = self.conn.prepare_cached(sql)?;
        let found = read.query_row([digest], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)));
        let found = found.optional()?;
        let found = found.map(|(id, at)| Ok((id.parse().map_err(StoreError::from)?, at)));
        found.transpose()
    }

    // ── 許可の判断 ──

    /// 会話がなければ `None`。読めないものがあれば誤りにし、許す側に倒さない
    pub fn gate_facts(&self, who: ThreadId) -> Result<Option<GateFacts>, TurnError> {
        let sql = "SELECT w.path, t.provider FROM threads AS t JOIN workspaces AS w ON w.id = t.workspace_id
                   WHERE t.id = ?1 AND t.deleted_at IS NULL";
        let mut read = self.conn.prepare_cached(sql)?;
        let found = read.query_row([id(who.0)], |row| Ok((row.get(0)?, row.get(1)?)));
        let Some((place, provider)) = found.optional()? else {
            return Ok(None);
        };
        let provider: Option<String> = provider;
        let guarding = guarded::places(&self.conn)?;
        let denied = |ai: &AiValue| match &provider {
            Some(provider) => ai.of(provider) == Access::Deny,
            None => true,
        };
        let denying = guarding.iter().filter(|place| denied(&place.ai));
        let guarded = denying.map(|place| place.path.clone()).collect();
        let places = |which: &str| -> Result<Vec<String>, TurnError> {
            let sql = format!(
                "SELECT path FROM workspaces JOIN repositories AS r ON r.id = repository_id WHERE {which}"
            );
            rows(&self.conn, &sql, [], |row| row.get(0))
        };
        Ok(Some(GateFacts {
            place,
            approval_mode: approval_mode(&self.conn)?,
            guarded,
            places: guarding,
            no_push: places("r.push_policy = 'deny' OR r.audience = 'local'")?,
            frozen: places("r.frozen_at IS NOT NULL")?,
            provider,
            actor: super::actors::current(&self.conn, &id(who.0))?,
        }))
    }

    /// 利用者が決めた、MCPの道具の分類。`external` なら真。まだ決めていなければ `None`
    pub fn tool_is_external(&self, tool: &str) -> Result<Option<bool>, TurnError> {
        let sql = "SELECT class <> 'read' FROM tool_classes WHERE tool = ?1";
        let mut read = self.conn.prepare_cached(sql)?;
        Ok(read.query_row([tool], |row| row.get(0)).optional()?)
    }

    /// 代理の記録の発端になるTurn。`no` がなければ、今応答しているか、最後に応答したもの
    pub fn origin_turn(
        &self,
        who: ThreadId,
        no: Option<TurnNo>,
    ) -> Result<Option<Turn>, TurnError> {
        let no = match no {
            Some(no) => Some(no),
            None => {
                let sql = "SELECT number FROM turns WHERE thread_id = ?1 AND answer_order NOTNULL
                           ORDER BY answer_order DESC LIMIT 1";
                let mut read = self.conn.prepare_cached(sql)?;
                let last = read.query_row([id(who.0)], |row| count(row, 0));
                last.optional()?.map(TurnNo)
            }
        };
        let Some(no) = no else {
            return Ok(None);
        };
        let want = Want {
            threads: vec![who],
            turn: Some(no),
            ..Want::default()
        };
        let thread = read::thread(&self.conn, who, &want, Depth::Needed)?;
        Ok(thread.and_then(|thread| thread.turn(no).cloned()))
    }
}

fn approval_mode(conn: &Connection) -> Result<Option<String>, TurnError> {
    let value = setting(conn, APPROVAL_MODE)?;
    let name = value.map(|value| serde_json::from_str(&value));
    Ok(name.transpose().map_err(StoreError::from)?)
}
