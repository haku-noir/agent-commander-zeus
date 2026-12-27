//! 同じ文字列を、WMH、KBP、ACZから消す（docs/DETAIL.md 11章「秘密を消す」）。ここは、消す前に見る所。消すのは [`run`]。
//!
//! - 文字列は、[`Word`] のまま持ち、製品には標準入力だけで渡す。引数、環境変数、DB、記録、誤りの文に入れない。
//! - 製品の返事は、約束の項目だけを読み、文と場所の名前に同じ文字列があれば伏せる。
//! - 読めなかった製品を、「見つからなかった」とは言わない。

mod run;

pub use run::{Erasures, Start, UNREACHABLE, UNREAD};

use std::time::{Duration, Instant};

use acz_cli::ask::Warning;
use acz_cli::redact::{self as cli, Eraser, Word};
use acz_store::{Guard, OtherAttachment, Secrets};
use serde::Serialize;
use serde_json::Value;

use super::Desk;
use super::http::Refused;
use super::outside::{HUMAN, Reach};
use super::peers::{Call, Failed, Product};
use super::redact::ByRunner;

/// 一つの製品を見終えるまで。控えの中も探すので、ふつうの呼び出しより長い
const LOOK: Duration = Duration::from_secs(120);
/// 一つの製品で消し終えるまで。控えの全部を直す
const ERASE: Duration = Duration::from_secs(60 * 60);
pub const ACZ: &str = "acz";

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

impl Desk {
    /// 3製品を、同時に見る。何も変えず、何も残さない
    pub(super) fn look_everywhere(&self, word: &Word) -> Result<Looked, Refused> {
        let secrets = word.secrets().map_err(Refused::invalid)?;
        let (outside, own) = std::thread::scope(|scope| {
            let ask = |product| scope.spawn(move || self.look_in(product, word));
            let outside = Product::ALL.map(ask);
            let own = self.look_here(&secrets);
            let failed = |_| Err(Refused::internal());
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

    fn look_in(&self, product: Product, word: &Word) -> Result<Reach<Told>, Refused> {
        let read = self.redact_in(product, word, &["--dry-run"], None)?;
        Ok(match read {
            Ok(told) => told,
            Err(failed) => Reach::Unavailable(failed.why().into()),
        })
    }

    /// `redact` を、利用者として呼ぶ。答えがないか、断られたら `Err`。わけに文字列があれば、伏せてある
    fn redact_in(
        &self,
        product: Product,
        word: &Word,
        more: &[&str],
        op: Option<acz_store::Ulid>,
    ) -> Result<Result<Reach<Told>, Failed>, Refused> {
        let linked = |name: &str| name == ACZ || self.is_connected(name);
        let peers = self.here.peers.as_ref();
        let Some(peers) = peers.filter(|_| linked(product.name())) else {
            return Ok(Ok(Reach::Unlinked));
        };
        let Some(user) = self.read_apart(|reader| reader.acting_user(product.name()))? else {
            let why = "利用者の担当を、まだ結んでいない";
            return Ok(Err(Failed::NotCalled(why.into())));
        };
        let secrets = word.secrets().map_err(Refused::invalid)?;
        let words = [&["redact", "--match", "-"], more].concat();
        let call = Call {
            words: &words,
            by: Some(&user),
            reader: Some(HUMAN),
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

    /// ACZの中。応答の途中の文章は、保存してから探す
    fn look_here(&self, secrets: &Secrets) -> Result<(Reach<Told>, Option<More>), Refused> {
        let looked = self.talks.ask(|runner| {
            let stopped = false;
            let mut eraser = ByRunner { runner, stopped };
            let looked = eraser.look(secrets);
            (!eraser.stopped).then_some(looked)
        });
        let looked = looked.flatten().ok_or_else(Refused::unavailable)?;
        let Ok((mut look, memory)) = looked else {
            let why = "ACZのデータを、終わりまで読めない";
            return Ok((Reach::Unavailable(why.into()), None));
        };
        // ほかの製品も一緒に見る。「調べていない」とは言わない
        (look.searched.wmh, look.searched.kbp) = (false, false);
        let cli::Reply::Done { data, warnings } = cli::looked(&look, &memory) else {
            return Err(Refused::internal());
        };
        let linked = |name: &str| self.is_connected(name);
        let told = told(&data, &serde_json::json!(warnings), secrets, &linked);
        let told = told.ok_or_else(Refused::internal)?;
        let unreachable = !(look.unusable.is_empty() && look.broken.is_empty());
        let more = (look.guards, look.other_attachments, unreachable);
        Ok((Reach::Read(told), Some(more)))
    }
}

type More = (Vec<Guard>, Vec<OtherAttachment>, bool);
