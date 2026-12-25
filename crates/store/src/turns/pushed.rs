//! 許可した後のpush：許可と「送信中」、結果の保存、会話への知らせ（docs/DETAIL.md 10章、ACZ-31、ACZ-48）。

use acz_rules::{
    Checked, PushDenied, PushFacts, PushNeed, PushRef, PushRuling, PushStep, Repositories, SendWhy,
    ThreadId, decide_push, may_grant,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::grants::{self, Place, Together};
use super::names::{self, number, unknown};
use super::push::{Found, known_repositories, settle, tell};
use super::with::{self, Notice};
use super::{ChangeError, Standing, TurnError};
use crate::db::Writer;
use crate::reapply::SIGN;
use crate::{StoreError, Ulid};

/// 送る内容。登録したときのまま
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToSend {
    /// 確認の行。まとめての許しで送るときは、ブランチごとにある
    pub ids: Vec<Ulid>,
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
    /// まとめて許せないpushか、長さが範囲の外。何も変えていない
    NotTogether,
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
    /// 一度に送ったものの全部
    pub ids: Vec<Ulid>,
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
        self.allow(push, None)
    }

    /// 利用者が、このpushを許可し、同じ会話、リポジトリ、送り先、ブランチへのpushを、しばらくまとめて許した
    pub fn allow_push_together(
        &mut self,
        push: Ulid,
        how: Together,
    ) -> Result<Allowing, TurnError> {
        self.allow(push, Some(how))
    }

    fn allow(&mut self, push: Ulid, how: Option<Together>) -> Result<Allowing, TurnError> {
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
            // 許しと許可は、同じ時刻にする。どのpushと一緒に許したかが、後から分かるように
            let at = tx.now();
            if let Some(how) = how {
                if !how.fits() || !may_grant(&facts) {
                    return Ok(Allowing::NotTogether);
                }
                let sql = "SELECT repository_id FROM approvals WHERE id = ?1";
                let repository: String = tx
                    .conn()
                    .query_row(sql, [push.to_string()], |row| row.get(0))?;
                let who = (!how.every_thread).then(|| names::id(to.thread.0));
                for one in &to.refs {
                    let place = Place {
                        repository: &repository,
                        remote: &to.remote,
                        branch: &one.name,
                    };
                    grants::grant(tx, &place, who.as_deref(), (how.length, &at))?;
                }
            }
            // 送り始めることを経て変えるのは、表の決まり
            tx.conn().execute(
                "UPDATE approvals SET state = 'allowed', decided_at = ?2, send_state = 'sending'
                 WHERE id = ?1 AND state = 'waiting'",
                params![push.to_string(), at],
            )?;
            Ok(Allowing::Sending(to))
        })
    }

    /// 見つけたものと調べていない部分に、利用者が確かめた印を付ける。`which` は、並びの番号。外すことはない。
    ///
    /// もう待っていないか、まだ調べていれば偽
    pub fn see_findings(&mut self, push: Ulid, which: &[usize]) -> Result<bool, ChangeError> {
        self.change(|tx| {
            let sql = "SELECT findings FROM approvals WHERE id = ?1 AND kind = 'push'
                       AND state = 'waiting' AND findings IS NOT NULL";
            let found = tx
                .conn()
                .query_row(sql, [push.to_string()], |row| row.get::<_, String>(0));
            let Some(found) = found.optional()? else {
                return Ok(false);
            };
            let mut found: Vec<Found> = serde_json::from_str(&found).map_err(StoreError::from)?;
            for at in which {
                let one = found.get_mut(*at);
                one.ok_or(ChangeError::NotThere("見つけたもの"))?.seen = true;
            }
            let sql = "UPDATE approvals SET findings = ?2 WHERE id = ?1";
            let all = json!(found).to_string();
            tx.conn().execute(sql, params![push.to_string(), all])?;
            Ok(true)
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
    /// `pushes` は、一度に送ったものの全部。`answered` は、`git push` の答えで伝えるので、会話には入れない。
    /// 分からないときと、会話が片付いているときは、利用者にも知らせる。分からないままなら、まだ知らせていない
    /// ときだけ（控えから戻したとき）
    pub fn end_push(
        &mut self,
        pushes: &[Ulid],
        end: SendEnd,
        answered: bool,
    ) -> Result<bool, TurnError> {
        let (state, why) = match end {
            SendEnd::Sent => ("sent", None),
            SendEnd::Failed(why) => ("failed", Some(why)),
            SendEnd::Unknown(why) => ("unknown", why),
        };
        self.change(|tx| {
            let ids: Vec<String> = pushes.iter().map(Ulid::to_string).collect();
            let mine = "id IN (SELECT value FROM json_each(?1)) AND kind = 'push'
                        AND send_state IN ('sending', 'unknown')";
            let ids_text = json!(ids).to_string();
            let sql = format!(
                "SELECT thread_id, max(send_state <> ?2) FROM approvals WHERE {mine} GROUP BY thread_id"
            );
            let left = tx.conn().query_row(&sql, params![ids_text, state], |row| {
                Ok((row.get::<_, String>(0)?, row.get(1)?))
            });
            let Some((me, changed)): Option<(_, bool)> = left.optional()? else {
                return Ok(false);
            };
            tx.conn().execute(
                &format!("UPDATE approvals SET send_state = ?2, send_why = ?3 WHERE {mine}"),
                params![ids_text, state, why.map(names::send_why)],
            )?;
            // 一度に送ったものは、初めの行で、一度だけ知らせる
            let first = pushes[0];
            let who = ThreadId(number(&me)?);
            let open = with::standing(tx.conn(), &me)? == Standing::Open;
            let mut noticed = false;
            if !open || state == "unknown" {
                let notice = Notice {
                    kind: "push_ended".into(),
                    thread: Some(who),
                    body: json!({ "approval": ids[0], "send_state": state }),
                    once: Some(format!("push_ended:{first}:{state}")),
                };
                noticed = with::notify(tx, &notice)?;
            }
            if (changed || noticed) && !answered {
                tell(tx, who, first)?;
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
        let mut found: Vec<UnsettledPush> = vec![];
        while let Some(row) = rows.next()? {
            let (id, who, subject): (String, String, String) =
                (row.get(0)?, row.get(2)?, row.get(4)?);
            let me = Ulid::from_number(number(&id)?);
            // 一つが読めなくても、ほかは決められるようにする
            let to = to_send(vec![me], ThreadId(number(&who)?), row.get(3)?, &subject).ok();
            let whole = together(&subject);
            let same = |push: &&mut UnsettledPush| whole.contains(&push.ids[0].to_string());
            // 全部が届くか、何も届かないかのどちらかなので、合わせて決める
            if let Some(push) = found.iter_mut().find(same) {
                push.ids.push(me);
                push.to = push.to.take().zip(to).map(|(mut all, one)| {
                    all.ids.extend(one.ids);
                    all.refs.extend(one.refs);
                    all
                });
                continue;
            }
            found.push(UnsettledPush {
                ids: vec![me],
                unknown: row.get(1)?,
                to,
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

/// 一度に送ったものの全部のID。一つだけなら空
fn together(subject: &str) -> Vec<String> {
    let subject: Value = serde_json::from_str(subject).unwrap_or_default();
    serde_json::from_value(subject["together"].clone()).unwrap_or_default()
}

pub(super) fn to_send(
    ids: Vec<Ulid>,
    thread: ThreadId,
    remote: String,
    subject: &str,
) -> Result<ToSend, TurnError> {
    let lacking = || unknown("pushの内容", &names::id(ids[0].number()));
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
        thread,
        place: text(&subject["place"]).ok_or_else(lacking)?,
        remote,
        first_host: subject["first_host"] != json!(false),
        leases: texts(&subject["leases"]).ok_or_else(lacking)?,
        places: texts(&subject["places"]).ok_or_else(lacking)?,
        refs,
        ids,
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
    let who = ThreadId(number(&who)?);
    let to = to_send(vec![push], who, remote, &subject)?;
    let subject: Value = serde_json::from_str(&subject).map_err(StoreError::from)?;
    let findings = findings.map(|text| serde_json::from_str::<Vec<Found>>(&text));
    let findings = findings.transpose().map_err(StoreError::from)?;
    let (facts, _) = facts(conn, who, &to.remote, &subject, findings.as_deref(), None)?;
    Ok(Some((to, facts)))
}

/// 今の設定での、規則に渡すものと、`subject.refs` のそれぞれに効いているまとめての許し。`at` が `None` なら、
/// 許しは見ない
pub(super) fn facts(
    conn: &Connection,
    who: ThreadId,
    remote: &str,
    subject: &Value,
    findings: Option<&[Found]>,
    at: Option<&str>,
) -> Result<(PushFacts, Vec<Option<String>>), TurnError> {
    let roots: Vec<String> =
        serde_json::from_value(subject["repositories"].clone()).map_err(StoreError::from)?;
    let found = known_repositories(conn, &roots, &[])?;
    // 一つでも見つからなければ、禁止かどうか分からない
    let covered = |root: &String| {
        found
            .iter()
            .any(|r| r.id == *root || r.root.as_ref() == Some(root))
    };
    let whole = !roots.is_empty() && roots.iter().all(covered);
    let checked = match findings {
        None => Checked::NotYet,
        Some([]) => Checked::Clean,
        Some(all) => Checked::Found {
            seen: all.iter().all(|f| f.seen),
        },
    };
    let (mut refs, mut grants) = (vec![], vec![]);
    for one in subject["refs"].as_array().into_iter().flatten() {
        let name = one["name"].as_str().unwrap_or_default();
        let grant = match (at, &found[..]) {
            (Some(at), [only]) => {
                let place = Place {
                    repository: &only.id,
                    remote,
                    branch: name,
                };
                grants::in_effect(conn, &place, who, at)?
            }
            _ => None,
        };
        refs.push(PushRef {
            name: name.into(),
            step: names::read_step(one["step"].as_str().unwrap_or_default())?,
            granted: grant.is_some(),
        });
        grants.push(grant);
    }
    // 印がなければ、厳しい方にする
    let marked = |name: &str| subject[name] != json!(false);
    let facts = PushFacts {
        repositories: match whole {
            true => Repositories::Found(found.into_iter().map(|r| r.rule).collect()),
            false => Repositories::Unreadable,
        },
        mixed: marked("mixed"),
        by_hook: marked("by_hook"),
        first_host: marked("first_host"),
        refs,
        checked,
    };
    Ok((facts, grants))
}

/// 会話に届ける文。送り先、ブランチの名前、相手の返した文は入れない
pub(super) fn words(conn: &Connection, push: &str) -> Result<String, TurnError> {
    type Row = (
        String,
        Option<String>,
        String,
        Option<String>,
        Option<String>,
        bool,
    );
    // 一度に送ったものは、全部のコミットを挙げる
    let sql = "SELECT state, answer, (SELECT json_group_array(DISTINCT c.value)
                   FROM approvals AS b, json_each(b.commits) AS c WHERE b.id = a.id
                   OR b.id IN (SELECT value FROM json_each(a.subject, '$.together'))),
                   send_state, send_why, grant_id IS NOT NULL
               FROM approvals AS a WHERE id = ?1";
    let read = |row: &rusqlite::Row<'_>| {
        let first = (row.get(0)?, row.get(1)?, row.get(2)?);
        Ok((
            first.0,
            first.1,
            first.2,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
        ))
    };
    let (state, answer, commits, sent, why, granted): Row = conn.query_row(sql, [push], read)?;
    let commits: Vec<String> = serde_json::from_str(&commits).map_err(StoreError::from)?;
    let what = match &commits[..] {
        [] => "ブランチかタグの削除".into(),
        [one] => format!("コミット {}", short(one)),
        [one, rest @ ..] => format!("コミット {} ほか{}件", short(one), rest.len()),
    };
    let why = why.map(|why| names::read_send_why(&why)).transpose()?;
    let because = why.map_or("", send_why_words);
    if granted {
        let end = match sent.as_deref() {
            Some("sent") => "送り終えた。手元の追跡ブランチは、`git fetch` で合う".into(),
            Some("failed") => format!("送らなかった。{because}"),
            Some("unknown") => {
                format!("届いたか分からない。{because}利用者が確かめるまで、もう一度pushしない")
            }
            _ => "送っている".into(),
        };
        return Ok(format!("確認の要らないpush（{what}）を、ACZが{end}"));
    }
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

/// 会話と、`git push` の答えに出すわけ
pub fn send_why_words(why: SendWhy) -> &'static str {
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
