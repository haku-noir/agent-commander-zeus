//! 3製品から、同じ文字列を消す画面の口（docs/DETAIL.md 11章「秘密を消す」）。
//!
//! 本文に消す文字列が入るので、読めない本文のわけを返さない。ふつうの変更の口（操作の照合値を残す）は使わない。

use std::collections::BTreeSet;

use acz_cli::everywhere::{Looked, Reach, Told, UNREACHABLE, UNREAD, skipped};
use acz_cli::redact::Word;
use acz_store::{ErasingSide, Everywhere, Guard, OtherAttachment, Reader, Ulid};
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::number;
use crate::desk::Desk;
use crate::desk::erasures::Start;
use crate::desk::http::{Hub, Json, Quiet, Refused, Screen, blocking};

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/erasures", get(list).post(erase))
        .route("/api/v1/erasures/look", post(look))
        .route("/api/v1/erasures/{op}/resume", post(resume))
        .route("/api/v1/erasures/{op}/close", post(close))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    word: Word,
    /// 続ける消去。書くと、初めに見せた件数も返す
    of: Option<String>,
}

#[derive(Serialize)]
struct Side {
    product: &'static str,
    /// `read`、`unavailable`、`unlinked`
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    why: Option<String>,
    /// 続きのとき、これまでの様子
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<ErasingSide>,
    /// 続きのとき、初めにあったか、見られなかったものが見つからない。違う文字列かもしれないので、続けても呼ばない
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unsure: bool,
    /// `read` のときだけ
    #[serde(flatten)]
    told: Option<Told>,
}

#[derive(Serialize)]
struct Shown {
    /// そのまま、消す口に渡す
    seen: String,
    /// 消す順。ACZの会話が最後
    products: Vec<Side>,
    whole: bool,
    needs_count: bool,
    needs: Vec<&'static str>,
    guards: Vec<Guard>,
    attachments: Vec<Extra>,
}

/// 文章ではない添付。名前と会話で、どれかが分かるようにする
#[derive(Serialize)]
struct Extra {
    #[serde(flatten)]
    one: OtherAttachment,
    /// 保存した名前。消す文字列は伏せる
    name: Option<String>,
    thread: Option<String>,
}

fn named(desk: &Desk, word: &Word, all: Vec<OtherAttachment>) -> Result<Vec<Extra>, Refused> {
    let secrets = word.secrets().map_err(Refused::invalid)?;
    let extra = |one: OtherAttachment| {
        let placed = desk.read(|reader| reader.attachment_place(&one.id))?;
        let (name, thread) = placed.unzip();
        Ok(Extra {
            name: name.map(|name| secrets.masked(&name)),
            thread: thread.flatten(),
            one,
        })
    };
    all.into_iter().map(extra).collect()
}

fn side(
    product: &'static str,
    one: Reach<Told>,
    before: Option<&Everywhere>,
    gone: &[&str],
) -> Side {
    let mut before = before.iter().flat_map(|one| &one.products);
    let (state, why, told) = match one {
        Reach::Read(told) => ("read", None, Some(told)),
        Reach::Unavailable(why) => ("unavailable", Some(why), None),
        Reach::Unlinked => ("unlinked", None, None),
    };
    Side {
        product,
        state,
        why,
        before: before.find(|one| one.product == product).cloned(),
        unsure: gone.contains(&product),
        told,
    }
}

fn shown(
    all: Looked,
    seen: Ulid,
    before: Option<&Everywhere>,
    gone: &[&str],
    files: Vec<Extra>,
) -> Shown {
    Shown {
        seen: seen.to_string(),
        whole: all.is_whole(),
        needs_count: all.short,
        needs: match all.unreachable {
            true => vec![UNREACHABLE],
            false => vec![],
        },
        guards: all.guards,
        attachments: files,
        products: all
            .sides
            .into_iter()
            .map(|(name, one)| side(name, one, before, gone))
            .collect(),
    }
}

async fn look(screen: Screen, Quiet(ask): Quiet<Ask>) -> Result<Json<Shown>, Refused> {
    let of = ask.of.as_deref().map(|of| number(of, "操作")).transpose()?;
    let work = move || {
        let desk = &*screen.desk;
        let before = match of {
            None => None,
            Some(of) => {
                let row = desk.read(|reader| reader.everywhere_of(of))?;
                Some(row.ok_or_else(|| Refused::not_found("その消去はない"))?)
            }
        };
        let mut looked = desk.look_everywhere(&ask.word)?;
        let seen = desk.keep_seen(&looked, &ask.word, of)?;
        let gone = match (&before, of) {
            (Some(before), Some(of)) => skipped(desk, of, before, &looked)?,
            _ => vec![],
        };
        let files = std::mem::take(&mut looked.attachments);
        let files = named(desk, &ask.word, files)?;
        Ok(Json(shown(looked, seen, before.as_ref(), &gone, files)))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Erase {
    operation: String,
    word: Word,
    seen: String,
    reason: Word,
    #[serde(default)]
    accept: BTreeSet<String>,
    /// 消すと選んだ、文章ではない添付
    #[serde(default)]
    attachments: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resume {
    word: Word,
    seen: String,
    #[serde(default)]
    accept: BTreeSet<String>,
    #[serde(default)]
    attachments: Vec<String>,
}

/// 消去の様子に、今消している製品と、始めてからの秒数を足す
fn told(desk: &Desk, one: &Everywhere) -> Value {
    let now = desk.erasures.now();
    let now = now.filter(|(op, ..)| op.to_string() == one.op);
    let mut told = json!(one);
    told["now"] = json!(now.map(|(_, product, _)| product));
    told["now_seconds"] = json!(now.map(|(.., since)| since.as_secs()));
    told
}

async fn begun(screen: Screen, ask: Start) -> Result<Json<Value>, Refused> {
    let known = |word: &String| word == UNREACHABLE || UNREAD.iter().any(|(_, one)| one == word);
    if !ask.accept.iter().all(known) {
        return Err(Refused::invalid(
            "`accept` に書けるのは、`accept_unreachable`、`wmh_unread`、`kbp_unread`",
        ));
    }
    let work = move || {
        let one = screen.desk.erase_everywhere(ask)?;
        Ok(Json(told(&screen.desk, &one)))
    };
    blocking(work).await?
}

fn chosen(all: &[String]) -> Result<Vec<Ulid>, Refused> {
    all.iter().map(|one| number(one, "添付")).collect()
}

/// WMH、KBP、ACZの順に消し始める。会話から消えるのは、最後
async fn erase(screen: Screen, Quiet(ask): Quiet<Erase>) -> Result<Json<Value>, Refused> {
    let reason = ask.reason.text().trim().to_owned();
    if reason.is_empty() || reason.contains(['\r', '\n']) || reason.chars().count() > 240 {
        return Err(Refused::invalid("わけを、240文字までの1行で書く"));
    }
    let start = Start {
        op: number(&ask.operation, "操作")?,
        word: ask.word,
        seen: number(&ask.seen, "見たもの")?,
        reason: Some(reason),
        accept: ask.accept,
        attachments: chosen(&ask.attachments)?,
    };
    begun(screen, start).await
}

/// 終わっていない製品だけを、同じ操作IDで続ける。わけは、初めのものを使う
async fn resume(
    screen: Screen,
    Path(op): Path<String>,
    Quiet(ask): Quiet<Resume>,
) -> Result<Json<Value>, Refused> {
    let start = Start {
        op: number(&op, "操作")?,
        word: ask.word,
        seen: number(&ask.seen, "見たもの")?,
        reason: None,
        accept: ask.accept,
        attachments: chosen(&ask.attachments)?,
    };
    begun(screen, start).await
}

/// 終わらない消去を閉じる。何度行っても同じ
async fn close(screen: Screen, Path(op): Path<String>) -> Result<Json<Value>, Refused> {
    let op = number(&op, "操作")?;
    let work = move || {
        let one = screen.desk.close_erasure(op)?;
        Ok(Json(told(&screen.desk, &one)))
    };
    blocking(work).await?
}

async fn list(screen: Screen) -> Result<Json<Value>, Refused> {
    let work = move || {
        let desk = &*screen.desk;
        let all = desk.read(Reader::everywhere)?;
        let all: Vec<_> = all.iter().map(|one| told(desk, one)).collect();
        Ok(Json(json!({ "erasures": all })))
    };
    blocking(work).await?
}
