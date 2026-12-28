//! 同じ文字列を、WMH、KBP、ACZから消す（docs/DETAIL.md 11章「秘密を消す」）。サーバーの画面の口と、`acz redact --everywhere` が、
//! 同じものを使う。ここは、消す前に見る所。消すのは [`Job`]。
//!
//! - 文字列は、[`Word`] のまま持ち、製品には標準入力だけで渡す。引数、環境変数、DB、記録、誤りの文に入れない。
//! - 製品の返事は、約束の項目だけを読み、文と場所の名前に同じ文字列があれば伏せる。
//! - 読めなかった製品を、「見つからなかった」とは言わない。

mod alone;
mod asked;
mod run;

pub(crate) use alone::Alone;
pub use asked::{Wanted, carry_out};
pub use run::{Job, ORDER, Shown, UNREACHABLE, UNREAD, skipped};

use std::time::{Duration, Instant};

use acz_store::{
    Everywhere, Guard, Look, OtherAttachment, RedactError, Secrets, SideState, StoreError, Ulid,
    Wish,
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::ask::Warning;
use crate::peers::{Call, Failed, Peers, Product};
use crate::redact::{Memory, Reply, Word, looked};

/// 一つの製品を見終えるまで。控えの中も探すので、ふつうの呼び出しより長い
const LOOK: Duration = Duration::from_secs(120);
/// 一つの製品で消し終えるまで。控えの全部を直す
const ERASE: Duration = Duration::from_secs(60 * 60);
/// 控えの掃除が終わるのを待つ上限
const SWEPT: Duration = Duration::from_secs(10);
pub const ACZ: &str = "acz";

/// 仕事が置かれた所。サーバーでは実行係を通し、止まっていれば、端末が鍵を取って直に行う。
pub trait Home: Sync {
    /// 続けられないとき、置かれた所の形で返す断り。
    type Stop: Send;

    fn broken() -> Self::Stop;
    fn wrong(say: String) -> Self::Stop;
    fn peers(&self) -> Option<&Peers>;
    fn is_linked(&self, product: &str) -> bool;
    /// `product` を、利用者として呼ぶときの名乗り。`acz` なら、記録に残す担当。
    fn user(&self, product: &str) -> Result<Option<String>, Self::Stop>;
    /// ACZの中を探す。応答の途中の文章は、保存してから探す。
    fn look(&self, secrets: &Secrets) -> Result<Result<(Look, Memory), RedactError>, Self::Stop>;
    /// ACZの中から消す。
    fn erase(&self, wish: Wish) -> Result<Reply, Self::Stop>;
    /// ACZの消去が、この操作IDで確定しているか。
    fn has_redacted(&self, op: Ulid) -> Result<bool, Self::Stop>;
    /// 途中で止まったままの、ACZの消去。
    fn stopped(&self) -> Result<Vec<Ulid>, Self::Stop>;
    /// これまでの、製品ごとの様子。始めていなければ `None`
    fn before(&self, op: Ulid) -> Result<Option<Everywhere>, Self::Stop>;
    /// どの製品も、まだ呼んでいないと残す。`sides` は、製品と、見せた件数。
    fn begin(
        &self,
        op: Ulid,
        reason: &str,
        sides: &[(&'static str, Option<u64>)],
    ) -> Result<(), Self::Stop>;
    /// 製品の様子を残す。
    fn note(
        &self,
        op: Ulid,
        product: &str,
        state: SideState,
        result: Option<&Value>,
    ) -> Result<(), Self::Stop>;
    /// 同時に行う消去は、一つだけ。ほかが進んでいれば、行わずに断る。
    fn alone<T>(&self, op: Ulid, work: impl FnOnce() -> T) -> Result<T, Self::Stop>;
    /// これから、この製品で消す。
    fn now(&self, op: Ulid, product: &'static str);
}

/// 読めたか。
#[derive(Debug, Clone, PartialEq)]
pub enum Reach<T> {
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

/// 見つけた所。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Spot {
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    pub field: String,
    pub count: u64,
}

/// その製品の消去が届かない所。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Beyond {
    pub kind: String,
    pub place: String,
    pub at: Option<String>,
    /// つないだほかの製品の中なので、一緒に消える
    pub together: bool,
}

/// 製品が答えたこと。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Told {
    pub found: Vec<Spot>,
    /// `found` の合計。ほかの製品の分は足さない
    pub count: u64,
    pub pending: bool,
    /// 直した控えの数
    pub backups_erased: u64,
    pub remaining: Vec<String>,
    pub outside: Vec<Beyond>,
    pub warnings: Vec<Warning>,
}

/// 消す前に見せるもの。
pub struct Looked {
    /// 消す順
    pub sides: Vec<(&'static str, Reach<Told>)>,
    /// 短いので、件数を確かめてもらう
    pub short: bool,
    pub guards: Vec<Guard>,
    pub attachments: Vec<OtherAttachment>,
    /// 使えない控えか、壊れて移したDBがあり、残ることの承知が要る
    pub unreachable: bool,
}

impl Looked {
    /// つないだ製品のどれも、終わりまで探せたか。偽なら、見つからなくても「ない」とは言えない
    pub fn is_whole(&self) -> bool {
        self.sides.iter().all(|(_, one)| match one {
            Reach::Read(told) => !told.pending,
            Reach::Unlinked => true,
            Reach::Unavailable(_) => false,
        })
    }
}

/// 番号で指す参照（`kbp:entry/<ULID>…`）。文字列と重なっても、秘密ではない
fn is_numbered(reference: &str) -> bool {
    let id = reference.split_once('/').and_then(|(_, id)| id.get(..26));
    id.is_some_and(|id| id.parse::<acz_store::Ulid>().is_ok())
}

/// 約束の形の `data` を読む。形が違えば `None`
fn told(
    data: &Value,
    warnings: &Value,
    secrets: &Secrets,
    linked: &dyn Fn(&str) -> bool,
) -> Option<Told> {
    let text = |one: &Value| one.as_str().map(str::to_owned);
    let shown = |one: &str| match is_numbered(one) {
        true => one.to_owned(),
        false => secrets.masked(one),
    };
    let spot = |one: &Value| {
        Some(Spot {
            reference: one["ref"].as_str().map(shown),
            field: text(&one["field"])?,
            count: one["count"].as_u64()?,
        })
    };
    let beyond = |one: &Value| {
        let (kind, place) = (text(&one["kind"])?, one["place"].as_str()?);
        let owner = place.split_once(':').map_or("", |(owner, _)| owner);
        Some(Beyond {
            together: is_numbered(place) && linked(owner),
            kind,
            place: shown(place),
            at: text(&one["at"]),
        })
    };
    let warning = |one: &Value| {
        Some(Warning {
            code: text(&one["code"])?,
            message: secrets.masked(one["message"].as_str()?),
            reference: one["ref"].as_str().map(shown),
        })
    };
    let all = |of: &Value| of.as_array().cloned();
    let found: Vec<Spot> = all(&data["found"])?
        .iter()
        .map(spot)
        .collect::<Option<_>>()?;
    let remaining = all(&data["remaining"]).unwrap_or_default();
    Some(Told {
        count: found.iter().map(|one| one.count).sum(),
        found,
        pending: data["pending"].as_bool()?,
        backups_erased: data["backups_erased"].as_u64()?,
        remaining: remaining
            .iter()
            .filter_map(Value::as_str)
            .map(shown)
            .collect(),
        outside: all(&data["outside"])?
            .iter()
            .map(beyond)
            .collect::<Option<_>>()?,
        warnings: all(warnings)?.iter().map(warning).collect::<Option<_>>()?,
    })
}

/// 3製品を、同時に見る。何も変えず、何も残さない
pub fn look_everywhere<H: Home>(home: &H, word: &Word) -> Result<Looked, H::Stop> {
    let secrets = word.secrets().map_err(H::wrong)?;
    let (outside, own) = std::thread::scope(|scope| {
        let ask = |product| scope.spawn(move || look_in(home, product, word));
        let outside = Product::ALL.map(ask);
        let own = look_here(home, &secrets);
        let failed = |_| Err(H::broken());
        (outside.map(|one| one.join().unwrap_or_else(failed)), own)
    });
    let mut sides = vec![];
    for (product, side) in Product::ALL.into_iter().zip(outside) {
        sides.push((product.name(), side?));
    }
    let (own, more) = own?;
    sides.push((ACZ, own));
    let (guards, attachments, unreachable) = more.unwrap_or_default();
    Ok(Looked {
        sides,
        short: secrets.short(),
        guards,
        attachments,
        unreachable,
    })
}

fn look_in<H: Home>(home: &H, product: Product, word: &Word) -> Result<Reach<Told>, H::Stop> {
    let read = redact_in(home, product, word, &["--dry-run"], None)?;
    Ok(match read {
        Ok(told) => told,
        Err(failed) => Reach::Unavailable(failed.why().into()),
    })
}

/// `redact` を、利用者として呼ぶ。答えがないか、断られたら `Err`。わけに文字列があれば、伏せてある
fn redact_in<H: Home>(
    home: &H,
    product: Product,
    word: &Word,
    more: &[&str],
    op: Option<Ulid>,
) -> Result<Result<Reach<Told>, Failed>, H::Stop> {
    let linked = |name: &str| name == ACZ || home.is_linked(name);
    let Some(peers) = home.peers().filter(|_| linked(product.name())) else {
        return Ok(Ok(Reach::Unlinked));
    };
    let Some(user) = home.user(product.name())? else {
        let why = "利用者の担当を、まだ結んでいない";
        return Ok(Err(Failed::NotCalled(why.into())));
    };
    let secrets = word.secrets().map_err(H::wrong)?;
    let words = [&["redact", "--match", "-"], more].concat();
    let call = Call {
        words: &words,
        by: Some(&user),
        reader: Some("human"),
        op,
        input: None,
        until: Instant::now() + op.map_or(LOOK, |_| ERASE),
    };
    let reply = match peers.call_secret(product, call, word) {
        Ok(reply) => reply,
        Err(failed) => return Ok(Err(failed.masked(&secrets))),
    };
    let told = told(&reply.data, &reply.warnings, &secrets, &linked);
    Ok(told
        .map(Reach::Read)
        .ok_or_else(|| Failed::Unknown(format!("{}の返事を読めない", product.shown()))))
}

/// 控えの掃除の間は断られる。その日の最初の応答の後に短く走るだけなので、終わるのを待つ
fn patiently<T, S>(
    mut work: impl FnMut() -> Result<Result<T, RedactError>, S>,
) -> Result<Result<T, RedactError>, S> {
    let end = Instant::now() + SWEPT;
    loop {
        match work()? {
            Err(RedactError::Store(StoreError::BackupRunning)) if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(50));
            }
            done => return Ok(done),
        }
    }
}

/// ACZの中。応答の途中の文章は、保存してから探す
fn look_here<H: Home>(home: &H, secrets: &Secrets) -> Result<(Reach<Told>, Option<More>), H::Stop> {
    let found = patiently(|| home.look(secrets))?;
    let (mut look, memory) = match found {
        Ok(found) => found,
        Err(why) => {
            let why = match why.code() {
                "busy" => "ACZで、ほかの操作がデータを使っている。時間を置いて、もう一度見る",
                _ => "ACZのデータを、終わりまで読めない",
            };
            return Ok((Reach::Unavailable(why.into()), None));
        }
    };
    // ほかの製品も一緒に見る。「調べていない」とは言わない
    (look.searched.wmh, look.searched.kbp) = (false, false);
    let Reply::Done { data, warnings } = looked(&look, &memory) else {
        return Err(H::broken());
    };
    let linked = |name: &str| home.is_linked(name);
    let told = told(&data, &json!(warnings), secrets, &linked);
    let told = told.ok_or_else(H::broken)?;
    let unreachable = !(look.unusable.is_empty() && look.broken.is_empty());
    let more = (look.guards, look.other_attachments, unreachable);
    Ok((Reach::Read(told), Some(more)))
}

type More = (Vec<Guard>, Vec<OtherAttachment>, bool);

#[cfg(test)]
mod tests {
    use super::*;

    /// 掃除が終われば読める。ほかのわけでは、待たずに返す
    #[test]
    fn only_the_tidying_of_backups_is_waited_for() {
        let mut asked = 0;
        let read = patiently(|| {
            asked += 1;
            Ok::<_, ()>(match asked {
                1..=2 => Err(StoreError::BackupRunning.into()),
                _ => Ok(asked),
            })
        });
        assert!(matches!(read, Ok(Ok(3))));
        let mut asked = 0;
        let read = patiently(|| {
            asked += 1;
            Ok::<Result<(), _>, ()>(Err(StoreError::Busy.into()))
        });
        assert!(matches!(read, Ok(Err(_))) && asked == 1);
    }
}
