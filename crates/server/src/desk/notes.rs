//! 会話から現在地を読み、直す口（`acz note`。6章）と、現在地に書いてはいけない文字列の見分け（ACZ-21）。
//!
//! 保存する口は、どれも [`key_lines`] を [`Writer::change_note`](acz_store::Writer::change_note) に渡す。画面の口は
//! `screens/notes.rs`。
//!
//! 今のプロバイダに送れない現在地は、読ませない。そのときは、直せなかったわけも、同じ文にする。項目の番号や大きさから、
//! 中身が分かるため。

use std::sync::OnceLock;

use acz_cli::ask::{Look, Told};
use acz_cli::note::{
    ADD_PATH, Add, CHANGE_PATH, Change, DONE_PATH, Done, Line, Noted, Replace, SET_PATH, SHOW_PATH,
    Show,
};
use acz_guard::Finder;
use acz_provider_traits::link::EnvVars;
use acz_rules::{NOTE_LIMIT, NoteEdit, NoteLine, NoteRefusal};
use acz_store::{ChangeError, NoteBy, note_kind_name, note_kind_named};
use axum::Router;
use axum::routing::post;
use serde::Serialize;

use super::agents::{Agent, Asked};
use super::http::{Hub, Json, Quiet, Refused};
use super::screens::note_refusal;

/// 読ませられないときの答え。わけは言わない
const UNREADABLE: &str = "読めない。利用者に尋ねる";

pub fn router() -> Router<Hub> {
    Router::new()
        .route(SHOW_PATH, post(show))
        .route(ADD_PATH, post(add))
        .route(CHANGE_PATH, post(change))
        .route(DONE_PATH, post(done))
        .route(SET_PATH, post(replace))
}

// 本文を読めないときのわけにも書いた文が入り得るので、どれも `Quiet` で受ける

async fn show(agent: Agent, Quiet(look): Quiet<Look<Show>>) -> Result<Json<Noted>, Refused> {
    let Look { claims, ask } = look;
    let found = agent.read(claims, move |reader, who, provider| match provider {
        Some(provider) => reader.note_for_agent(who, &provider, ask.untold),
        None => Ok(None),
    });
    let found = found.await?.ok_or_else(|| Refused::blocked(UNREADABLE))?;
    let data = serde_json::to_value(&found.note).map_err(|_| Refused::internal())?;
    Ok(Json(Noted {
        data,
        shown: found.shown,
    }))
}

fn line(kind: &str, text: String, about: Option<String>) -> Result<NoteLine, Refused> {
    let wrong = "`kind` は、goal、decided、open、next、avoid、see のどれか";
    Ok(NoteLine {
        kind: note_kind_named(kind).ok_or_else(|| Refused::invalid(wrong))?,
        text,
        about,
    })
}

/// 画面の口の答えと同じ中身を返す。約束の形には足す欄がないので、縮める候補は文に書く
fn spelled(why: &NoteRefusal) -> Refused {
    let NoteRefusal::TooLong { bytes, shrink } = why else {
        return note_refusal(why);
    };
    let shrink: Vec<_> = shrink
        .iter()
        .map(|one| {
            let kind = note_kind_name(one.kind);
            let what = one
                .id
                .map_or_else(|| "渡した項目".into(), |id| format!("項目 {id}"));
            format!("{what}（{kind}、{}バイト）", one.bytes)
        })
        .collect();
    Refused::blocked(format!(
        "現在地の上限（{NOTE_LIMIT}バイト）を超える（{bytes}バイト）。縮めるか、終わったものを外す。候補：{}",
        shrink.join("、")
    ))
}

/// 直す。`read` は、本文から、見ていたものと直し方を取り出す
async fn save<T: Serialize + Send + 'static>(
    agent: Agent,
    name: &'static str,
    asked: Asked<T>,
    read: impl FnOnce(T) -> Result<(String, NoteEdit), Refused> + Send + 'static,
) -> Result<Json<Told>, Refused> {
    let done = agent.change(name, asked, move |acting, ask| {
        let (seen, edit) = read(ask)?;
        let readable = acting.note()?.is_some();
        let me = acting.me();
        let done = acting.apply(|writer, operation| {
            let by = NoteBy::Agent;
            let saved = writer.change_note(operation, me, by, &seen, &edit, &key_lines);
            saved.map_err(|why| match why {
                ChangeError::Note(_) if !readable => Refused::blocked(UNREADABLE),
                ChangeError::Note(why) => spelled(&why),
                why => why.into(),
            })
        })?;
        // 今の版ではなく、直してできた版のもの。間に利用者が直していれば、次の直しは断られる
        let version = done.items.first().and_then(|item| item.version);
        let seen = version.and_then(|version| {
            let read = acting.read(|reader| reader.note_at(me, version.cast_signed()));
            read.ok().flatten().map(|note| note.seen)
        });
        Ok(Told {
            items: done.items,
            again: done.again,
            warnings: vec![],
            seen,
        })
    });
    done.await.map(Json)
}

async fn add(agent: Agent, Quiet(asked): Quiet<Asked<Add>>) -> Result<Json<Told>, Refused> {
    save(agent, "note_add", asked, |ask| {
        let line = line(&ask.kind, ask.body, ask.about)?;
        Ok((ask.expect, NoteEdit::Add(line)))
    })
    .await
}

async fn change(agent: Agent, Quiet(asked): Quiet<Asked<Change>>) -> Result<Json<Told>, Refused> {
    save(agent, "note_change", asked, |ask| {
        let edit = NoteEdit::Change {
            id: ask.item,
            text: ask.body,
            about: ask
                .about
                .map(|about| Some(about).filter(|about| !about.is_empty())),
        };
        Ok((ask.expect, edit))
    })
    .await
}

async fn done(agent: Agent, Quiet(asked): Quiet<Asked<Done>>) -> Result<Json<Told>, Refused> {
    let read = |ask: Done| Ok((ask.expect, NoteEdit::Done(ask.item)));
    save(agent, "note_done", asked, read).await
}

async fn replace(agent: Agent, Quiet(asked): Quiet<Asked<Replace>>) -> Result<Json<Told>, Refused> {
    save(agent, "note_set", asked, |ask| {
        let one = |Line {
                       id,
                       kind,
                       text,
                       about,
                   }: Line| Ok((id, line(&kind, text, about)?));
        let all: Result<_, Refused> = ask.items.into_iter().map(one).collect();
        Ok((ask.expect, NoteEdit::Set(all?)))
    })
    .await
}

/// 秘密らしい文字列のある行。1から。
///
/// pushの検査で鍵とするものと、会話の記録で伏せるものの、どちらかに当たれば秘密とみなす。
pub fn key_lines(text: &str) -> Vec<usize> {
    static FINDER: OnceLock<Option<Finder>> = OnceLock::new();
    let finder = FINDER.get_or_init(|| Finder::new([], []).ok());
    // 検査を作れなければ、書かせない側に倒す
    let is_key = |row: &str| finder.as_ref().is_none_or(|finder| finder.finds_key(row));
    let is_veiled = |row: &str| EnvVars::default().redact(row) != row;
    let rows = text.split('\n').enumerate();
    rows.filter(|(_, row)| is_key(row) || is_veiled(row))
        .map(|(at, _)| at + 1)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_that_look_like_secrets_are_found() {
        let key = format!("ghp_{}", "a1B2".repeat(9));
        for (text, lines) in [
            (format!("一行目\n鍵は {key}\n三行目"), vec![2]),
            (format!("%67hp_{}", "a1B2".repeat(9)), vec![1]),
            (
                "password=架空の値\n\nAuthorization: Bearer abc.def".into(),
                vec![1, 3],
            ),
            (
                format!("-----BEGIN RSA {} KEY-----\nMIIB", "PRIVATE"),
                vec![1],
            ),
        ] {
            assert_eq!(key_lines(&text), lines, "{text}");
        }
        for text in [
            "トークンの上限は 48000。password は書かない",
            "コミット 6fd1299b8c0d4e5f60718293a4b5c6d7e8f90123 で直した",
            "wmh:decision/01ARZ3NDEKTSV4RRFFQ69G5FAV、docs/DETAIL.md の6章",
            "token: 使用量を見る",
        ] {
            assert!(key_lines(text).is_empty(), "{text}");
        }
    }
}
