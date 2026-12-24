//! 許可した後のpush：許可と「送信中」、結果の保存、会話への知らせ（docs/DETAIL.md 10章、ACZ-31、ACZ-48）。

use acz_rules::{
    Checked, PushDenied, PushFacts, PushNeed, PushRef, PushRuling, PushStep, Repositories, SendWhy,
    ThreadId, decide_push,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::names::{self, number, unknown};
use super::push::{Found, known_repositories, settle, tell};
use super::with::{self, Notice};
use super::{Standing, TurnError};
use crate::db::Writer;
use crate::reapply::SIGN;
use crate::{StoreError, Ulid};

/// 送る内容。登録したときのまま
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToSend {
    pub id: Ulid,
    pub thread: ThreadId,
    /// 元のリポジトリ
    pub place: String,
    pub remote: String,
    /// 送り先に、まだ何も尋ねていない。`before` は、どれも分からない
    pub first_host: bool,
    /// 尋ねていないので確かめていない、`--force-with-lease` の番号
    pub leases: Vec<String>,
    /// このPCの中の送り先が、書き込む場所
    pub places: Vec<String>,
    pub refs: Vec<StoredRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRef {
    pub name: String,
    pub step: PushStep,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Allowing {
    /// 許可と「送信中」を保存した。これから、一度だけ送る
    Sending(ToSend),
    /// 先に、利用者がすることがある。まだ待っている
    Needs(Vec<PushNeed>),
    /// まだ調べている
    Scanning,
    /// 待つ間に、禁止か凍結になった。取り下げて、会話に知らせた
    Refused(PushDenied),
    /// もう待っていない
    NotWaiting,
}

/// 送り終えたか、まだ分からないpush
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsettledPush {
    pub id: Ulid,
    /// 送り先を見ても決まらなかった。偽なら、送っている途中
    pub unknown: bool,
    /// 内容を消してあって、送り先を見ても決められなければ `None`
    pub to: Option<ToSend>,
}

/// 送った結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendEnd {
    Sent,
    /// 何も送っていない
    Failed(SendWhy),
    Unknown(Option<SendWhy>),
}

/// 保存と、`subject.refs` で使う名前
pub fn push_step_name(step: PushStep) -> &'static str {
    names::step(step)
}

impl Writer {
    /// 利用者が許可した。**今の設定**で、登録したときと同じ規則に聞き直してから、許可と「送信中」を同じ確定で
    /// 保存する。待つ間に変わった区分、方針、凍結、確かめた印が、ここで効く
    pub fn allow_push(&mut self, push: Ulid) -> Result<Allowing, TurnError> {
        self.change(|tx| {
            let Some((to, facts)) = waiting(tx.conn(), push)? else {
                return Ok(Allowing::NotWaiting);
            };
            match decide_push(&facts) {
                PushRuling::Inspect => return Ok(Allowing::Scanning),
                PushRuling::Ask { needs } if !needs.is_empty() => {
                    return Ok(Allowing::Needs(needs));
                }
                PushRuling::Deny(why) => {
                    settle(
                        tx,
                        push,
                        "withdrawn",
                        Some("待つ間に、リポジトリの設定が変わった"),
                    )?;
                    tell(tx, to.thread, push)?;
                    return Ok(Allowing::Refused(why));
                }
                PushRuling::Ask { .. } | PushRuling::Send => {}
            }
            let at = tx.now();
            // 送り始めることを経て変えるのは、表の決まり
            tx.conn().execute(
                "UPDATE approvals SET state = 'allowed', decided_at = ?2, send_state = 'sending'
                 WHERE id = ?1 AND state = 'waiting'",
                params![push.to_string(), at],
            )?;
            Ok(Allowing::Sending(to))
        })
    }

    /// 利用者が断った。わけを添えて、会話に知らせる。もう待っていなければ偽
    pub fn deny_push(&mut self, push: Ulid, answer: Option<&str>) -> Result<bool, TurnError> {
        self.change(|tx| {
            // 内容を消した後で読めなくても、断れるようにする
            let sql = "SELECT thread_id FROM approvals
                       WHERE id = ?1 AND kind = 'push' AND state = 'waiting'";
            let who = tx
                .conn()
                .query_row(sql, [push.to_string()], |row| row.get::<_, String>(0));
            let Some(who) = who.optional()? else {
                return Ok(false);
            };
            settle(tx, push, "denied", answer)?;
            tell(tx, ThreadId(number(&who)?), push)?;
            Ok(true)
        })
    }

    /// 送った結果を保存し、同じ確定で会話に知らせる。もう決まっていたか、分からないままなら偽。
    ///
    /// 分からないときと、会話が片付いているときは、利用者にも知らせる。分からないままなら、まだ知らせていない
    /// ときだけ（控えから戻したとき）
    pub fn end_push(&mut self, push: Ulid, end: SendEnd) -> Result<bool, TurnError> {
        let (state, why) = match end {
            SendEnd::Sent => ("sent", None),
            SendEnd::Failed(why) => ("failed", Some(why)),
            SendEnd::Unknown(why) => ("unknown", why),
        };
        self.change(|tx| {
            let sql = "SELECT thread_id, send_state <> ?2,
                           EXISTS (SELECT 1 FROM turn_inputs WHERE approval_id = ?1)
                       FROM approvals
                       WHERE id = ?1 AND kind = 'push' AND send_state IN ('sending', 'unknown')";
            let left = tx
                .conn()
                .query_row(sql, params![push.to_string(), state], |row| {
                    Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?))
                });
            let Some((me, changed, told)): Option<(_, bool, bool)> = left.optional()? else {
                return Ok(false);
            };
            tx.conn().execute(
                "UPDATE approvals SET send_state = ?2, send_why = ?3 WHERE id = ?1",
                params![push.to_string(), state, why.map(names::send_why)],
            )?;
            let who = ThreadId(number(&me)?);
            let open = with::standing(tx.conn(), &me)? == Standing::Open;
            if !open || state == "unknown" {
                let notice = Notice {
                    kind: "push_ended".into(),
                    thread: Some(who),
                    body: json!({ "approval": push.to_string(), "send_state": state }),
                    once: Some(format!("push_ended:{push}:{state}")),
                };
                with::notify(tx, &notice)?;
            }
            if changed || !told {
                tell(tx, who, push)?;
            }
            Ok(changed)
        })
    }

    /// 送っている途中か、送れたか分からないもの。古い順
    pub fn unsettled_pushes(&self) -> Result<Vec<UnsettledPush>, TurnError> {
        let sql = "SELECT id, send_state = 'unknown', thread_id, remote, subject FROM approvals
                   WHERE kind = 'push' AND send_state IN ('sending', 'unknown') ORDER BY id";
        let mut read = self.conn.prepare_cached(sql)?;
        let mut rows = read.query([])?;
        let mut found = vec![];
        while let Some(row) = rows.next()? {
            let (id, who, subject): (String, String, String) =
                (row.get(0)?, row.get(2)?, row.get(4)?);
            found.push(UnsettledPush {
                id: Ulid::from_number(number(&id)?),
                unknown: row.get(1)?,
                // 一つが読めなくても、ほかは決められるようにする
                to: to_send(&id, &who, row.get(3)?, &subject).ok(),
            });
        }
        Ok(found)
    }

    /// 許可の後に、ACZが今の番号を見た送り先。届いたものと、見てから送らないと決めたもの
    pub fn reached_remotes(&self) -> Result<Vec<String>, TurnError> {
        let mut read = self.conn.prepare_cached(
            "SELECT DISTINCT remote FROM approvals WHERE kind = 'push' AND (send_state = 'sent'
                 OR send_why IN ('moved', 'not_forward', 'foreign', 'refused', 'not_arrived'))",
        )?;
        let found = read.query_map([], |row| row.get(0))?;
        Ok(found.collect::<Result<_, _>>()?)
    }
}

fn to_send(id: &str, who: &str, remote: String, subject: &str) -> Result<ToSend, TurnError> {
    let lacking = || unknown("pushの内容", id);
    // 一部を消した名前や場所は、別のものを指す
    if subject.contains(SIGN) || remote.contains(SIGN) {
        return Err(lacking());
    }
    let subject: Value = serde_json::from_str(subject).map_err(StoreError::from)?;
    let text = |value: &Value| value.as_str().map(str::to_string);
    let texts = |value: &Value| -> Option<Vec<String>> {
        value
            .as_array()
            .map_or(Some(vec![]), |all| all.iter().map(text).collect())
    };
    let mut refs = vec![];
    for one in subject["refs"].as_array().ok_or_else(lacking)? {
        refs.push(StoredRef {
            name: text(&one["name"]).ok_or_else(lacking)?,
            step: names::read_step(one["step"].as_str().unwrap_or_default())?,
            before: text(&one["before"]),
            after: text(&one["after"]),
        });
    }
    Ok(ToSend {
        id: Ulid::from_number(number(id)?),
        thread: ThreadId(number(who)?),
        place: text(&subject["place"]).ok_or_else(lacking)?,
        remote,
        first_host: subject["first_host"] != json!(false),
        leases: texts(&subject["leases"]).ok_or_else(lacking)?,
        places: texts(&subject["places"]).ok_or_else(lacking)?,
        refs,
    })
}

/// 待っているpushと、今の設定での、規則に渡すもの
fn waiting(conn: &Connection, push: Ulid) -> Result<Option<(ToSend, PushFacts)>, TurnError> {
    let sql = "SELECT thread_id, remote, subject, findings FROM approvals
               WHERE id = ?1 AND kind = 'push' AND state = 'waiting'";
    let read = conn.query_row(sql, [push.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
        ))
    });
    let Some((who, remote, subject, findings)) = read.optional()? else {
        return Ok(None);
    };
    let to = to_send(&push.to_string(), &who, remote, &subject)?;
    let subject: Value = serde_json::from_str(&subject).map_err(StoreError::from)?;
    let roots: Vec<String> =
        serde_json::from_value(subject["repositories"].clone()).map_err(StoreError::from)?;
    let found = known_repositories(conn, &roots, &[])?;
    // 一つでも見つからなければ、禁止かどうか分からない
    let covered = |root: &String| {
        found
            .iter()
            .any(|r| r.id == *root || r.root.as_ref() == Some(root))
    };
    let repositories = match !roots.is_empty() && roots.iter().all(covered) {
        true => Repositories::Found(found.into_iter().map(|r| r.rule).collect()),
        false => Repositories::Unreadable,
    };
    let findings = findings.map(|text| serde_json::from_str::<Vec<Found>>(&text));
    let checked = match findings.transpose().map_err(StoreError::from)? {
        None => Checked::NotYet,
        Some(all) if all.is_empty() => Checked::Clean,
        Some(all) => Checked::Found {
            seen: all.iter().all(|f| f.seen),
        },
    };
    // 印がなければ、厳しい方にする
    let marked = |name: &str| subject[name] != json!(false);
    let refs = to.refs.iter().map(|r| PushRef {
        name: r.name.clone(),
        step: r.step,
        granted: false,
    });
    let facts = PushFacts {
        repositories,
        mixed: marked("mixed"),
        by_hook: marked("by_hook"),
        first_host: marked("first_host"),
        refs: refs.collect(),
        checked,
    };
    Ok(Some((to, facts)))
}

/// 会話に届ける文。送り先、ブランチの名前、相手の返した文は入れない
pub(super) fn words(conn: &Connection, push: &str) -> Result<String, TurnError> {
    let sql = "SELECT state, answer, commits, send_state, send_why FROM approvals WHERE id = ?1";
    let (state, answer, commits, sent, why): (
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = conn.query_row(sql, [push], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ))
    })?;
    let commits: Vec<String> =
        serde_json::from_str(commits.as_deref().unwrap_or("[]")).map_err(StoreError::from)?;
    let what = match &commits[..] {
        [] => "ブランチかタグの削除".into(),
        [one] => format!("コミット {}", short(one)),
        [one, rest @ ..] => format!("コミット {} ほか{}件", short(one), rest.len()),
    };
    let why = why.map(|why| names::read_send_why(&why)).transpose()?;
    let because = why.map_or("", because);
    let end = match (state.as_str(), sent.as_deref()) {
        ("denied", _) => "利用者が断った。送っていない".into(),
        ("withdrawn", _) => "取り下げた。送っていない".into(),
        (_, Some("sent")) => {
            "許可され、ACZが送り終えた。手元の追跡ブランチは、`git fetch` で合う".into()
        }
        (_, Some("failed")) => format!("許可されたが、送らなかった。{because}"),
        (_, Some("unknown")) => {
            format!(
                "許可されたが、届いたか分からない。{because}利用者が確かめるまで、もう一度pushしない"
            )
        }
        _ => "許可され、送っている".into(),
    };
    let answer = answer
        .map(|answer| format!("\nわけ：{answer}"))
        .unwrap_or_default();
    Ok(format!("確認を求めていたpush（{what}）は、{end}{answer}"))
}

fn short(oid: &str) -> &str {
    oid.get(..10).unwrap_or(oid)
}

fn because(why: SendWhy) -> &'static str {
    match why {
        SendWhy::Moved => {
            "確認の後に、送り先が動いていた。取り込んでから、もう一度pushする（もう一度の確認になる）。"
        }
        SendWhy::NotForward => {
            "送り先にある内容を置き換えることになる。取り込んでから、もう一度pushする。"
        }
        SendWhy::Foreign => {
            "送り先に、手元にないコミットがある。`git fetch` で取り込んでから、もう一度pushする。"
        }
        SendWhy::Gone => "送るコミットか、元のリポジトリがなくなっている。",
        SendWhy::Replaced => "送り先が、確認したものから替わったか、使えなくなっている。",
        SendWhy::Refused => "送り先が受け取らなかった（ブランチの保護など）。",
        SendWhy::Unreachable => "送り先につながらないか、認証できない。",
        SendWhy::TooLong => "時間の上限までに終わらなかった。",
        SendWhy::NotArrived => "送る途中で止まり、送り先には届いていなかった。",
    }
}
