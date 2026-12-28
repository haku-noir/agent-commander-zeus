//! 会話を消す口（docs/DETAIL.md 11章「会話を消すとき」）。先に、失うものと、消しても残るものを見せる。
//!
//! 1. 見る口が、失うもの、残るもの、WMHとKBPに書いたものを返す。`seen` は、そのまま消す口に渡す。
//! 2. 消す口は、WMHとKBPをもう一度調べる。見た後に増えていれば断る。調べられなければ、承知（`accept`）を求める。
//! 3. 会話を止め、CLIが終わるのを待ち、持ち主がいない間に、見たとおりかをもう一度確かめて、一つの保存で消す。
//!
//! 4. 会話の一時ファイルを消す。使用中で消せなければ知らせ、片付けの係が、後でまた試す。
//!
//! 承知して消したときは、何が分からないままだったかを、知らせに残す。会話は消えるので、ほかに書く所がない。

use std::collections::{BTreeMap, BTreeSet};

use acz_rules::{Stopper, ThreadId};
use acz_store::{
    EraseError, EraseRehearsal, EraseSeen, Heir, Notice, Once, Operation, Reaching, TurnError,
    Unsettled, UsedPlace, talk_traces,
};
use axum::Router;
use axum::extract::Path;
use axum::routing::get;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::archive::Letter;
use super::outside::all_wrote;
use super::threads::{row, talk};
use super::{Done, number};
use crate::desk::Desk;
use crate::desk::changes::Change;
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::leftovers;
use crate::desk::peers::Product;
use crate::desk::succeed::background_words;

/// 承知できること。製品ごとの「調べられない」と、「結果の分からない操作がある」
const UNREAD: [(Product, &str); 2] = [(Product::Wmh, "wmh_unread"), (Product::Kbp, "kbp_unread")];
const UNSETTLED: &str = "unsettled";

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/threads/{thread}/erase", get(show).post(erase))
}

/// 見たもの。そのまま、消す口に渡す
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Seen {
    talk: EraseSeen,
    /// 製品ごとの、書いた記録の参照。取得できなければ `null`。つないでいない製品は入らない
    wrote: BTreeMap<String, Option<BTreeSet<String>>>,
}

#[derive(Serialize)]
struct Backup {
    id: String,
    /// 使えない控えでは `null`
    at: Option<String>,
}

#[derive(Serialize)]
struct Shown {
    seen: Seen,
    /// 応答中なら、消せない。先に止める
    answering: bool,
    /// 終わりになる依頼と質問
    letters: Vec<Letter>,
    inputs: usize,
    unrecorded: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    background: Option<String>,
    /// 相手の会話に残る依頼と返信
    sent: Vec<Reaching>,
    /// 写しか続きの残る会話
    heirs: Vec<Heir>,
    /// 会話が使った作業場所。ファイルは残る
    places: Vec<UsedPlace>,
    /// WMHとKBPに書いたもの。形は `…/wrote` と同じ
    wrote: Vec<Value>,
    unsettled: Vec<Unsettled>,
    /// 会話が入っているかもしれない控え。期限まで残る
    backups: Vec<Backup>,
}

fn refs(told: &Value) -> Option<BTreeSet<String>> {
    let refs = told["items"].as_array()?.iter();
    Some(
        refs.filter_map(|one| one["ref"].as_str().map(str::to_owned))
            .collect(),
    )
}

fn wrote(all: &[Value]) -> BTreeMap<String, Option<BTreeSet<String>>> {
    let all = all.iter().filter(|one| one["state"] != "unlinked");
    let name = |one: &Value| one["product"].as_str().unwrap_or_default().to_owned();
    all.map(|one| (name(one), refs(one))).collect()
}

async fn show(screen: Screen, Path(thread): Path<String>) -> Result<Json<Shown>, Refused> {
    let who = talk(&thread)?;
    let work = move || {
        row(&screen, who)?;
        let desk = &*screen.desk;
        // 先に読む。後に読むと、読む間に増えたものを、見せずに見たことにする
        let seen = desk.read(|reader| reader.erase_seen(who))?;
        let all = all_wrote(desk, who, None)?;
        let left = desk.read(|reader| {
            let places = reader.used_places(who)?;
            Ok((reader.leaving(who)?, reader.heirs(who)?, places))
        })?;
        let (left, heirs, places) = left;
        let id = number(&thread, "会話")?;
        let traces = talk_traces(&desk.here.data, id).map_err(TurnError::from)?;
        let traces = traces.ok_or_else(|| Refused::not_found("その会話はない"))?;
        let links = desk
            .talks
            .ask(acz_runner::Runner::links)
            .unwrap_or_default();
        let kept = links.get(&who).and_then(|link| link.kept());
        Ok(Json(Shown {
            seen: Seen {
                talk: seen,
                wrote: wrote(&all),
            },
            answering: left.answering,
            letters: left.letters.into_iter().map(Letter::from).collect(),
            inputs: left.inputs.len(),
            unrecorded: left.unrecorded,
            background: background_words(kept),
            sent: traces.sent,
            heirs,
            places,
            wrote: all,
            unsettled: traces.unsettled,
            backups: traces
                .backups
                .into_iter()
                .map(|(id, at)| Backup { id, at })
                .collect(),
        }))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    /// 見る口が返したもの
    seen: Seen,
    /// 承知したこと。`wmh_unread`、`kbp_unread`、`unsettled`
    #[serde(default)]
    accept: BTreeSet<String>,
}

fn refused(why: EraseError) -> Refused {
    match why {
        EraseError::Gone => Refused::not_found("その会話はない"),
        EraseError::Answering => Refused::blocked(why.to_string()),
        EraseError::Grown => Refused::conflict("見た後に増えた。もう一度見てから決める"),
        EraseError::Turn(TurnError::Unsettled(left)) => {
            let say = "ほかの製品へ送って、結果の分からない操作がある。消すと、分からないまま終わりにする";
            Refused::needs(&[UNSETTLED], say).with(json!({ "unsettled": left }))
        }
        EraseError::Turn(why) => why.into(),
    }
}

/// 今も見たとおりか。承知の上で調べられなかった製品と、そのわけを返す
fn look_again(desk: &Desk, who: ThreadId, ask: &Ask) -> Result<Vec<Value>, Refused> {
    let (mut unread, mut needs) = (vec![], vec![]);
    for (told, (product, word)) in all_wrote(desk, who, None)?.iter().zip(UNREAD) {
        let accepted = ask.accept.contains(word);
        let seen = ask.seen.wrote.get(product.name()).and_then(Option::as_ref);
        match (told["state"].as_str(), refs(told), seen) {
            (Some("unlinked"), ..) => {}
            (_, Some(now), Some(seen)) if now.is_subset(seen) => {}
            // 見たときは取得できなかったが、承知している
            (_, Some(_), None) if accepted => {}
            (_, Some(_), _) => return Err(refused(EraseError::Grown)),
            (_, None, _) => {
                let one = json!({ "product": product.name(), "why": told["why"] });
                match accepted {
                    true => unread.push(one),
                    false => needs.push((word, one)),
                }
            }
        }
    }
    if needs.is_empty() {
        return Ok(unread);
    }
    let (words, left): (Vec<_>, Vec<_>) = needs.into_iter().unzip();
    let say = "この会話を元にした記録があるかを、調べられない。もう一度試すか、調べないまま消すことを承知する";
    Err(Refused::needs(&words, say).with(json!({ "unread": left })))
}

async fn erase(
    screen: Screen,
    Path(thread): Path<String>,
    Body(ask): Body<Ask>,
) -> Result<Json<Done>, Refused> {
    let (who, id) = (talk(&thread)?, number(&ask.operation, "操作")?);
    let known = |word: &String| word == UNSETTLED || UNREAD.iter().any(|(_, one)| one == word);
    if !ask.accept.iter().all(known) {
        return Err(Refused::invalid(
            "`accept` に書けるのは、`wmh_unread`、`kbp_unread`、`unsettled`",
        ));
    }
    let caller = screen.caller();
    let work = move || {
        let desk = &*screen.desk;
        let input = json!({ "thread": thread, "seen": ask.seen, "accept": ask.accept });
        let operation = Operation {
            id,
            name: "erase_talk",
            caller: &caller,
            input: &input,
        };
        let unsettled = ask.accept.contains(UNSETTLED);
        let seen = &ask.seen.talk;
        // 断るなら、会話を止める前に断る
        let looked = desk.save(|writer| {
            let looked = writer.rehearse_erase(&operation, who, seen, unsettled);
            looked.map_err(refused)
        })?;
        let archived = match looked {
            EraseRehearsal::Again(items) => {
                return Ok(Json(acz_store::Applied::Again(items).into()));
            }
            EraseRehearsal::Fine(archived) => archived,
        };
        let unread = look_again(desk, who, &ask)?;
        let left = desk.read(|reader| reader.leaving(who))?;
        let notice = (!unread.is_empty()).then(|| Notice {
            kind: "erased_unchecked".into(),
            thread: None,
            body: json!({ "thread": thread, "unread": unread }),
            once: Some(format!("erased_unchecked:{id}")),
        });
        let by = desk.read_apart(|reader| reader.user_actor())?;
        let by = by.as_deref().unwrap_or(&caller);
        let write = |writer: &mut acz_store::Writer| {
            writer.erase_as_seen(&operation, who, Some(by), unsettled, seen, notice.as_ref())
        };
        let done: Result<Once, EraseError> = match archived {
            // 保管した会話には、応答もCLIもない
            true => desk.save(|writer| Ok::<_, Refused>(write(writer)))?,
            false => {
                let unfinished = "会話を止めたが、CLIがまだ終わっていない。まだ消していない";
                desk.stop_then_alone(&operation, who, Stopper::User, unfinished, |writer| {
                    Ok(write(writer))
                })?
            }
        };
        let done = done.map_err(refused)?;
        let peers = left.letters.iter().filter_map(|one| talk(&one.peer).ok());
        for one in peers.chain([who]) {
            desk.changes.thread(one);
        }
        desk.changes.tell(Change::Erased);
        let clean = leftovers::clear(&desk.here.data, number(&thread, "会話")?);
        if !clean {
            let left = Notice {
                kind: "erased_files_left".into(),
                thread: None,
                body: json!({ "thread": thread }),
                once: Some(format!("erased_files_left:{thread}")),
            };
            // 会話はもう消えている。知らせを残せなくても、断らない
            let _ = desk.save(|writer| writer.tell_user(&left));
        }
        if notice.is_some() || !clean {
            desk.changes.tell(Change::Notices);
        }
        Ok::<_, Refused>(Json(done.into()))
    };
    blocking(work).await?
}
