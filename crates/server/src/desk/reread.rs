//! WMHとKBPの値を、変化と、控えから戻したことに合わせて読み直す（docs/DETAIL.md 11章「値の読み直し」）。
//!
//! 値を決めるのは、いつも `resolve` の答え（[`Reopener`]）。`changes` は、どの参照が変わったかを知る合図にだけ使う。
//! 元に従って値が変わっても、`changes` に出ない対象がある（WMHの実行など）ので、合図だけで「読み終えた」とはしない。
//!
//! 一つの製品を読むのは、一度に一つだけ。読む係と、会話の準備が、同じ口を使う。

use std::collections::BTreeSet;
use std::sync::PoisonError;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use acz_rules::ThreadId;
use acz_store::{AiValue, Notice, Object, OutsideOrigin, Reader, Reread, StoreError, TurnError};
use serde_json::{Value, json};

use super::changes::{Change, thread};
use super::peers::{Call, Failed, Mark, Peers, Product, Reply};
use super::reopen::{Heard, INDEX, Reopener};

/// 相手が控えから戻った後に、初めから読む変化。
const DONE_BEFORE: &str = "redacted,visibility";
/// 続けて読むページの上限。
const PAGES: usize = 1000;
/// 消されたか失われた対象を渡したTurnを、知らせに並べる数。残りは件数だけ。
const SHOWN: usize = 20;
/// ほかの読み手が終わるのを見る間隔。
const LOOK: Duration = Duration::from_millis(10);

/// 時間までに、読み終えられなかった。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Late {
    /// 最後に読み終えた時刻。一度も読み終えていなければ `None`
    pub since: Option<String>,
    /// まだ開き直せていない対象の数。変化が届いていなければ、分からない
    pub count: Option<usize>,
}

/// 読み直した結果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Caught {
    /// 前より厳しくなったものがある
    pub tightened: bool,
    /// 控えから戻した後の読み直しが、終わっている
    pub done: bool,
    pub late: Option<Late>,
}

/// 省いた分がなくなるまで、`changes` を読む。`after` がなければ、今の位置だけを取る。`kinds` で、種類を絞る。形が
/// 読めなければ `Err(None)`
pub(super) fn pages(
    product: Product,
    call: &dyn Fn(&[&str]) -> Result<Reply, Failed>,
    after: Option<&str>,
    kinds: Option<&str>,
) -> Result<(Vec<Value>, String), Option<Failed>> {
    let mut all = vec![];
    let mut at = after.map(str::to_owned);
    for _ in 0..PAGES {
        let mut words = vec!["changes"];
        if let Some(at) = &at {
            words.extend(["--after", at, "--limit", product.page()]);
            words.extend(kinds.iter().flat_map(|kinds| ["--type", kinds]));
        }
        let mut reply = call(&words).map_err(Some)?;
        let position = reply.data["position"].as_str().ok_or(None)?.to_owned();
        if at.is_none() {
            return Ok((vec![], position));
        }
        all.append(reply.data["items"].as_array_mut().ok_or(None)?);
        if reply.more["limited"].as_u64().ok_or(None)? == 0 {
            return Ok((all, position));
        }
        if at.as_ref() == Some(&position) {
            break;
        }
        at = Some(position);
    }
    Err(None)
}

/// 相手が控えから戻った後に、今の位置と、今の世代の初めからの、消したことと、公開範囲を変えたこと。控えの後にしたことは、今の
/// 位置より手前に書かれている。位置を先に取るので、読む間に変わったものは、次に読む
fn from_start(
    product: Product,
    call: &dyn Fn(&[&str]) -> Result<Reply, Failed>,
) -> Result<(Vec<Value>, String), Option<Failed>> {
    let (_, position) = pages(product, call, None, None)?;
    let (generation, _) = position.rsplit_once(':').ok_or(None)?;
    let start = format!("{generation}:0");
    let (items, _) = pages(product, call, Some(&start), Some(DONE_BEFORE))?;
    Ok((items, position))
}

/// `code` で断られたか。
pub(super) fn is_refused(failed: &Failed, code: &str) -> bool {
    matches!(failed, Failed::Refused { code: said, .. } if said == code)
}

fn notice(kind: &str, body: Value, once: String) -> Notice {
    Notice {
        kind: kind.into(),
        thread: None,
        body,
        once: Some(once),
    }
}

/// 値か、なくなったことが分かった参照。
pub(super) fn known(answers: &[(OutsideOrigin, Heard)]) -> Vec<String> {
    let known = |heard: &Heard| matches!(heard, Heard::Value(_) | Heard::Gone(_));
    let all = answers.iter().filter(|(_, heard)| known(heard));
    all.map(|(origin, _)| origin.reference.clone()).collect()
}

impl Reopener {
    /// 控えから戻した後の読み直しが終わっていない製品。空でない間は、どの会話も送らない。
    pub fn unread(&self, reader: &Reader) -> Result<Vec<Product>, TurnError> {
        let all = reader.unread_products()?;
        Ok(all.iter().filter_map(|name| Product::named(name)).collect())
    }

    /// 会話 `who` の値の元に、確かめ直せていないものが残るので止めていることを、会話ごとに一度だけ知らせる。
    pub fn tell_unsure(
        &self,
        reader: &Reader,
        who: ThreadId,
        product: Product,
        changed: bool,
    ) -> Result<(), TurnError> {
        let name = product.name();
        let kind = if changed {
            "visibility_pending"
        } else {
            "restored_unsure"
        };
        let once = format!("{kind}:{}:{name}:{}", reader.generation()?, thread(who));
        let mut told = notice(kind, json!({ "product": name }), once);
        told.thread = Some(who);
        self.tell(&told);
        Ok(())
    }

    /// 読み終えていないので止めていることを、利用者に一度だけ知らせる。
    pub fn tell_unread(&self, reader: &Reader, product: Product) -> Result<(), TurnError> {
        let name = product.name();
        let once = format!("restored_unread:{}:{name}", reader.generation()?);
        self.tell(&notice("restored_unread", json!({ "product": name }), once));
        Ok(())
    }

    /// Turnの準備で読み終えられなかったので、前に確かめた値で進むことを、利用者に知らせる。読み終えるまでは、一度だけ
    pub fn tell_late(&self, product: Product, late: &Late) {
        let (name, since) = (product.name(), late.since.as_deref());
        let body = json!({ "product": name, "checked_at": since, "count": late.count });
        let once = format!("values_late:{name}:{}", since.unwrap_or_default());
        self.tell(&notice("values_late", body, once));
    }

    pub(super) fn can_hear(&self, product: Product, mark: &Option<Mark>) -> bool {
        let unable = self.unable.lock().unwrap_or_else(PoisonError::into_inner);
        unable.get(product.name()).is_none_or(|old| old != mark)
    }

    /// この実行ファイルは、`changes` を扱えない。
    pub(super) fn cannot_hear(&self, product: Product, mark: Option<Mark>) {
        let mut unable = self.unable.lock().unwrap_or_else(PoisonError::into_inner);
        unable.insert(product.name(), mark);
    }

    /// 変化を読み、変わった参照を開き直す。控えから戻した後と、相手の位置が使えなくなったときは、全部を開き直す。
    ///
    /// `until` までに返る。途中までに分かった厳しさは、反映してある。保存できなければ誤りを返す。
    pub fn catch_up(
        &self,
        reader: &Reader,
        product: Product,
        until: Instant,
    ) -> Result<Caught, TurnError> {
        let Some(peers) = self.peers.as_ref() else {
            return Ok(Caught::default());
        };
        if !peers.connected().is_linked(product.name()) {
            let done = reader.rereading(product.name())?.done;
            return Ok(Caught {
                done,
                ..Caught::default()
            });
        }
        let _only = loop {
            match self.reading[product as usize].try_lock() {
                Ok(only) => break only,
                Err(std::sync::TryLockError::Poisoned(broken)) => break broken.into_inner(),
                // 読んでいるほかの読み手が、終わりまで読むか、印を残す
                Err(_) if Instant::now() >= until => {
                    let since = reader.rereading(product.name())?.at;
                    return Ok(Caught {
                        late: Some(Late { since, count: None }),
                        ..Caught::default()
                    });
                }
                Err(_) => std::thread::sleep(LOOK),
            }
        };
        let caught = self.read_on(reader, peers, product, until);
        // 鍵を持つ間に残す。後から読んだ側の印を、消さないように
        let behind = caught.as_ref().map_or(true, |caught| caught.late.is_some());
        self.behind[product as usize].store(behind, Ordering::Relaxed);
        caught
    }

    fn read_on(
        &self,
        reader: &Reader,
        peers: &Peers,
        product: Product,
        until: Instant,
    ) -> Result<Caught, TurnError> {
        let name = product.name();
        let state = reader.rereading(name)?;
        let late = |tightened, count| Caught {
            tightened,
            done: state.done,
            late: Some(Late {
                since: state.at.clone(),
                count,
            }),
        };
        let by = reader.acting_automation(name)?;
        let save_error = std::cell::Cell::new(None);
        let call = |words: &[&str]| {
            let call = Call {
                words,
                by: by.as_deref(),
                reader: Some(INDEX),
                op: None,
                input: None,
                until,
            };
            let reply = peers.call(product, call)?;
            if words.contains(&"--after")
                && let Some(items) = reply.data["items"].as_array()
            {
                self.receive_page(reader, product, items, by.as_deref())
                    .map_err(|error| {
                        save_error.set(Some(error));
                        Failed::Unknown("変化を保存できません".into())
                    })?;
            }
            Ok(reply)
        };
        let mark = peers.mark(product);
        let mut heard = match self.can_hear(product, &mark) {
            true => pages(product, &call, state.position.as_deref(), None),
            false => Ok(Default::default()),
        };
        // 相手が控えから戻った。消したことを初めから読み、全部を開き直す。どちらかが読めなければ、位置を残さずに、やり直す
        let restored = matches!(&heard, Err(Some(failed)) if is_refused(failed, "resync"));
        if restored {
            self.restored[product as usize].store(true, Ordering::Relaxed);
            self.unerased[product as usize].store(true, Ordering::Relaxed);
            self.keep(|writer| writer.checking_copies(name, true))?;
            heard = from_start(product, &call);
        }
        // 通信の遅れと区別する。通知を保存できなければ古い値で準備を進めない
        if let Some(error) = save_error.take() {
            return Err(error);
        }
        let mut missing = false;
        let (items, position) = match heard {
            Ok((items, position)) => (items, Some(position).filter(|at| !at.is_empty())),
            // 扱えない版なら、実行ファイルが入れ替わるまで呼ばない
            Err(Some(failed)) if is_refused(&failed, "unsupported") => {
                self.cannot_hear(product, mark);
                (vec![], None)
            }
            // changes 自体が読めなくても、前から待っている参照は resolve で確かめられる
            Err(_) if state.done && !restored && !reader.unsure_refs(name)?.is_empty() => {
                missing = true;
                (vec![], None)
            }
            Err(_) => return Ok(late(false, None)),
        };
        if !missing {
            let _copies = self.copies[product as usize]
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if reader.erasing_products()?.iter().any(|one| one == name) {
                self.keep(|writer| writer.checking_copies(name, false))?;
            }
            self.unerased[product as usize].store(false, Ordering::Relaxed);
        }
        // 位置を持っていなかった製品も、相手が戻ったときと同じに読む
        let whole = restored || !state.done || (state.position.is_none() && position.is_some());
        let of = |kind: &str| {
            let of = items.iter().filter(|one| one["type"] == kind);
            of.filter_map(|one| one["ref"].as_str())
                .collect::<BTreeSet<_>>()
        };
        // 古い版の値も、いちばん新しい版の参照だけで知らされる
        let base = |reference: &str| Object::of(reference).base;
        let moved: BTreeSet<String> = of("visibility").into_iter().map(base).collect();
        let unsure: BTreeSet<String> = reader.unsure_refs(name)?.into_iter().collect();
        let mut all = match whole || !moved.is_empty() || !unsure.is_empty() {
            true => reader.outside_refs(name)?,
            false => vec![],
        };
        all.retain(|one| {
            let reference = &one.reference;
            whole || unsure.contains(reference) || moved.contains(&base(reference))
        });
        // もうどの会話も持たない参照の印は、確かめずに外す
        let held: BTreeSet<&str> = all.iter().map(|one| one.reference.as_str()).collect();
        let dropped = unsure.iter().filter(|one| !held.contains(one.as_str()));
        let mut settled: Vec<String> = dropped.cloned().collect();
        // 公開範囲を変えたことのある対象が、相手になければ、控えの後に厳しくしたのかもしれない。どのAIにも送らない
        let shut = |reference: &str| restored && moved.contains(&base(reference));
        // 時間が足りないときに、厳しくしたかもしれないものを、残さないように
        all.sort_by_key(|one| !shut(&one.reference));
        let before = reader.pending_ids()?;
        let answers = self.look(name, all, by.as_deref(), until);
        settled.extend(known(&answers));
        let (mut values, mut gone, mut unheard, mut later) = (vec![], vec![], 0, vec![]);
        let mut pending = vec![];
        for (origin, answer) in answers {
            match answer {
                Heard::Value(value) => values.push((origin.reference, value)),
                Heard::Gone(value) => {
                    let value = value.or_else(|| shut(&origin.reference).then(AiValue::closed));
                    let old = value.map(|value| (origin.reference.clone(), Reread::Old(value)));
                    values.extend(old);
                    gone.push(origin);
                }
                // 復元直後は読み終えた印と一緒に残す。ふだんの変更は通知の受け取り時に印を残してある
                Heard::Later | Heard::Pending if !state.done => later.push(origin.reference),
                Heard::Pending => pending.push(origin.reference),
                Heard::Later => {
                    unheard += usize::from(
                        moved.contains(&base(&origin.reference))
                            || !unsure.contains(&origin.reference),
                    )
                }
                Heard::Nothing => unheard += 1,
            }
        }
        if !pending.is_empty() {
            self.keep(|writer| writer.pending_sources(name, &pending))?;
        }
        let tightened = self.save(&values)?;
        self.settle(before, &settled)?;
        if missing {
            return Ok(late(tightened, None));
        }
        if unheard > 0 {
            return Ok(late(tightened, Some(unheard)));
        }
        let mut notices = vec![];
        // 前に確かめられたものだけ。初めから扱えない参照は、失われたのではない
        let lost = gone.iter().filter(|one| one.checked_at.is_some());
        let lost: Vec<&OutsideOrigin> = lost.filter(|_| restored).collect();
        if !lost.is_empty() {
            let shown = lost.iter().take(SHOWN).map(|one| {
                let title = reader.last_title(&one.reference)?;
                let shut = shut(&one.reference);
                Ok(json!({ "ref": one.reference, "title": title, "at": one.checked_at, "shut": shut }))
            });
            let shown = shown.collect::<Result<Vec<_>, TurnError>>()?;
            let shut = lost.iter().filter(|one| shut(&one.reference)).count();
            let body =
                json!({ "product": name, "count": lost.len(), "shut": shut, "items": shown });
            let once = format!(
                "outside_lost:{name}:{}",
                position.as_deref().unwrap_or_default()
            );
            notices.push(notice("outside_lost", body, once));
        }
        if !state.done && !gone.is_empty() {
            // 控えの前に確かめた値を、使い続ける
            let count = gone.len();
            let oldest = gone.iter().filter_map(|one| one.checked_at.as_ref()).min();
            let body = json!({ "product": name, "count": count, "oldest": oldest });
            let once = format!("values_unconfirmed:{}:{name}", reader.generation()?);
            notices.push(notice("values_unconfirmed", body, once));
        }
        self.keep(|writer| {
            let unsure = (!state.done).then_some(&later[..]);
            writer.reread_to(name, position.as_deref(), true, unsure, &notices)
        })?;
        Ok(Caught {
            tightened,
            done: true,
            late: None,
        })
    }

    /// `known` を、確かめ直せていないものから外す。値を保存した後に呼ぶ。先に外すと、間に落ちたとき、厳しくなった値を失う
    pub(super) fn settle(
        &self,
        before: Vec<(String, String)>,
        known: &[String],
    ) -> Result<(), TurnError> {
        let ids: Vec<_> = before
            .into_iter()
            .filter(|(reference, _)| known.contains(reference))
            .map(|(_, id)| id)
            .collect();
        if !ids.is_empty() {
            self.keep(|writer| writer.settle_ids(&ids))?;
        }
        Ok(())
    }

    /// 後のページが届かなくても、すでに受け取った通知をなかったことにしない
    pub(super) fn receive_page(
        &self,
        reader: &Reader,
        product: Product,
        items: &[Value],
        by: Option<&str>,
    ) -> Result<(), TurnError> {
        let name = product.name();
        let _copies = self.copies[product as usize]
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if items.iter().any(|one| one["type"] == "redacted") {
            self.unerased[product as usize].store(true, Ordering::Relaxed);
            self.keep(|writer| writer.checking_copies(name, true))?;
        }
        let changed: BTreeSet<_> = items
            .iter()
            .filter(|one| one["type"] == "visibility")
            .filter_map(|one| one["ref"].as_str())
            .map(|one| Object::of(one).base)
            .collect();
        if !changed.is_empty() && reader.rereading(name)?.done {
            let refs: Vec<_> = reader
                .outside_refs(name)?
                .into_iter()
                .map(|one| one.reference)
                .filter(|one| changed.contains(&Object::of(one).base))
                .collect();
            if !refs.is_empty() {
                self.keep(|writer| writer.pending_sources(name, &refs))?;
            }
        }
        self.follow_erased(reader, items, by)
    }

    /// 相手で本文が消されたか、実体が失われたもの。渡したか開いた会話があれば、利用者に示す。消されたものは、写しも消す
    fn follow_erased(
        &self,
        reader: &Reader,
        items: &[Value],
        by: Option<&str>,
    ) -> Result<(), TurnError> {
        for item in items {
            let (Some(reference), Some(kind)) = (item["ref"].as_str(), item["type"].as_str())
            else {
                continue;
            };
            let kind = match kind {
                "redacted" => "source_redacted",
                "lost" => "source_lost",
                _ => continue,
            };
            // 消した後に渡したものは、消した文を持たない。失われたときは、いつ渡したものも、もう開けない
            let at = item["at"].as_str().filter(|_| kind == "source_redacted");
            let given = reader.given_in(reference, at)?;
            if kind == "source_redacted"
                && self.keep(|writer| writer.erase_copies(reference, at, by))?
            {
                // 消す前に読んだ準備が、写しを書き戻さないように
                if let Some(runner) = self.runner.get() {
                    runner.ask(|runner| runner.forget_prepared().is_ok());
                    runner.changes.tell(Change::Erased);
                }
            }
            if given.is_empty() {
                continue;
            }
            // ACZが頼んで消したものなら、利用者はもう知っている。写しだけを消す
            let op = item["op"].as_str().unwrap_or_default();
            if reader.is_own_erasure(op)? {
                continue;
            }
            let (count, first) = (given.len(), given.into_iter().take(SHOWN));
            let first: Vec<Value> = first
                .map(|(thread, turn)| json!(format!("acz:thread/{thread}#turn={turn}")))
                .collect();
            let body = json!({ "ref": reference, "count": count, "turns": first });
            let once = format!("{kind}:{reference}:{op}");
            self.tell(&notice(kind, body, once));
        }
        Ok(())
    }

    pub(super) fn keep<T>(
        &self,
        save: impl FnOnce(&mut acz_store::Writer) -> Result<T, TurnError>,
    ) -> Result<T, TurnError> {
        let runner = self.runner.get();
        match runner.and_then(|runner| runner.ask(|runner| runner.save(save))) {
            Some(Ok(saved)) => saved,
            _ => Err(StoreError::Busy.into()),
        }
    }
}
