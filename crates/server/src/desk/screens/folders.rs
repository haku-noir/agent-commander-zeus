//! 作業場所を選ぶための、フォルダの一覧の口。何も変えない。

use std::path::Path;

use axum::Router;
use axum::routing::get;
use serde::{Deserialize, Serialize};

use crate::desk::folders::{self, Followed, Why};
use crate::desk::http::{Hub, Json, Params, Refused, Screen, blocking};

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/folders", get(show))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    /// 絶対の場所。書かなければ、たどり始める所。
    path: Option<String>,
}

#[derive(Serialize)]
struct One {
    name: String,
    path: String,
    link: bool,
    choosable: bool,
    why: Option<&'static str>,
}

#[derive(Serialize)]
pub(in crate::desk) struct Shown {
    /// 本当の場所。たどり始める所なら `null`
    path: Option<String>,
    parent: Option<String>,
    choosable: bool,
    why: Option<&'static str>,
    folders: Vec<One>,
    /// 多すぎるか、名前を読めないものがあって、途中まで
    cut: bool,
}

fn word(why: Why) -> &'static str {
    match why {
        Why::Products => "products",
        Why::Network => "network",
        Why::Unreadable => "unreadable",
        Why::Name => "name",
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn one(name: String, path: &Path, link: bool, why: Option<Why>) -> One {
    One {
        name,
        path: text(path),
        link,
        choosable: why.is_none(),
        why: why.map(word),
    }
}

/// 中を見せないフォルダ。
fn closed(path: String, why: Why) -> Shown {
    Shown {
        path: Some(path),
        parent: None,
        choosable: false,
        why: Some(word(why)),
        folders: vec![],
        cut: false,
    }
}

/// ホームと、ドライブ。
fn start(places: &[std::path::PathBuf]) -> Shown {
    let mut all = Vec::new();
    let drives = acz_os_platform::drive_roots();
    for at in acz_os_platform::home_root().into_iter().chain(drives) {
        // ドライブは開かない。媒体のないドライブやネットワークドライブで、待たされないように
        let why = if acz_os_platform::is_network_place(&at) {
            Some(Why::Network)
        } else {
            folders::is_within(&at, places).then_some(Why::Products)
        };
        let name = at
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        all.push(one(name.unwrap_or_else(|| text(&at)), &at, false, why));
    }
    Shown {
        path: None,
        parent: None,
        choosable: false,
        why: None,
        folders: all,
        cut: false,
    }
}

fn inside(path: &str, places: &[std::path::PathBuf]) -> Result<Shown, Refused> {
    let asked = Path::new(path);
    let odd = asked.components().any(|part| part.as_os_str() == "..");
    if !asked.is_absolute() || odd {
        return Err(Refused::invalid("場所は、`..` のない絶対の場所で書く"));
    }
    let gone = || Refused::not_found("そのフォルダはない");
    let real = match folders::follow(asked) {
        Followed::At(real) if real.is_dir() => real,
        Followed::At(_) | Followed::Missing => return Err(gone()),
        Followed::Network => return Ok(closed(path.into(), Why::Network)),
        Followed::Unreadable => return Ok(closed(path.into(), Why::Unreadable)),
    };
    let parent = real.parent().map(text);
    if folders::is_within(&real, places) {
        let shown = closed(text(&real), Why::Products);
        return Ok(Shown { parent, ..shown });
    }
    let Ok((found, cut)) = folders::list(&real, places) else {
        let shown = closed(text(&real), Why::Unreadable);
        return Ok(Shown { parent, ..shown });
    };
    let found = found.into_iter();
    let found = found.map(|folder| one(folder.name, &folder.path, folder.link, folder.why));
    Ok(Shown {
        path: Some(text(&real)),
        parent,
        choosable: true,
        why: None,
        folders: found.collect(),
        cut,
    })
}

/// `path` の中のフォルダ。書かなければ、たどり始める所。`places` は、選ばせない場所。
pub(in crate::desk) fn choose(
    path: Option<String>,
    places: &[std::path::PathBuf],
) -> Result<Shown, Refused> {
    match path {
        None => Ok(start(places)),
        Some(path) => inside(&path, places),
    }
}

async fn show(screen: Screen, Params(which): Params<Which>) -> Result<Json<Shown>, Refused> {
    let work = move || choose(which.path, &folders::products(&screen.desk)).map(Json);
    blocking(work).await?
}
