//! 見せた文字列を、WMH、KBP、ACZの順に消す。
//!
//! 1. 製品ごとの様子を保存してから呼ぶ。途中で落ちても、済んだものと残りが分かる。文字列は残さないので、自動では続けない。
//! 2. 製品ごとに、消す直前にもう一度見る。見せた所のほかにあれば、消さない。短い文字列では、減っていても消さない。
//! 3. 初めにあったものが続きで見つからなければ、まだ呼んでいない製品は、呼ばない。製品は、違う文字列にも「0件で終わった」と答え、
//!    その操作IDを使い終えるので、正しい文字列で続けても、もう消せなくなる。返事が届かなかった製品は呼ぶ。済んでいれば、最初の結果が
//!    返るので、消えたと分かる。
//! 4. 元のあるWMHを先に、写しのあるACZを後に消す。残っている元から、また写されないように。

use std::collections::{BTreeMap, BTreeSet};

use acz_store::{ErasingSide, Everywhere, SideState, Ulid, Wish};
use serde_json::{Value, json};

use super::{ACZ, Home, Looked, Reach, Spot, Told, look_here, look_in, redact_in, told};
use crate::peers::{Failed, Product};
use crate::redact::{Reply, Word};

/// 承知できること。製品ごとの「見られない」と、使えない控えに残ること
pub const UNREAD: [(&str, &str); 2] = [("wmh", "wmh_unread"), ("kbp", "kbp_unread")];
pub const UNREACHABLE: &str = "accept_unreachable";

/// 見せたもの。文字列は入らない。
#[derive(Debug, Clone)]
pub struct Shown {
    pub short: bool,
    pub unreachable: bool,
    /// 文章ではない添付に、文字列が入っている。件数には入らない
    pub attached: bool,
    /// つないだ製品の、見つけた所。見られなければ `None`
    pub sides: BTreeMap<&'static str, Option<Vec<Spot>>>,
}

impl From<&Looked> for Shown {
    fn from(looked: &Looked) -> Self {
        let side = |(name, one): &(&'static str, Reach<Told>)| match one {
            Reach::Read(told) => Some((*name, Some(told.found.clone()))),
            Reach::Unavailable(_) => Some((*name, None)),
            Reach::Unlinked => None,
        };
        Self {
            short: looked.short,
            unreachable: looked.unreachable,
            attached: is_attached(looked),
            sides: looked.sides.iter().filter_map(side).collect(),
        }
    }
}

impl Shown {
    fn is_unread(&self, name: &str) -> bool {
        self.sides.get(name).is_some_and(Option::is_none)
    }

    /// ACZを消すのに、ACZの中を読めていない。
    pub fn is_blind(&self, names: &[&str]) -> bool {
        names.contains(&ACZ) && self.is_unread(ACZ)
    }

    /// `names` で消すのに、まだ承知していないこと。
    pub fn needs(&self, names: &[&str], accept: &BTreeSet<String>) -> Vec<&'static str> {
        let mut needs = vec![];
        if names.contains(&ACZ) {
            needs.extend(self.unreachable.then_some(UNREACHABLE));
        }
        let outside = UNREAD
            .iter()
            .filter(|(name, _)| names.contains(name) && self.is_unread(name));
        needs.extend(outside.map(|(_, word)| *word));
        needs.retain(|word| !accept.contains(*word));
        needs
    }

    /// 読めなければ `None`
    fn count(&self, name: &str) -> Option<u64> {
        let spots = self.sides.get(name)?.as_ref()?;
        Some(spots.iter().map(|one| one.count).sum())
    }

    /// 続きで、見つかったと言えるかを決める数。添付も、ACZの分に数える
    fn seen(&self, name: &str) -> Option<u64> {
        Some(with_attached(name, self.count(name)?, self.attached))
    }

    /// 見せた件数。消す順。
    pub fn counts(&self, names: &[&'static str]) -> Vec<(&'static str, Option<u64>)> {
        names.iter().map(|name| (*name, self.count(name))).collect()
    }
}

fn is_attached(looked: &Looked) -> bool {
    looked.attachments.iter().any(|one| one.found)
}

fn with_attached(name: &str, count: u64, attached: bool) -> u64 {
    count + u64::from(attached && name == ACZ)
}

/// 続きの見直しで、初めにあったか、初めに見られなかったものが、見つからない。消えたのか、文字列が違うのかは、分からない
fn is_gone(before: &ErasingSide, seen: Option<u64>) -> bool {
    !before.is_done() && seen == Some(0) && before.shown != Some(0)
}

fn is_in(before: &ErasingSide, state: SideState) -> bool {
    before.state == state.name()
}

/// この操作IDを、何も見つからないまま使ってしまった。正しい文字列でも、もう消せない
pub(super) fn is_used_up(before: &ErasingSide) -> bool {
    let unsure = |result: &Value| result["unsure"] == true;
    is_in(before, SideState::Unknown) && before.result.as_ref().is_some_and(unsure)
}

/// 呼ばない。`pending` は、今の返事で、終わりまで探せていないか。`called` は、呼んだかもしれないか。どちらでもないのに見つから
/// なければ、呼ぶと操作IDを使ってしまう。前に答えた製品は、同じ文字列かを製品が確かめるので、呼ぶ
fn is_skipped(before: &ErasingSide, seen: Option<u64>, pending: bool, called: bool) -> bool {
    let answered = is_in(before, SideState::Pending);
    is_used_up(before) || is_gone(before, seen) && !answered && !pending && !called
}

/// ACZが途中で止まったか、確定していれば、呼んで確かめる。自分のDBで分かるので、様子には頼らない
fn has_begun<H: Home>(home: &H, op: Ulid) -> Result<bool, H::Stop> {
    Ok(home.stopped()?.contains(&op) || home.has_redacted(op)?)
}

/// 続けても呼ばない製品。消す順。
pub fn skipped<H: Home>(
    home: &H,
    op: Ulid,
    before: &Everywhere,
    looked: &Looked,
) -> Result<Vec<&'static str>, H::Stop> {
    let mut all = vec![];
    for (name, side) in &looked.sides {
        let mut sides = before.products.iter();
        let (Some(before), Reach::Read(told)) = (sides.find(|one| one.product == *name), side)
        else {
            continue;
        };
        let seen = with_attached(name, told.count, is_attached(looked));
        let called = match *name {
            ACZ => has_begun(home, op)?,
            _ => is_in(before, SideState::Unknown),
        };
        if is_skipped(before, Some(seen), told.pending, called) {
            all.push(*name);
        }
    }
    Ok(all)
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

fn grown(now: &Told) -> End {
    let result = json!({ "why": GROWN, "count": now.count });
    End(SideState::Changed, result)
}

fn why(state: SideState, why: &str) -> End {
    End(state, json!({ "why": why }))
}

const NOT_THE_SAME: &str = "前に止まった消去と、同じ文字列かを確かめられないので、ACZでは何も消していない。続けるなら、文字列をもう一度見て、新しい消去として始める";
/// 相手は、前の呼び出しで消し終えた後にまた書かれたのか、この操作IDが違う文字列で使われたのかを、言わない
const USED: &str = "この操作IDは、もう使われている。前に消した後でまた書かれたのか、違う文字列で消したのかは、分からない。今あるものは消していないので、新しい消去として始める";
/// 消えたか、違うか、分からない
const GONE: &str = "初めにあったか、見られなかったものが、この文字列では見つからない。違う文字列かもしれないので、呼んでいない";
/// 呼んだが、答えにも何もなかったか、もうそうなっている
const USED_UP: &str = "初めにあったか、見られなかったものが、見つからなかった。違う文字列で、この操作IDを使ってしまったかもしれない。この操作では、もう消せない。残っているかもしれないなら、新しい消去として始める";
/// 見てから消すまでの間に、ほかの係が写しを消すと、件数が合わずに断られる。減っただけなら、数え直して、この回数まで消す。
/// 短い文字列では、減っていれば [`fits`] で止まり、選び直してもらう
const TRIES: usize = 3;
const GROWN: &str = "見せた時と、ある所か件数が違うので、まだ消していない。もう一度見て決める";

/// 消す順
pub const ORDER: [&str; 3] = ["wmh", "kbp", ACZ];

/// 「届かない所」のうち、製品が、今あるものだけを挙げる種類
const PRESENT: [&str; 2] = ["unusable_backup", "broken"];

/// 一回の仕事。
pub struct Job {
    pub op: Ulid,
    pub word: Word,
    pub seen: Shown,
    pub reason: String,
    pub accept_unreachable: bool,
    pub attachments: Vec<Ulid>,
    /// 始める前の様子
    pub before: Everywhere,
    pub resumed: bool,
}

impl Job {
    /// `names` を、並んだ順に消す。様子を残せずに止まったら偽。
    pub fn run<H: Home>(&self, home: &H, names: &[&'static str]) -> bool {
        let mut done = vec![];
        for name in names {
            home.now(self.op, name);
            let mut shown = self.shown_before(name);
            let end = match Product::named(name) {
                Some(product) => self.outside(home, product, &mut shown),
                None => self.own(home, &mut shown),
            };
            // 保存できないのは、サーバーが終わるとき。様子は `unknown` か、呼ぶ前のまま残る
            let Ok(End(state, mut result)) = end else {
                return false;
            };
            self.keep_shown(&mut result, &shown);
            if home.note(self.op, name, state, Some(&result)).is_err() {
                return false;
            }
            if state == SideState::Done {
                done.push((*name, result));
            }
        }
        for (name, result) in done {
            self.look_after(home, name, result);
        }
        true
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
    fn about_to_call<H: Home>(
        &self,
        home: &H,
        name: &str,
        now: &Told,
        shown: &mut Vec<Value>,
    ) -> Result<(), H::Stop> {
        let mut result = json!({ "outside": now.outside });
        self.keep_shown(&mut result, shown);
        *shown = result["outside"].as_array().cloned().unwrap_or_default();
        home.note(self.op, name, SideState::Unknown, Some(&result))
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

    fn side_before(&self, name: &str) -> Option<&ErasingSide> {
        let mut all = self.before.products.iter().filter(|_| self.resumed);
        all.find(|one| one.product == name)
    }

    /// 続きで見つからないので、呼ばない。同じ回で前の製品を消して減ったものは、見直したときにはあったので、呼ぶ。`now` は、直前に
    /// 見たもの
    fn skip(&self, name: &str, now: &Told, called: bool) -> Option<End> {
        let before = self.side_before(name)?;
        let skipped = is_skipped(before, self.seen.seen(name), now.pending, called);
        skipped.then(|| match is_used_up(before) {
            true => End(
                SideState::Unknown,
                json!({ "why": USED_UP, "unsure": true }),
            ),
            // 呼んだかもしれないものは、ここには来ない
            false => End(SideState::Waiting, json!({ "why": GONE, "unsure": true })),
        })
    }

    /// 答えがあった。続きで見つからず、答えにも何もなければ、消えたのか、文字列が違うのかは分からないので、終わったことにしない
    fn ended(&self, name: &str, told: &Told) -> End {
        let mut result = json!(told);
        let before = self.side_before(name);
        let gone = before.filter(|one| is_gone(one, self.seen.seen(name)));
        let state = match gone.filter(|_| told.found.is_empty()) {
            Some(before) => {
                result["unsure"] = json!(true);
                match is_in(before, SideState::Pending) {
                    true => SideState::Pending,
                    false => {
                        result["why"] = json!(USED_UP);
                        SideState::Unknown
                    }
                }
            }
            None if told.pending => SideState::Pending,
            None => SideState::Done,
        };
        End(state, result)
    }

    /// `before` は、これまでに示した、届かない所。直前に見た分を足す
    fn outside<H: Home>(
        &self,
        home: &H,
        product: Product,
        before: &mut Vec<Value>,
    ) -> Result<End, H::Stop> {
        let name = product.name();
        let not_called = |say: &str| Ok(why(self.not_called(name), say));
        let Some(Some(shown)) = self.seen.sides.get(name) else {
            return not_called("見られなかったので、まだ消していない");
        };
        let called = self.was_unknown(name);
        let mut tries = 0;
        let failed = loop {
            let now = match look_in(home, product, &self.word)? {
                Reach::Read(now) => now,
                Reach::Unavailable(say) => return not_called(&say),
                Reach::Unlinked => return not_called("つないでいない"),
            };
            if let Some(end) = self.skip(name, &now, called) {
                return Ok(end);
            }
            if !fits(&now.found, shown, self.seen.short) {
                return Ok(grown(&now));
            }
            self.about_to_call(home, name, &now, before)?;
            let count = now.count.to_string();
            let more = ["--reason", &self.reason, "--count", &count];
            let failed = match redact_in(home, product, &self.word, &more, Some(self.op))? {
                Ok(Reach::Read(told)) => return Ok(self.ended(name, &told)),
                Ok(_) => return not_called("つないでいない"),
                Err(failed) => failed,
            };
            tries += 1;
            let miscounted = matches!(&failed, Failed::Refused { code, .. } if code == "blocked");
            if !(miscounted && tries < TRIES) {
                break failed;
            }
            // 件数のほかのわけなら、数え直しても同じ
            match look_in(home, product, &self.word)? {
                Reach::Read(again) if again.count != now.count => {}
                _ => break failed,
            }
        };
        let say = failed.why();
        Ok(match &failed {
            Failed::NotCalled(_) | Failed::NoData(_) => why(self.not_called(name), say),
            Failed::Unknown(_) | Failed::OtherVersion(_) => why(SideState::Unknown, say),
            Failed::Refused { code, .. } => match code.as_str() {
                "blocked" => End(SideState::Changed, json!({ "why": say })),
                "busy" | "unavailable" => why(self.not_called(name), say),
                "internal" => why(SideState::Unknown, say),
                "op_mismatch" => why(SideState::Refused, USED),
                "not_permitted" if product == Product::Wmh => {
                    let who = "WMHで消せるのは、管理者と、その文章を書いた人だけ";
                    why(SideState::Refused, &format!("{say}（{who}）"))
                }
                _ => why(SideState::Refused, say),
            },
        })
    }

    fn own<H: Home>(&self, home: &H, before: &mut Vec<Value>) -> Result<End, H::Stop> {
        let secrets = self.word.secrets().map_err(H::wrong)?;
        let Some(Some(shown)) = self.seen.sides.get(ACZ) else {
            return Ok(why(
                self.not_called(ACZ),
                "見られなかったので、まだ消していない",
            ));
        };
        // 途中で止まったままの消去。この操作のものなら、ACZが、残した位置から同じ文字列かを確かめる
        let stopped = home.stopped()?;
        let is_stopped = stopped.contains(&self.op);
        let called = has_begun(home, self.op)?;
        let by = home.user(ACZ)?;
        // ほかの消去が止まっていれば、その続きとして終える。文字列が違うと断られたら、別の消去として行う
        let other = stopped.into_iter().find(|_| !is_stopped);
        let mut tries = 0;
        let reply = loop {
            let now = match look_here(home, &secrets)?.0 {
                Reach::Read(now) => now,
                Reach::Unavailable(say) => return Ok(why(self.not_called(ACZ), &say)),
                Reach::Unlinked => return Err(H::broken()),
            };
            if let Some(end) = self.skip(ACZ, &now, called) {
                return Ok(end);
            }
            if !fits(&now.found, shown, self.seen.short) {
                return Ok(grown(&now));
            }
            self.about_to_call(home, ACZ, &now, before)?;
            let erase = |continues| {
                home.erase(Wish {
                    op: self.op,
                    secrets: self.word.secrets().map_err(H::wrong)?,
                    reason: Some(self.reason.clone()),
                    by: by.clone(),
                    continues,
                    accept_unreachable: self.accept_unreachable,
                    shown: Some(now.count),
                    attachments: self.attachments.clone(),
                })
            };
            let reply = match erase(other)? {
                Reply::Refused { code, .. } if other.is_some() && code == "blocked" => erase(None)?,
                reply => reply,
            };
            tries += 1;
            let miscounted = matches!(
                &reply,
                Reply::Refused {
                    look_first: true,
                    ..
                }
            );
            if !(miscounted && tries < TRIES) {
                break reply;
            }
        };
        Ok(match reply {
            Reply::Done { data, warnings } => {
                let linked = |name: &str| home.is_linked(name);
                let told = told(&data, &json!(warnings), &secrets, &linked);
                self.ended(ACZ, &told.ok_or_else(H::broken)?)
            }
            Reply::Refused {
                code,
                message,
                look_first,
                ..
            } => {
                let say = secrets.masked(&message);
                match code.as_str() {
                    "blocked" if look_first => End(SideState::Changed, json!({ "why": GROWN })),
                    "busy" | "unavailable" => why(self.not_called(ACZ), &say),
                    "op_mismatch" if !is_stopped => why(SideState::Refused, USED),
                    "internal" => why(SideState::Unknown, &say),
                    // 端末の指定を勧める文なので、画面での続け方に替える
                    "op_mismatch" => why(SideState::Refused, NOT_THE_SAME),
                    _ => why(SideState::Refused, &say),
                }
            }
        })
    }

    /// 消している間に、また書かれていないかを、終わりに見る。ACZは、消した後に全ファイルを確かめている
    fn look_after<H: Home>(&self, home: &H, name: &str, mut result: Value) {
        let Some(product) = Product::named(name) else {
            return;
        };
        match look_in(home, product, &self.word) {
            Ok(Reach::Read(now)) if now.count == 0 && !now.pending => return,
            Ok(Reach::Read(now)) => result["again"] = json!(now.count),
            _ => result["unchecked"] = json!(true),
        }
        let _ = home.note(self.op, name, SideState::Done, Some(&result));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 文章がもうなくても、文字列の入った添付が残っていれば、ACZは見つかっている。残すと、選んだ添付が消えない
    #[test]
    fn an_attachment_that_holds_the_word_counts_as_found() {
        let side = |product: &str| ErasingSide {
            product: product.into(),
            state: SideState::Waiting.name().into(),
            shown: Some(3),
            result: None,
            updated_at: String::new(),
        };
        for (name, attached, skipped) in
            [(ACZ, true, false), (ACZ, false, true), ("wmh", true, true)]
        {
            let seen = Some(with_attached(name, 0, attached));
            let told = is_skipped(&side(name), seen, false, false);
            assert_eq!(told, skipped, "{name} {attached}");
        }
    }
}
