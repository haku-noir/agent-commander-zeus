//! ほかの製品に返す形（製品間の約束1章「返す形」「断る理由」）。

use acz_store::{More, OpenError, StoreError, Warning};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::terminal::Refused;

/// 約束の版は、写した束が正。ここには書かない
const BUNDLE: &str = include_str!("../../../contracts/bundle.json");
/// 扱う領域。一つだけ
pub(crate) const SPACE: &str = "main";

#[derive(Deserialize)]
struct Bundle {
    contract: String,
}

pub(crate) fn contract() -> String {
    let bundle: Bundle = serde_json::from_str(BUNDLE).expect("約束の写しの、束の番号と版");
    bundle.contract
}

/// 断ったわけ
pub(crate) struct Denied {
    pub(crate) why: Refused,
    /// 決まりの番号
    pub(crate) rule: Option<&'static str>,
    pub(crate) next: &'static [&'static str],
}

impl From<Refused> for Denied {
    fn from(why: Refused) -> Self {
        let (rule, next) = (None, &[][..]);
        Self { why, rule, next }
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
        let why = Refused(code, say);
        let rule = None;
        Self { why, rule, next }
    }
}

pub(crate) fn done(data: &Value, warnings: &[Warning], more: &More) -> Value {
    json!({
        "contract": contract(), "ok": true, "space": SPACE, "op": null,
        "data": data, "warnings": warnings, "more": more,
    })
}

/// `space` は、領域が決まる前に断ったなら `None`
pub(crate) fn denied(space: Option<&str>, denied: &Denied) -> Value {
    json!({
        "contract": contract(), "ok": false, "space": space, "op": null,
        "error": {
            "code": denied.why.0, "message": denied.why.1, "rule": denied.rule,
            "refs": [], "missing": [], "next": denied.next,
        },
    })
}

pub(crate) fn no_more() -> More {
    More {
        limited: 0,
        withheld: Some(0),
        next: None,
    }
}
