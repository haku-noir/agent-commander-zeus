//! 設定。エージェントは、この口を呼べない。

use acz_rules::RestartKind;
use acz_runner::Runner;
use acz_store::{Operation, SettingChange};
use acz_tool_rules::ApprovalMode;
use axum::Router;
use axum::routing::{get, patch, post};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Done, number};
use crate::desk::PROVIDERS;
use crate::desk::changes::Change;
use crate::desk::env::{Withheld, is_ours, pick};
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/state", get(state))
        .route("/api/v1/settings", patch(change))
        .route("/api/v1/tickets", post(ticket))
}

/// サーバーの様子と、設定。
#[derive(Serialize)]
struct State {
    version: &'static str,
    /// 会話を作るときに選べる名前。CLIが入っているかは、確かめていない
    providers: [&'static str; 3],
    /// `normal`、`crashed_twice`、`restored`。後の二つでは、全部の会話が、利用者の確かめを待つ
    started: &'static str,
    approval_mode: &'static str,
    /// 利用上限が解けたら、自動で続ける
    auto_resume: bool,
    /// 利用者が足した、エージェントに渡す環境変数の名前
    pass_names: Vec<String>,
    push: Push,
    /// Tailscaleの口の、ブラウザから見た場所。開いていなければ `null`
    remote: Option<String>,
    /// エージェントに渡していない環境変数。値は出さない
    withheld: Vec<Hidden>,
}

#[derive(Serialize)]
struct Push {
    /// `git push` を、仲介役が受けられる
    broker: bool,
    /// `pushurl` のあるリポジトリからのpushも受けられる
    hook: bool,
    /// まとめて許す時間の、初めの値
    grant_seconds: u64,
}

#[derive(Serialize)]
struct Hidden {
    name: String,
    why: Withheld,
}

async fn state(screen: Screen) -> Result<Json<State>, Refused> {
    let work = move || {
        let desk = &screen.desk;
        let (mode, auto_resume, pass_names) = desk.read(|reader| {
            let mode = reader.approval_mode()?;
            Ok((mode, reader.auto_resume()?, reader.pass_names()?))
        })?;
        let withheld = pick(std::env::vars_os(), &pass_names).withheld.into_iter();
        Ok(Json(State {
            version: env!("CARGO_PKG_VERSION"),
            providers: PROVIDERS,
            started: match desk.started {
                RestartKind::Normal => "normal",
                RestartKind::CrashedTwice => "crashed_twice",
                RestartKind::Restored => "restored",
            },
            approval_mode: ApprovalMode::in_use(mode.as_deref()).as_str(),
            auto_resume,
            pass_names,
            push: Push {
                broker: desk.here.push_broker,
                hook: desk.here.push_hook,
                grant_seconds: desk.here.push_grant.as_secs(),
            },
            remote: desk.here.remote.clone(),
            withheld: withheld.map(|(name, why)| Hidden { name, why }).collect(),
        }))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    approval_mode: Option<String>,
    auto_resume: Option<bool>,
    /// 足すのではなく、置き換える。次に会話を開くときから効く。
    pass_names: Option<Vec<String>>,
}

async fn change(screen: Screen, Body(ask): Body<Ask>) -> Result<Json<Done>, Refused> {
    let id = number(&ask.operation, "操作")?;
    if let Some(mode) = &ask.approval_mode
        && ApprovalMode::parse(mode).is_none()
    {
        return Err(Refused::invalid("その承認モードはない"));
    }
    let mut names = ask.pass_names;
    for name in names.iter().flatten() {
        let odd = |c: char| c.is_control() || c.is_whitespace() || c == '=';
        if name.is_empty() || name.len() > 200 || name.contains(odd) {
            return Err(Refused::invalid("環境変数の名前が正しくない"));
        }
        if is_ours(name) {
            let say = format!("{name} は、ACZが決めて渡すので、足せない");
            return Err(Refused::invalid(say));
        }
    }
    if let Some(names) = &mut names {
        names.sort();
        names.dedup();
    }
    let input = json!({ "approval_mode": ask.approval_mode, "auto_resume": ask.auto_resume,
                        "pass_names": names });
    let change = SettingChange {
        approval_mode: ask.approval_mode,
        auto_resume: ask.auto_resume,
        pass_names: names,
    };
    let caller = screen.caller();
    let work = move || {
        let operation = Operation {
            id,
            name: "settings",
            caller: &caller,
            input: &input,
        };
        let save =
            |runner: &Runner| runner.save(|writer| writer.change_settings(&operation, &change));
        let done = settled(screen.desk.talks.ask(save))?;
        screen.desk.changes.tell(Change::Settings);
        Ok(Json(done.into()))
    };
    blocking(work).await?
}

#[derive(Serialize)]
struct Ticket {
    ticket: String,
    seconds: u64,
}

/// 変化の知らせ（`/api/v1/changes`）につなぐための札。一度だけ使える。
async fn ticket(screen: Screen) -> Result<Json<Ticket>, Refused> {
    let tickets = &screen.desk.tickets;
    let ticket = tickets.give(std::time::Instant::now());
    Ok(Json(Ticket {
        ticket: ticket.map_err(|_| Refused::internal())?,
        seconds: tickets.seconds(),
    }))
}
