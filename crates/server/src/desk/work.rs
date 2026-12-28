//! WMHの仕事の一覧、任せた権利、公開範囲を変える前に見るもの（docs/DETAIL.md 12章「仕事」「任せる範囲」）。
//!
//! どれも、利用者として読む。取得できないときと、全部を読み切れないときを、「ない」と返さない。

use std::collections::{BTreeMap, BTreeSet};

use acz_store::{AiValue, Object};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::http::Refused;
use super::outside::{Pointed, Reach};
use super::peers::Product;
use super::{Desk, PROVIDERS};

/// 続けて読むページの上限。
const PAGES: usize = 100;
/// `show` に一度に渡せる参照の数。
const AT_ONCE: usize = 50;

/// 緩むと見せたもの。`try` が返し、画面が、そのまま判断と一緒に返す。
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Loosened {
    /// 緩む対象の参照と、新しく送れるようになる先
    items: BTreeMap<String, BTreeSet<String>>,
    /// 参照を示せないものの数
    hidden: u64,
}

impl Loosened {
    /// 見せた分（`seen`）より、多くのものか、多くの相手に開く
    pub fn exceeds(&self, seen: &Self) -> bool {
        let more = |(reference, opens): (&String, &BTreeSet<String>)| {
            let shown = seen.items.get(reference);
            shown.is_none_or(|shown| !opens.is_subset(shown))
        };
        self.hidden > seen.hidden || self.items.iter().any(more)
    }
}

/// 送ると、変わるもの。
#[derive(Debug, Serialize)]
pub struct Preview {
    /// 送っても断られるなら、その記号とわけ
    pub refused: Option<Value>,
    /// 変わる対象。題、今の値、新しく送れるようになるプロバイダ（`opens`）
    pub items: Vec<Value>,
    /// 一緒に変わるが、参照を示せないものの数
    pub hidden: u64,
    /// 何かが緩む
    pub loosens: bool,
    /// 緩める判断と一緒に、そのまま返してもらうもの
    pub seen: Loosened,
    /// 任せるとき、この対象について、その相手にもう任せてあるもの
    pub given: Vec<Value>,
}

/// `grant` が、`reference` の対象のものか。版は見ない
pub fn is_of(grant: &Value, reference: &str) -> bool {
    let target = grant["target"].as_str();
    target.is_some_and(|target| Object::of(target).base == Object::of(reference).base)
}

/// 外に出してよい広さ
fn width(external: &Value) -> u8 {
    match external.as_str() {
        Some("public") => 2,
        Some("limited") => 1,
        _ => 0,
    }
}

/// 新しく送れるようになる先。これから増えるプロバイダは `other`、外へは `external`
fn opens(now: &Value, new: &Value) -> Vec<&'static str> {
    let value = |of: &Value| of["ai"].to_string().parse::<AiValue>().ok();
    let mut all = vec![];
    if let Some(new) = value(new) {
        // 今の値を読めなければ、どれも緩むとみなす
        let now = value(now);
        let closed = |to: &str| now.as_ref().is_none_or(|now| !now.allows(to));
        let named = PROVIDERS.into_iter();
        all.extend(named.filter(|to| closed(to) && new.allows(to)));
        if closed("other") && new.allows("other") {
            all.push("other");
        }
    }
    if width(&new["external"]) > width(&now["external"]) {
        all.push("external");
    }
    all
}

impl Desk {
    fn odd<T>() -> Reach<T> {
        Reach::Unavailable("WMHの返事を読めない".into())
    }

    /// 種類ごとの一覧。`words` は、絞り込みと続きの位置
    pub(super) fn listed(&self, kind: &str, words: &[&str]) -> Result<Reach<Value>, Refused> {
        let words = [&["list", kind, "--show-restricted"], words].concat();
        Ok(self.as_human(Product::Wmh, &words)?.then(|reply| {
            let Some(reply) = reply else {
                return Self::odd();
            };
            match (
                reply.data["items"].as_array(),
                reply.more["limited"].as_u64(),
            ) {
                (Some(items), Some(limited)) => Reach::Read(json!({
                    "items": items, "limited": limited, "next": reply.more["next"],
                })),
                _ => Self::odd(),
            }
        }))
    }

    /// 参照の題と状態。WMHが一度に受けるのは50件まで。一つでも読めなければ、全部を読めないとする
    pub(super) fn names(&self, refs: &[String]) -> Result<Reach<Vec<Value>>, Refused> {
        let mut all = vec![];
        for some in refs.chunks(50) {
            let words = ["resolve"].into_iter();
            let words: Vec<&str> = words.chain(some.iter().map(String::as_str)).collect();
            let reply = match self.as_human(Product::Wmh, &words)? {
                Reach::Read(Some(reply)) => reply,
                Reach::Read(None) => return Ok(Self::odd()),
                Reach::Unavailable(why) => return Ok(Reach::Unavailable(why)),
                Reach::Unlinked => return Ok(Reach::Unlinked),
            };
            let Some(items) = reply.data["items"].as_array() else {
                return Ok(Self::odd());
            };
            let told = |one: &Value| json!({ "ref": one["ref"], "status": one["status"], "title": one["title"], "state": one["state"] });
            all.extend(items.iter().map(told));
        }
        Ok(Reach::Read(all))
    }

    /// 任せた権利の全部。`to` があれば、その相手の分
    pub(super) fn grants(&self, to: Option<&str>) -> Result<Reach<Vec<Value>>, Refused> {
        let (mut all, mut after): (Vec<Value>, Option<String>) = (vec![], None);
        for _ in 0..PAGES {
            let mut words = vec!["grant", "list", "--limit", Product::Wmh.page()];
            words.extend(to.iter().flat_map(|to| ["--to", to]));
            words.extend(after.iter().flat_map(|after| ["--after", after]));
            let reply = match self.as_human(Product::Wmh, &words)? {
                Reach::Read(Some(reply)) => reply,
                Reach::Read(None) => return Ok(Self::odd()),
                Reach::Unavailable(why) => return Ok(Reach::Unavailable(why)),
                Reach::Unlinked => return Ok(Reach::Unlinked),
            };
            let Some(some) = reply.data["grants"].as_array() else {
                return Ok(Self::odd());
            };
            all.extend(some.iter().cloned());
            match (reply.more["limited"].as_u64(), reply.more["next"].as_str()) {
                (Some(0), _) => return Ok(Reach::Read(all)),
                (Some(_), Some(next)) => after = Some(next.into()),
                _ => return Ok(Self::odd()),
            }
        }
        Ok(Self::odd())
    }

    /// 送る前に、同じ中身で、何が変わるかだけを尋ねる
    pub(super) fn preview(
        &self,
        one: &Pointed,
        command: &str,
        expect: i64,
        input: &Value,
    ) -> Result<Reach<Preview>, Refused> {
        let expect = expect.to_string();
        let mut words: Vec<&str> = command.split(' ').collect();
        words.extend([one.text.as_str(), "--expect", &expect, "--dry-run"]);
        let mut shown = Preview {
            refused: None,
            items: vec![],
            hidden: 0,
            loosens: false,
            seen: Loosened::default(),
            given: vec![],
        };
        let reply = match self.rehearsed(one.product, &words, input)? {
            Reach::Read(Ok(reply)) => reply,
            Reach::Read(Err(refused)) => {
                shown.refused = Some(refused);
                return Ok(Reach::Read(shown));
            }
            Reach::Unavailable(why) => return Ok(Reach::Unavailable(why)),
            Reach::Unlinked => return Ok(Reach::Unlinked),
        };
        let refs = reply.data["items"].as_array().map(|items| {
            let refs = items.iter().map(|one| one["ref"].as_str());
            refs.collect::<Option<Vec<_>>>()
        });
        let (Some(Some(refs)), Some(hidden)) = (refs, reply.more["withheld"].as_u64()) else {
            return Ok(Self::odd());
        };
        shown.hidden = hidden;
        let whole = input["linked"] == true;
        if command == "visibility" && whole && hidden > 0 {
            // 示せないものは、緩むかも分からない。緩むとみなす
            shown.seen.hidden = hidden;
            shown.loosens = true;
        }
        for some in refs.chunks(AT_ONCE) {
            let words = [&["show"], some].concat();
            let items = match self.as_human(one.product, &words)? {
                Reach::Read(Some(reply)) => reply.data["items"].as_array().cloned(),
                Reach::Read(None) => None,
                Reach::Unavailable(why) => return Ok(Reach::Unavailable(why)),
                Reach::Unlinked => return Ok(Reach::Unlinked),
            };
            let Some(items) = items.filter(|items| items.len() == some.len()) else {
                return Ok(Self::odd());
            };
            for (reference, now) in some.iter().zip(items) {
                // 結んだ記録に伝わるのは、厳しくなる分だけ。緩むのは、指した対象と、`linked` と書いたとき
                let own = Object::of(reference).base == Object::of(&one.text).base;
                let opens = match command == "visibility" && (own || whole) {
                    true => opens(&now, input),
                    false => vec![],
                };
                if !opens.is_empty() {
                    let to = opens.iter().map(ToString::to_string).collect();
                    shown.seen.items.insert((*reference).to_owned(), to);
                    shown.loosens = true;
                }
                shown.items.push(json!({
                    "ref": reference, "title": now["title"], "state": now["state"],
                    "ai": now["ai"], "external": now["external"], "opens": opens,
                }));
            }
        }
        if command == "grant give" {
            shown.loosens = true;
            shown.given = match self.grants(input["to"].as_str())? {
                Reach::Read(all) => all
                    .into_iter()
                    .filter(|given| is_of(given, &one.text))
                    .collect(),
                Reach::Unavailable(why) => return Ok(Reach::Unavailable(why)),
                Reach::Unlinked => return Ok(Reach::Unlinked),
            };
        }
        Ok(Reach::Read(shown))
    }
}
