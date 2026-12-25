//! 会話からの操作を、サーバーに頼む共通の部分（docs/DETAIL.md 11章、製品間の約束の1章と3章）。
//!
//! 変える操作では、頼む前に、操作IDを標準エラーへ `op: <ULID>` の1行で出す。返事が届かなければ、同じ内容に
//! `--op <ULID>` を付けて送り直せる。どの会話の操作かは、サーバーが鍵だけから決める。

use std::process::ExitCode;
use std::time::Duration;

use acz_store::{Item, Source, SystemSource, Ulid};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::args::Args;
use crate::terminal::Refused;
use crate::version::{SPACE, contract};
use crate::{ENV_TOKEN, ENV_URL, is_loopback_url};

/// サーバーが、始める途中の呼び出しを待たせる時間より、長く待つ。
const LIMIT: Duration = Duration::from_secs(40);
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

/// サーバーの答え。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Told {
    pub items: Vec<Item>,
    /// 前に受けた操作の送り直し。何も変えていない。
    pub again: bool,
    /// この呼び出しの時の様子。送り直しでは、最初と違ってよい。
    #[serde(default)]
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Warning {
    pub code: String,
    pub message: String,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

/// サーバーの、断る答え。
#[derive(Deserialize)]
struct Said {
    error: String,
    message: String,
    rule: Option<String>,
}

pub(crate) struct Denied {
    why: Refused,
    rule: Option<String>,
    op: Option<Ulid>,
}

impl From<Refused> for Denied {
    fn from(why: Refused) -> Self {
        let (rule, op) = (None, None);
        Self { why, rule, op }
    }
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

fn symbol(code: &str) -> &'static str {
    match CODES.into_iter().find(|known| *known == code) {
        Some(known) => known,
        // 鍵が使えない。約束に、この記号はない
        None if code == "unauthorized" => "not_permitted",
        None => "internal",
    }
}

/// 操作の全部に共通の指定を見てから、使える指定だけがあるかを確かめる。
pub(crate) fn check(args: &Args<'_>, more: &[&str], usage: &str) -> Result<(), Refused> {
    let unsupported = |say: &str| Err(Refused("unsupported", say.into()));
    if args.has("--dry-run") {
        return unsupported("`--dry-run` には、対応していない");
    }
    if args.value("--space").is_some_and(|space| space != SPACE) {
        return unsupported("領域は `main` だけを扱う");
    }
    args.check(&[&SHARED, more].concat(), usage)
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// 変える操作を頼む。`actor` は、`--as` で名乗ったもの。
pub(crate) fn change<T: Serialize>(
    path: &str,
    args: &Args<'_>,
    actor: Option<&str>,
    ask: T,
) -> Result<Done, Denied> {
    let refuse = |code, say: &str| Denied::from(Refused(code, say.into()));
    let (Some(url), Some(token)) = (variable(ENV_URL), variable(ENV_TOKEN)) else {
        let say = "会話の鍵がない。エージェントが、ACZの会話の中で使う操作";
        return Err(refuse("not_permitted", say));
    };
    // 鍵を、外へ送らない
    if !is_loopback_url(&url) {
        return Err(refuse(
            "invalid_input",
            "ACZ_URL が、このPCの中を指していない",
        ));
    }
    let op = match args.value("--op") {
        Some(op) => {
            let wrong = |_| refuse("invalid_input", "`--op` は、26文字のULIDで書く");
            op.parse::<Ulid>().map_err(wrong)?
        }
        None => new_op().map_err(|say| refuse("internal", say))?,
    };
    let claims = Claims {
        actor: actor.map(Into::into),
        reader: args.value("--for").map(Into::into).or(variable("ACZ_FOR")),
    };
    let asked = Asked {
        operation: op.to_string(),
        claims,
        ask,
    };
    eprintln!("op: {op}");

    let denied = |code, say, rule| Denied {
        why: Refused(code, say),
        rule,
        op: Some(op),
    };
    // 行われたか分からないか、後でなら行えるとき
    let again =
        |say: &str| format!("{say}。同じ内容に `--op {op}` を付けて送り直すと、一度だけ行う");
    let agent = ureq::AgentBuilder::new().redirects(0).build();
    let answer = agent
        .post(&format!("{}{path}", url.trim_end_matches('/')))
        .timeout(LIMIT)
        .set("Authorization", &format!("Bearer {token}"))
        .send_json(&asked);
    let unread = |_| {
        let say = again("サーバーの返事を読めない。行われたか分からない");
        denied("internal", say, None)
    };
    match answer {
        Ok(answer) if answer.status() == 200 => {
            let told = answer.into_json().map_err(unread)?;
            Ok(Done { op, told })
        }
        Ok(answer) | Err(ureq::Error::Status(_, answer)) => {
            let said: Said = answer.into_json().map_err(unread)?;
            let code = symbol(&said.error);
            let later = matches!(code, "busy" | "unavailable" | "internal");
            let say = match later {
                true => again(&said.message),
                false => said.message,
            };
            Err(denied(code, say, said.rule))
        }
        Err(ureq::Error::Transport(error)) => {
            let say = match error.kind() {
                ureq::ErrorKind::ConnectionFailed => "サーバーにつながらない。まだ行っていない",
                _ => "サーバーの返事が届かない。行われたか分からない",
            };
            Err(denied("unavailable", again(say), None))
        }
    }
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
    json: bool,
    answer: Result<Done, Denied>,
    words: impl FnOnce(&Told) -> String,
) -> ExitCode {
    let contract = contract();
    match answer {
        Ok(Done { op, told }) => {
            if json {
                let answer = json!({
                    "contract": contract, "ok": true, "space": SPACE, "op": op.to_string(),
                    "data": { "items": told.items, "again": told.again },
                    "warnings": told.warnings,
                    "more": {"limited": 0, "withheld": 0, "next": null},
                });
                println!("{answer}");
                return ExitCode::SUCCESS;
            }
            println!("{}", words(&told));
            for warning in &told.warnings {
                eprintln!("{}: {}", warning.code, warning.message);
            }
            ExitCode::SUCCESS
        }
        Err(Denied { why, rule, op }) => {
            if json {
                let answer = json!({
                    "contract": contract, "ok": false, "space": SPACE,
                    "op": op.map_or(Value::Null, |op| op.to_string().into()),
                    "error": {
                        "code": why.0, "message": why.1, "rule": rule,
                        "refs": [], "missing": [], "next": [],
                    },
                });
                println!("{answer}");
            } else {
                eprintln!("{}: {}", why.0, why.1);
            }
            why.exit().into()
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
