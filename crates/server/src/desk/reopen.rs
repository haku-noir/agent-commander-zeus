//! 会話の中身の元を、WMHとKBPで開き直し、今の値を確かめる（9章「プロバイダを替えるとき」の1）。
//!
//! - 読むのは、自動処理の担当と `index`。どのプロバイダに送れるかの全体が返る。
//! - 反映するのは、厳しくなる向きだけ。渡した先のTurnまで、同じ保存で伝わる。
//! - 答えない、版が合わない、開けなくなった、相手も確かめ直せていない（`stale_source`）ものは、最後に確かめた値のまま
//!   にして、確かめられなかったものとして返す。
//! - 呼び出しの間は、DBの鍵も、会話の持ち主も待たせない。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Instant;

use acz_rules::ThreadId;
use acz_store::{
    AiValue, DataRoot, Notice, OutsideOrigin, Reader, Reread, StoreError, TurnError, Unconfirmed,
};
use serde_json::Value;

use super::peers::{Call, Failed, Mark, Peers, Product, Reply};
use super::reread::known;
use super::talks::Users;

/// `resolve` に一度に渡せる参照の数。
const AT_ONCE: usize = 50;
/// 一つの製品を、同時に呼ぶ数。
const WIDE: usize = 4;
pub(super) const INDEX: &str = "index";

#[derive(Clone, Default)]
pub struct Reopener {
    pub(super) peers: Option<Peers>,
    /// 値を保存する口。強く持つと、始め直せなくなる
    pub(super) runner: Arc<OnceLock<Users>>,
    /// 製品ごとに、変化を読むのは一度に一つだけ
    pub(super) reading: Arc<[Mutex<()>; 2]>,
    /// 入力を読む係が写しを消している間、値を読む係が確認中の印を外さないようにする
    pub(super) copies: Arc<[Mutex<()>; 2]>,
    /// `changes` を扱えない実行ファイル。入れ替わるまで呼ばない
    pub(super) unable: Arc<Mutex<BTreeMap<&'static str, Option<Mark>>>>,
    /// 相手が控えから戻ったと、値を読んで気付いた。決まったことも読み直すまで真
    pub(super) restored: Arc<[AtomicBool; 2]>,
    /// 相手が控えから戻ったと分かってから、消したことを読み、写しを消し終えるまで真
    pub(super) unerased: Arc<[AtomicBool; 2]>,
    /// 変化を読むか、変わった対象を開き直すのが、時間までに終わらなかった。読む係が、終わるまで続ける
    pub(super) behind: Arc<[AtomicBool; 2]>,
}

/// 開き直した結果。
#[derive(Debug, Default)]
pub struct Reopened {
    /// 確かめ直せなかったもの
    pub unconfirmed: Vec<Unconfirmed>,
    /// 前より厳しくなったものがある
    pub tightened: bool,
}

/// 一つの参照を開き直した答え。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Heard {
    Value(Reread),
    /// なくなっていたか、相手が扱えない参照。待っても値は決まらないので、最後に確かめた値を使う。値が付いていれば、その値と
    /// 厳しい方
    Gone(Option<AiValue>),
    /// 製品は答えたが、この対象は、今は確かめられない
    Later,
    /// KBP が index の個別の kbp: 参照にだけ返す変更確認中
    Pending,
    /// 答えがない
    Nothing,
}

impl Reopener {
    pub fn new(peers: Option<Peers>) -> Self {
        Self {
            peers,
            ..Self::default()
        }
    }

    pub fn attach(&self, runner: Users) {
        let _ = self.runner.set(runner);
    }

    /// 利用者に知らせる。残せなくても、先へ進む
    pub fn tell(&self, notice: &Notice) {
        if let Some(runner) = self.runner.get() {
            let _ = runner.ask(|runner| runner.save(|writer| writer.tell_user(notice)));
        }
    }

    /// 消したことをまだ読めていないので、写しを渡せない製品
    pub fn held(&self) -> Vec<Product> {
        let linked = |product: &Product| {
            let peers = self.peers.as_ref();
            peers.is_some_and(|peers| peers.connected().is_linked(product.name()))
        };
        let held = |product: &Product| self.unerased[*product as usize].load(Ordering::Relaxed);
        Product::ALL
            .into_iter()
            .filter(|one| held(one) && linked(one))
            .collect()
    }

    /// つないだ製品があるか。なければ、準備のたびに元を集めなくてよい
    pub fn is_on(&self) -> bool {
        let linked = |peers: &Peers| {
            let connected = peers.connected();
            Product::ALL
                .iter()
                .any(|one| connected.is_linked(one.name()))
        };
        self.peers.as_ref().is_some_and(linked)
    }

    /// 開いてある送らない場所の値を、今の規則まで厳しくする。どの製品にも尋ねない
    pub fn follow_places(&self, reader: &Reader) -> Result<bool, TurnError> {
        if !reader.places_are_behind()? {
            return Ok(false);
        }
        self.keep(acz_store::Writer::follow_places)
    }

    /// 会話の中身の元を開き直し、厳しくなった分を保存する。`until` までに返る。
    ///
    /// 保存できなければ、確かめられなかったことにはせず、誤りを返す。厳しくなったのを知りながら、前の値で決めないため。
    pub fn reopen(
        &self,
        data: &DataRoot,
        who: ThreadId,
        until: Instant,
    ) -> Result<Reopened, TurnError> {
        let reader = Reader::open(data)?;
        let mut done = Reopened {
            tightened: self.follow_places(&reader)?,
            ..Reopened::default()
        };
        let all = reader.origins(who)?;
        if all.is_empty() {
            return Ok(done);
        }
        let mut of: BTreeMap<&'static str, Vec<OutsideOrigin>> = BTreeMap::new();
        for one in all {
            // 旧い参照とGitの参照も、KBPが受ける
            let product = match one.reference.starts_with("wmh:") {
                true => Product::Wmh,
                false => Product::Kbp,
            };
            of.entry(product.name()).or_default().push(one);
        }
        // 時間が足りないときに、確かめてから長いものが残らないように
        for all in of.values_mut() {
            all.sort_by(|a, b| a.checked_at.cmp(&b.checked_at));
        }
        // 名乗りは、製品で違う
        let of = of.into_iter().map(|(name, all)| {
            let by = reader.acting_automation(name)?;
            Ok((name, all, by))
        });
        let of = of.collect::<Result<Vec<_>, TurnError>>()?;
        let before = reader.pending_ids()?;
        let found = std::thread::scope(|scope| {
            let ask = |(name, all, by): (&'static str, Vec<OutsideOrigin>, Option<String>)| {
                scope.spawn(move || (name, self.look(name, all, by.as_deref(), until)))
            };
            let all: Vec<_> = of.into_iter().map(ask).collect();
            let joined = all.into_iter().map(|one| one.join());
            joined.collect::<Result<Vec<_>, _>>()
        });
        // 読む間に落ちた。保存できなかったのと同じに、決めない
        let found = found.map_err(|_| TurnError::from(StoreError::Busy))?;
        let known: Vec<String> = found.iter().flat_map(|(_, all)| known(all)).collect();
        let mut values = vec![];
        let mut pending = vec![];
        for (name, all) in found {
            let mut unknown = Unconfirmed {
                product: name.into(),
                count: 0,
                oldest: None,
            };
            for (origin, now) in all {
                if !matches!(now, Heard::Value(Reread::Now(_))) {
                    unknown.count += 1;
                    let known = unknown.oldest.take();
                    unknown.oldest = match (known, origin.checked_at) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    };
                }
                match now {
                    Heard::Pending => pending.push(origin.reference),
                    Heard::Value(now) => values.push((origin.reference, now)),
                    Heard::Gone(Some(value)) => {
                        values.push((origin.reference, Reread::Old(value)));
                    }
                    _ => {}
                }
            }
            if unknown.count > 0 {
                done.unconfirmed.push(unknown);
            }
        }
        if !pending.is_empty() {
            self.keep(|writer| writer.pending_sources("kbp", &pending))?;
            self.behind[Product::Kbp as usize].store(true, Ordering::Relaxed);
        }
        done.tightened |= self.save(&values)?;
        self.settle(before, &known)?;
        Ok(done)
    }

    /// 厳しくなった分を保存する。厳しくなったものがあれば真
    pub(super) fn save(&self, values: &[(String, Reread)]) -> Result<bool, TurnError> {
        match values {
            [] => Ok(false),
            _ => self.keep(|writer| writer.reopened(values)),
        }
    }

    /// 一つの製品の分。50件ずつ、いくつかを同時に読む
    pub(super) fn look(
        &self,
        name: &str,
        all: Vec<OutsideOrigin>,
        by: Option<&str>,
        until: Instant,
    ) -> Vec<(OutsideOrigin, Heard)> {
        let linked = |peers: &&Peers| peers.connected().is_linked(name);
        let peers = self.peers.as_ref().filter(linked);
        let (Some(peers), Some(product)) = (peers, Product::named(name)) else {
            return all.into_iter().map(|one| (one, Heard::Nothing)).collect();
        };
        let call = |words: &[&str]| {
            peers.call(
                product,
                Call {
                    words,
                    by,
                    reader: Some(INDEX),
                    op: None,
                    input: None,
                    until,
                },
            )
        };
        let chunks = Mutex::new(all.chunks(AT_ONCE));
        let found: Mutex<BTreeMap<String, Heard>> = Mutex::default();
        std::thread::scope(|scope| {
            for _ in 0..WIDE.min(all.len().div_ceil(AT_ONCE)) {
                scope.spawn(|| {
                    loop {
                        let next = chunks.lock().unwrap_or_else(PoisonError::into_inner).next();
                        let Some(some) = next else {
                            return;
                        };
                        let some: Vec<&str> =
                            some.iter().map(|one| one.reference.as_str()).collect();
                        let read = resolve(&some, &call);
                        let mut found = found.lock().unwrap_or_else(PoisonError::into_inner);
                        found.extend(read);
                    }
                });
            }
        });
        let mut found = found.into_inner().unwrap_or_else(PoisonError::into_inner);
        all.into_iter()
            .map(|one| {
                let now = found.remove(&one.reference).unwrap_or(Heard::Nothing);
                (one, now)
            })
            .collect()
    }
}

/// 読めた分だけを返す
fn resolve(
    some: &[&str],
    call: &(dyn Fn(&[&str]) -> Result<Reply, Failed> + Sync),
) -> Vec<(String, Heard)> {
    let words: Vec<&str> = ["resolve"].iter().chain(some).copied().collect();
    let reply = match call(&words) {
        Ok(reply) => reply,
        // 扱えない参照が一つでもあると、全体を断る製品がある。半分に分けて、ほかを読む
        Err(Failed::Refused { code, .. })
            if some.len() > 1 && matches!(code.as_str(), "invalid_input" | "unsupported") =>
        {
            let (a, b) = some.split_at(some.len() / 2);
            return [a, b]
                .into_iter()
                .flat_map(|half| resolve(half, call))
                .collect();
        }
        Err(Failed::Refused { code, .. })
            if matches!(code.as_str(), "invalid_input" | "not_found") =>
        {
            return some
                .iter()
                .map(|one| ((*one).to_owned(), Heard::Gone(None)))
                .collect();
        }
        Err(_) => return vec![],
    };
    let Some(items) = reply.data["items"].as_array() else {
        return vec![];
    };
    let warnings = reply.warnings.as_array().into_iter().flatten();
    // `ref` があれば、その参照だけ。なければ、全部を疑う
    let stale: Vec<&Value> = warnings
        .filter(|one| one["code"] == "stale_source")
        .collect();
    let is_stale = |reference: &str| {
        let hit = |one: &&Value| one["ref"].as_str().is_none_or(|of| of == reference);
        stale.iter().any(hit)
    };
    let one = |item: &Value| {
        let reference = item["ref"].as_str()?;
        if !some.contains(&reference) {
            return None;
        }
        let value = item["ai"].to_string().parse::<AiValue>().ok();
        let now = match item["status"].as_str()? {
            // どこにも送れない
            "withheld" => Some(Reread::Now(AiValue::closed())),
            "ok" if is_stale(reference) => value.map(Reread::Old),
            "ok" => value.map(Reread::Now),
            "unavailable" if reference.starts_with("kbp:") => {
                return Some((reference.to_owned(), Heard::Pending));
            }
            "not_found" | "lost" => return Some((reference.to_owned(), Heard::Gone(value))),
            _ => None,
        };
        let now = now.map_or(Heard::Later, Heard::Value);
        Some((reference.to_owned(), now))
    };
    items.iter().filter_map(one).collect()
}

#[test]
fn acz_23_r17_only_an_individual_kbp_unavailable_means_pending() {
    let refs = ["kbp:knowledge/k@1", "git:r@abc:file", "legacy", "wmh:doc/x"];
    let items: Vec<_> = refs
        .iter()
        .map(|one| serde_json::json!({"ref":one,"status":"unavailable"}))
        .collect();
    let got = resolve(&refs, &|_| {
        Ok(Reply {
            data: serde_json::json!({"items":items}),
            warnings: Value::Null,
            more: Value::Null,
        })
    });
    assert_eq!(
        got.into_iter()
            .map(|(_, answer)| answer)
            .collect::<Vec<_>>(),
        [Heard::Pending, Heard::Later, Heard::Later, Heard::Later]
    );
    let all = resolve(&refs, &|_| {
        Err(Failed::Refused {
            code: "unavailable".into(),
            message: String::new(),
        })
    });
    assert!(all.is_empty());
}
