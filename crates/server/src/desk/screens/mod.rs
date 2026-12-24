//! 画面が呼ぶ口（`/api/v1/…`）。どれも、覚えたブラウザの鍵が要る。確かめは、ここで一度に掛ける。
//!
//! 変更の口は、画面が作る操作ID（`operation`）を受ける。返事がなければ、同じ操作IDで送り直す。二度は行わない。

mod notices;
mod permits;
mod places;
mod settings;
mod threads;

use acz_store::{Applied, Item, Page, Ulid};
use axum::{Router, middleware};
use serde::{Deserialize, Serialize};

use super::http::{Hub, Refused, known_screen};

/// 一度に返す数。
const USUAL: usize = 100;
const MOST: usize = 500;

pub fn router(hub: Hub) -> Router<Hub> {
    Router::new()
        .merge(settings::router())
        .merge(notices::router())
        .merge(places::router())
        .merge(threads::router())
        .merge(permits::router())
        .route_layer(middleware::from_fn_with_state(hub, known_screen))
}

/// 変わった対象。
#[derive(Serialize)]
struct Done {
    items: Vec<Item>,
    /// 前に受けた操作の送り直し。何も変えていない
    again: bool,
}

impl From<Applied> for Done {
    fn from(applied: Applied) -> Self {
        let (items, again) = match applied {
            Applied::First(items) => (items, false),
            Applied::Again(items) => (items, true),
        };
        Self { items, again }
    }
}

impl From<acz_store::Once> for Done {
    fn from(once: acz_store::Once) -> Self {
        use acz_store::{Answer, Once};
        match once {
            Once::First(Answer::Changed { items, .. }) => Applied::First(items).into(),
            Once::First(Answer::Recorded(_)) => Applied::First(vec![]).into(),
            Once::Again(items) => Applied::Again(items).into(),
        }
    }
}

fn number(text: &str, what: &str) -> Result<Ulid, Refused> {
    let wrong = |_| Refused::invalid(format!("{what}の番号が正しくない"));
    text.parse().map_err(wrong)
}

/// 一覧のどこを読むか。何も書かなければ、終わりの方。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    before: Option<i64>,
    after: Option<i64>,
    limit: Option<usize>,
}

impl Range {
    fn page(&self) -> Result<(Page, usize), Refused> {
        let page = match (self.before, self.after) {
            (None, None) => Page::Tail,
            (Some(at), None) => Page::Before(at),
            (None, Some(at)) => Page::After(at),
            (Some(_), Some(_)) => {
                return Err(Refused::invalid("`before` と `after` は、どちらか一つ"));
            }
        };
        Ok((page, limit(self.limit)?))
    }
}

fn limit(asked: Option<usize>) -> Result<usize, Refused> {
    match asked.unwrap_or(USUAL) {
        limit @ 1..=MOST => Ok(limit),
        _ => Err(Refused::invalid(format!("`limit` は、1から{MOST}まで"))),
    }
}

/// 利用者が画面で書いた、短い名前。空なら `None`。
fn short(text: Option<&str>, what: &str) -> Result<Option<String>, Refused> {
    const LONGEST: usize = 200;
    let text = text.unwrap_or_default().trim();
    if text.chars().count() > LONGEST || text.chars().any(char::is_control) {
        let say = format!("{what}は、{LONGEST}文字までの1行で書く");
        return Err(Refused::invalid(say));
    }
    Ok((!text.is_empty()).then(|| text.into()))
}
