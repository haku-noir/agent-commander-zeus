//! 会話の口。作る、見る、変える、入力する、止める、続けられるようにする。

use std::collections::BTreeSet;

use acz_provider_traits::TurnInput;
use acz_rules::Withdrawer;
use acz_rules::{
    Hold, InputId, MessageOp, Op, ReleasedBy, ResolveTarget, Source, Stopper, ThreadId, TurnNo,
};
use acz_runner::{Request, Runner, Steered};
use acz_store::{
    Applied, Content, EventRow, Fresh, NewThread, Operation, Source as _, SystemSource,
    ThreadChange, ThreadRow, TurnRow, Ulid, With, Writer,
};
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, post};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use super::{Done, Range, number, provider, short};
use crate::desk::actors::wish;
use crate::desk::changes::Link;
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    let one = |rest: &str| format!("/api/v1/threads/{{thread}}{rest}");
    Router::new()
        .route("/api/v1/threads", get(list).post(add))
        .route(&one(""), get(show).patch(change))
        .route(&one("/turns"), get(turns))
        .route(&one("/events"), get(events))
        .route(&one("/results/{event}"), get(result))
        .route(&one("/inputs"), post(say))
        .route(&one("/inputs/{input}/withdraw"), post(withdraw))
        .route(&one("/inputs/{input}/withhold"), post(withhold))
        .route(&one("/stop"), post(stop))
        .route(&one("/close"), post(close))
        .route(&one("/release"), post(release))
        .route(&one("/resolve"), post(resolve))
}

pub(super) fn talk(text: &str) -> Result<ThreadId, Refused> {
    number(text, "会話").map(|id| ThreadId(id.number()))
}

// ── 読む ──

#[derive(Serialize)]
struct Shown {
    #[serde(flatten)]
    thread: ThreadRow,
    /// CLIの様子。開いていなければ `null`
    link: Option<Link>,
    /// 担当。WMHにつないでいなければ、欄ごと返さない
    #[serde(flatten)]
    seat: Option<super::actors::Seat>,
}

fn shown(screen: &Screen, rows: Vec<ThreadRow>) -> Vec<Shown> {
    let links = screen.desk.talks.ask(Runner::links).unwrap_or_default();
    let pending = |row: &ThreadRow| row.holds.iter().any(|hold| hold.reason == "actor_pending");
    let which = rows.iter().map(|row| (row.id.clone(), pending(row)));
    let seats = super::actors::seats(&screen.desk, &which.collect::<Vec<_>>());
    let rows = rows.into_iter().zip(seats).map(|(thread, seat)| {
        let who = thread.id.parse().ok().map(|id: Ulid| ThreadId(id.number()));
        let link = who.and_then(|who| links.get(&who)).map(Link::from);
        Shown { thread, link, seat }
    });
    rows.collect()
}

#[derive(Serialize)]
struct All {
    threads: Vec<Shown>,
}

/// 最後に入力のあった順。保管したものも入る。
async fn list(screen: Screen) -> Result<Json<All>, Refused> {
    let work = move || {
        let rows = screen.desk.read(|reader| reader.threads())?;
        let threads = shown(&screen, rows);
        Ok(Json(All { threads }))
    };
    blocking(work).await?
}

pub(super) fn row(screen: &Screen, who: ThreadId) -> Result<ThreadRow, Refused> {
    let found = screen.desk.read(|reader| reader.thread_row(who))?;
    found.ok_or_else(|| Refused::not_found("その会話はない"))
}

async fn show(screen: Screen, Path(thread): Path<String>) -> Result<Json<Shown>, Refused> {
    let who = talk(&thread)?;
    let work = move || {
        let row = row(&screen, who)?;
        let mut found = shown(&screen, vec![row]);
        found.pop().map(Json).ok_or_else(Refused::internal)
    };
    blocking(work).await?
}

#[derive(Serialize)]
struct Turns {
    turns: Vec<TurnRow>,
    /// まだ先（終わりの方から読むなら、前）がある
    more: bool,
    /// 控えから戻して失われた番号の範囲。読んだ所に限らず、全部
    lost: Vec<Lost>,
}

#[derive(Serialize)]
struct Lost {
    first: u64,
    last: u64,
}

/// `before` と `after` は、Turnの番号。
async fn turns(
    screen: Screen,
    Path(thread): Path<String>,
    Params(range): Params<Range>,
) -> Result<Json<Turns>, Refused> {
    let (who, (page, limit)) = (talk(&thread)?, range.page()?);
    let work = move || {
        row(&screen, who)?;
        let read = screen.desk.read(|reader| {
            let rows = reader.turn_rows(who, page, limit)?;
            Ok((rows, reader.lost_numbers(who)?))
        });
        let ((turns, more), lost) = read?;
        let lost = lost.into_iter().map(|(first, last)| Lost { first, last });
        Ok(Json(Turns {
            turns,
            more,
            lost: lost.collect(),
        }))
    };
    blocking(work).await?
}

#[derive(Serialize)]
struct Events {
    events: Vec<EventRow>,
    more: bool,
}

/// `before` と `after` は、記録の `seq`。
async fn events(
    screen: Screen,
    Path(thread): Path<String>,
    Params(range): Params<Range>,
) -> Result<Json<Events>, Refused> {
    let (who, (page, limit)) = (talk(&thread)?, range.page()?);
    let work = move || {
        row(&screen, who)?;
        let read = screen.desk.read(|reader| reader.events(who, page, limit));
        let (events, more) = read?;
        Ok(Json(Events { events, more }))
    };
    blocking(work).await?
}

#[derive(Serialize)]
struct Whole {
    text: String,
}

/// 大きな結果の全文。
async fn result(
    screen: Screen,
    Path((thread, event)): Path<(String, String)>,
) -> Result<Json<Whole>, Refused> {
    let (who, event) = (talk(&thread)?, number(&event, "記録")?);
    let work = move || {
        row(&screen, who)?;
        let read = |reader: &acz_store::Reader| Ok(reader.full_result(event)?);
        let text = screen.desk.read(read)?;
        let text = text.ok_or_else(|| Refused::not_found("その結果はない"))?;
        Ok(Json(Whole { text }))
    };
    blocking(work).await?
}

// ── 作る、変える ──

/// 今作った会話。
fn made(done: &Applied) -> Vec<ThreadId> {
    let Applied::First(items) = done else {
        return vec![];
    };
    let ids = items
        .iter()
        .filter_map(|item| item.reference.rsplit('/').next());
    let ids = ids.filter_map(|id| id.parse::<Ulid>().ok());
    ids.map(|id| ThreadId(id.number())).collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Add {
    operation: String,
    workspace: String,
    /// 書かなければ、使えるもののうち、いちばん古いもの。
    profile: Option<String>,
    /// 書かなければ、Profileの値。
    provider: Option<String>,
    title: Option<String>,
    /// この会話だけの値。書かなければ、Profileの値、プロバイダの初めの値の順。
    model: Option<String>,
    effort: Option<String>,
    /// `new`、`none`、`wmh:actor/<ID>`。書かなければ、WMHにつないでいるときは新しい担当。
    actor: Option<String>,
    /// 新しい担当の名前。書かなければ、Profileの名前に番号を付ける。
    actor_name: Option<String>,
}

async fn add(screen: Screen, Body(add): Body<Add>) -> Result<Json<Done>, Refused> {
    let id = number(&add.operation, "操作")?;
    let input = json!({ "workspace": add.workspace, "profile": add.profile, "title": add.title,
                        "provider": add.provider, "model": add.model, "effort": add.effort,
                        "actor": add.actor, "actor_name": add.actor_name });
    let wish = wish(add.actor.as_deref(), add.actor_name.as_deref())?;
    let workspace = number(&add.workspace, "作業場所")?;
    let profile = add.profile.as_deref().map(|id| number(id, "Profile"));
    let profile = profile.transpose()?;
    let provider = add.provider.map(provider).transpose()?;
    let title = short(add.title.as_deref(), "題")?;
    let model = short(add.model.as_deref(), "モデル")?;
    let effort = short(add.effort.as_deref(), "努力度")?;
    let caller = screen.caller();
    let work = move || {
        let operation = Operation {
            id,
            name: "thread",
            caller: &caller,
            input: &input,
        };
        let choosing = super::products::choosing(&screen.desk, wish);
        let add = |writer: &mut Writer| {
            let new = NewThread {
                title,
                workspace,
                profile,
                provider,
                model,
                effort,
            };
            writer.add_thread_with(&operation, &new, &choosing)
        };
        let done = settled(screen.desk.talks.ask(|runner| runner.save(add)))?;
        for one in made(&done) {
            screen.desk.chosen(one);
        }
        Ok::<_, Refused>(Json(done.into()))
    };
    blocking(work).await?
}

/// 書いてあれば `Some`。`null` は「初めの値に戻す」なので、書いていないことと分ける。
fn written<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(from).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    operation: String,
    title: Option<String>,
    /// 題を書くときは要る。見ていた会話の更新番号と、DBの世代
    rev: Option<i64>,
    generation: Option<String>,
    /// 最初の入力を送るまで。
    provider: Option<String>,
    /// 次の応答から効く。
    #[serde(default, deserialize_with = "written")]
    model: Option<Option<String>>,
    #[serde(default, deserialize_with = "written")]
    effort: Option<Option<String>>,
}

async fn change(
    screen: Screen,
    Path(thread): Path<String>,
    Body(ask): Body<Change>,
) -> Result<Json<Done>, Refused> {
    let (who, id) = (talk(&thread)?, number(&ask.operation, "操作")?);
    let mut input = json!({ "thread": thread });
    let written = [
        ("title", ask.title.clone().map(Value::from)),
        ("rev", ask.rev.map(Value::from)),
        ("generation", ask.generation.clone().map(Value::from)),
        ("provider", ask.provider.clone().map(Value::from)),
        ("model", ask.model.clone().map(Value::from)),
        ("effort", ask.effort.clone().map(Value::from)),
    ];
    for (name, value) in written {
        if let Some(value) = value {
            input[name] = value;
        }
    }
    let title = short(ask.title.as_deref(), "題")?;
    if ask.title.is_some() && title.is_none() {
        return Err(Refused::invalid("題が空"));
    }
    let form = ask.generation.as_deref();
    let form = form.map(|text| number(text, "世代")).transpose()?;
    let seen = ask.rev.zip(form);
    if title.is_some() && seen.is_none() {
        return Err(Refused::invalid(
            "題を直すには、`rev` と `generation` が要る",
        ));
    }
    let word = |given: Option<Option<String>>, what| {
        let given = given.map(|given| short(given.as_deref(), what));
        given.transpose()
    };
    let change = ThreadChange {
        seen,
        title,
        title_if_none: None,
        provider: ask.provider.map(provider).transpose()?,
        model: word(ask.model, "モデル")?,
        effort: word(ask.effort, "努力度")?,
    };
    let caller = screen.caller();
    let work = move || {
        let operation = Operation {
            id,
            name: "change",
            caller: &caller,
            input: &input,
        };
        let change = |writer: &mut Writer| writer.change_thread(&operation, who, &change);
        let done = settled(screen.desk.talks.ask(|runner| runner.save(change)))?;
        screen.desk.changes.thread(who);
        Ok::<_, Refused>(Json(done.into()))
    };
    blocking(work).await?
}

// ── 入力 ──

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Say {
    operation: String,
    text: String,
    /// 応答中なら、今の応答に差し込む。できなければ、次の応答で読む入力になる。
    #[serde(default)]
    now: bool,
    /// この会話に上げた添付の番号。8個まで。
    #[serde(default)]
    attachment_ids: Vec<String>,
}

/// 一つの入力に添えられる添付の数。
const MOST_FILES: usize = 8;
/// 添付のある入力を、差し込まなかったわけ。
const FILES_WAIT: &str = "添付は、応答の途中に差し込めないので、次の応答で読む入力にした";

#[derive(Serialize)]
struct Said {
    #[serde(flatten)]
    done: Done,
    /// `now` を付けたときの行方。`written`（渡した。読まれたかは後で分かる）、`waiting`、`unsure`
    steer: Option<&'static str>,
    /// 差し込まなかったわけ
    why: Option<String>,
}

/// 一度に行う操作の、共通の部分。
fn once(
    screen: &Screen,
    (id, name, input): (Ulid, &str, &Value),
    who: ThreadId,
    op: impl FnOnce(&mut Fresh<'_, '_>) -> Op,
    with: &With,
) -> Result<Done, Refused> {
    let caller = screen.caller();
    let operation = Operation {
        id,
        name,
        caller: &caller,
        input,
    };
    let save = |writer: &mut Writer| writer.turn_once(&operation, who, op, with);
    let done = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
    screen.desk.changes.thread(who);
    Ok(done.into())
}

/// 入力する（T1）か、差し込む（T13）。題がなければ、最初の入力から付ける。
async fn say(
    screen: Screen,
    Path(thread): Path<String>,
    Body(say): Body<Say>,
) -> Result<Json<Said>, Refused> {
    let (who, id) = (talk(&thread)?, number(&say.operation, "操作")?);
    if say.text.trim().is_empty() && say.attachment_ids.is_empty() {
        return Err(Refused::invalid("入力が空"));
    }
    if say.attachment_ids.len() > MOST_FILES {
        return Err(Refused::invalid("添付は、一度に8個まで"));
    }
    let files = say.attachment_ids.iter().map(|id| number(id, "添付"));
    let files = files.collect::<Result<Vec<_>, _>>()?;
    if files.iter().collect::<BTreeSet<_>>().len() != files.len() {
        return Err(Refused::invalid("同じ添付が、二つある"));
    }
    let work = move || {
        let input = json!({ "thread": thread, "text": say.text, "now": say.now,
            "attachment_ids": say.attachment_ids });
        let with_files = !files.is_empty();
        if with_files
            && !screen
                .desk
                .read(|reader| Ok(reader.has_attachments(who, &files)?))?
        {
            return Err(Refused::invalid("その添付は、この会話にない"));
        }
        let content = Content {
            body: Some(say.text.clone()),
            attachments: files,
            ..Content::default()
        };
        // 差し込みには、ファイルを載せられない
        let said = if say.now && !with_files {
            let request = Request {
                id,
                name: "say".into(),
                caller: screen.caller(),
                input,
            };
            let text = TurnInput::text(say.text.clone());
            let steer = |runner: &Runner| runner.steer(who, Source::User, content, text, request);
            let (items, again, steer, why) = match settled(screen.desk.talks.ask(steer))? {
                Steered::Written(items) => (items, false, Some("written"), None),
                Steered::Waiting { items, why } => (items, false, Some("waiting"), Some(why)),
                Steered::Unsure(items) => (items, false, Some("unsure"), None),
                Steered::Again(items) => (items, true, None, None),
            };
            Said {
                done: Done {
                    items,
                    again,
                    warnings: vec![],
                },
                steer,
                why: why.map(|why| why.to_string()),
            }
        } else {
            let with = With {
                input: Some(content),
                ..With::default()
            };
            let arrive = |new: &mut Fresh<'_, '_>| Op::Arrive {
                input: new.input(Source::User),
                duplicate: false,
            };
            let done = once(&screen, (id, "say", &input), who, arrive, &with)?;
            let waits = say.now && !done.again;
            Said {
                done,
                steer: waits.then_some("waiting"),
                why: waits.then(|| FILES_WAIT.into()),
            }
        };
        if !said.done.again {
            name_talk(&screen, who, &say.text);
        }
        Ok(Json(said))
    };
    blocking(work).await?
}

/// 題のない会話に、発言から題を付ける。付けられなくても、入力は届いている。
fn name_talk(screen: &Screen, who: ThreadId, text: &str) {
    let named = row(screen, who).is_ok_and(|row| row.title.is_some());
    let Some(title) = title_of(text).filter(|_| !named) else {
        return;
    };
    let mut source = SystemSource;
    let Ok(random) = source.random() else {
        return;
    };
    let random = random.iter().fold(0, |n, byte| n << 8 | u128::from(*byte));
    let operation = Operation {
        id: Ulid::from_number(u128::from(source.now_ms()) << 80 | random),
        name: "title",
        caller: &screen.caller(),
        input: &json!({ "title": title }),
    };
    let change = ThreadChange {
        title_if_none: Some(title),
        ..ThreadChange::default()
    };
    let save = |writer: &mut Writer| writer.change_thread(&operation, who, &change);
    let _ = screen.desk.talks.ask(|runner| runner.save(save));
    screen.desk.changes.thread(who);
}

/// 最初の、空でない行の初めの部分。
pub(in crate::desk) fn title_of(text: &str) -> Option<String> {
    const LONGEST: usize = 30;
    let marks = ['#', '>', '-', '*', ' ', '\t'];
    let lines = text.lines().map(|line| line.trim_start_matches(marks));
    let line = lines.map(str::trim).find(|line| !line.is_empty())?;
    let line = line.replace(char::is_control, " ");
    let mut title: String = line.chars().take(LONGEST).collect();
    if line.chars().count() > LONGEST {
        title.push('…');
    }
    Some(title)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Only {
    operation: String,
}

/// まだ送っていない入力を取り下げる（T15）。
async fn withdraw(
    screen: Screen,
    Path((thread, input)): Path<(String, String)>,
    Body(ask): Body<Only>,
) -> Result<Json<Done>, Refused> {
    let (who, id) = (talk(&thread)?, number(&ask.operation, "操作")?);
    let input = InputId(number(&input, "入力")?.number());
    let work = move || {
        let asked = json!({ "thread": thread, "input": input.0.to_string() });
        let withdraw = |_: &mut Fresh<'_, '_>| Op::Withdraw {
            input,
            by: Withdrawer::User,
        };
        let asked = (id, "withdraw", &asked);
        once(&screen, asked, who, withdraw, &With::default()).map(Json)
    };
    blocking(work).await?
}

/// 送ってよいか確かめられない依頼か返信を、届けないと決める（M8）。確認待ちも外れる。送り手には、断りか、
/// 届けられなかったことだけを知らせる。
async fn withhold(
    screen: Screen,
    Path((thread, input)): Path<(String, String)>,
    Body(ask): Body<Only>,
) -> Result<Json<Done>, Refused> {
    let (who, id) = (talk(&thread)?, number(&ask.operation, "操作")?);
    let input = InputId(number(&input, "入力")?.number());
    let work = move || {
        let caller = screen.caller();
        let operation = Operation {
            id,
            name: "withhold",
            caller: &caller,
            input: &json!({ "thread": thread, "input": input.0.to_string() }),
        };
        let withhold = MessageOp::Withhold { thread: who, input };
        let save =
            |writer: &mut Writer| writer.message_once(&operation, |_| withhold, &With::default());
        let done = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        screen.desk.changes.thread(who);
        Ok(Json(done.into()))
    };
    blocking(work).await?
}

// ── 止める、続けられるようにする ──

/// 応答をやめさせ、次を始めない（T12、T7）。保存したら返る。
async fn stop(
    screen: Screen,
    Path(thread): Path<String>,
    Body(ask): Body<Only>,
) -> Result<Json<Done>, Refused> {
    let who = talk(&thread)?;
    let request = Request {
        id: number(&ask.operation, "操作")?,
        name: "stop".into(),
        caller: screen.caller(),
        input: json!({ "thread": thread }),
    };
    let work = move || {
        let stop = |runner: &Runner| runner.stop(who, Stopper::User, request);
        let done = settled(screen.desk.talks.ask(stop))?;
        screen.desk.changes.thread(who);
        Ok::<_, Refused>(Json(done.into()))
    };
    blocking(work).await?
}

/// 使っていないCLIを閉じる。裏の処理と予約は失われるので、`link.kept` を示してから頼む。次の入力は、同じ会話の
/// 続きから開き直して送る。
async fn close(
    screen: Screen,
    Path(thread): Path<String>,
    Body(ask): Body<Only>,
) -> Result<Json<Done>, Refused> {
    let who = talk(&thread)?;
    let request = Request {
        id: number(&ask.operation, "操作")?,
        name: "close".into(),
        caller: screen.caller(),
        input: json!({ "thread": thread }),
    };
    let work = move || {
        row(&screen, who)?;
        let close = |runner: &Runner| runner.close_link(who, request);
        let done = settled(screen.desk.talks.ask(close))?;
        Ok(Json(done.into()))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    operation: String,
    /// 会話の `holds` にある名前。
    reason: String,
    peer: Option<String>,
}

/// 止めている理由を外す（T12）。
async fn release(
    screen: Screen,
    Path(thread): Path<String>,
    Body(ask): Body<Release>,
) -> Result<Json<Done>, Refused> {
    let (who, id) = (talk(&thread)?, number(&ask.operation, "操作")?);
    let work = move || {
        let input = json!({ "thread": thread, "reason": ask.reason, "peer": ask.peer });
        let caller = screen.caller();
        let operation = Operation {
            id,
            name: "release",
            caller: &caller,
            input: &input,
        };
        let save = |writer: &mut Writer| {
            let found = writer.hold_named(who, &ask.reason, ask.peer.as_deref())?;
            // もうなければ、利用者には外せない理由を渡す。送り直しなら前の結果が返り、そうでなければ断られる
            let gone = found.is_none();
            let hold = found.unwrap_or(Hold::Frozen);
            let by = ReleasedBy::User;
            let done = writer.turn_once(
                &operation,
                who,
                |_| Op::Release { hold, by },
                &With::default(),
            );
            done.map_err(|error| match error {
                acz_store::TurnError::Refused(rule, _) if gone => {
                    acz_store::TurnError::Refused(rule, acz_rules::Refusal::NoSuchHold)
                }
                error => error,
            })
        };
        let done = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        screen.desk.changes.thread(who);
        Ok(Json(done.into()))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resolve {
    operation: String,
    /// 不明のTurn。
    turn: u64,
    /// 不明の差し込みなら、その入力。
    input: Option<String>,
    /// 真なら、もう一度送る。偽なら、届いたものとする。
    resend: bool,
}

/// 届いたか分からないものを、利用者が決める（T11）。
async fn resolve(
    screen: Screen,
    Path(thread): Path<String>,
    Body(ask): Body<Resolve>,
) -> Result<Json<Done>, Refused> {
    let (who, id) = (talk(&thread)?, number(&ask.operation, "操作")?);
    let input = ask.input.as_deref().map(|text| number(text, "入力"));
    let target = match input.transpose()? {
        None => ResolveTarget::Turn(TurnNo(ask.turn)),
        Some(input) => ResolveTarget::Steer(TurnNo(ask.turn), InputId(input.number())),
    };
    let work = move || {
        let asked = json!({ "thread": thread, "turn": ask.turn, "input": ask.input,
                            "resend": ask.resend });
        let resolve = |_: &mut Fresh<'_, '_>| Op::Resolve {
            target,
            resend: ask.resend,
        };
        let asked = (id, "resolve", &asked);
        once(&screen, asked, who, resolve, &With::default()).map(Json)
    };
    blocking(work).await?
}

#[cfg(test)]
mod tests {
    use super::title_of;

    #[test]
    fn a_title_is_the_beginning_of_the_first_words() {
        let title = |text| title_of(text).unwrap_or_default();
        assert_eq!(title("\n\n## 撮影日を読む\n次の行"), "撮影日を読む");
        assert_eq!(title("- a\tb"), "a b");
        let long = "あ".repeat(31);
        assert_eq!(title(&long), format!("{}…", "あ".repeat(30)));
        assert_eq!(title_of(" \n# \n"), None);
    }
}
