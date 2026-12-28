//! 設定。エージェントは、この口を呼べない。

use acz_rules::RestartKind;
use acz_runner::Runner;
use acz_store::{Erasures, Operation, SettingChange};
use acz_tool_rules::ApprovalMode;
use axum::Router;
use axum::routing::{get, patch, post};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Done, number, variable_names};
use crate::desk::PROVIDERS;
use crate::desk::changes::Change;
use crate::desk::env::{Withheld, pick};
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/state", get(state))
        .route("/api/v1/settings", patch(change))
        .route("/api/v1/tickets", post(ticket))
}

/// `acz setup` が呼ぶ、同じ処理の口
pub(super) fn terminal() -> Router<Hub> {
    Router::new().route("/terminal/v1/setup/state", get(state))
}

/// サーバーの様子と、設定。
#[derive(Serialize)]
struct State {
    version: &'static str,
    /// DBの世代。控えから戻すと替わる。見ていた版を付けて変える口には、これも付ける
    generation: String,
    /// 消した回数。変わったら、画面は、前に読んだものを捨てて読み直す
    erased: Erasures,
    /// つないでいる、ほかの製品
    connected: Connected,
    /// KBPの、WMHの報告と文書の読み直しが残っている
    kbp_unsearched: bool,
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
struct Connected {
    wmh: bool,
    kbp: bool,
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
        let unsearched = desk.read(|reader| reader.kbp_unsearched())?;
        let (mode, auto_resume, pass_names, generation, erased) = desk.read(|reader| {
            let mode = reader.approval_mode()?;
            let generation = reader.generation()?;
            Ok((
                mode,
                reader.auto_resume()?,
                reader.pass_names()?,
                generation,
                reader.erased()?,
            ))
        })?;
        let withheld = pick(std::env::vars_os(), &pass_names).withheld.into_iter();
        Ok(Json(State {
            version: env!("CARGO_PKG_VERSION"),
            generation: generation.to_string(),
            erased,
            connected: Connected {
                wmh: desk.is_connected("wmh"),
                kbp: desk.is_connected("kbp"),
            },
            kbp_unsearched: unsearched && desk.is_connected("kbp"),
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
    /// 見ていた値。`approval_mode` と `pass_names` を変えるときは、その項目が要る
    #[serde(default)]
    seen: Seen,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Seen {
    approval_mode: Option<String>,
    pass_names: Option<Vec<String>>,
}

async fn change(screen: Screen, Body(ask): Body<Ask>) -> Result<Json<Done>, Refused> {
    let id = number(&ask.operation, "操作")?;
    if let Some(mode) = &ask.approval_mode
        && ApprovalMode::parse(mode).is_none()
    {
        return Err(Refused::invalid("その承認モードはない"));
    }
    let names = ask.pass_names.map(variable_names).transpose()?;
    let mut seen = ask.seen;
    if ask.approval_mode.is_some() && seen.approval_mode.is_none()
        || names.is_some() && seen.pass_names.is_none()
    {
        let say = "承認モードと渡す名前を変えるときは、見ていた値を `seen` に付ける";
        return Err(Refused::invalid(say));
    }
    if let Some(names) = &mut seen.pass_names {
        names.sort();
    }
    let input = json!({ "approval_mode": ask.approval_mode, "auto_resume": ask.auto_resume,
                        "pass_names": names, "seen": seen });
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
        // 変えない項目に付いた、見ていた値は、比べない
        let mode_seen = seen
            .approval_mode
            .filter(|_| change.approval_mode.is_some());
        let names_seen = seen.pass_names.filter(|_| change.pass_names.is_some());
        let as_seen = |mode: Option<&str>, names: &[String]| {
            let mode = ApprovalMode::in_use(mode).as_str();
            mode_seen.is_none_or(|seen| seen == mode) && names_seen.is_none_or(|seen| seen == names)
        };
        let save = |runner: &Runner| {
            runner.save(|writer| writer.change_settings(&operation, &change, as_seen))
        };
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
    let ticket = tickets.give_to(screen.browser, std::time::Instant::now());
    Ok(Json(Ticket {
        ticket: ticket.map_err(|_| Refused::internal())?,
        seconds: tickets.seconds(),
    }))
}
