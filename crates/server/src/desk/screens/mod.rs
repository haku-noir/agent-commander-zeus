//! 画面が呼ぶ口（`/api/v1/…`）。どれも、覚えたブラウザの鍵が要る。確かめは、ここで一度に掛ける。
//!
//! 変更の口は、画面が作る操作ID（`operation`）を受ける。返事がなければ、同じ操作IDで送り直す。二度は行わない。

mod actors;
mod archive;
mod attachments;
mod backups;
mod browsers;
mod carry;
mod checks;
mod classes;
mod closed;
mod decisions;
mod diffs;
mod erasing;
mod erasures;
pub(super) mod folders;
mod fork;
mod given;
mod notes;
mod notices;
mod outside;
mod permits;
mod places;
mod products;
mod profiles;
pub(super) mod providers;
mod pushes;
mod repositories;
mod requests;
mod resume;
mod rewind;
mod settings;
mod setup;
mod switch;
mod threads;
mod usage;
mod values;
mod work;

pub(super) use places::git_place;
pub(super) use threads::title_of;

use std::panic::{AssertUnwindSafe, catch_unwind};

use acz_store::{Applied, ChangeError, Item, Page, Ulid, Warning};
use axum::{Router, middleware};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(super) use notes::refusal as note_refusal;

use super::Desk;
use super::PROVIDERS;
use super::env::is_ours;
use super::http::{Hub, Refused, Screen, known_screen, known_terminal};
use super::works::{Kind, Work};

/// 画面が見ていた版の、DBの世代。控えから戻すと替わり、更新番号や版が重なることがある。戻すのはサーバーを止めて
/// からなので、保存の外で比べてよい
fn same_generation(desk: &Desk, generation: &str) -> Result<(), Refused> {
    let seen = number(generation, "世代")?;
    match desk.read(|reader| Ok(reader.generation()?))? == seen {
        true => Ok(()),
        false => Err(ChangeError::Stale.into()),
    }
}

/// 一度に返す数。
const USUAL: usize = 100;
const MOST: usize = 500;

pub fn router(hub: Hub) -> Router<Hub> {
    Router::new()
        .merge(archive::router())
        .merge(browsers::router())
        .merge(attachments::router())
        .merge(backups::router())
        .merge(carry::router())
        .merge(diffs::router())
        .merge(erasing::router())
        .merge(erasures::router())
        .merge(folders::router())
        .merge(fork::router())
        .merge(settings::router())
        .merge(setup::router())
        .merge(notices::router())
        .merge(outside::router())
        .merge(decisions::router())
        .merge(places::router())
        .merge(products::router())
        .merge(profiles::router())
        .merge(providers::router())
        .merge(threads::router())
        .merge(usage::router())
        .merge(values::router())
        .merge(work::router())
        .merge(actors::router())
        .merge(switch::router())
        .merge(notes::router())
        .merge(permits::router())
        .merge(pushes::router())
        .merge(repositories::router())
        .merge(requests::router())
        .merge(resume::router())
        .merge(rewind::router())
        .merge(checks::router())
        .merge(classes::router())
        .merge(closed::router())
        .merge(given::router())
        .route_layer(middleware::from_fn_with_state(hub, known_screen))
}

/// 初めの設定の処理のうち、端末の `acz setup` が使うものを、端末の鍵で出す。
pub fn terminal(hub: Hub) -> Router<Hub> {
    Router::new()
        .merge(setup::terminal())
        .merge(products::terminal())
        .merge(providers::terminal())
        .merge(profiles::terminal())
        .merge(settings::terminal())
        .merge(places::terminal())
        .route_layer(middleware::from_fn_with_state(hub, known_terminal))
}

/// 変わった対象。
#[derive(Debug, Serialize)]
pub struct Done {
    pub items: Vec<Item>,
    /// 前に受けた操作の送り直し。何も変えていない
    pub again: bool,
    /// 行ったが、知っておいてほしいこと
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<Warning>,
}

impl From<Applied> for Done {
    fn from(applied: Applied) -> Self {
        let (items, again) = match applied {
            Applied::First(items) => (items, false),
            Applied::Again(items) => (items, true),
        };
        Self {
            items,
            again,
            warnings: vec![],
        }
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

/// 長くかかる仕事を裏で始め、その様子を返す。同じ仕事がもう動いていれば、それを返す。`job` には、仕事の番号も渡る。
fn started(
    screen: &Screen,
    kind: Kind,
    of: &str,
    job: impl FnOnce(&Desk, u64) -> Result<Value, String> + Send + 'static,
) -> Result<Work, Refused> {
    let works = &screen.desk.works;
    if let Some(number) = works.begin(kind, of) {
        let desk = screen.desk.clone();
        let run = move || {
            let done = catch_unwind(AssertUnwindSafe(|| job(&desk, number)));
            let done = done.unwrap_or_else(|_| Err("途中で、異常に終わった".into()));
            desk.works.end(number, done);
        };
        let made = std::thread::Builder::new().name("acz-work".into());
        if made.spawn(run).is_err() {
            works.end(number, Err("始められない".into()));
        }
    }
    let mut all = works.all().into_iter();
    let mine = all.find(|one| one.kind == kind && one.of == of);
    mine.ok_or_else(Refused::internal)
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
pub(super) fn short(text: Option<&str>, what: &str) -> Result<Option<String>, Refused> {
    const LONGEST: usize = 200;
    let text = text.unwrap_or_default().trim();
    if text.chars().count() > LONGEST || text.chars().any(char::is_control) {
        let say = format!("{what}は、{LONGEST}文字までの1行で書く");
        return Err(Refused::invalid(say));
    }
    Ok((!text.is_empty()).then(|| text.into()))
}

/// 利用者が足す、エージェントに渡す環境変数の名前。並べて、重なりを除く。
fn variable_names(mut names: Vec<String>) -> Result<Vec<String>, Refused> {
    for name in &names {
        let odd = |c: char| c.is_control() || c.is_whitespace() || c == '=';
        if name.is_empty() || name.len() > 200 || name.contains(odd) {
            return Err(Refused::invalid("環境変数の名前が正しくない"));
        }
        if is_ours(name) {
            let say = format!("{name} は、ACZが決めて渡すので、足せない");
            return Err(Refused::invalid(say));
        }
    }
    names.sort();
    names.dedup();
    Ok(names)
}

/// 会話で使える、プロバイダの名前。
pub(super) fn provider(name: String) -> Result<String, Refused> {
    match PROVIDERS.contains(&name.as_str()) {
        true => Ok(name),
        false => {
            let say = format!("プロバイダは、{} のどれか", PROVIDERS.join("、"));
            Err(Refused::invalid(say))
        }
    }
}
