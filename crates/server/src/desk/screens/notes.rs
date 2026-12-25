//! 現在地の口（6章）。読む、1件ずつ足す・直す・済ませる、全体を置き換える。
//!
//! 断る答えに、書いた文を出さない。本文を読めないときのわけにも値が入り得るので、[`Quiet`] で受ける。

use acz_rules::{NoteEdit, NoteLine, ThreadId};
use acz_store::{
    NoteBy, NoteRow, NoteVersion, Operation, Ulid, Writer, note_kind_name, note_kind_named,
};
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, patch, post};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use super::{Done, number};
use crate::desk::http::{Hub, Json, Params, Quiet, Refused, Screen, blocking};
use crate::desk::notes::key_lines;
use crate::desk::talks::settled;

/// 一度に返す、版の並びの数。
const VERSIONS: usize = 100;

pub(super) fn router() -> Router<Hub> {
    let one = |rest: &str| format!("/api/v1/threads/{{thread}}/note{rest}");
    Router::new()
        .route(&one(""), get(show).put(replace))
        .route(&one("/items"), post(add))
        .route(&one("/items/{item}"), patch(change))
        .route(&one("/items/{item}/done"), post(done))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    /// 書かなければ、今の版。
    version: Option<i64>,
}

#[derive(Serialize)]
struct Shown {
    #[serde(flatten)]
    note: NoteRow,
    /// 新しい順。
    versions: Vec<NoteVersion>,
}

async fn show(
    screen: Screen,
    Path(thread): Path<String>,
    Params(which): Params<Which>,
) -> Result<Json<Shown>, Refused> {
    let who = ThreadId(number(&thread, "会話")?.number());
    let work = move || {
        let found = screen.desk.read(|reader| {
            let Some(_) = reader.thread_row(who)? else {
                return Ok(None);
            };
            let note = match which.version {
                None => Some(reader.note(who)?),
                Some(version) => reader.note_at(who, version)?,
            };
            Ok(Some((note, reader.note_versions(who, VERSIONS)?)))
        })?;
        let (note, versions) = found.ok_or_else(|| Refused::not_found("その会話はない"))?;
        let note = note.ok_or_else(|| Refused::not_found("その版はない"))?;
        Ok(Json(Shown { note, versions }))
    };
    blocking(work).await?
}

/// 1件に書くこと。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    /// 置き換えるとき、前からある項目なら、その番号。
    #[serde(default)]
    id: Option<u32>,
    kind: String,
    text: String,
    #[serde(default)]
    about: Option<String>,
}

impl Line {
    fn read(self) -> Result<NoteLine, Refused> {
        let kind = note_kind_named(&self.kind);
        let wrong = "`kind` は、goal、decided、open、next、avoid、see のどれか";
        Ok(NoteLine {
            kind: kind.ok_or_else(|| Refused::invalid(wrong))?,
            text: self.text,
            about: self.about,
        })
    }
}

/// 直して、変わったことを画面に知らせる。
async fn save(
    screen: Screen,
    thread: String,
    (operation, seen): (String, String),
    (name, asked): (&'static str, Value),
    edit: NoteEdit,
) -> Result<Json<Done>, Refused> {
    let who = ThreadId(number(&thread, "会話")?.number());
    let id: Ulid = number(&operation, "操作")?;
    let caller = screen.caller();
    let work = move || {
        let input = json!({ "thread": thread, "seen": seen, "asked": asked });
        let operation = Operation {
            id,
            name,
            caller: &caller,
            input: &input,
        };
        let save = |writer: &mut Writer| {
            writer.change_note(&operation, who, NoteBy::User, &seen, &edit, &key_lines)
        };
        let done = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        screen.desk.changes.thread(who);
        Ok::<_, Refused>(Json(done.into()))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replace {
    operation: String,
    /// 見ていた現在地の `seen`。
    seen: String,
    items: Vec<Line>,
}

async fn replace(
    screen: Screen,
    Path(thread): Path<String>,
    Quiet(ask): Quiet<Replace>,
) -> Result<Json<Done>, Refused> {
    let asked = json!(ask.items);
    let all = ask
        .items
        .into_iter()
        .map(|line| Ok((line.id, line.read()?)));
    let edit = NoteEdit::Set(all.collect::<Result<_, Refused>>()?);
    let known = (ask.operation, ask.seen);
    save(screen, thread, known, ("note_set", asked), edit).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Add {
    operation: String,
    seen: String,
    kind: String,
    text: String,
    about: Option<String>,
}

async fn add(
    screen: Screen,
    Path(thread): Path<String>,
    Quiet(ask): Quiet<Add>,
) -> Result<Json<Done>, Refused> {
    let line = Line {
        id: None,
        kind: ask.kind,
        text: ask.text,
        about: ask.about,
    };
    let asked = json!(line);
    let edit = NoteEdit::Add(line.read()?);
    let known = (ask.operation, ask.seen);
    save(screen, thread, known, ("note_add", asked), edit).await
}

/// 書いてあれば `Some`。`null` は「添えたものを外す」なので、書いていないことと分ける。
fn written<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(from).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    operation: String,
    seen: String,
    text: Option<String>,
    #[serde(default, deserialize_with = "written")]
    about: Option<Option<String>>,
}

fn item_id(text: &str) -> Result<u32, Refused> {
    let wrong = |_| Refused::invalid("項目の番号が正しくない");
    text.parse().map_err(wrong)
}

async fn change(
    screen: Screen,
    Path((thread, item)): Path<(String, String)>,
    Quiet(ask): Quiet<Change>,
) -> Result<Json<Done>, Refused> {
    let id = item_id(&item)?;
    let mut asked = json!({ "id": id, "text": ask.text });
    if let Some(about) = &ask.about {
        asked["about"] = json!(about);
    }
    let edit = NoteEdit::Change {
        id,
        text: ask.text,
        about: ask.about,
    };
    let known = (ask.operation, ask.seen);
    save(screen, thread, known, ("note_change", asked), edit).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Only {
    operation: String,
    seen: String,
}

/// 終わった項目を外す。
async fn done(
    screen: Screen,
    Path((thread, item)): Path<(String, String)>,
    Quiet(ask): Quiet<Only>,
) -> Result<Json<Done>, Refused> {
    let id = item_id(&item)?;
    let known = (ask.operation, ask.seen);
    let asked = ("note_done", json!({ "id": id }));
    save(screen, thread, known, asked, NoteEdit::Done(id)).await
}

/// 断ったわけ。どこかだけを示し、文は出さない（ACZ-21）。
pub fn refusal(why: &acz_rules::NoteRefusal) -> Refused {
    use acz_rules::{NoteRefusal as Why, NoteSpot};
    let place = |spot: &NoteSpot| json!({ "id": spot.id, "nth": spot.nth, "about": spot.about, "line": spot.line });
    let at = |spot: &NoteSpot| {
        let item = match (spot.id, spot.nth) {
            (Some(id), _) => format!("項目 {id}"),
            (None, Some(nth)) => format!("渡した項目の{}番目", nth + 1),
            (None, None) => "項目".into(),
        };
        let part = if spot.about { "添えたもの" } else { "文" };
        format!("{item}の{part}の{}行目", spot.line)
    };
    let wrong = |spot: &NoteSpot, what: &str| {
        let detail = json!({ "places": [place(spot)] });
        Refused::invalid(format!("{}{what}", at(spot))).with(detail)
    };
    match why {
        // 保存の側で、ほかの断りにしている
        Why::Stale => Refused::blocked("見た後に変わっている"),
        Why::NoSuchItem(id) => Refused::not_found(format!("項目 {id} はない")),
        Why::TwiceNamed(id) => Refused::invalid(format!("項目 {id} を二度書いている")),
        Why::SecondGoal => Refused::invalid("目的は1件だけ。今あるものを直す"),
        Why::Empty(spot) => wrong(spot, "が空"),
        Why::BadCharacter(spot) => wrong(spot, "に、使えない文字か改行がある"),
        Why::NothingToAdd(spot) => wrong(spot, "は、この欄には書けない"),
        Why::TooMany => Refused::blocked(format!("項目は、合わせて{}件まで", acz_rules::NOTE_MOST)),
        Why::Secret(spots) => {
            let all: Vec<_> = spots.iter().map(at).collect();
            let say = format!(
                "秘密らしい文字列があるので、保存していない：{}",
                all.join("、")
            );
            let places: Vec<_> = spots.iter().map(place).collect();
            Refused::invalid(say).with(json!({ "places": places }))
        }
        Why::TooLong { bytes, shrink } => {
            let limit = acz_rules::NOTE_LIMIT;
            let say = format!(
                "現在地の上限（{limit}バイト）を超える（{bytes}バイト）。`shrink` の項目を縮めるか、終わったものを外す"
            );
            let shrink = shrink.iter().map(
                |one| json!({ "id": one.id, "kind": note_kind_name(one.kind), "bytes": one.bytes }),
            );
            let shrink: Vec<_> = shrink.collect();
            Refused::blocked(say).with(json!({ "bytes": bytes, "limit": limit, "shrink": shrink }))
        }
    }
}
