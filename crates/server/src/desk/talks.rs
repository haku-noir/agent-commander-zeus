//! 会話への操作。実行係を使う、ただ一つの口と、画面が呼ぶ口。

use std::sync::{Arc, PoisonError, RwLock, Weak};

use acz_rules::{Op, Source, Stopper, ThreadId};
use acz_runner::{Request, Runner};
use acz_store::{Applied, Content, Fresh, Item, Once, Operation, TurnError, Ulid, With};
use axum::extract::Path;
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::http::{Hub, Refused, Screen, blocking};

/// 動いている実行係。終えた後は、誰が持っていても使えない。
///
/// 終えるときは、使っている呼び出しが返るのを待つ。**会話の持ち主のスレッドと、そこから呼ばれる `Gate` と `News`
/// では使わない。** 互いに待って固まる。
#[derive(Clone)]
pub struct Talks(Arc<RwLock<Option<Runner>>>);

impl Talks {
    pub fn new(runner: Runner) -> Self {
        Self(Arc::new(RwLock::new(Some(runner))))
    }

    /// 終えていれば `None`。
    pub fn ask<T>(&self, work: impl FnOnce(&Runner) -> T) -> Option<T> {
        let runner = self.0.read().unwrap_or_else(PoisonError::into_inner);
        runner.as_ref().map(work)
    }

    /// 待たずに終える（[`Runner::close`]）。
    pub fn close(&self) {
        let mut runner = self.0.write().unwrap_or_else(PoisonError::into_inner);
        let runner = runner.take();
        if let Some(runner) = runner {
            runner.close();
        }
    }

    pub fn users(&self) -> Users {
        Users(Arc::downgrade(&self.0))
    }
}

/// [`Talks`] を持っているものが、残っているか。裏で続くpushの検査と送信、答えの途中の呼び出しが当たる。
pub struct Users(Weak<RwLock<Option<Runner>>>);

impl Users {
    pub fn are_gone(&self) -> bool {
        self.0.strong_count() == 0
    }
}

pub fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/threads/{thread}/inputs", post(say))
        .route("/api/v1/threads/{thread}/stop", post(stop))
}

/// `operation` は、画面が作る操作ID。返事がなければ、同じ操作IDで送り直す。二度は行わない。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Say {
    operation: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    operation: String,
}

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

fn number(text: &str, what: &str) -> Result<Ulid, Refused> {
    let wrong = |_| Refused::invalid(format!("{what}の番号が正しくない"));
    text.parse().map_err(wrong)
}

/// 次の応答で読む入力を足す（T1）。
async fn say(
    screen: Screen,
    Path(thread): Path<String>,
    Json(say): Json<Say>,
) -> Result<Json<Done>, Refused> {
    let who = ThreadId(number(&thread, "会話")?.number());
    let id = number(&say.operation, "操作")?;
    if say.text.trim().is_empty() {
        return Err(Refused::invalid("入力が空"));
    }
    let caller = screen.caller();
    let work = move || {
        let input = json!({ "thread": thread, "text": say.text });
        let operation = Operation {
            id,
            name: "say",
            caller: &caller,
            input: &input,
        };
        let content = Content {
            body: Some(say.text.clone()),
            ..Content::default()
        };
        let with = With {
            input: Some(content),
            ..With::default()
        };
        let arrive = |new: &mut Fresh<'_, '_>| Op::Arrive {
            input: new.input(Source::User),
            duplicate: false,
        };
        let save = |runner: &Runner| {
            runner.save(|writer| writer.turn_once(&operation, who, arrive, &with))
        };
        screen.desk.talks.ask(save)
    };
    let done = settled(blocking(work).await?)?;
    Ok(Json(match done {
        Once::First(acz_store::Answer::Changed { items, .. }) => Applied::First(items).into(),
        Once::First(acz_store::Answer::Recorded(_)) => Applied::First(vec![]).into(),
        Once::Again(items) => Applied::Again(items).into(),
    }))
}

/// 応答をやめさせ、次を始めない（T12、T7）。保存したら返る。
async fn stop(
    screen: Screen,
    Path(thread): Path<String>,
    Json(stop): Json<Stop>,
) -> Result<Json<Done>, Refused> {
    let who = ThreadId(number(&thread, "会話")?.number());
    let request = Request {
        id: number(&stop.operation, "操作")?,
        name: "stop".into(),
        caller: screen.caller(),
        input: json!({ "thread": thread }),
    };
    let work = move || {
        let stop = |runner: &Runner| runner.stop(who, Stopper::User, request);
        screen.desk.talks.ask(stop)
    };
    Ok(Json(settled(blocking(work).await?)?.into()))
}

/// 実行係の答え。外側から、終えている、止まっている、断られた。
fn settled<T, S>(answer: Option<Result<Result<T, TurnError>, S>>) -> Result<T, Refused> {
    match answer {
        Some(Ok(done)) => done.map_err(Refused::from),
        // 行われたか分からない。同じ操作IDで、もう一度頼める
        Some(Err(_)) | None => Err(Refused::unavailable()),
    }
}
