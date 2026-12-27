//! 準備の状態（docs/DETAIL.md 12章「初めの設定」の0と1）。データがまだないときに、画面のファイルと、鍵の口と、
//! 準備の口だけを、このPCの中に出す。
//!
//! 実行係もpushの受け口も動かさないので、会話はない。覚えたブラウザの照合値はメモリに持ち、DBを作るときに入れる。
//! 端末の鍵は、`sky/` がまだないので、設定のフォルダの `setup.key` に置く。
//!
//! 作る順は、根元のフォルダ、`cosmos.toml`、DBと鍵。どこで落ちても、次に始めれば、続きから行える。

use std::io::ErrorKind;
use std::net::TcpListener;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use acz_cli::setup::SETUP_PATH;
use acz_cli::terminal::{LINKS_PATH, OpenLink};
use acz_os_platform::write_private;
use acz_store::{DataRoot, Held, Origin, Places, SystemSource, Writer, claim_cosmos, holds};
use axum::extract::{FromRequestParts, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Router, middleware};
use serde::{Deserialize, Serialize};
use tokio::runtime::Runtime;
use tokio::sync::watch;

use super::folders::{self, Followed};
use super::http::{Body, Json, Refused, bearer, blocking, unkept, whole};
use super::keys::{digest, new_key};
use super::open::{Codes, Remember, Remembered};
use super::run::Event;
use super::screens::folders::{Shown, choose};
use super::web::Web;
use crate::guard;

/// 端末の鍵の名前。設定のフォルダに置く。
const KEY: &str = "setup.key";

/// 始める前の、データの様子。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Before {
    Ready,
    Setup,
}

/// DBはないが、DBがあったときのものが残っている。
pub fn lost(root: &DataRoot) -> String {
    format!(
        "{} にDBがない。控えや添付が残っているので、新しくは作らない。`acz backup list` で控えを見て、`acz backup restore` で戻す",
        root.sky().display()
    )
}

/// データがあるか。作ってはいけないときは、そのわけ。
pub fn before(places: &Places) -> Result<Before, String> {
    let root = &places.data.at;
    let held =
        holds(root).map_err(|error| format!("{} を見られない: {error}", root.path().display()))?;
    match held {
        Held::Database => Ok(Before::Ready),
        Held::Remains => Err(lost(root)),
        // 指定した所がない。外した外付けなどに、別のデータを作らない
        Held::Nothing if places.data.origin != Origin::Os && !root.path().is_dir() => Err(format!(
            "データの根元に指定されたフォルダがない: {}。つなぐか、作ってから始める",
            root.path().display()
        )),
        Held::Nothing => Ok(Before::Setup),
    }
}

/// 移る途中で落ちて残った、端末の鍵を消す。
pub fn forget_key(config: &Path) {
    match std::fs::remove_file(config.join(KEY)) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            eprintln!("{KEY} を消せない: {error}");
        }
        _ => {}
    }
}

#[derive(Clone)]
struct Waiting(Arc<Inner>);

struct Inner {
    places: Places,
    links: Codes,
    url: String,
    terminal: [u8; 32],
    /// 覚えたブラウザの名前と照合値
    browsers: Mutex<Vec<(String, [u8; 32])>>,
    /// 作り終えたか。同時には作らない
    made: Mutex<bool>,
    web: Arc<Web>,
    tell: Sender<Event>,
}

impl Inner {
    fn knows(&self, headers: &HeaderMap) -> bool {
        bearer(headers).is_some_and(|key| {
            let digest = digest(key);
            let browsers = self.browsers.lock().unwrap_or_else(PoisonError::into_inner);
            digest == self.terminal || browsers.iter().any(|(_, known)| *known == digest)
        })
    }
}

/// 画面か端末の鍵を持つ呼び出し。
struct Known;

impl FromRequestParts<Waiting> for Known {
    type Rejection = Refused;

    async fn from_request_parts(parts: &mut Parts, waiting: &Waiting) -> Result<Self, Refused> {
        let known = waiting.0.knows(&parts.headers);
        known.then_some(Self).ok_or_else(Refused::unknown_caller)
    }
}

/// データができるか、止める求めが来るまで、受け付ける。できたら、その根元を返す。
pub(super) fn run(
    runtime: &Runtime,
    places: &Places,
    listener: TcpListener,
    web: Arc<Web>,
    tell: Sender<Event>,
    events: &Receiver<Event>,
) -> Result<Option<DataRoot>, String> {
    let not_started = |error: std::io::Error| format!("準備の状態を始められない: {error}");
    let config = &places.config.at;
    let key = new_key().map_err(|error| not_started(std::io::Error::other(error)))?;
    std::fs::create_dir_all(config).map_err(not_started)?;
    write_private(&config.join(KEY), &key).map_err(not_started)?;
    let port = listener.local_addr().map_err(not_started)?.port();
    let waiting = Waiting(Arc::new(Inner {
        places: places.clone(),
        links: Codes::links(),
        url: format!("http://127.0.0.1:{port}"),
        terminal: digest(&key),
        browsers: Mutex::default(),
        made: Mutex::default(),
        web,
        tell,
    }));
    let url = waiting.0.url.clone();
    let _inside = runtime.enter();
    listener.set_nonblocking(true).map_err(not_started)?;
    let listener = tokio::net::TcpListener::from_std(listener).map_err(not_started)?;
    let stop = watch::Sender::new(false);
    let mut stopped = stop.subscribe();
    let served = axum::serve(listener, router(waiting)).with_graceful_shutdown(async move {
        let _ = stopped.wait_for(|stopped| *stopped).await;
    });
    let serving = runtime.spawn(async move { served.await });
    println!("待ち受け（準備）: {url}");
    println!("データがまだない。`acz open` で画面を開いて、初めの設定を行う");
    let made = match events.recv() {
        Ok(Event::Made(root)) => Some(root),
        Ok(Event::Stop(_)) => None,
        Ok(Event::Fatal(why)) => return Err(why),
        Err(_) => return Err("利用者の求めを受けられない".into()),
    };
    stop.send_replace(true);
    // 作った返事を、送り終える
    let _ = runtime.block_on(tokio::time::timeout(super::run::LAST_ANSWERS, serving));
    forget_key(config);
    Ok(made)
}

fn router(waiting: Waiting) -> Router {
    Router::new()
        .route("/api/v1/browsers", post(remember))
        .route(LINKS_PATH, post(link))
        .route("/api/v1/setup", get(show))
        .route("/api/v1/setup/data", post(make))
        .route(SETUP_PATH, get(show_to_terminal))
        .route(&format!("{SETUP_PATH}/data"), post(make_at_terminal))
        .route("/api/v1/folders", get(folder))
        .fallback(other)
        .layer(middleware::from_fn(unkept))
        .layer(middleware::from_fn(guard::local_guard))
        .layer(middleware::from_fn(whole))
        .with_state(waiting)
}

/// ほかの口は、鍵を確かめてから「準備の途中」と答える。画面のファイルは、そのまま出す。
async fn other(
    State(waiting): State<Waiting>,
    headers: HeaderMap,
    method: Method,
    at: Uri,
) -> Response {
    let path = at.path();
    if path.starts_with("/api/") {
        let refused = match waiting.0.knows(&headers) {
            true => Refused::setup_needed(),
            false => Refused::unknown_caller(),
        };
        return refused.into_response();
    }
    match waiting.0.web.answer(&method, path) {
        Some(file) => file,
        None => Refused::not_found("その口も、画面のファイルもない").into_response(),
    }
}

/// 端末の鍵で呼んだもの。
struct AtTerminal;

impl FromRequestParts<Waiting> for AtTerminal {
    type Rejection = Refused;

    async fn from_request_parts(parts: &mut Parts, waiting: &Waiting) -> Result<Self, Refused> {
        let ours = |key| digest(key) == waiting.0.terminal;
        match bearer(&parts.headers).is_some_and(ours) {
            true => Ok(Self),
            false => Err(Refused::unknown_caller()),
        }
    }
}

/// `acz open`。端末の鍵だけを受ける。
async fn link(_: AtTerminal, State(waiting): State<Waiting>) -> Result<Json<OpenLink>, Refused> {
    let code = waiting.0.links.give(Instant::now());
    let code = code.map_err(|_| Refused::internal())?;
    Ok(Json(OpenLink {
        link: format!("{}/#open={code}", waiting.0.url),
        seconds: waiting.0.links.seconds(),
    }))
}

async fn remember(
    State(waiting): State<Waiting>,
    Body(ask): Body<Remember>,
) -> Result<Json<Remembered>, Refused> {
    let name = ask.name()?;
    if !waiting.0.links.take(&ask.code, Instant::now()) {
        return Err(Refused::used_link());
    }
    let key = new_key().map_err(|_| Refused::internal())?;
    let browsers = waiting.0.browsers.lock();
    let mut browsers = browsers.unwrap_or_else(PoisonError::into_inner);
    browsers.push((name, digest(&key)));
    // 番号は、DBを作るまで決まらない
    let id = String::new();
    Ok(Json(Remembered { id, key }))
}

#[derive(Serialize)]
struct Status {
    ready: bool,
    path: String,
    /// `argument`、`environment`、`cosmos_file`、`os`
    from: &'static str,
    /// 指定されていて、画面では変えられない
    fixed: bool,
}

async fn show(_: Known, State(waiting): State<Waiting>) -> Json<Status> {
    status(&waiting)
}

async fn show_to_terminal(_: AtTerminal, State(waiting): State<Waiting>) -> Json<Status> {
    status(&waiting)
}

fn status(waiting: &Waiting) -> Json<Status> {
    let data = &waiting.0.places.data;
    Json(Status {
        ready: false,
        path: data.at.path().to_string_lossy().into_owned(),
        from: match data.origin {
            Origin::Argument => "argument",
            Origin::Environment => "environment",
            Origin::CosmosFile => "cosmos_file",
            Origin::Os => "os",
        },
        fixed: data.origin != Origin::Os,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    path: Option<String>,
}

async fn folder(_: Known, Query(which): Query<Which>) -> Result<Json<Shown>, Refused> {
    blocking(move || choose(which.path, &[]).map(Json)).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Make {
    /// 書かなければ、今の場所。指定されているときは、同じ場所だけ
    path: Option<String>,
    /// 同期するフォルダに見えても、そこに置く
    #[serde(default)]
    accept_synced: bool,
}

#[derive(Serialize)]
struct Made {
    path: String,
}

async fn make(
    _: Known,
    State(waiting): State<Waiting>,
    Body(ask): Body<Make>,
) -> Result<Json<Made>, Refused> {
    let work = move || create(&waiting.0, ask);
    blocking(work).await?
}

async fn make_at_terminal(
    _: AtTerminal,
    State(waiting): State<Waiting>,
    Body(ask): Body<Make>,
) -> Result<Json<Made>, Refused> {
    let work = move || create(&waiting.0, ask);
    blocking(work).await?
}

fn create(inner: &Inner, ask: Make) -> Result<Json<Made>, Refused> {
    let mut made = inner.made.lock().unwrap_or_else(PoisonError::into_inner);
    let data = &inner.places.data;
    let fixed = data.origin != Origin::Os;
    let given = ask.path.map(PathBuf::from);
    let root = match given {
        Some(given) if fixed && given != data.at.path() => {
            let say = "データの場所は指定されていて、ここでは変えられない";
            return Err(Refused::invalid(say));
        }
        Some(given) if !fixed => suitable(&given, ask.accept_synced)?,
        None if !fixed => suitable(data.at.path(), ask.accept_synced)?,
        _ => data.at.clone(),
    };
    let said = |root: &DataRoot| {
        let path = root.path().to_string_lossy().into_owned();
        Ok(Json(Made { path }))
    };
    if *made {
        return said(&root);
    }
    writable(root.path())?;
    let held = holds(&root).map_err(|_| Refused::blocked("その場所を読めない"))?;
    if held == Held::Remains {
        return Err(Refused::blocked(lost(&root)));
    }
    if !fixed {
        claim_cosmos(&inner.places.config.at, &root)
            .map_err(|error| Refused::blocked(error.to_string()))?;
    }
    let writer = match held {
        Held::Database => Writer::open(&root, SystemSource),
        _ => Writer::create(&root, SystemSource),
    };
    let mut writer = writer.map_err(|error| Refused::blocked(format!("作れない: {error}")))?;
    let browsers = inner.browsers.lock();
    for (name, digest) in browsers.unwrap_or_else(PoisonError::into_inner).iter() {
        writer
            .add_browser(name, digest)
            .map_err(|_| Refused::internal())?;
    }
    drop(writer);
    *made = true;
    let answer = said(&root);
    let _ = inner.tell.send(Event::Made(root));
    answer
}

fn writable(root: &Path) -> Result<(), Refused> {
    let refused = |error: std::io::Error| Refused::blocked(format!("そこには書けない: {error}"));
    std::fs::create_dir_all(root).map_err(refused)?;
    let probe = root.join(".acz-writable");
    std::fs::write(&probe, "").map_err(refused)?;
    std::fs::remove_file(probe).map_err(refused)
}

/// 利用者が選んだ場所に、データを置けるか。置けるなら、リンクをたどった場所を返す。
fn suitable(path: &Path, accept_synced: bool) -> Result<DataRoot, Refused> {
    let odd = path.components().any(|part| part == Component::ParentDir);
    if !path.is_absolute() || odd {
        return Err(Refused::invalid("場所は、`..` のない絶対の場所で書く"));
    }
    let real = real(path)?;
    if let Some(at) = real
        .ancestors()
        .find(|at| at.join(".git").symlink_metadata().is_ok())
    {
        let say = format!("Gitのリポジトリの中には置けない: {}", at.display());
        return Err(Refused::invalid(say));
    }
    let synced = std::env::vars_os()
        .filter(|(name, _)| {
            let name = name.to_string_lossy().to_ascii_lowercase();
            matches!(
                &*name,
                "onedrive" | "onedriveconsumer" | "onedrivecommercial"
            )
        })
        .map(|(_, folder)| PathBuf::from(folder))
        .collect::<Vec<_>>();
    if !accept_synced && looks_synced(&real, &synced) {
        let say = "ほかのPCと同期するフォルダに見える。同期の道具がDBを書き換えると、壊れることがある。\
                   別の場所を選ぶか、承知して続ける";
        return Err(Refused::needs(&["accept_synced"], say));
    }
    DataRoot::new(real).map_err(|error| Refused::invalid(error.to_string()))
}

/// まだない所は、ある所までをたどって、残りを足す。ネットワークの場所は、開かずに断る。
fn real(path: &Path) -> Result<PathBuf, Refused> {
    let network = || Refused::invalid("ネットワークの場所には置けない");
    if acz_os_platform::is_network_place(path) {
        return Err(network());
    }
    let mut rest = Vec::new();
    let mut at = path;
    loop {
        match folders::follow(at) {
            Followed::At(found) => {
                return Ok(rest.iter().rev().fold(found, |all, name| all.join(name)));
            }
            Followed::Network => return Err(network()),
            Followed::Unreadable => return Err(Refused::blocked("その場所を読めない")),
            Followed::Missing => {}
        }
        let (Some(parent), Some(name)) = (at.parent(), at.file_name()) else {
            return Err(Refused::invalid("その場所はない"));
        };
        rest.push(name);
        at = parent;
    }
}

/// 同期の道具が使うフォルダに見えるか。分かる範囲だけを見る。
fn looks_synced(path: &Path, roots: &[PathBuf]) -> bool {
    let lower = |path: &Path| path.to_string_lossy().replace('\\', "/").to_lowercase();
    let at = format!("{}/", lower(path));
    let under = |root: &PathBuf| {
        !root.as_os_str().is_empty() && at.starts_with(&format!("{}/", lower(root)))
    };
    let named = ["/dropbox/", "/google drive/", "/iclouddrive/"];
    let mac = ["/library/cloudstorage/", "/library/mobile documents/"];
    roots.iter().any(under) || named.iter().chain(&mac).any(|name| at.contains(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_synced_folder_is_told_by_its_name_or_by_the_tool() {
        let one_drive = [PathBuf::from("home/OneDrive - Org")];
        for synced in [
            "home/OneDrive - Org/cosmos",
            "HOME\\onedrive - org",
            "disk/Dropbox/cosmos",
            "home/Library/Mobile Documents/x",
            "home/Google Drive",
        ] {
            assert!(looks_synced(Path::new(synced), &one_drive), "{synced}");
        }
        for local in [
            "home/cosmos",
            "home/OneDrive - Organization/cosmos",
            "disk/Dropbox-old/cosmos",
        ] {
            assert!(!looks_synced(Path::new(local), &one_drive), "{local}");
        }
    }
}
