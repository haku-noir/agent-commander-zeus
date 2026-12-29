//! WMHとKBPの口（12章「初めの設定」の2から4）。見つかったか、版が合うか、データがあるかを見て、なければ作り、
//! 利用者の担当を結ぶ。
//!
//! どこまで済んだかは、記録せず、相手の今の様子から決める。途中でやめても、同じ順で呼べば、続きから行える。

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use acz_store::{ActorRow, ActorWish, Choosing, LinkSeats, Operation, Ulid, Warning};
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Done, number, short};
use crate::desk::Desk;
use crate::desk::actors::Answer;
use crate::desk::changes::Change;
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::outside::HUMAN;
use crate::desk::peers::{AddActor, Call, Failed, Peers, Product, Reply, Version};
use crate::desk::talks::settled;

/// ACZ自身の、自動処理の担当の名前。
const AUTOMATION: &str = "ACZの自動処理";
/// KBPの、自動処理の担当の名前。
const KBP_AUTOMATION: &str = "KBPの自動処理";
/// 一回の呼び出しの上限より、短くはしない。上限そのものは、呼ぶ部品が持つ。
const LONG: Duration = Duration::from_secs(3600);
/// 一覧を読む回数の上限。
const PAGES: usize = 100;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/products", get(products))
        .route("/api/v1/products/wmh/people", get(people))
        .route("/api/v1/products/{product}/init", post(init))
        .route("/api/v1/products/{product}/link", post(link))
        .route("/api/v1/products/{product}/unlink", post(unlink))
        .route("/api/v1/products/{product}/automation", post(replace))
}

/// `acz setup` が呼ぶ、同じ処理の口
pub(super) fn terminal() -> Router<Hub> {
    Router::new()
        .route("/terminal/v1/setup/products", get(products))
        .route("/terminal/v1/setup/products/wmh/people", get(people))
        .route("/terminal/v1/setup/products/{product}/init", post(init))
        .route("/terminal/v1/setup/products/{product}/link", post(link))
        .route(
            "/terminal/v1/setup/products/{product}/automation",
            post(replace),
        )
}

#[derive(Serialize)]
struct Products {
    products: Vec<Row>,
    /// 利用者の、WMHの担当。結んでいなければ `null`
    user_actor: Option<String>,
    /// ACZ自身の、自動処理の担当
    automation_actor: Option<String>,
    /// KBPだけで使うときの、利用者の名前
    kbp_user: Option<String>,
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
    /// `ready`、`missing`（`init` が要る）、`unknown`（使えないか、確かめられない）
    data: &'static str,
    /// つないでいるのに、この製品のWMHを読む自動処理の担当が、WMHで活動中でない（WMHを、担当ができる前の控えに
    /// 戻した後など）。確かめられなければ `false`
    automation_lost: bool,
    /// KBPの担当を付け替えた後の、WMHの報告と文書の読み直しが残っている。もう一度付け替えると、続きを読む
    unsearched: bool,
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
    /// KBPの名前の担当が、つながっているWMHの担当
    #[serde(skip_serializing)]
    linked_to: Option<String>,
    /// KBPの担当のうち、KBPがWMHを読むときに使うもの
    #[serde(default, skip_serializing)]
    automation: bool,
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

/// 名乗らずに読む。
fn read(peers: &Peers, product: Product, words: &[&str]) -> Result<Reply, Failed> {
    let call = Call {
        words,
        by: None,
        reader: None,
        op: None,
        input: None,
        until: Instant::now() + LONG,
    };
    peers.call(product, call)
}

fn data_state(peers: &Peers, product: Product) -> &'static str {
    match read(peers, product, &["actor", "list"]) {
        Ok(_) => "ready",
        Err(Failed::NoData(_)) => "missing",
        Err(_) => "unknown",
    }
}

fn row(desk: &Desk, peers: &Peers, product: Product) -> Row {
    let state = peers.state(product);
    let data = match state.version {
        Version::Fits(_) => data_state(peers, product),
        _ => "unknown",
    };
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
        data,
        automation_lost: false,
        unsearched: false,
    }
}

/// 自動処理の担当がいなくなった製品に、印を付ける。`ours` は、ACZ自身の担当
fn find_lost(peers: &Peers, wmh: &mut Row, kbp: &mut Row, ours: Option<&str>) {
    if wmh.data != "ready" || !(wmh.linked || kbp.linked) {
        return;
    }
    let Ok(all) = actors(peers, Product::Wmh) else {
        return;
    };
    let lost = |reference: &str| {
        let mut same = all.iter().filter(|one| one.reference == reference);
        !same.any(|one| one.is_active("automation"))
    };
    wmh.automation_lost = wmh.linked && ours.is_some_and(lost);
    if kbp.linked && kbp.data == "ready" {
        // KBPだけで使う名前の担当は、WMHを読まない
        let reader = |one: &Actor| one.automation && one.reference.starts_with("wmh:");
        kbp.automation_lost = actors(peers, Product::Kbp).is_ok_and(|theirs| {
            theirs
                .iter()
                .filter(|one| reader(one))
                .any(|one| lost(&one.reference))
        });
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
        let kbp_user = desk.read(|reader| reader.kbp_user())?;
        let unsearched = desk.read(|reader| reader.kbp_unsearched())?;
        // 応答のない一つが、もう一つを待たせない
        let products = std::thread::scope(|all| {
            let rows = Product::ALL.map(|one| all.spawn(move || row(desk, peers, one)));
            rows.map(|row| row.join().map_err(|_| Refused::internal()))
        });
        let mut products = products.into_iter().collect::<Result<Vec<_>, _>>()?;
        if let [wmh, kbp] = &mut products[..] {
            find_lost(peers, wmh, kbp, automation_actor.as_deref());
            kbp.unsearched = kbp.linked && unsearched;
        }
        Ok(Json(Products {
            products,
            user_actor,
            automation_actor,
            kbp_user,
        }))
    };
    blocking(work).await?
}

/// 製品の担当の全部。
fn actors(peers: &Peers, product: Product) -> Result<Vec<Actor>, Failed> {
    let (mut all, mut after) = (vec![], None::<String>);
    for _ in 0..PAGES {
        let words = ["actor", "list", "--after", after.as_deref().unwrap_or("")];
        let words = &words[..if after.is_some() { 4 } else { 2 }];
        // 名乗る人がまだいないので、相手を示さずに読む。担当の名前に、送れないものはない
        let reply = read(peers, product, words)?;
        let odd = || Failed::Unknown(format!("{}の担当の一覧を読めない", product.shown()));
        let page = serde_json::from_value::<Vec<Actor>>(reply.data["items"].clone());
        let page = page.map_err(|_| odd())?;
        all.extend(page);
        match reply.more["next"].as_str() {
            Some(next) if Some(next) != after.as_deref() => after = Some(next.into()),
            _ => return Ok(all),
        }
    }
    let say = format!("{}の担当の一覧が終わらない", product.shown());
    Err(Failed::Unknown(say))
}

/// ACZの記録に名前のない担当に、WMHの名前を足す。読めなければ、ないまま
pub(super) fn name_actors(desk: &Desk, rows: &mut [ActorRow]) {
    if rows.iter().all(|one| one.name.is_some()) {
        return;
    }
    let Some(peers) = desk.here.peers.as_ref() else {
        return;
    };
    let Ok(all) = actors(peers, Product::Wmh) else {
        return;
    };
    for row in rows.iter_mut().filter(|one| one.name.is_none()) {
        let found = all.iter().find(|one| one.reference == row.actor);
        row.name = found.and_then(|one| one.name.clone());
    }
}

/// ACZから「活動の終わり」にした担当のうち、WMHが活動中と答えるもの。WMHで戻せば、また選べる。
/// WMHを読めなければ、なしとする
pub(super) fn revived(desk: &Desk) -> BTreeSet<String> {
    let ended = desk.read(|reader| reader.ended_actors());
    let (Ok(ended), Some(peers)) = (ended, desk.here.peers.as_ref()) else {
        return BTreeSet::new();
    };
    if ended.is_empty() {
        return ended;
    }
    let all = actors(peers, Product::Wmh).unwrap_or_default();
    let active = all
        .into_iter()
        .filter(|one| one.state.as_deref() == Some("active"));
    let active = active.map(|one| one.reference);
    active.filter(|one| ended.contains(one)).collect()
}

/// 画面で選んだ担当を、保存に渡す形にする
pub(super) fn choosing(desk: &Desk, wish: Option<ActorWish>) -> Choosing {
    let mut choosing = desk.choosing(wish);
    if matches!(choosing.wish, Some(ActorWish::Existing(_))) {
        choosing.revived = revived(desk);
    }
    choosing
}

#[derive(Serialize)]
struct People {
    people: Vec<Actor>,
}

/// 利用者として結べる人。
async fn people(screen: Screen) -> Result<Json<People>, Refused> {
    let work = move || {
        let all = actors(peers(&screen.desk)?, Product::Wmh);
        let all = all.map_err(|why| Refused::by_peer(&why))?;
        let people = all.into_iter().filter(|one| one.is_active("person"));
        Ok(Json(People {
            people: people.collect(),
        }))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Init {
    operation: String,
    /// KBPで、WMHの担当を最初の管理者にする
    user_actor: Option<String>,
    /// 利用者の名前。WMHと、WMHを使わないKBPで要る
    user_name: Option<String>,
}

#[derive(Serialize)]
struct Begun {
    /// 最初の管理者。前からデータがあって、何も作らなければ `null`
    admin: Option<String>,
}

/// `user` がWMHの活動中の人であることを確かめ、`name` の自動処理の担当を返す。`known` があれば、その担当を使う。
/// なければ `op` で作る。返事が届かずに送り直しても、二人にならない
fn automation(
    peers: &Peers,
    user: &str,
    (name, known): (&str, Option<&str>),
    op: Ulid,
) -> Result<String, Refused> {
    let all = actors(peers, Product::Wmh).map_err(|why| Refused::by_peer(&why))?;
    let mut mine = all.iter().filter(|one| one.reference == user);
    if !mine.any(|one| one.is_active("person")) {
        let say = "その担当は、WMHにいないか、活動中の人ではない";
        return Err(Refused::invalid(say));
    }
    let ours = |one: &&Actor| {
        one.is_active("automation")
            && match known {
                Some(known) => one.reference == known,
                None => one.name.as_deref() == Some(name),
            }
    };
    if let Some(ours) = all.iter().find(ours) {
        return Ok(ours.reference.clone());
    }
    let input = json!({ "name": name, "kind": "automation" });
    match peers.add_actor_before_linking(user, op, &input) {
        Answer::Made(actor) => Ok(actor),
        Answer::Refused { code, message } => {
            Err(Refused::by_peer(&Failed::Refused { code, message }))
        }
        Answer::Unknown(why) => Err(Refused::unavailable_because(why)),
    }
}

/// データがなければ作る。あれば、何もしない。
async fn init(
    screen: Screen,
    Path(name): Path<String>,
    Body(ask): Body<Init>,
) -> Result<Json<Begun>, Refused> {
    let (product, op) = (product(&name)?, number(&ask.operation, "操作")?);
    let user_name = short(ask.user_name.as_deref(), "利用者の名前")?;
    match (product, &ask.user_actor, &user_name) {
        (Product::Wmh, None, Some(_)) => {}
        (Product::Kbp, Some(_), None) | (Product::Kbp, None, Some(_)) => {}
        (Product::Wmh, ..) => {
            return Err(Refused::needs(&["user_name"], "利用者の名前を書く"));
        }
        (Product::Kbp, ..) => {
            let say = "`user_actor` か `user_name` の、どちらか一つを渡す";
            return Err(Refused::invalid(say));
        }
    }
    let work = move || {
        let peers = peers(&screen.desk)?;
        if data_state(peers, product) == "ready" {
            return Ok(Json(Begun { admin: None }));
        }
        let automatic;
        let words: Vec<&str> = match (&ask.user_actor, &user_name) {
            (Some(user), _) => {
                automatic = automation(peers, user, (KBP_AUTOMATION, None), op)?;
                vec!["init", "--admin", user, "--automation", &automatic]
            }
            (None, name) => vec!["init", "--admin-name", name.as_deref().unwrap_or_default()],
        };
        let call = Call {
            words: &words,
            by: None,
            reader: None,
            op: Some(op),
            input: None,
            until: Instant::now() + LONG,
        };
        let admin = match peers.call_long(product, call) {
            Ok(reply) => reply.data["admin"].as_str().map(str::to_owned),
            // ほかから先に作られていれば、それを使う
            Err(_) if data_state(peers, product) == "ready" => None,
            Err(why) => return Err(Refused::by_peer(&why)),
        };
        screen.desk.changes.tell(Change::Settings);
        Ok(Json(Begun { admin }))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    operation: String,
    /// WMHでは必ず要る。
    user_actor: Option<String>,
    /// KBPで、利用者の名前。WMHの担当を結んでいないときと、KBPだけで使っていた名前を、担当につなぐときに使う
    user_name: Option<String>,
}

/// KBPをつなぐときに、覚える名前の変え方
struct KbpNames {
    user: Option<Option<String>>,
    automation: Option<Option<String>>,
}

/// KBPの名前の担当のうち、ACZ自身の自動処理。なければ、利用者の名前で名乗って作る。
/// 名前は決まっているので、送り直しても二つにならない
fn automation_by_name(peers: &Peers, all: &[Actor], user: &str, op: Ulid) -> Result<(), Refused> {
    let reference = format!("name:{AUTOMATION}");
    if let Some(ours) = all.iter().find(|one| one.reference == reference) {
        if ours.is_active("automation") {
            return Ok(());
        }
        let say = format!("KBPの「{AUTOMATION}」は、活動中の自動処理ではない");
        return Err(Refused::blocked(say));
    }
    let input = json!({ "name": AUTOMATION, "kind": "automation" });
    let by = format!("name:{user}");
    let call = Call {
        words: &["actor", "add"],
        by: Some(&by),
        reader: None,
        op: Some(op),
        input: Some(&input),
        until: Instant::now() + LONG,
    };
    let added = peers.call(Product::Kbp, call);
    added.map(drop).map_err(|why| Refused::by_peer(&why))
}

/// KBPをつなぐ前に、利用者とACZの名乗りを決める。返すのは、覚える名前の変え方（利用者、ACZの自動処理）。
///
/// WMHの担当がなければ、KBPの名前の担当を名乗る。担当ができた後は、利用者の名前を担当につなぎ（`kbp actor link`）、
/// 名前はどちらも忘れる
fn kbp_seat(
    desk: &Desk,
    peers: &Peers,
    given: Option<String>,
    op: Ulid,
) -> Result<KbpNames, Refused> {
    // 担当でつないだら、名前では読まない
    let linked_by_actor = |user_name| KbpNames {
        user: user_name,
        automation: Some(None),
    };
    let user = desk.read_apart(|reader| reader.user_actor())?;
    let kept = desk.read(|reader| reader.kbp_user())?;
    let listed = actors(peers, Product::Kbp);
    // KBPだけで作った領域には、WMHの担当がいない
    let alone = |all: &[Actor]| !all.iter().any(|one| one.reference.starts_with("wmh:"));
    let named = |all: &[Actor], name: &str| {
        let reference = format!("name:{name}");
        all.iter().find(|one| one.reference == reference).cloned()
    };
    let nobody = || Refused::invalid("その名前の担当は、KBPにいない");
    let ask_name = || {
        let say = "KBPで使っている、利用者の名前を書く";
        Refused::needs(&["user_name"], say)
    };
    let Some(user) = user else {
        let all = listed.map_err(|why| Refused::by_peer(&why))?;
        if !alone(&all) {
            let say = "KBPは、WMHの担当で作られている。先にWMHをつなぐ";
            return Err(Refused::needs(&["wmh"], say));
        }
        let name = given.or(kept).ok_or_else(ask_name)?;
        named(&all, &name).ok_or_else(nobody)?;
        automation_by_name(peers, &all, &name, op)?;
        return Ok(KbpNames {
            user: Some(Some(name)),
            automation: Some(Some(AUTOMATION.into())),
        });
    };
    let Some(name) = kept.or(given) else {
        // 一覧を読めなければ、データがあるかだけを確かめる
        match listed {
            Ok(all) if alone(&all) => return Err(ask_name()),
            Ok(_) => {}
            Err(_) => {
                let found = read(peers, Product::Kbp, &["kinds"]);
                found.map_err(|why| Refused::by_peer(&why))?;
            }
        }
        return Ok(linked_by_actor(None));
    };
    let all = listed.map_err(|why| Refused::by_peer(&why))?;
    match named(&all, &name) {
        Some(one) if one.linked_to.as_ref() == Some(&user) => {}
        Some(one) if one.linked_to.is_some() => {
            let say = "その名前は、KBPで別の担当につながっている";
            return Err(Refused::blocked(say));
        }
        Some(_) => connect(peers, &user, &name, op)?,
        None if alone(&all) => return Err(nobody()),
        // WMHの担当で作った領域では、名前は使わない
        None => {}
    }
    Ok(linked_by_actor(Some(None)))
}

/// KBPの名前の担当を、WMHの担当につなぐ。KBPの自動処理の担当も渡す
fn connect(peers: &Peers, user: &str, name: &str, op: Ulid) -> Result<(), Refused> {
    let automatic = automation(peers, user, (KBP_AUTOMATION, None), op)?;
    let by = format!("name:{name}");
    let words = [
        "actor",
        "link",
        "--name",
        name,
        "--actor",
        user,
        "--automation",
        &automatic,
    ];
    let call = Call {
        words: &words,
        by: Some(&by),
        reader: None,
        op: Some(op),
        input: None,
        until: Instant::now() + LONG,
    };
    let linked = peers.call(Product::Kbp, call);
    linked.map(drop).map_err(|why| Refused::by_peer(&why))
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
    let user_name = short(ask.user_name.as_deref(), "利用者の名前")?;
    if user_name.is_some() && product != Product::Kbp {
        return Err(Refused::invalid("`user_name` は、KBPをつなぐときに渡す"));
    }
    let work = move || {
        let desk = &screen.desk;
        let peers = peers(desk)?;
        let input = json!({ "link": name, "user_actor": ask.user_actor, "user_name": user_name });
        let mut change = LinkSeats {
            user: ask.user_actor.clone(),
            ..LinkSeats::default()
        };
        match &ask.user_actor {
            Some(user) => {
                let known = desk.read(|reader| reader.automation_actor())?;
                let ours = (AUTOMATION, known.as_deref());
                change.automation = Some(automation(peers, user, ours, op)?);
            }
            None => {
                let names = kbp_seat(desk, peers, user_name, op)?;
                (change.kbp_user, change.kbp_automation) = (names.user, names.automation);
            }
        }
        save(&screen, op, &input, &change, product, true)
    };
    blocking(work).await?
}

/// 担当を付け替えられないのは、利用者を選び直せば直る、というときの直し方
const CHOOSE: &str =
    "設定の「WMHとKBP」で、WMHの管理者を利用者に選び直してから、もう一度付け替える";

/// 利用者が、WMHの活動中の管理者でないと分かれば断る。読めなければ、管理者でないとは言わない
fn require_admin(peers: &Peers, user: &str) -> Result<(), Refused> {
    let choose =
        |why: &str| Refused::needs(&["user_actor"], format!("利用者の担当{why}。{CHOOSE}"));
    let all = actors(peers, Product::Wmh).map_err(|why| Refused::by_peer(&why))?;
    let mut mine = all.iter().filter(|one| one.reference == user);
    if !mine.any(|one| one.is_active("person")) {
        return Err(choose("が、WMHにいないか、活動中の人ではない"));
    }
    // 管理者かどうかは、一覧にはなく、担当を開くと出る
    let words = ["show", user];
    let call = Call {
        words: &words,
        by: Some(user),
        reader: Some(HUMAN),
        op: None,
        input: None,
        until: Instant::now() + LONG,
    };
    let shown = peers.call(Product::Wmh, call);
    let shown = shown.map_err(|why| Refused::by_peer(&why))?;
    if shown.data["items"][0]["detail"]["admin"] == false {
        return Err(choose(
            "は、WMHの管理者ではないので、担当を付け替えられない",
        ));
    }
    Ok(())
}

/// KBPが付け替えを断ったわけを、直し方の分かる形にする
fn not_replaced(failed: Failed, user: &str) -> Refused {
    let Failed::Refused { code, message } = &failed else {
        return Refused::by_peer(&failed);
    };
    match code.as_str() {
        // この操作を知らない版と、WMHと版の合わないときに、こう答える
        "unsupported" => Refused::blocked(format!(
            "このKBPは、担当を付け替えられないので、今は直せない。KBPを新しくすれば直せる。KBPの答えがWMHの版を挙げていれば、新しくするのはWMH（KBPの答え：{message}）"
        )),
        // 自動処理でないのと、活動を終えたのは、記号では分かれない
        "invalid_input" | "not_found" => Refused::blocked(format!(
            "使えない担当なので、KBPが断った（{message}）。もう一度つなぎ直す。同じなら、端末で `wmh actor list --as {user}` を実行し、「{KBP_AUTOMATION}」の担当の種類と状態を確かめる"
        )),
        "not_permitted" => Refused::needs(
            &["user_actor"],
            format!("KBPが、利用者をWMHの有効な管理者と認めなかった（{message}）。{CHOOSE}"),
        ),
        _ => Refused::by_peer(&failed),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replace {
    operation: String,
    /// 今、利用者として結んでいる担当。選び直した後は、別の操作になる
    user_actor: String,
}

#[derive(Serialize)]
struct Replaced {
    /// KBPがWMHを読むときに使う、新しい担当
    automation: String,
    /// 付け替えたが、WMHの報告と文書の読み直しが残っている
    unsearched: bool,
}

/// WMHの報告と文書を、KBPの索引に読み直して、終わったかを返す。控えに戻したWMHは世代が変わるので、読み直すまで検索に
/// 出ない。付け替えは済んでいるので、読み直せなくても断らない
fn index_wmh(peers: &Peers, user: &str) -> bool {
    let words = ["sync", "WMH"];
    let call = Call {
        words: &words,
        by: Some(user),
        reader: Some(HUMAN),
        op: None,
        input: None,
        until: Instant::now() + LONG,
    };
    peers.call_long(Product::Kbp, call).is_ok_and(|done| {
        let result = done.data["items"][0]["result"].as_str();
        // 時間が足りないと、読めた分までで返り、知らせが付く
        let told = done.warnings.as_array().into_iter().flatten();
        let mut codes = told.filter_map(|one| one["code"].as_str());
        let left = [
            "index_stale",
            "stale_source",
            "product_mismatch",
            "collection_unreadable",
        ];
        matches!(result, Some("read" | "unchanged")) && !codes.any(|code| left.contains(&code))
    })
}

/// KBPがWMHを読むときに使う担当を、付け替える。WMHを、担当ができる前の控えに戻すと、要る。
///
/// 担当は、同じ名前の活動中の自動処理がWMHにあれば使い、なければ作る。2つの呼び出しの間で止まっても、同じ操作IDで
/// 送り直せば、二人にはならない
async fn replace(
    screen: Screen,
    Path(name): Path<String>,
    Body(ask): Body<Replace>,
) -> Result<Json<Replaced>, Refused> {
    let (product, op) = (product(&name)?, number(&ask.operation, "操作")?);
    if product != Product::Kbp {
        let say = "担当を付け替えるのは、KBPだけ。WMHは、つなぎ直す";
        return Err(Refused::invalid(say));
    }
    let work = move || {
        let desk = &screen.desk;
        let peers = peers(desk)?;
        let linked = desk.read(|reader| reader.linked_products())?;
        if !linked.iter().any(|one| one == product.name()) {
            return Err(Refused::blocked("KBPをつないでいない"));
        }
        let user = desk.read_apart(|reader| reader.user_actor())?;
        let user = user.ok_or_else(|| Refused::needs(&["wmh"], "先にWMHをつなぐ"))?;
        if user != ask.user_actor {
            return Err(Refused::blocked("利用者が替わった。読み直して、もう一度"));
        }
        require_admin(peers, &user)?;
        let automatic = automation(peers, &user, (KBP_AUTOMATION, None), op)?;
        let words = [
            "actor",
            "automation",
            "--actor",
            &automatic,
            "--channel",
            "screen",
        ];
        let call = Call {
            words: &words,
            by: Some(&user),
            reader: Some(HUMAN),
            op: Some(op),
            input: None,
            until: Instant::now() + LONG,
        };
        // 返事が届かなくても、押し直せるように、呼ぶ前に、読み直しが残っていると覚える
        let before = desk.read(|reader| reader.kbp_unsearched())?;
        desk.save(|writer| writer.set_kbp_unsearched(true))?;
        // KBPは、返事の前にWMHを読み直すので、長くかかり得る
        let done = peers.call_long(product, call);
        if !matches!(done, Ok(_) | Err(Failed::Unknown(_))) {
            // 何も行われていない
            desk.save(|writer| writer.set_kbp_unsearched(before))?;
        }
        desk.changes.tell(Change::Settings);
        done.map_err(|why| not_replaced(why, &user))?;
        let unsearched = !index_wmh(peers, &user);
        desk.save(|writer| writer.set_kbp_unsearched(unsearched))?;
        desk.feeds.wake();
        desk.changes.tell(Change::Settings);
        Ok(Json(Replaced {
            automation: automatic,
            unsearched,
        }))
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
        let (unread, changed) = screen.desk.read(|reader| {
            let refs = reader.unsure_refs(&name)?;
            let unread = reader.unread_products()?.contains(&name);
            let pending = !refs.is_empty() && reader.linked_products()?.contains(&name);
            Ok((
                unread || pending,
                !unread && pending && reader.pending_change(&refs)?,
            ))
        })?;
        let mut done = save(&screen, op, &input, &LinkSeats::default(), product, false)?;
        if unread {
            let (code, when) = if changed {
                ("visibility_pending", "公開範囲の変更を確認中")
            } else {
                ("restored_unread", "控えから戻した後の公開範囲を確認中")
            };
            done.0.warnings.push(Warning {
                code,
                message: format!("{}は{when}です。外すと前の値で送信を判断します。つなぎ直すと、確認が終わるまで送信を待ちます", product.shown()),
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
