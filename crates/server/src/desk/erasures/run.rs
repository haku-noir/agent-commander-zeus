//! 見せた文字列を、WMH、KBP、ACZの順に消す。
//!
//! 1. 見たときの文字列と同じかを、メモリだけにある、始めるたびに変わる鍵の照合値で確かめる。打ち間違いは、製品には
//!    「0件で終わった」に見えるので、呼ぶ前に断る。
//! 2. 製品ごとの様子を保存してから呼ぶ。途中で落ちても、済んだものと残りが分かる。文字列は残さないので、自動では続けない。
//! 3. 製品ごとに、消す直前にもう一度見る。見せた所のほかにあれば、消さない。短い文字列では、減っていても消さない。
//! 4. 元のあるWMHを先に、写しのあるACZを後に消す。残っている元から、また写されないように。

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::hash::BuildHasher;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use acz_cli::redact::{self as cli, Word};
use acz_store::{
    ErasingSide, Everywhere, Notice, Reader, SideState, Source, SystemSource, TurnError, Ulid,
    Wish, pending_erasures,
};
use serde_json::{Value, json};

use super::{ACZ, Desk, Looked, Spot, Told, told};
use crate::desk::changes::Change;
use crate::desk::http::Refused;
use crate::desk::outside::Reach;
use crate::desk::peers::{Failed, Product};
use crate::desk::redact::ByRunner;

/// 見たものを覚えておく数。文字列は入らない
const KEPT: usize = 8;
/// 承知できること。製品ごとの「見られない」と、使えない控えに残ること
pub const UNREAD: [(&str, &str); 2] = [("wmh", "wmh_unread"), ("kbp", "kbp_unread")];
pub const UNREACHABLE: &str = "accept_unreachable";

/// 見せたもの。
#[derive(Clone)]
struct Seen {
    number: Ulid,
    same: u64,
    of: Option<Ulid>,
    short: bool,
    unreachable: bool,
    /// つないだ製品の、見つけた所。見られなければ `None`
    sides: BTreeMap<&'static str, Option<Vec<Spot>>>,
}

#[derive(Default)]
pub struct Erasures {
    key: RandomState,
    seen: Mutex<VecDeque<Seen>>,
    /// 今、消している操作と製品。同時には一つだけ
    now: Mutex<Option<(Ulid, &'static str)>>,
}

fn locked<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Erasures {
    pub fn now(&self) -> Option<(Ulid, &'static str)> {
        *locked(&self.now)
    }

    /// 消しているものがあれば偽
    fn begin(&self, op: Ulid) -> bool {
        let mut now = locked(&self.now);
        let free = now.is_none();
        if free {
            *now = Some((op, UNREAD[0].0));
        }
        free
    }
}

/// 消す頼み。
pub struct Start {
    pub op: Ulid,
    pub word: Word,
    pub seen: Ulid,
    /// 続きなら `None`。初めのものを使う
    pub reason: Option<String>,
    pub accept: BTreeSet<String>,
    pub attachments: Vec<Ulid>,
}

fn number() -> Result<Ulid, Refused> {
    let mut source = SystemSource;
    let random = source.random().map_err(|_| Refused::internal())?;
    let random = random.iter().fold(0, |n, byte| n << 8 | u128::from(*byte));
    Ok(Ulid::from_number(
        u128::from(source.now_ms()) << 80 | random,
    ))
}

fn counts(spots: &[Spot]) -> BTreeMap<(&Option<String>, &str), u64> {
    let mut all = BTreeMap::new();
    for one in spots {
        *all.entry((&one.reference, one.field.as_str())).or_default() += one.count;
    }
    all
}

/// 見せた所の中だけか。短い文字列では、減っていても違うとする
fn fits(now: &[Spot], shown: &[Spot], short: bool) -> bool {
    let (now, shown) = (counts(now), counts(shown));
    match short {
        true => now == shown,
        false => now
            .iter()
            .all(|(at, count)| shown.get(at).is_some_and(|most| count <= most)),
    }
}

/// 一つの製品の終わり方。
struct End(SideState, Value);

fn why(state: SideState, why: &str) -> End {
    End(state, json!({ "why": why }))
}

const NOT_THE_SAME: &str = "前に止まった消去と、同じ文字列かを確かめられないので、ACZでは何も消していない。続けるなら、文字列をもう一度見て、新しい消去として始める";
const GROWN: &str = "見せた時と、ある所か件数が違うので、まだ消していない。もう一度見て決める";

impl Desk {
    /// 見たものを覚え、消すときに渡してもらう番号を返す
    pub(in crate::desk) fn keep_seen(
        &self,
        looked: &Looked,
        word: &Word,
        of: Option<Ulid>,
    ) -> Result<Ulid, Refused> {
        let side = |(name, one): &(&'static str, Reach<Told>)| match one {
            Reach::Read(told) => Some((*name, Some(told.found.clone()))),
            Reach::Unavailable(_) => Some((*name, None)),
            Reach::Unlinked => None,
        };
        let number = number()?;
        let mut all = locked(&self.erasures.seen);
        all.truncate(KEPT - 1);
        all.push_front(Seen {
            number,
            same: self.erasures.key.hash_one(word.text()),
            of,
            short: looked.short,
            unreachable: looked.unreachable,
            sides: looked.sides.iter().filter_map(side).collect(),
        });
        Ok(number)
    }

    /// 消し始める。終わりを待たない。返すのは、製品ごとの様子
    pub(in crate::desk) fn erase_everywhere(
        self: &Arc<Self>,
        ask: Start,
    ) -> Result<Everywhere, Refused> {
        let row = |op| self.read(|reader| reader.everywhere_of(op));
        let before = row(ask.op)?;
        let resumed = ask.reason.is_none();
        if self.erasures.now().is_some_and(|(op, _)| op == ask.op) || before.is_some() && !resumed {
            // 送り直し
            return before.ok_or_else(Refused::internal);
        }
        if resumed && before.is_none() {
            return Err(Refused::not_found("その消去はない"));
        }
        let secrets = ask.word.secrets().map_err(Refused::invalid)?;
        let seen = locked(&self.erasures.seen)
            .iter()
            .find(|one| one.number == ask.seen)
            .cloned();
        let seen = seen.filter(|seen| seen.of == before.as_ref().map(|_| ask.op));
        let seen =
            seen.ok_or_else(|| Refused::conflict("見てから時間がたっている。もう一度見て決める"))?;
        if seen.same != self.erasures.key.hash_one(ask.word.text()) {
            return Err(Refused::conflict(
                "見たときと違う文字列が渡された。まだ何も消していない",
            ));
        }
        if ask
            .reason
            .as_ref()
            .is_some_and(|reason| secrets.touches(reason))
        {
            return Err(Refused::invalid(
                "わけに、消す文字列か、その一部が入っている。わけは、ほかの製品にも渡して残す",
            ));
        }
        let (reason, names): (String, Vec<&'static str>) = match (&before, ask.reason) {
            (Some(before), _) => {
                let left = before.products.iter().filter(|one| !one.is_done());
                let left: BTreeSet<&str> = left.map(|one| one.product.as_str()).collect();
                let names = ORDER
                    .into_iter()
                    .filter(|name| left.contains(name))
                    .collect();
                (before.reason.clone(), names)
            }
            (None, Some(reason)) => (
                reason,
                ORDER
                    .into_iter()
                    .filter(|name| seen.sides.contains_key(name))
                    .collect(),
            ),
            (None, None) => return Err(Refused::not_found("その消去はない")),
        };
        if names.is_empty() {
            return before.ok_or_else(Refused::internal);
        }
        let unread = |name: &str| seen.sides.get(name).is_some_and(Option::is_none);
        let mut needs = vec![];
        if names.contains(&ACZ) {
            if unread(ACZ) {
                return Err(Refused::blocked(
                    "ACZのデータを、終わりまで読めない。まだ何も消していない",
                ));
            }
            needs.extend(seen.unreachable.then_some(UNREACHABLE));
        }
        let outside = UNREAD
            .iter()
            .filter(|(name, _)| names.contains(name) && unread(name));
        needs.extend(outside.map(|(_, word)| *word));
        needs.retain(|word| !ask.accept.contains(*word));
        if !needs.is_empty() {
            let say = "消し切れない所がある。見直すか、残ることを承知して、ほかを先に消す";
            return Err(Refused::needs(&needs, say));
        }
        if !self.erasures.begin(ask.op) {
            return Err(Refused::blocked("ほかの消去が進んでいる。終わってから行う"));
        }
        // ここから先は、どう終わっても、次を始められるようにする
        let running = Running(self.clone());
        if before.is_none() {
            let shown = |name: &&'static str| {
                let spots = seen.sides.get(name).and_then(Option::as_ref);
                (
                    *name,
                    spots.map(|spots| spots.iter().map(|one| one.count).sum()),
                )
            };
            let sides: Vec<_> = names.iter().map(shown).collect();
            self.save(|writer| {
                let begun = writer.begin_everywhere(ask.op, &reason, &sides);
                begun.map_err(TurnError::from)
            })?;
        }
        let told = row(ask.op)?.ok_or_else(Refused::internal)?;
        let job = Job {
            op: ask.op,
            word: ask.word,
            seen,
            reason,
            accept_unreachable: ask.accept.contains(UNREACHABLE),
            attachments: ask.attachments,
            before: before.unwrap_or_else(|| told.clone()),
            resumed,
        };
        let work = move || {
            let running = running;
            job.run(&running.0, &names);
        };
        let made = std::thread::Builder::new()
            .name("acz-erase".into())
            .spawn(work);
        made.map_err(|_| Refused::internal())?;
        Ok(told)
    }

    /// 終わらない消去を閉じる。残っているかもしれないと知った利用者だけが呼ぶ。消している間は断る
    pub(in crate::desk) fn close_erasure(&self, op: Ulid) -> Result<Everywhere, Refused> {
        let row = || {
            let row = self.read(|reader| reader.everywhere_of(op))?;
            row.ok_or_else(|| Refused::not_found("その消去はない"))
        };
        // 書き終えるまで、続きを始めさせない
        let now = locked(&self.erasures.now);
        if now.is_some_and(|(running, _)| running == op) {
            return Err(Refused::blocked("消している間は、閉じられない"));
        }
        let before = row()?;
        self.save(|writer| writer.close_everywhere(&before).map_err(TurnError::from))?;
        drop(now);
        self.changes.tell(Change::Erasures);
        row()
    }

    /// 終わっていない消去を、利用者に知らせる。同じ様子のうちは、一度だけ
    pub(in crate::desk) fn tell_unfinished_erasures(&self) {
        let all = self.read(Reader::everywhere).unwrap_or_default();
        for one in &all {
            let open = |one: &&ErasingSide| !one.is_done() && !one.is_closed();
            let left: Vec<_> = one.products.iter().filter(open).collect();
            let Some(at) = left.iter().map(|one| &one.updated_at).max() else {
                continue;
            };
            let names: Vec<_> = left
                .iter()
                .map(|one| json!({ "product": one.product, "state": one.state }))
                .collect();
            let notice = Notice {
                kind: "erasure_unfinished".into(),
                thread: None,
                body: json!({ "op": one.op, "products": names }),
                once: Some(format!("erasure_unfinished:{}:{at}", one.op)),
            };
            // 知らせを残せなくても、様子は一覧に残っている
            if matches!(self.save(|writer| writer.tell_user(&notice)), Ok(true)) {
                self.changes.tell(Change::Notices);
            }
        }
    }
}

/// 消す順
const ORDER: [&str; 3] = ["wmh", "kbp", ACZ];

/// 「届かない所」のうち、製品が、今あるものだけを挙げる種類
const PRESENT: [&str; 2] = ["unusable_backup", "broken"];

/// 消している印。落とすと、次を始められる。
struct Running(Arc<Desk>);

impl Drop for Running {
    fn drop(&mut self) {
        *locked(&self.0.erasures.now) = None;
        self.0.changes.tell(Change::Erasures);
    }
}

struct Job {
    op: Ulid,
    word: Word,
    seen: Seen,
    reason: String,
    accept_unreachable: bool,
    attachments: Vec<Ulid>,
    /// 始める前の様子
    before: Everywhere,
    resumed: bool,
}

impl Job {
    fn run(&self, desk: &Desk, names: &[&'static str]) {
        let mut done = vec![];
        for name in names {
            *locked(&desk.erasures.now) = Some((self.op, name));
            desk.changes.tell(Change::Erasures);
            let mut shown = self.shown_before(name);
            let end = match Product::named(name) {
                Some(product) => self.outside(desk, product, &mut shown),
                None => self.own(desk, &mut shown),
            };
            // 保存できないのは、サーバーが終わるとき。様子は `unknown` か、呼ぶ前のまま残る
            let Ok(End(state, mut result)) = end else {
                return;
            };
            self.keep_shown(&mut result, &shown);
            if self.note(desk, name, state, Some(&result)).is_err() {
                return;
            }
            if state == SideState::Done {
                done.push((*name, result));
            }
        }
        for (name, result) in done {
            self.look_after(desk, name, result);
        }
        desk.tell_unfinished_erasures();
    }

    fn note(
        &self,
        desk: &Desk,
        name: &str,
        state: SideState,
        result: Option<&Value>,
    ) -> Result<(), Refused> {
        desk.save(|writer| {
            let noted = writer.note_side(self.op, name, state, result);
            noted.map_err(TurnError::from)
        })?;
        desk.changes.tell(Change::Erasures);
        Ok(())
    }

    /// これまでに示した、消去が届かない所
    fn shown_before(&self, name: &str) -> Vec<Value> {
        let mut all = self.before.products.iter();
        let one = all.find(|one| one.product == name);
        let outside = one.and_then(|one| one.result.as_ref()?["outside"].as_array());
        outside.cloned().unwrap_or_default()
    }

    /// 前に示した所を、`result` に残す。続きの返事が、もう探せない所を落とすことがあるため。今の返事にないものは
    /// `earlier` とする。今あるものだけを挙げる種類は、製品が答えたときだけ外す
    fn keep_shown(&self, result: &mut Value, shown: &[Value]) {
        let answered = result["outside"].is_array();
        let mut all = result["outside"].as_array().cloned().unwrap_or_default();
        for one in shown {
            let same = |now: &Value| (&now["kind"], &now["place"]) == (&one["kind"], &one["place"]);
            let is_gone = answered
                && one["kind"]
                    .as_str()
                    .is_some_and(|kind| PRESENT.contains(&kind));
            if is_gone || all.iter().any(same) {
                continue;
            }
            let mut one = one.clone();
            one["earlier"] = json!(true);
            all.push(one);
        }
        if answered || !all.is_empty() {
            result["outside"] = json!(all);
        }
    }

    /// 呼ぶ前に、行われたか分からないと書く。返事が届かなくても、直前に見た、届かない所が残るように
    fn about_to_call(
        &self,
        desk: &Desk,
        name: &str,
        now: &Told,
        shown: &mut Vec<Value>,
    ) -> Result<(), Refused> {
        let mut result = json!({ "outside": now.outside });
        self.keep_shown(&mut result, shown);
        *shown = result["outside"].as_array().cloned().unwrap_or_default();
        self.note(desk, name, SideState::Unknown, Some(&result))
    }

    /// 行われたか分からないまま、残っていた製品か
    fn was_unknown(&self, name: &str) -> bool {
        let mut all = self.before.products.iter();
        all.any(|one| one.product == name && one.state == SideState::Unknown.name())
    }

    /// 呼べなかったとき。前に呼んで分からなかったものを、「まだ呼んでいない」とは言わない
    fn not_called(&self, name: &str) -> SideState {
        match self.was_unknown(name) {
            true => SideState::Unknown,
            false => SideState::Waiting,
        }
    }

    /// 終わった。初めに見せた件数があるのに、続きで何も見つからなければ、消えたのか、文字列が違うのかは分からない
    fn ended(&self, name: &str, told: &Told) -> End {
        let mut result = json!(told);
        let mut all = self.before.products.iter();
        let shown = all
            .find(|one| one.product == name)
            .and_then(|one| one.shown);
        if self.resumed && told.found.is_empty() && shown.is_none_or(|shown| shown > 0) {
            result["unsure"] = json!(true);
        }
        let state = match told.pending {
            true => SideState::Pending,
            false => SideState::Done,
        };
        End(state, result)
    }

    /// `before` は、これまでに示した、届かない所。直前に見た分を足す
    fn outside(
        &self,
        desk: &Desk,
        product: Product,
        before: &mut Vec<Value>,
    ) -> Result<End, Refused> {
        let name = product.name();
        let not_called = |say: &str| Ok(why(self.not_called(name), say));
        let Some(Some(shown)) = self.seen.sides.get(name) else {
            return not_called("見られなかったので、まだ消していない");
        };
        let now = match desk.look_in(product, &self.word)? {
            Reach::Read(now) => now,
            Reach::Unavailable(say) => return not_called(&say),
            Reach::Unlinked => return not_called("つないでいない"),
        };
        if !fits(&now.found, shown, self.seen.short) {
            return Ok(End(
                SideState::Changed,
                json!({ "why": GROWN, "count": now.count }),
            ));
        }
        self.about_to_call(desk, name, &now, before)?;
        let count = now.count.to_string();
        let more = ["--reason", &self.reason, "--count", &count];
        let failed = match desk.redact_in(product, &self.word, &more, Some(self.op))? {
            Ok(Reach::Read(told)) => return Ok(self.ended(name, &told)),
            Ok(_) => return not_called("つないでいない"),
            Err(failed) => failed,
        };
        let say = failed.why();
        Ok(match &failed {
            Failed::NotCalled(_) | Failed::NoData(_) => why(self.not_called(name), say),
            Failed::Unknown(_) | Failed::OtherVersion(_) => why(SideState::Unknown, say),
            Failed::Refused { code, .. } => match code.as_str() {
                "blocked" => End(SideState::Changed, json!({ "why": say })),
                "busy" | "unavailable" => why(self.not_called(name), say),
                "internal" => why(SideState::Unknown, say),
                // 前の呼び出しで消し終えていて、その後にまた書かれた
                "op_mismatch" if self.was_unknown(name) => {
                    End(SideState::Done, json!({ "why": say, "again": now.count }))
                }
                "not_permitted" if product == Product::Wmh => {
                    let who = "WMHで消せるのは、管理者と、その文章を書いた人だけ";
                    why(SideState::Refused, &format!("{say}（{who}）"))
                }
                _ => why(SideState::Refused, say),
            },
        })
    }

    fn own(&self, desk: &Desk, before: &mut Vec<Value>) -> Result<End, Refused> {
        let secrets = self.word.secrets().map_err(Refused::invalid)?;
        let Some(Some(shown)) = self.seen.sides.get(ACZ) else {
            return Ok(why(
                self.not_called(ACZ),
                "見られなかったので、まだ消していない",
            ));
        };
        let now = match desk.look_here(&secrets)?.0 {
            Reach::Read(now) => now,
            Reach::Unavailable(say) => return Ok(why(self.not_called(ACZ), &say)),
            Reach::Unlinked => return Err(Refused::internal()),
        };
        if !fits(&now.found, shown, self.seen.short) {
            return Ok(End(
                SideState::Changed,
                json!({ "why": GROWN, "count": now.count }),
            ));
        }
        self.about_to_call(desk, ACZ, &now, before)?;
        let by = desk.read_apart(|reader| reader.user_actor())?;
        let erase = |continues| -> Result<cli::Reply, Refused> {
            let wish = Wish {
                op: self.op,
                secrets: self.word.secrets().map_err(Refused::invalid)?,
                reason: Some(self.reason.clone()),
                by: by.clone(),
                continues,
                accept_unreachable: self.accept_unreachable,
                shown: Some(now.count),
                attachments: self.attachments.clone(),
            };
            let reply = desk.talks.ask(|runner| {
                let stopped = false;
                let mut eraser = ByRunner { runner, stopped };
                let reply = cli::erase_own(wish, &mut eraser);
                (!eraser.stopped).then_some(reply)
            });
            reply.flatten().ok_or_else(Refused::unavailable)
        };
        // 途中で止まったままの消去
        let stopped = pending_erasures(&desk.here.data).map_err(TurnError::from)?;
        let stopped = stopped.into_iter().filter(|one| one.waits_for.is_empty());
        let stopped: Vec<Ulid> = stopped.filter_map(|one| one.op?.parse().ok()).collect();
        let is_stopped = stopped.contains(&self.op);
        // ほかの消去が止まっていれば、その続きとして終える。文字列が違うと断られたら、別の消去として行う
        let other = stopped.into_iter().find(|_| !is_stopped);
        let reply = match erase(other)? {
            cli::Reply::Refused { code, .. } if other.is_some() && code == "blocked" => {
                erase(None)?
            }
            reply => reply,
        };
        Ok(match reply {
            cli::Reply::Done { data, warnings } => {
                let linked = |name: &str| desk.is_connected(name);
                let told = told(&data, &json!(warnings), &secrets, &linked);
                self.ended(ACZ, &told.ok_or_else(Refused::internal)?)
            }
            cli::Reply::Refused {
                code,
                message,
                look_first,
                ..
            } => {
                let say = secrets.masked(&message);
                match code.as_str() {
                    "blocked" if look_first => End(SideState::Changed, json!({ "why": GROWN })),
                    "busy" | "unavailable" => why(self.not_called(ACZ), &say),
                    "op_mismatch" if self.was_unknown(ACZ) && !is_stopped => {
                        End(SideState::Done, json!({ "why": say, "again": now.count }))
                    }
                    "internal" => why(SideState::Unknown, &say),
                    // 端末の指定を勧める文なので、画面での続け方に替える
                    "op_mismatch" => why(SideState::Refused, NOT_THE_SAME),
                    _ => why(SideState::Refused, &say),
                }
            }
        })
    }

    /// 消している間に、また書かれていないかを、終わりに見る。ACZは、消した後に全ファイルを確かめている
    fn look_after(&self, desk: &Desk, name: &str, mut result: Value) {
        let Some(product) = Product::named(name) else {
            return;
        };
        match desk.look_in(product, &self.word) {
            Ok(Reach::Read(now)) if now.count == 0 && !now.pending => return,
            Ok(Reach::Read(now)) => result["again"] = json!(now.count),
            _ => result["unchecked"] = json!(true),
        }
        let _ = self.note(desk, name, SideState::Done, Some(&result));
    }
}
