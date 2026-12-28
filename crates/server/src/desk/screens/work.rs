//! WMHの仕事と、任せた権利を見る口（docs/DETAIL.md 12章「仕事」「任せる範囲」）。変えるのは、判断の口（`decisions`）で行う。

use acz_store::Ulid;
use axum::Router;
use axum::routing::get;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::desk::http::{Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::peers::Product;
use crate::desk::work::is_of;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/outside/list", get(list))
        .route("/api/v1/outside/grants", get(grants))
        .route("/api/v1/outside/names", get(names))
}

const KINDS: [&str; 9] = [
    "goal", "question", "task", "run", "report", "artifact", "doc", "project", "actor",
];
const DEPTHS: [&str; 3] = ["direct", "children", "subgoals"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    kind: String,
    /// `,` で区切る
    state: Option<String>,
    goal: Option<String>,
    depth: Option<String>,
    project: Option<String>,
    assignee: Option<String>,
    limit: Option<u32>,
    /// 前の返事の `next`
    after: Option<String>,
}

/// `wmh:<種類>/<ID>`
fn is_a(kind: &str, text: &str) -> bool {
    let id = text
        .strip_prefix("wmh:")
        .and_then(|text| text.strip_prefix(kind));
    let id = id.and_then(|text| text.strip_prefix('/'));
    id.is_some_and(|id| id.parse::<Ulid>().is_ok_and(|read| read.to_string() == id))
}

/// 指定（`--…`）と紛れない、短い文字だけの並び
fn is_plain(text: &str, more: char) -> bool {
    if !text.starts_with(|one: char| one.is_ascii_alphanumeric()) {
        return false;
    }
    let fits = |one: char| one.is_ascii_alphanumeric() || one == '_' || one == more;
    (1..=200).contains(&text.len()) && text.chars().all(fits)
}

/// 一覧。絞り込みは、形を確かめてから渡す
async fn list(screen: Screen, Params(which): Params<Which>) -> Result<Json<Value>, Refused> {
    let odd = |name: &str| Refused::invalid(format!("`{name}` の書き方が違う"));
    if !KINDS.contains(&which.kind.as_str()) {
        return Err(odd("kind"));
    }
    let limit = which.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(odd("limit"));
    }
    let mut words: Vec<String> = vec!["--limit".into(), limit.to_string()];
    for (name, value, fits) in [
        (
            "state",
            &which.state,
            (|text| is_plain(text, ',')) as fn(&str) -> bool,
        ),
        ("goal", &which.goal, |text| is_a("goal", text)),
        ("depth", &which.depth, |text| DEPTHS.contains(&text)),
        ("project", &which.project, |text| is_a("project", text)),
        ("assignee", &which.assignee, |text| is_a("actor", text)),
        ("after", &which.after, |text| is_plain(text, '-')),
    ] {
        let Some(value) = value else {
            continue;
        };
        if !fits(value) {
            return Err(odd(name));
        }
        words.extend([format!("--{name}"), value.clone()]);
    }
    let work = move || {
        let desk = &*screen.desk;
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let (read, position) = desk.read_at(Product::Wmh, || desk.listed(&which.kind, &words))?;
        let mut told = read.told("page");
        told["position"] = position.into();
        Ok(Json(told))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Whose {
    /// 対象
    target: Option<String>,
    /// 任された人
    to: Option<String>,
}

/// 任せた権利。続きがあれば、全部を読んでから返す
async fn grants(screen: Screen, Params(whose): Params<Whose>) -> Result<Json<Value>, Refused> {
    let fits = |text: &str| ["goal", "task", "doc"].iter().any(|kind| is_a(kind, text));
    if whose.target.as_deref().is_some_and(|text| !fits(text)) {
        return Err(Refused::invalid(
            "`target` は、目標、作業、文書の参照で書く",
        ));
    }
    if whose.to.as_deref().is_some_and(|text| !is_a("actor", text)) {
        return Err(Refused::invalid("`to` は、担当の参照で書く"));
    }
    let work = move || {
        let desk = &*screen.desk;
        let read = || desk.grants(whose.to.as_deref());
        let (read, position) = desk.read_at(Product::Wmh, read)?;
        let mine = |one: &Value| {
            whose
                .target
                .as_ref()
                .is_none_or(|target| is_of(one, target))
        };
        let read = read.map(|all| json!(all.into_iter().filter(mine).collect::<Vec<_>>()));
        let mut told = read.told("grants");
        told["position"] = position.into();
        Ok(Json(told))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Named {
    /// `,` で区切る
    r#ref: String,
}

/// 参照の題と状態。つながりと担当を、名前で示すためのもの
async fn names(screen: Screen, Params(named): Params<Named>) -> Result<Json<Value>, Refused> {
    let fits = |text: &str| {
        let whole = match text.rsplit_once('@') {
            Some((base, version)) if version.parse::<u64>().is_ok() => base,
            _ => text,
        };
        KINDS.iter().any(|kind| is_a(kind, whole))
    };
    let refs: Vec<String> = named.r#ref.split(',').map(str::to_owned).collect();
    if refs.len() > 200 || !refs.iter().all(|one| fits(one)) {
        return Err(Refused::invalid("`ref` は、WMHの参照を200件まで書く"));
    }
    let work = move || {
        let desk = &*screen.desk;
        let (read, position) = desk.read_at(Product::Wmh, || desk.names(&refs))?;
        let mut told = read.map(Value::from).told("items");
        told["position"] = position.into();
        Ok(Json(told))
    };
    blocking(work).await?
}
