//! Profile、共通の指示、「守ること」の分量（7章）。エージェントは、この口を呼べない（ACZ-27）。

use std::collections::BTreeMap;

use acz_store::{
    ContextPolicy, NewProfile, Operation, ProfileChange, ProfileContent, ProfileRow, RunAs,
    SharedRow, Ulid, VersionRow, permissions_named,
};
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Done, number, provider, same_generation, short, variable_names};
use crate::desk::changes::Change;
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::rules::{self, LIMIT, LIMIT_NAME, Now, Opened};
use crate::desk::talks::settled;

/// 一つの文の長さ（バイト）。これを超えると、ほかに何もなくても、「守ること」に収まらない。
const LONGEST: usize = LIMIT as usize;
/// スキルと、代わりの候補の数。
const MOST: usize = 100;
/// 上限を上書きできるまとまり（8章「分量」）と、その値の範囲（バイト）。
const LIMITS: [&str; 6] = [
    LIMIT_NAME,
    "work",
    "knowledge",
    "history",
    "references",
    "total",
];
const LIMIT_RANGE: std::ops::RangeInclusive<u64> = 1024..=1024 * 1024;
/// 「守ること」は、CLIを起動する引数に入る。Windowsの引数の上限（約3万2千字）に当たらない大きさにする。
const RULES_MOST: u64 = 24 * 1024;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/profiles", get(list).post(add))
        .route("/api/v1/profiles/{profile}", get(show).patch(change))
        .route("/api/v1/profiles/{profile}/archive", post(archive))
        .route("/api/v1/instructions", get(instructions).put(instruct))
        .route("/api/v1/rules", get(rules_now))
}

/// `acz setup` が呼ぶ、同じ処理の口
pub(super) fn terminal() -> Router<Hub> {
    Router::new()
        .route("/terminal/v1/setup/profiles", get(list))
        .route(
            "/terminal/v1/setup/profiles/{profile}",
            axum::routing::patch(change),
        )
}

// ── Profile ──

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    /// 片付けたものも。
    #[serde(default)]
    archived: bool,
}

#[derive(Serialize)]
struct All {
    profiles: Vec<ProfileRow>,
}

async fn list(screen: Screen, Params(which): Params<Which>) -> Result<Json<All>, Refused> {
    let work = move || {
        let read = screen.desk.read(|reader| reader.profiles(which.archived));
        Ok(Json(All { profiles: read? }))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct At {
    /// 前の版を見る。書かなければ、今の版。
    version: Option<i64>,
}

#[derive(Serialize)]
struct Shown {
    #[serde(flatten)]
    profile: ProfileRow,
    /// 新しい順。
    versions: Vec<VersionRow>,
}

async fn show(
    screen: Screen,
    Path(profile): Path<String>,
    Params(at): Params<At>,
) -> Result<Json<Shown>, Refused> {
    let id = number(&profile, "Profile")?;
    let work = move || {
        let found = screen.desk.read(|reader| {
            let found = match at.version {
                Some(version) => reader.profile_at(id, version)?,
                None => reader.profile(id)?,
            };
            Ok((found, reader.profile_versions(id)?))
        });
        let (found, versions) = found?;
        let profile = found.ok_or_else(|| Refused::not_found("そのProfileか版はない"))?;
        Ok(Json(Shown { profile, versions }))
    };
    blocking(work).await?
}

/// 作るか、直すところ。書いたものだけを変える。
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Written {
    #[serde(skip_serializing)]
    operation: String,
    /// 直すときに、見ていた更新番号とDBの世代。違えば `conflict`。
    rev: Option<i64>,
    generation: Option<String>,
    name: Option<String>,
    instructions: Option<String>,
    /// KBPにつないだときだけ渡す、指示の続き。
    with_kbp: Option<String>,
    run: Option<RunAs>,
    /// 操作ごとの、相手の範囲。
    permissions: Option<BTreeMap<String, Vec<String>>>,
    skills: Option<Vec<String>>,
    context: Option<ContextPolicy>,
}

impl Written {
    fn checked(self) -> Result<ProfileChange, Refused> {
        let words = |text: Option<String>, what| text.map(|text| long(&text, what)).transpose();
        let name = match &self.name {
            Some(name) => {
                let name = short(Some(name), "名前")?;
                Some(name.ok_or_else(|| Refused::invalid("名前が空"))?)
            }
            None => None,
        };
        let permissions = self.permissions.as_ref().map(permissions_named);
        let permissions = permissions.transpose();
        Ok(ProfileChange {
            name,
            instructions: words(self.instructions, "役割の指示")?,
            with_kbp: words(self.with_kbp, "KBPの指示")?,
            run: self.run.map(run).transpose()?,
            permissions: permissions
                .map_err(|name| Refused::invalid(format!("権限に {name} はない")))?,
            skills: self.skills.map(skills).transpose()?,
            context: self.context.map(context).transpose()?,
        })
    }
}

/// 利用者の書いた、長い文。改行をそろえる。
fn long(text: &str, what: &str) -> Result<String, Refused> {
    let text = text.replace("\r\n", "\n").trim().to_string();
    if text.contains(|c: char| c.is_control() && c != '\n' && c != '\t') {
        let say = format!("{what}に、文字でないものが入っている");
        return Err(Refused::invalid(say));
    }
    if text.len() > LONGEST {
        let say = format!("{what}は、{LONGEST}バイトまで。今は{}バイト", text.len());
        return Err(Refused::invalid(say));
    }
    Ok(text)
}

fn run(asked: RunAs) -> Result<RunAs, Refused> {
    if asked.provider.is_none() && (asked.model.is_some() || asked.effort.is_some()) {
        let say = "モデルと努力度は、プロバイダと一緒に決める";
        return Err(Refused::invalid(say));
    }
    if asked.others.len() > MOST {
        return Err(Refused::invalid(format!("代わりの候補は、{MOST}個まで")));
    }
    let word = |text: Option<String>, what| short(text.as_deref(), what);
    let others = asked.others.into_iter().map(|one| {
        Ok(acz_store::RunChoice {
            provider: provider(one.provider)?,
            model: word(one.model, "モデル")?,
            effort: word(one.effort, "努力度")?,
        })
    });
    Ok(RunAs {
        provider: asked.provider.map(provider).transpose()?,
        model: word(asked.model, "モデル")?,
        effort: word(asked.effort, "努力度")?,
        others: others.collect::<Result<_, Refused>>()?,
        env: variable_names(asked.env)?,
        web_search: asked.web_search,
    })
}

fn skills(asked: Vec<String>) -> Result<Vec<String>, Refused> {
    if asked.len() > MOST {
        return Err(Refused::invalid(format!("スキルは、{MOST}個まで")));
    }
    let name = |name: &String| {
        let name = short(Some(name), "スキルの名前")?;
        name.ok_or_else(|| Refused::invalid("スキルの名前が空"))
    };
    asked.iter().map(name).collect()
}

fn context(asked: ContextPolicy) -> Result<ContextPolicy, Refused> {
    for (name, bytes) in &asked.limits {
        if !LIMITS.contains(&name.as_str()) {
            let say = format!("上限を決められるのは、{}", LIMITS.join("、"));
            return Err(Refused::invalid(say));
        }
        let (least, mut most) = (*LIMIT_RANGE.start(), *LIMIT_RANGE.end());
        if name == LIMIT_NAME {
            most = RULES_MOST;
        }
        if !(least..=most).contains(bytes) {
            let say = format!("{name} の上限は、{least}から{most}まで");
            return Err(Refused::invalid(say));
        }
    }
    Ok(asked)
}

/// Profileへの、一度だけ行う操作。
fn once(
    screen: &Screen,
    (id, name, input): (Ulid, &str, &Value),
    save: impl FnOnce(
        &mut acz_store::Writer,
        &Operation<'_>,
    ) -> Result<acz_store::Applied, acz_store::ChangeError>,
) -> Result<Json<Done>, Refused> {
    let caller = screen.caller();
    let operation = Operation {
        id,
        name,
        caller: &caller,
        input,
    };
    let save = |runner: &acz_runner::Runner| runner.save(|writer| save(writer, &operation));
    let done = settled(screen.desk.talks.ask(save))?;
    screen.desk.changes.tell(Change::Profiles);
    Ok(Json(done.into()))
}

async fn add(screen: Screen, Body(ask): Body<Written>) -> Result<Json<Done>, Refused> {
    let id = number(&ask.operation, "操作")?;
    if ask.rev.is_some() || ask.generation.is_some() {
        return Err(Refused::invalid(
            "作るときは、`rev` と `generation` を書かない",
        ));
    }
    let input = json!({ "written": ask });
    let asked = ask.checked()?;
    let name = asked.name.ok_or_else(|| Refused::invalid("名前が空"))?;
    let new = NewProfile {
        name,
        content: ProfileContent {
            instructions: asked.instructions.unwrap_or_default(),
            with_kbp: asked.with_kbp.unwrap_or_default(),
            run: asked.run.unwrap_or_default(),
            permissions: asked.permissions.unwrap_or_default(),
            skills: asked.skills.unwrap_or_default(),
            context: asked.context.unwrap_or_default(),
        },
    };
    let work = move || {
        let asked = (id, "profile", &input);
        once(&screen, asked, |writer, op| writer.add_profile(op, &new))
    };
    blocking(work).await?
}

/// 書いたものだけを直す。使っている会話では、次の応答から効く。
async fn change(
    screen: Screen,
    Path(profile): Path<String>,
    Body(ask): Body<Written>,
) -> Result<Json<Done>, Refused> {
    let (me, id) = (
        number(&profile, "Profile")?,
        number(&ask.operation, "操作")?,
    );
    let needed = || Refused::invalid("見ていた `rev` と `generation` を書く");
    let rev = ask.rev.ok_or_else(needed)?;
    let generation = ask.generation.clone().ok_or_else(needed)?;
    let input = json!({ "profile": profile, "written": ask });
    let change = ask.checked()?;
    let work = move || {
        same_generation(&screen.desk, &generation)?;
        let asked = (id, "profile_change", &input);
        once(&screen, asked, |writer, op| {
            writer.change_profile(op, me, rev, &change)
        })
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Only {
    operation: String,
}

/// 新しい会話で選べなくする。使っている会話は、そのまま続く。
async fn archive(
    screen: Screen,
    Path(profile): Path<String>,
    Body(ask): Body<Only>,
) -> Result<Json<Done>, Refused> {
    let (me, id) = (
        number(&profile, "Profile")?,
        number(&ask.operation, "操作")?,
    );
    let work = move || {
        let input = json!({ "profile": profile });
        let asked = (id, "profile_archive", &input);
        once(&screen, asked, |writer, op| writer.archive_profile(op, me))
    };
    blocking(work).await?
}

// ── 共通の指示 ──

#[derive(Serialize)]
struct Shared {
    /// 先頭が全体の指示（`workspace` が `null`）。続きは、書いてある作業場所のもの。
    instructions: Vec<SharedRow>,
    /// まだ書いていない作業場所の指示を書くときの `seen`。
    unwritten: String,
}

async fn instructions(screen: Screen) -> Result<Json<Shared>, Refused> {
    let work = move || {
        let read = screen.desk.read(|reader| reader.all_instructions());
        Ok(Json(Shared {
            instructions: read?,
            unwritten: SharedRow::unwritten().seen,
        }))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Instruct {
    operation: String,
    /// 書かなければ、全体の指示。
    workspace: Option<String>,
    /// 見ていたものと、DBの世代。違えば `conflict`。
    seen: String,
    generation: String,
    text: String,
}

/// 共通の指示を、置き換える。空にもできる。
async fn instruct(screen: Screen, Body(ask): Body<Instruct>) -> Result<Json<Done>, Refused> {
    let id = number(&ask.operation, "操作")?;
    let place = ask.workspace.as_deref().map(|id| number(id, "作業場所"));
    let place = place.transpose()?;
    let text = long(&ask.text, "共通の指示")?;
    let work = move || {
        same_generation(&screen.desk, &ask.generation)?;
        let input = json!({ "workspace": ask.workspace, "seen": ask.seen, "text": text });
        let asked = (id, "instructions", &input);
        once(&screen, asked, |writer, op| {
            writer.change_instructions(op, place, &ask.seen, &text)
        })
    };
    blocking(work).await?
}

// ── 「守ること」 ──

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct For {
    profile: String,
    /// 書かなければ、作業場所の指示を除く。
    workspace: Option<String>,
    /// 書かなければ、Profileの値。それもなければ、`claude`。
    provider: Option<String>,
}

#[derive(Serialize)]
struct Rules {
    parts: Vec<PartRow>,
    /// 全部を渡すときの分量。
    bytes: u64,
    /// 超えると、送らずに止まる。
    limit: u64,
}

#[derive(Serialize)]
struct PartRow {
    name: &'static str,
    title: &'static str,
    version: Option<i64>,
    bytes: u64,
    text: String,
}

/// 今の設定で、会話を開くときに渡す「守ること」。
async fn rules_now(screen: Screen, Params(ask): Params<For>) -> Result<Json<Rules>, Refused> {
    let profile = number(&ask.profile, "Profile")?;
    let place = ask.workspace.as_deref().map(|id| number(id, "作業場所"));
    let place = place.transpose()?;
    let asked = ask.provider.map(provider).transpose()?;
    let work = move || {
        let desk = &screen.desk;
        let (profile, shared, local) = desk.read(|reader| {
            let local = place.map(|place| reader.instructions(Some(place)));
            Ok((
                reader.profile(profile)?,
                reader.instructions(None)?,
                local.transpose()?.unwrap_or_else(SharedRow::unwritten),
            ))
        })?;
        let profile = profile.ok_or_else(|| Refused::not_found("そのProfileはない"))?;
        let content = &profile.content;
        let provider = asked.or(content.run.provider.clone());
        let limit = content.context.limits.get(LIMIT_NAME).copied();
        let now = Now {
            shared,
            local,
            profile,
        };
        let provider = provider.as_deref().unwrap_or("claude");
        let parts = rules::parts(
            &now,
            Opened {
                provider,
                connected: &desk.here.connected.names(),
                scratch: None,
                permissions: &now.profile.content.permissions,
            },
        );
        let bytes = |text: &str| text.len() as u64;
        Ok(Json(Rules {
            bytes: rules::field(&parts).map_or(0, |all| bytes(&all)),
            limit: limit.unwrap_or(LIMIT),
            parts: {
                let parts = parts.into_iter().map(|part| PartRow {
                    name: part.name,
                    title: part.title,
                    version: part.version,
                    bytes: bytes(&part.text),
                    text: part.text,
                });
                parts.collect()
            },
        }))
    };
    blocking(work).await?
}
