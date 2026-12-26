//! ほかの製品に返す形（製品間の約束1章「返す形」「断る理由」）。

use std::process::ExitCode;

use acz_store::{More, OpenError, Opened, StoreError, Ulid};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::args::Args;
use crate::ask::{Warning, knows_space};
use crate::terminal::Refused;

/// 約束の版は、写した束が正。ここには書かない
const BUNDLE: &str = include_str!("../../../contracts/bundle.json");
/// 扱う領域。一つだけ
pub(crate) const SPACE: &str = "main";

#[derive(Deserialize)]
struct Bundle {
    contract: String,
}

/// ACZの、約束の版
pub fn contract() -> String {
    let bundle: Bundle = serde_json::from_str(BUNDLE).expect("約束の写しの、束の番号と版");
    bundle.contract
}

/// 断ったわけ
pub(crate) struct Denied {
    pub(crate) why: Refused,
    /// 決まりの番号
    pub(crate) rule: Option<String>,
    /// 変える操作を、頼んだ後に断られたときの、操作ID
    pub(crate) op: Option<Ulid>,
    pub(crate) next: &'static [&'static str],
}

impl From<Refused> for Denied {
    fn from(why: Refused) -> Self {
        Self {
            why,
            rule: None,
            op: None,
            next: &[],
        }
    }
}

impl From<OpenError> for Denied {
    fn from(error: OpenError) -> Self {
        let code = error.code();
        // DBの誤りの文には、場所や中身が入り得るので、記号ごとの決まった文にする
        let say = match (&error, code) {
            (OpenError::Store(StoreError::Restoring), _) => "控えから戻している途中です".into(),
            (OpenError::Store(_), "busy") => {
                "ほかの操作がデータを使っています。時間を置いて、もう一度試してください".into()
            }
            (OpenError::Store(_), "unavailable") => {
                "DBを開けません。時間を置いて、もう一度試してください".into()
            }
            (OpenError::Store(_), "unsupported") => {
                "この版では、データを開けません。ACZを新しくしてください".into()
            }
            (OpenError::Store(_), _) => "結果を作れませんでした".into(),
            _ => error.to_string(),
        };
        let next: &[_] = match error {
            OpenError::Resync => &["resolve", "changes"],
            _ => &[],
        };
        Self {
            next,
            ..Refused(code, say).into()
        }
    }
}

/// `op` は、変える操作の操作ID
pub(crate) fn done(
    op: Option<Ulid>,
    data: &Value,
    warnings: &impl Serialize,
    more: &More,
) -> Value {
    let op = op.map(|op| op.to_string());
    json!({
        "contract": contract(), "ok": true, "space": SPACE, "op": op,
        "data": data, "warnings": warnings, "more": more,
    })
}

/// `space` は、領域が決まる前に断ったなら `None`
pub(crate) fn denied(space: Option<&str>, denied: &Denied) -> Value {
    let op = denied.op.map(|op| op.to_string());
    json!({
        "contract": contract(), "ok": false, "space": space, "op": op,
        "error": {
            "code": denied.why.0, "message": denied.why.1, "rule": denied.rule,
            "refs": [], "missing": [], "next": denied.next,
        },
    })
}

/// 読んだ答え
pub(crate) struct Answer {
    pub(crate) data: Value,
    pub(crate) warnings: Vec<Warning>,
    pub(crate) more: More,
}

impl From<Opened> for Answer {
    fn from(opened: Opened) -> Self {
        let warnings = opened.warnings.into_iter().map(Into::into);
        Self {
            data: opened.data,
            warnings: warnings.collect(),
            more: opened.more,
        }
    }
}

/// 読んだ結果を出す
pub(crate) fn show(args: &Args<'_>, answer: Result<Answer, Denied>) -> ExitCode {
    let json = args.has("--json");
    match answer {
        Ok(found) if json => {
            let answer = done(None, &found.data, &found.warnings, &found.more);
            println!("{answer}");
            ExitCode::SUCCESS
        }
        Ok(found) => {
            println!("{:#}", found.data);
            for warning in &found.warnings {
                eprintln!("{}: {}", warning.code, warning.message);
            }
            if let Some(next) = &found.more.next {
                eprintln!("続きがある：--after {next}");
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

pub(crate) fn no_more() -> More {
    More {
        limited: 0,
        withheld: Some(0),
        next: None,
    }
}
