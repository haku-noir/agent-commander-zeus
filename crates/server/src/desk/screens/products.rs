//! WMHとKBPをつなぐ口（12章「初めの設定」の2と4）。見つかったか、版が合うかを見て、利用者の担当を結ぶ。
//!
//! データを作ること（`init`）は、まだここにない。

use std::time::{Duration, Instant};

use acz_store::{LinkSeats, Operation, Ulid, Warning};
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Done, number};
use crate::desk::Desk;
use crate::desk::actors::Answer;
use crate::desk::changes::Change;
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::peers::{Call, Failed, Peers, Product, Version};
use crate::desk::talks::settled;

/// ACZ自身の、自動処理の担当の名前。
const AUTOMATION: &str = "ACZの自動処理";
/// 一回の呼び出しの上限より、短くはしない。上限そのものは、呼ぶ部品が持つ。
const LONG: Duration = Duration::from_secs(3600);
/// 一覧を読む回数の上限。
const PAGES: usize = 100;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/products", get(products))
        .route("/api/v1/products/wmh/people", get(people))
        .route("/api/v1/products/{product}/link", post(link))
        .route("/api/v1/products/{product}/unlink", post(unlink))
}

#[derive(Serialize)]
struct Products {
    products: Vec<Row>,
    /// 利用者の、WMHの担当。結んでいなければ `null`
    user_actor: Option<String>,
    /// ACZ自身の、自動処理の担当
    automation_actor: Option<String>,
}

#[derive(Serialize)]
struct Row {
    name: &'static str,
    /// 利用者がつないだ
    linked: bool,
    /// つないでいて、使える
    usable: bool,
    /// 実行ファイルの場所。見つからなければ `null`
    program: Option<String>,
    /// `fits`、`other`（合わない）、`unknown`（見つからないか、確かめられない）
    state: &'static str,
    version: Option<String>,
    /// 使えないわけ
    why: Option<String>,
}

/// 担当の一行。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Actor {
    #[serde(rename = "ref")]
    reference: String,
    #[serde(rename(deserialize = "title"))]
    name: Option<String>,
    #[serde(skip_serializing)]
    state: Option<String>,
    #[serde(skip_serializing)]
    actor_kind: Option<String>,
}

impl Actor {
    fn is_active(&self, kind: &str) -> bool {
        self.state.as_deref() == Some("active") && self.actor_kind.as_deref() == Some(kind)
    }
}

fn product(name: &str) -> Result<Product, Refused> {
    Product::named(name).ok_or_else(|| Refused::not_found("その製品はない"))
}

fn peers(desk: &Desk) -> Result<&Peers, Refused> {
    desk.here.peers.as_ref().ok_or_else(Refused::internal)
}

fn row(desk: &Desk, peers: &Peers, product: Product) -> Row {
    let state = peers.state(product);
    let (name, version, why) = match state.version {
        Version::Fits(version) => ("fits", Some(version), None),
        Version::Other(why) => ("other", None, Some(why)),
        Version::Unknown(why) => ("unknown", None, Some(why)),
    };
    Row {
        name: product.name(),
        linked: state.linked,
        usable: desk.here.connected.contains(product.name()),
        program: state
            .program
            .map(|path| path.to_string_lossy().into_owned()),
        state: name,
        version,
        why,
    }
}

async fn products(screen: Screen) -> Result<Json<Products>, Refused> {
    let work = move || {
        let desk = &screen.desk;
        let peers = peers(desk)?;
        let (automation_actor, user_actor) = (
            desk.read(|reader| reader.automation_actor())?,
            desk.read_apart(|reader| reader.user_actor())?,
        );
        // 応答のない一つが、もう一つを待たせない
        let products = std::thread::scope(|all| {
            let rows = Product::ALL.map(|one| all.spawn(move || row(desk, peers, one)));
            rows.map(|row| row.join().map_err(|_| Refused::internal()))
        });
        Ok(Json(Products {
            products: products.into_iter().collect::<Result<_, _>>()?,
            user_actor,
            automation_actor,
        }))
    };
    blocking(work).await?
}

/// WMHの担当の全部。
fn actors(peers: &Peers) -> Result<Vec<Actor>, Failed> {
    let (mut all, mut after) = (vec![], None::<String>);
    for _ in 0..PAGES {
        let words = ["actor", "list", "--after", after.as_deref().unwrap_or("")];
        let words = &words[..if after.is_some() { 4 } else { 2 }];
        // 名乗る人がまだいないので、相手を示さずに読む。担当の名前に、送れないものはない
        let reply = peers.call(
            Product::Wmh,
            Call {
                words,
                by: None,
                reader: None,
                op: None,
                input: None,
                until: Instant::now() + LONG,
            },
        )?;
        let page = serde_json::from_value::<Vec<Actor>>(reply.data["items"].clone());
        let page = page.map_err(|_| Failed::Unknown("WMHの担当の一覧を読めない".into()))?;
        all.extend(page);
        match reply.more["next"].as_str() {
            Some(next) if Some(next) != after.as_deref() => after = Some(next.into()),
            _ => return Ok(all),
        }
    }
    Err(Failed::Unknown("WMHの担当の一覧が終わらない".into()))
}

#[derive(Serialize)]
struct People {
    people: Vec<Actor>,
}

/// 利用者として結べる人。
async fn people(screen: Screen) -> Result<Json<People>, Refused> {
    let work = move || {
        let all = actors(peers(&screen.desk)?).map_err(|why| Refused::by_peer(&why))?;
        let people = all.into_iter().filter(|one| one.is_active("person"));
        Ok(Json(People {
            people: people.collect(),
        }))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    operation: String,
    /// WMHでは必ず要る。
    user_actor: Option<String>,
}

/// 利用者の担当と、ACZ自身の自動処理の担当を決める。後の方がなければ、`op` で作る。返事が届かずに送り直しても、二人に
/// ならない
fn seats(desk: &Desk, peers: &Peers, user: &str, op: Ulid) -> Result<String, Refused> {
    let all = actors(peers).map_err(|why| Refused::by_peer(&why))?;
    let mut mine = all.iter().filter(|one| one.reference == user);
    if !mine.any(|one| one.is_active("person")) {
        let say = "その担当は、WMHにいないか、活動中の人ではない";
        return Err(Refused::invalid(say));
    }
    let known = desk.read(|reader| reader.automation_actor())?;
    let ours = |one: &&Actor| {
        one.is_active("automation")
            && match &known {
                Some(known) => one.reference == *known,
                None => one.name.as_deref() == Some(AUTOMATION),
            }
    };
    if let Some(ours) = all.iter().find(ours) {
        return Ok(ours.reference.clone());
    }
    let input = json!({ "name": AUTOMATION, "kind": "automation" });
    match peers.add_actor_before_linking(user, op, &input) {
        Answer::Made(actor) => Ok(actor),
        Answer::Refused { code, message } => {
            Err(Refused::by_peer(&Failed::Refused { code, message }))
        }
        Answer::Unknown(why) => Err(Refused::unavailable_because(why)),
    }
}

async fn link(
    screen: Screen,
    Path(name): Path<String>,
    Body(ask): Body<Link>,
) -> Result<Json<Done>, Refused> {
    let (product, op) = (product(&name)?, number(&ask.operation, "操作")?);
    if ask.user_actor.is_some() != (product == Product::Wmh) {
        let say = "`user_actor` は、WMHをつなぐときに渡す";
        return Err(Refused::needs(&["user_actor"], say));
    }
    let work = move || {
        let desk = &screen.desk;
        let peers = peers(desk)?;
        let input = json!({ "link": name, "user_actor": ask.user_actor });
        let mut change = LinkSeats {
            user: ask.user_actor.clone(),
            automation: None,
        };
        match &ask.user_actor {
            Some(user) => change.automation = Some(seats(desk, peers, user, op)?),
            // データがあるかを確かめる
            None => {
                let call = Call {
                    words: &["kinds"],
                    by: None,
                    reader: None,
                    op: None,
                    input: None,
                    until: Instant::now() + LONG,
                };
                let found = peers.call(product, call);
                found.map_err(|why| Refused::by_peer(&why))?;
            }
        }
        save(&screen, op, &input, &change, product, true)
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Unlink {
    operation: String,
}

/// 外す。会話の担当と、利用者の担当は残る。つなぎ直せば、続きから使える。
async fn unlink(
    screen: Screen,
    Path(name): Path<String>,
    Body(ask): Body<Unlink>,
) -> Result<Json<Done>, Refused> {
    let (product, op) = (product(&name)?, number(&ask.operation, "操作")?);
    let work = move || {
        let input = json!({ "unlink": name });
        let unread = screen.desk.read(|reader| {
            let mut unread = reader.unread_products()?;
            if !reader.unsure_refs(&name)?.is_empty() && reader.linked_products()?.contains(&name) {
                unread.push(name.clone());
            }
            Ok(unread)
        })?;
        let mut done = save(&screen, op, &input, &LinkSeats::default(), product, false)?;
        if unread.contains(&name) {
            // 止まっている会話が抜ける、ただ一つの道
            done.0.warnings.push(Warning {
                code: "restored_unread",
                message: format!(
                    "控えから戻した後の、{}の値を読み直していない。控えの後に送れなくなったものを、送ってしまうおそれがある。\
                     つなぎ直せば、読み終えるまで、また会話を止める",
                    product.shown()
                ),
                reference: None,
            });
        }
        Ok(done)
    };
    blocking(work).await?
}

/// 設定を保存し、動いているものに伝える。送り直しでは、今の設定に合わせるだけで、後の変更を戻さない
fn save(
    screen: &Screen,
    id: Ulid,
    input: &Value,
    change: &LinkSeats,
    product: Product,
    on: bool,
) -> Result<Json<Done>, Refused> {
    let (desk, caller) = (&screen.desk, screen.caller());
    let operation = Operation {
        id,
        name: "products",
        caller: &caller,
        input,
    };
    let done = settled(desk.talks.ask(|runner| {
        runner.save(|writer| writer.link_product(&operation, product.name(), on, change))
    }))?;
    let linked = desk.read(|reader| reader.linked_products())?;
    let linked = linked.iter().any(|name| name == product.name());
    peers(desk)?.link(product, linked);
    desk.actors.wake();
    desk.feeds.wake();
    desk.changes.tell(Change::Settings);
    Ok(Json(done.into()))
}
