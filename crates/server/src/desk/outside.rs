//! 利用者が画面で見るために、WMHとKBPを読む（docs/DETAIL.md 11章、12章「あなたの番」）。
//!
//! - **届かなかったことと、ないことを、混ぜない。** 読めたとき（[`Reach::Read`]）だけ、「ない」と言える。
//! - いつも、利用者の担当と `human` を渡す。渡さないと、相手は、送れないものを省いて「ない」と答える。
//! - 読んだものは、会話の値にも、渡したものの一覧にも、記録にも入れない。

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use acz_rules::ThreadId;
use acz_store::{Object, SystemSource, Ulid};
use serde_json::{Value, json};

use super::Desk;
use super::changes::thread;
use super::http::Refused;
use super::peers::{Call, Failed, Product, Reply, is_for_now};

/// 読む相手
pub(super) const HUMAN: &str = "human";
/// 一回の呼び出しの上限より、短くはしない。上限そのものは、呼ぶ部品が持つ。
const LONG: Duration = Duration::from_secs(3600);
/// 読むページの上限。
const PAGES: usize = 50;
/// 範囲の終わりに書く番号。まだない応答を含んでもよい
const LAST_TURN: u32 = 999_999_999;

/// 読めたか。
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Reach<T> {
    Read(T),
    /// 取得できない。わけ
    Unavailable(String),
    /// つないでいない
    Unlinked,
}

impl<T> Reach<T> {
    pub fn map<U>(self, with: impl FnOnce(T) -> U) -> Reach<U> {
        self.then(|read| Reach::Read(with(read)))
    }

    pub fn then<U>(self, with: impl FnOnce(T) -> Reach<U>) -> Reach<U> {
        match self {
            Self::Read(read) => with(read),
            Self::Unavailable(why) => Reach::Unavailable(why),
            Self::Unlinked => Reach::Unlinked,
        }
    }

    /// `state` と `why`、読めたら `name` に中身。読めなければ `null`。空の並びにはしない
    pub fn told(self, name: &str) -> Value
    where
        T: Into<Value>,
    {
        let (state, why, read) = match self {
            Self::Read(read) => ("read", None, read.into()),
            Self::Unavailable(why) => ("unavailable", Some(why), Value::Null),
            Self::Unlinked => ("unlinked", None, Value::Null),
        };
        json!({ "state": state, "why": why, name: read })
    }
}

/// 製品ごとの、最後に読めた「あなたの番」と、その時刻。メモリにだけ持つ。外せば忘れる
#[derive(Default)]
pub(super) struct Last([Mutex<Option<Value>>; 2]);

impl Last {
    fn keep(&self, product: Product, read: &Reach<Vec<Value>>) {
        let now = match read {
            Reach::Read(items) => Some(json!({ "at": SystemSource.now(), "items": items })),
            Reach::Unlinked => None,
            Reach::Unavailable(_) => return,
        };
        *self.0[product as usize]
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = now;
    }

    /// まだ読めたことがなければ `null`
    pub fn of(&self, product: Product) -> Value {
        let last = self.0[product as usize].lock();
        let last = last.unwrap_or_else(PoisonError::into_inner);
        last.clone().unwrap_or_default()
    }
}

/// 画面が指す対象。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Pointed {
    pub product: Product,
    pub kind: String,
    /// 渡されたままの参照
    pub text: String,
    pub has_version: bool,
}

/// 開ける種類
const KINDS: [(Product, &[&str]); 2] = [
    (
        Product::Wmh,
        &[
            "goal", "question", "task", "report", "run", "artifact", "doc", "project", "actor",
        ],
    ),
    (Product::Kbp, &["proposal", "knowledge", "entry"]),
];

impl Pointed {
    /// これから作るもの。番号は、作った後に決まる
    pub fn unmade(product: Product, kind: &str) -> Self {
        Self {
            product,
            kind: kind.into(),
            text: format!("{}:{kind}", product.name()),
            has_version: false,
        }
    }
}

/// `wmh:task/<ID>` か `kbp:proposal/<ID>@<版>`。箇所と、ほかの製品の参照は受けない。製品に渡す前に、形を確かめる
pub(super) fn pointed(text: &str) -> Result<Pointed, Refused> {
    let read = || {
        let (product, rest) = text.split_once(':')?;
        let (kind, rest) = rest.split_once('/')?;
        let product = Product::named(product)?;
        let (_, kinds) = KINDS.iter().find(|(one, _)| *one == product)?;
        let (id, version) = match rest.split_once('@') {
            Some((id, version)) => (id, Some(version)),
            None => (rest, None),
        };
        let whole = |text: &str| {
            let number = text.parse::<u32>().is_ok_and(|number| number > 0);
            number && !text.starts_with(['0', '+'])
        };
        let right = kinds.contains(&kind)
            && id.parse::<Ulid>().is_ok_and(|read| read.to_string() == id)
            && version.is_none_or(whole);
        right.then(|| Pointed {
            product,
            kind: kind.into(),
            text: text.into(),
            has_version: version.is_some(),
        })
    };
    read().ok_or_else(|| Refused::invalid("その参照は、ここでは開けない"))
}

impl Desk {
    /// 利用者として読む。対象がないと断られたら `Read(None)`
    pub(super) fn as_human(
        &self,
        product: Product,
        words: &[&str],
    ) -> Result<Reach<Option<Reply>>, Refused> {
        let read = self.call_as_human(product, words, None)?;
        Ok(read.then(|read| match read {
            Ok(reply) => Reach::Read(Some(reply)),
            Err(Failed::Refused { code, .. }) if matches!(&*code, "not_found" | "lost") => {
                Reach::Read(None)
            }
            Err(failed) => Reach::Unavailable(failed.why().into()),
        }))
    }

    /// 変える操作を、`--dry-run` で呼ぶ。断られたら `Read(Err)` に、その記号とわけ
    pub(super) fn rehearsed(
        &self,
        product: Product,
        words: &[&str],
        input: &Value,
    ) -> Result<Reach<Result<Reply, Value>>, Refused> {
        let read = self.call_as_human(product, words, Some(input))?;
        Ok(read.then(|read| match read {
            Ok(reply) => Reach::Read(Ok(reply)),
            Err(Failed::Refused { code, message }) if !is_for_now(&code) => {
                Reach::Read(Err(json!({ "code": code, "message": message })))
            }
            Err(failed) => Reach::Unavailable(failed.why().into()),
        }))
    }

    fn call_as_human(
        &self,
        product: Product,
        words: &[&str],
        input: Option<&Value>,
    ) -> Result<Reach<Result<Reply, Failed>>, Refused> {
        let Some(peers) = self.here.peers.as_ref() else {
            return Ok(Reach::Unlinked);
        };
        if !peers.connected().is_linked(product.name()) {
            return Ok(Reach::Unlinked);
        }
        let Some(user) = self.read_apart(|reader| reader.acting_user(product.name()))? else {
            let why = "利用者の担当を、まだ結んでいない";
            return Ok(Reach::Unavailable(why.into()));
        };
        let call = Call {
            words,
            by: Some(&user),
            reader: Some(HUMAN),
            op: None,
            input,
            until: Instant::now() + LONG,
        };
        Ok(Reach::Read(peers.call(product, call)))
    }

    /// 「あなたの番」。`items` は、製品の形のまま
    pub(super) fn inbox(&self, product: Product) -> Result<Reach<Vec<Value>>, Refused> {
        let odd = || Reach::Unavailable(format!("{}の返事を読めない", product.shown()));
        let read = self.as_human(product, &["inbox"])?.then(|reply| {
            let items = reply.as_ref().and_then(|reply| {
                // 省いたものがあれば、全部ではない
                let whole = reply.more["limited"].as_u64() == Some(0);
                reply.data["items"].as_array().filter(|_| whole)
            });
            items.map_or_else(odd, |items| Reach::Read(items.clone()))
        });
        self.last_turns.keep(product, &read);
        Ok(read)
    }

    /// 会話を、発端か根拠か本文の元にした、`product` の記録。結び方ごとに1行で、製品の形のまま。`from` があれば、その番号
    /// から後の応答の分だけ。会話を消す前と、巻き戻す前に見せる
    pub(super) fn wrote(
        &self,
        product: Product,
        who: ThreadId,
        from: Option<u64>,
    ) -> Result<Reach<Vec<Value>>, Refused> {
        let mut reference = format!("acz:thread/{}", thread(who));
        if let Some(from) = from {
            reference = format!("{reference}#turn={from}-{LAST_TURN}");
        }
        let odd = || Reach::Unavailable(format!("{}の返事を読めない", product.shown()));
        let (mut all, mut after): (Vec<Value>, Option<String>) = (vec![], None);
        for _ in 0..PAGES {
            let mut words = vec!["links", reference.as_str()];
            // KBPは、件数を選べず、全部を返す
            if product == Product::Wmh {
                words.extend(["--limit", product.page()]);
                words.extend(after.iter().flat_map(|after| ["--after", after]));
            }
            let reply = match self.as_human(product, &words)? {
                Reach::Read(Some(reply)) => reply,
                Reach::Read(None) => return Ok(odd()),
                Reach::Unavailable(why) => return Ok(Reach::Unavailable(why)),
                Reach::Unlinked => return Ok(Reach::Unlinked),
            };
            let items = match product {
                Product::Wmh => &reply.data["items"],
                Product::Kbp => &reply.data["results"][0]["items"],
            };
            let Some(items) = items.as_array() else {
                return Ok(odd());
            };
            all.extend(items.iter().cloned());
            match (reply.more["limited"].as_u64(), reply.more["next"].as_str()) {
                (Some(0), _) => return Ok(Reach::Read(all)),
                (Some(_), Some(next)) if product == Product::Wmh => after = Some(next.into()),
                // 全部は見えていない。少なく見せない
                _ => return Ok(odd()),
            }
        }
        Ok(odd())
    }

    /// 対象の全体。なければ `Read(None)`
    pub(super) fn look_at(&self, one: &Pointed) -> Result<Reach<Option<Value>>, Refused> {
        let words: &[&str] = match one.kind.as_str() {
            "proposal" => &["proposal", "show", &one.text],
            _ => &["show", &one.text],
        };
        let odd = || Reach::Unavailable(format!("{}の返事を読めない", one.product.shown()));
        Ok(self.as_human(one.product, words)?.then(|reply| {
            let Some(reply) = reply else {
                return Reach::Read(None);
            };
            if one.kind == "proposal" {
                let right = reply.data["ref"].is_string();
                return right
                    .then_some(reply.data)
                    .map_or_else(odd, |data| Reach::Read(Some(data)));
            }
            let item = &reply.data["items"][0];
            match item["status"].as_str() {
                Some("ok") => Reach::Read(Some(item.clone())),
                Some("not_found" | "lost") => Reach::Read(None),
                _ => odd(),
            }
        }))
    }

    /// 代理の記録（「あなたの番」の `record`）の、記録した人、判断した人、発端。もうなければ `Read(None)`。発端を一つに
    /// 決められなければ、`source` を `null` にする
    pub(super) fn record(
        &self,
        one: &Pointed,
        record: &str,
    ) -> Result<Reach<Option<Value>>, Refused> {
        if one.product == Product::Kbp {
            return Ok(self.look_at(one)?.map(|item| {
                let item = item?;
                let all = item["decisions"].as_array()?;
                let found = all.iter().find(|one| one["record"] == record)?;
                Some(json!({ "by": found["recorded_by"], "decided_by": found["decided_by"],
                             "source": found["source"], "at": found["at"], "reason": found["reason"] }))
            }));
        }
        // WMHの履歴には、記録の番号がない。「あなたの番」の行の、時刻と、記録した人で探す
        let turn = match self.inbox(one.product)? {
            Reach::Read(items) => items.into_iter().find(|item| item["record"] == record),
            Reach::Unavailable(why) => return Ok(Reach::Unavailable(why)),
            Reach::Unlinked => return Ok(Reach::Unlinked),
        };
        let Some(turn) = turn else {
            return Ok(Reach::Read(None));
        };
        // 「あなたの番」の参照には、版が付いている。履歴は、版ごとには分かれていない
        let reference = Object::of(&one.text).base;
        let (mut found, mut after): (Vec<Value>, Option<String>) = (vec![], None);
        for page in 0.. {
            let odd = || Reach::Unavailable("WMHの履歴を読めない".into());
            let mut words = vec!["history", reference.as_str(), "--limit", one.product.page()];
            words.extend(after.iter().flat_map(|after| ["--after", after]));
            let reply = match self.as_human(one.product, &words)? {
                Reach::Read(Some(reply)) if page < PAGES => reply,
                Reach::Read(None) => return Ok(Reach::Read(None)),
                Reach::Read(Some(_)) => return Ok(odd()),
                Reach::Unavailable(why) => return Ok(Reach::Unavailable(why)),
                Reach::Unlinked => return Ok(Reach::Unlinked),
            };
            let Some(events) = reply.data["events"].as_array() else {
                return Ok(odd());
            };
            let same = |event: &&Value| {
                !event["proxy"].is_null()
                    && event["at"] == turn["since"]
                    && event["actor"] == turn["from"]
            };
            found.extend(events.iter().filter(same).cloned());
            match (reply.more["limited"].as_u64(), reply.more["next"].as_str()) {
                (Some(0), _) => break,
                (Some(_), Some(next)) => after = Some(next.into()),
                _ => return Ok(odd()),
            }
        }
        let first = found.first().cloned().unwrap_or_default();
        let one_source = found.iter().all(|one| one["source"] == first["source"]);
        let source = first["source"].as_str().filter(|_| one_source);
        Ok(Reach::Read(Some(json!({
            "by": turn["from"], "decided_by": first["decided_by"], "source": source,
            "at": turn["since"], "reason": first["reason"],
        }))))
    }
}
