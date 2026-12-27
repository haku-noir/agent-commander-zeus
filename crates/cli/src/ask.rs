//! 会話からの操作を、サーバーに頼む共通の部分（docs/DETAIL.md 11章、製品間の約束の1章と3章）。
//!
//! 変える操作では、頼む前に、操作IDを標準エラーへ `op: <ULID>` の1行で出す。返事が届かなければ、同じ内容に
//! `--op <ULID>` を付けて送り直せる。どの会話の操作かは、サーバーが鍵だけから決める。

use std::io::Read;
use std::process::ExitCode;
use std::time::Duration;

use acz_store::{Item, Source, SystemSource, Ulid};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::args::Args;
use crate::reply::{Denied, SPACE, denied, done, no_more};
use crate::terminal::Refused;
use crate::{ENV_TOKEN, ENV_URL, is_loopback_url};

/// サーバーが、始める途中の呼び出しを待たせる時間より、長く待つ。
const LIMIT: Duration = Duration::from_secs(40);
/// 作業場所を作る間、待つ上限。エージェントのコマンドが時間切れになる（ふつう2分）前に、送り直し方を伝える。
pub(crate) const LONG: Duration = Duration::from_secs(100);
/// 変える操作の、どれにも付けられる指定。
pub(crate) const SHARED: [&str; 4] = ["--op", "--for", "--space", "--json"];

/// 引数と環境変数で受け取った名乗り。使うのは鍵の会話だけで、サーバーは、違っていないかだけを見る。
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Claims {
    /// `--as`。
    pub actor: Option<String>,
    /// `--for` か `ACZ_FOR`。`ai:<プロバイダ>`、または `ai`。
    pub reader: Option<String>,
}

/// 変える操作の本文。`ask` が、操作ごとの中身。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Asked<T> {
    /// 操作ID。返事がなければ、同じもので送り直す。
    pub operation: String,
    #[serde(default)]
    pub claims: Claims,
    pub ask: T,
}

/// 読む操作の本文。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Look<T> {
    #[serde(default)]
    pub claims: Claims,
    pub ask: T,
}

/// サーバーの答え。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Told {
    pub items: Vec<Item>,
    /// 前に受けた操作の送り直し。何も変えていない。
    pub again: bool,
    /// この呼び出しの時の様子。送り直しでは、最初と違ってよい。
    #[serde(default)]
    pub warnings: Vec<Warning>,
    /// 現在地を直した返事で、続けて直すときに渡すもの。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<String>,
    /// 作ったか、移った作業場所。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Made>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Made {
    pub path: String,
    /// 作ったときだけ。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Warning {
    pub code: String,
    pub message: String,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

impl From<acz_store::Warning> for Warning {
    fn from(one: acz_store::Warning) -> Self {
        Self {
            code: one.code.into(),
            message: one.message,
            reference: one.reference,
        }
    }
}

/// サーバーの、断る答え。
#[derive(Deserialize)]
struct Said {
    error: String,
    message: String,
    rule: Option<String>,
}

pub(crate) struct Done {
    op: Ulid,
    pub(crate) told: Told,
}

/// 製品間の約束にある記号。
const CODES: [&str; 13] = [
    "invalid_input",
    "not_found",
    "withheld",
    "not_permitted",
    "needs_person",
    "blocked",
    "conflict",
    "op_mismatch",
    "resync",
    "busy",
    "unavailable",
    "internal",
    "unsupported",
];

pub(crate) fn symbol(code: &str) -> &'static str {
    match CODES.into_iter().find(|known| *known == code) {
        Some(known) => known,
        // 鍵が使えない。約束に、この記号はない
        None if code == "unauthorized" => "not_permitted",
        None => "internal",
    }
}

pub(crate) fn knows_space(args: &Args<'_>) -> bool {
    args.value("--space").is_none_or(|space| space == SPACE)
}

/// 操作の全部に共通の指定を見てから、使える指定だけがあるかを確かめる。
pub(crate) fn check(args: &Args<'_>, more: &[&str], usage: &str) -> Result<(), Refused> {
    let unsupported = |say: &str| Err(Refused("unsupported", say.into()));
    if args.has("--dry-run") {
        return unsupported("`--dry-run` には、対応していない");
    }
    if !knows_space(args) {
        return unsupported("領域は `main` だけを扱う");
    }
    args.check(&[&SHARED, more].concat(), usage)
}

/// 読む操作では、操作IDを渡せない。
pub(crate) fn check_look(args: &Args<'_>, more: &[&str], usage: &str) -> Result<(), Refused> {
    if args.has("--op") {
        let say = format!("読む操作には、`--op` を付けられない\n{usage}");
        return Err(Refused("invalid_input", say));
    }
    check(args, more, usage)
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// `acz:<種類>/<番号>` か、番号だけ。
pub(crate) fn number(text: &str, kind: &str) -> String {
    let own = text
        .strip_prefix("acz:")
        .and_then(|rest| rest.strip_prefix(kind));
    let own = own.and_then(|rest| rest.strip_prefix('/'));
    own.unwrap_or(text).into()
}

/// 本文。渡していなければ `None`。
pub(crate) fn body(args: &Args<'_>, usage: &str) -> Result<Option<String>, Refused> {
    let usage = |say: &str| Refused("invalid_input", format!("{say}\n{usage}"));
    let bytes = match (args.value("--body"), args.value("--input")) {
        (None, None) => return Ok(None),
        (Some(_), Some(_)) => return Err(usage("本文の渡し方は、どちらか一つ")),
        (Some(text), None) => text.as_bytes().to_vec(),
        (None, Some("-")) => {
            let mut all = vec![];
            let read = std::io::stdin().lock().read_to_end(&mut all);
            read.map_err(|_| usage("標準入力を読めない"))?;
            all
        }
        (None, Some(file)) => std::fs::read(file).map_err(|_| usage("本文のファイルを読めない"))?,
    };
    let wrong = |_| usage("本文が、UTF-8の文字ではない");
    let text = String::from_utf8(bytes).map_err(wrong)?;
    let text = text.trim_start_matches('\u{feff}');
    match text.trim().is_empty() {
        true => Err(usage("本文が空")),
        false => Ok(Some(text.into())),
    }
}

/// 会話の鍵と、サーバーの場所。
struct Server {
    url: String,
    token: String,
}

/// 頼んだ後の、答えのない終わり方。
enum Fault {
    Said(Said),
    /// 返事を読めない
    Unread,
    /// つながらない。渡していないと言い切れる
    NotAsked,
    Silent,
}

impl Server {
    fn given() -> Result<Self, Refused> {
        let (Some(url), Some(token)) = (variable(ENV_URL), variable(ENV_TOKEN)) else {
            let say = "会話の鍵がない。エージェントが、ACZの会話の中で使う操作";
            return Err(Refused("not_permitted", say.into()));
        };
        // 鍵を、外へ送らない
        if !is_loopback_url(&url) {
            let say = "ACZ_URL が、このPCの中を指していない";
            return Err(Refused("invalid_input", say.into()));
        }
        Ok(Self { url, token })
    }

    fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
        limit: Duration,
    ) -> Result<T, Fault> {
        let agent = ureq::AgentBuilder::new().redirects(0).build();
        let answer = agent
            .post(&format!("{}{path}", self.url.trim_end_matches('/')))
            .timeout(limit)
            .set("Authorization", &format!("Bearer {}", self.token))
            .send_json(body);
        match answer {
            Ok(answer) if answer.status() == 200 => answer.into_json().map_err(|_| Fault::Unread),
            Ok(answer) | Err(ureq::Error::Status(_, answer)) => {
                Err(answer.into_json().map_or(Fault::Unread, Fault::Said))
            }
            Err(ureq::Error::Transport(error)) => Err(match error.kind() {
                ureq::ErrorKind::ConnectionFailed => Fault::NotAsked,
                _ => Fault::Silent,
            }),
        }
    }
}

fn claims(args: &Args<'_>, actor: Option<&str>) -> Claims {
    Claims {
        actor: actor.map(Into::into),
        reader: args.value("--for").map(Into::into).or(variable("ACZ_FOR")),
    }
}

/// 変える操作を頼む。`actor` は、`--as` で名乗ったもの。
pub(crate) fn change<T: Serialize>(
    path: &str,
    args: &Args<'_>,
    actor: Option<&str>,
    ask: T,
) -> Result<Done, Denied> {
    change_within(LIMIT, path, args, actor, ask)
}

/// [`change`] の、返事を待つ長さを決めるもの。
pub(crate) fn change_within<T: Serialize>(
    limit: Duration,
    path: &str,
    args: &Args<'_>,
    actor: Option<&str>,
    ask: T,
) -> Result<Done, Denied> {
    let server = Server::given()?;
    let op = given_op(args)?;
    let asked = Asked {
        operation: op.to_string(),
        claims: claims(args, actor),
        ask,
    };
    eprintln!("op: {op}");
    // 行われたか分からないか、後でなら行えるとき
    let again =
        |say: &str| format!("{say}。同じ内容に `--op {op}` を付けて送り直すと、一度だけ行う");
    let told = server.post(path, &asked, limit).map_err(|fault| {
        let (code, say, rule) = match fault {
            Fault::Said(said) => {
                let code = symbol(&said.error);
                let later = matches!(code, "busy" | "unavailable" | "internal");
                let say = match later {
                    true => again(&said.message),
                    false => said.message,
                };
                (code, say, said.rule)
            }
            Fault::Unread => {
                let say = "サーバーの返事を読めない。行われたか分からない";
                ("internal", again(say), None)
            }
            Fault::NotAsked => {
                let say = "サーバーにつながらない。まだ行っていない";
                ("unavailable", again(say), None)
            }
            Fault::Silent => {
                let say = "サーバーの返事が届かない。行われたか分からない";
                ("unavailable", again(say), None)
            }
        };
        Denied {
            rule,
            op: Some(op),
            ..Refused(code, say).into()
        }
    })?;
    Ok(Done { op, told })
}

/// 読む操作を頼む。何度行っても同じなので、操作IDはない。
pub(crate) fn look<T: DeserializeOwned>(
    path: &str,
    args: &Args<'_>,
    ask: &impl Serialize,
) -> Result<T, Denied> {
    let look = Look {
        claims: claims(args, None),
        ask,
    };
    let answer = Server::given()?.post(path, &look, LIMIT);
    answer.map_err(|fault| {
        let (code, say, rule) = match fault {
            Fault::Said(said) => (symbol(&said.error), said.message, said.rule),
            Fault::Unread => ("internal", "サーバーの返事を読めない".into(), None),
            Fault::NotAsked => ("unavailable", "サーバーにつながらない".into(), None),
            Fault::Silent => ("unavailable", "サーバーの返事が届かない".into(), None),
        };
        Denied {
            rule,
            ..Refused(code, say).into()
        }
    })
}

/// `--op` の操作ID。渡していなければ、新しいもの。
pub(crate) fn given_op(args: &Args<'_>) -> Result<Ulid, Refused> {
    let wrong = |_| Refused("invalid_input", "`--op` は、26文字のULIDで書く".into());
    match args.value("--op") {
        Some(op) => op.parse::<Ulid>().map_err(wrong),
        None => new_op().map_err(|say| Refused("internal", say.into())),
    }
}

/// 変える操作の操作ID。標準エラーに1行だけ告げ、返事にも入れるために `op` に残す。試すだけのときも同じ（製品間の約束の
/// 3章）。`--op` で渡されていれば、中を見て断るより前に呼ぶ。もう告げてあれば、告げた番号を返す
pub(crate) fn tell_op(args: &Args<'_>, op: &mut Option<Ulid>) -> Result<Ulid, Refused> {
    if let Some(told) = *op {
        return Ok(told);
    }
    let found = given_op(args)?;
    eprintln!("op: {found}");
    Ok(*op.insert(found))
}

fn new_op() -> Result<Ulid, &'static str> {
    let mut source = SystemSource;
    let random = source.random().map_err(|_| "乱数を取れない")?;
    let random = random.iter().fold(0, |n, byte| n << 8 | u128::from(*byte));
    let at = u128::from(source.now_ms()) << 80;
    Ok(Ulid::from_number(at | random))
}

/// 結果を出す。`words` は、`--json` のないときに標準出力へ出す文。
pub(crate) fn show(
    args: &Args<'_>,
    answer: Result<Done, Denied>,
    words: impl FnOnce(&Told) -> String,
) -> ExitCode {
    let json = args.has("--json");
    match answer {
        Ok(Done { op, told }) if json => {
            let mut data = json!({ "items": told.items, "again": told.again });
            if let Some(seen) = &told.seen {
                data["seen"] = json!(seen);
            }
            if let Some(place) = &told.place {
                data["place"] = json!(place);
            }
            println!("{}", done(Some(op), &data, &told.warnings, &no_more()));
            ExitCode::SUCCESS
        }
        Ok(Done { told, .. }) => {
            println!("{}", words(&told));
            for warning in &told.warnings {
                eprintln!("{}: {}", warning.code, warning.message);
            }
            ExitCode::SUCCESS
        }
        Err(why) => {
            match json {
                true => println!("{}", denied(knows_space(args).then_some(SPACE), &why)),
                false => eprintln!("{}: {}", why.why.0, why.why.1),
            }
            why.why.exit().into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 約束にない記号を、約束の記号として返さない
    #[test]
    fn only_the_symbols_of_the_contract_come_out() {
        for code in CODES {
            assert_eq!(symbol(code), code);
        }
        assert_eq!(symbol("unauthorized"), "not_permitted");
        assert_eq!(symbol("知らない"), "internal");
    }
}
