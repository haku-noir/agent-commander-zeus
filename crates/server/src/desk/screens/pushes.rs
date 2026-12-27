//! pushの確認に答える口と、まとめての許し。エージェントは、どれも呼べない。許しの有無も答えない。

use std::time::Duration;

use acz_broker::{Allowed, Broker};
use acz_rules::PushNeed;
use acz_store::{ApprovalRow, GrantRow, Operation, SendEnd, SystemSource, Together, Ulid};
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::permits::{Told, find};
use super::{Done, limit, number, started};
use crate::desk::changes::Change;
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking, waiting};
use crate::desk::talks::{Talks, settled};
use crate::desk::works::{Kind, Work};

pub(super) fn router() -> Router<Hub> {
    let push = |rest: &str| format!("/api/v1/approvals/{{approval}}/push/{rest}");
    Router::new()
        .route(&push("allow"), post(allow))
        .route(&push("deny"), post(deny))
        .route(&push("seen"), post(seen))
        .route(&push("check"), post(check))
        .route(&push("diff"), get(diff))
        .route("/api/v1/push-grants", get(grants))
        .route("/api/v1/push-grants/{grant}/renew", post(renew))
        .route("/api/v1/push-grants/{grant}/revoke", post(revoke))
}

/// 前に落ちたときの片付けが済むまで待つ。先に受けると、今送り始めたものを、落ちたときのものと取り違える。
pub(super) async fn broker(screen: &Screen) -> Result<Broker<Talks>, Refused> {
    let taken = screen.desk.pushes.taken(waiting()).await;
    taken.map_err(Refused::unavailable_because)
}

/// まとめて許す長さ。
fn together(hours: u64, every_thread: bool) -> Result<Together, Refused> {
    match hours {
        1 | 4 | 8 => Ok(Together {
            length: Duration::from_secs(hours * 3600),
            every_thread,
        }),
        _ => Err(Refused::invalid("`hours` は、1、4、8のどれか")),
    }
}

/// pushの確認だけを探す。
fn push(screen: &Screen, approval: &str) -> Result<(Ulid, ApprovalRow), Refused> {
    let row = find(screen, approval)?;
    match row.push.is_some() {
        true => Ok((number(approval, "許可")?, row)),
        false => Err(Refused::blocked("pushの確認ではない")),
    }
}

const DECIDED: &str = "この確認は、もう答えを待っていない";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Allow {
    /// 書けば、続くpushも、この時間まとめて許す。書かなければ、1回だけ。
    hours: Option<u64>,
    /// まとめて許すとき、どの会話からのpushにも広げる。
    #[serde(default)]
    every_thread: bool,
}

/// 許す。送るのは裏で、結果は `send_state` に出る。一度だけ決まるので、許可の番号で送り直せる。
async fn allow(
    screen: Screen,
    Path(approval): Path<String>,
    Body(ask): Body<Allow>,
) -> Result<Json<Told>, Refused> {
    let how = match ask.hours {
        Some(hours) => Some(together(hours, ask.every_thread)?),
        None if ask.every_thread => {
            return Err(Refused::invalid("`every_thread` には、`hours` も要る"));
        }
        None => None,
    };
    let broker = broker(&screen).await?;
    let work = move || {
        let (id, _) = push(&screen, &approval)?;
        let allowed = match how {
            Some(how) => broker.allow_together(id, how),
            None => broker.allow(id),
        };
        let needs = |what: &[&'static str], say: &str| Err(Refused::needs(what, say));
        let again = match allowed.map_err(|_| Refused::unavailable())? {
            Allowed::Sending => false,
            Allowed::Needs(all) => {
                let each = all.iter().map(|need| match need {
                    PushNeed::ChooseAudience => ("audience", "リポジトリの公開の区分を決める"),
                    PushNeed::ConfirmFindings => {
                        ("findings", "見つけたものの全部に、確かめた印を付ける")
                    }
                });
                let (names, words): (Vec<_>, Vec<_>) = each.unzip();
                return needs(&names, &format!("先に、{}", words.join("。")));
            }
            Allowed::Scanning => return needs(&["scan"], "まだ調べている。終わってから許す"),
            Allowed::NotTogether => {
                return needs(
                    &["once"],
                    "このpushは、まとめては許せない。1回だけなら許せる",
                );
            }
            Allowed::Refused(why) => {
                return Err(Refused::blocked(format!("取り下げた。{why}")));
            }
            Allowed::NotWaiting => true,
        };
        let row = find(&screen, &approval)?;
        if again {
            let before = screen.desk.read(|reader| reader.granted_with(id))?;
            if row.state != "allowed" || before != how {
                return Err(Refused::blocked(DECIDED));
            }
        }
        Ok(Json(Told::new(row, again)))
    };
    blocking(work).await?
}

#[derive(Serialize)]
struct Difference {
    #[serde(flatten)]
    shown: acz_guard::Shown,
    /// 送り先に尋ねられず、送り先にあるコミットも混じり得る。
    partial: bool,
}

/// 許す前に見る差分。見つけたもののある行は伏せる。表示のたびにコミットから作り、どこにも残さない。
async fn diff(screen: Screen, Path(approval): Path<String>) -> Result<Json<Difference>, Refused> {
    let broker = broker(&screen).await?;
    let work = move || {
        let (_, row) = push(&screen, &approval)?;
        if row.state != "waiting" {
            return Err(Refused::blocked(DECIDED));
        }
        let remote = row.push.map(|push| push.remote).unwrap_or_default();
        let made = broker.diff(&remote, &row.subject);
        let (shown, partial) =
            made.map_err(|why| Refused::blocked(format!("差分を出せない。{why}")))?;
        Ok(Json(Difference { shown, partial }))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Deny {
    /// エージェントに伝えるわけ。
    text: Option<String>,
}

async fn deny(
    screen: Screen,
    Path(approval): Path<String>,
    Body(ask): Body<Deny>,
) -> Result<Json<Told>, Refused> {
    let broker = broker(&screen).await?;
    let work = move || {
        let (id, _) = push(&screen, &approval)?;
        let text = ask.text.filter(|text| !text.trim().is_empty());
        let denied = broker.deny(id, text.as_deref());
        let again = !denied.map_err(|_| Refused::unavailable())?;
        let row = find(&screen, &approval)?;
        if again && !(row.state == "denied" && row.answer == text) {
            return Err(Refused::blocked(DECIDED));
        }
        Ok(Json(Told::new(row, again)))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Seen {
    /// `push.findings` の、並びの番号。0から。
    findings: Vec<usize>,
}

/// 見つけたものと調べていない部分に、確かめた印を付ける。外すことはないので、何度行っても同じ。
async fn seen(
    screen: Screen,
    Path(approval): Path<String>,
    Body(ask): Body<Seen>,
) -> Result<Json<ApprovalRow>, Refused> {
    let broker = broker(&screen).await?;
    let work = move || {
        let (id, _) = push(&screen, &approval)?;
        let seen = broker.see(id, &ask.findings);
        match seen.ok_or_else(Refused::unavailable)?? {
            true => find(&screen, &approval).map(Json),
            false => Err(Refused::blocked("まだ調べているか、もう決まっている")),
        }
    };
    blocking(work).await?
}

/// 届いたか分からないpushを、もう一度確かめる。送り先を見るだけで、送らない。
async fn check(screen: Screen, Path(approval): Path<String>) -> Result<Json<Work>, Refused> {
    let broker = broker(&screen).await?;
    let work = move || {
        let (id, row) = push(&screen, &approval)?;
        let unknown = row
            .push
            .is_some_and(|push| push.send_state.as_deref() == Some("unknown"));
        if !unknown {
            return Err(Refused::blocked("届いたか分からないpushではない"));
        }
        let look = move |_: &_, _| {
            let end = match broker.look_again(id)? {
                Some(SendEnd::Sent) => "sent",
                Some(SendEnd::Failed(_)) => "failed",
                Some(SendEnd::Unknown(_)) => "unknown",
                // 待つ間に、ほかの確かめで決まった
                None => "settled",
            };
            Ok(json!({ "send_state": end }))
        };
        started(&screen, Kind::Push, &row.id, look).map(Json)
    };
    blocking(work).await?
}

// ── まとめての許し ──

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    /// 終わったものも。
    #[serde(default)]
    ended: bool,
    limit: Option<usize>,
}

#[derive(Serialize)]
struct Grants {
    grants: Vec<GrantRow>,
}

/// 新しい順。許しごとに、送ったものが付く。
async fn grants(screen: Screen, Params(which): Params<Which>) -> Result<Json<Grants>, Refused> {
    let limit = limit(which.limit)?;
    let now = (!which.ended).then(|| SystemSource.now());
    let read = move || {
        screen
            .desk
            .read(|reader| reader.push_grants(now.as_deref(), limit))
    };
    let grants = blocking(read).await??;
    Ok(Json(Grants { grants }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Renew {
    operation: String,
    hours: u64,
    #[serde(default)]
    every_thread: bool,
}

/// 時間を選び直すか、どの会話にも広げる。今からの新しい許しに替わる。
async fn renew(
    screen: Screen,
    Path(grant): Path<String>,
    Body(ask): Body<Renew>,
) -> Result<Json<Done>, Refused> {
    let (old, id) = (number(&grant, "許し")?, number(&ask.operation, "操作")?);
    let how = together(ask.hours, ask.every_thread)?;
    broker(&screen).await?;
    let work = move || {
        let input = json!({ "grant": grant, "hours": ask.hours, "every_thread": ask.every_thread });
        let operation = Operation {
            id,
            name: "renew_push_grant",
            caller: &screen.caller(),
            input: &input,
        };
        let save = |writer: &mut acz_store::Writer| writer.renew_push_grant(&operation, old, how);
        let done = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        screen.desk.changes.tell(Change::Approvals);
        Ok(Json(done.into()))
    };
    blocking(work).await?
}

#[derive(Serialize)]
struct Revoked {
    /// もう終わっていた。何も変えていない。
    again: bool,
}

/// 取り消す。送り始めたものは止まらない。取り消しは戻せないので、操作IDは要らない。
async fn revoke(screen: Screen, Path(grant): Path<String>) -> Result<Json<Revoked>, Refused> {
    let id = number(&grant, "許し")?;
    let work = move || {
        let save = |writer: &mut acz_store::Writer| writer.revoke_push_grant(id);
        let revoked = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        screen.desk.changes.tell(Change::Approvals);
        Ok(Json(Revoked { again: !revoked }))
    };
    blocking(work).await?
}
