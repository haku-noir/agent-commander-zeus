//! 3製品の控えを、一つの組にする（docs/DETAIL.md 11章「控え、復元、書き出し」）。サーバーと端末が、同じものを使う。
//!
//! - 組の番号は、ACZの控えの番号。先にACZの分を写し終え、その番号を操作IDにして、WMHとKBPに頼む。返事を受け取れずに頼み
//!   直しても、二つ目はできない。
//! - 一つ取れるごとに、組の記録に足す。途中で落ちても、足りない分だけを後で取れる。
//! - 記録には、ACZの決めた記号と、番号、時刻、位置だけを書く。相手の文は、呼んだ側に返すだけ。

use std::time::{Duration, Instant};

use acz_store::{BackupInfo, Backups, SetMember, StoreError, SystemSource, TheirBackup, Ulid};
use serde_json::Value;

use crate::peers::{Call, Failed, Peers, Product, Version};

/// 一つの製品の控えを待つ上限。大きなDBでも、写し終えられるように
const LIMIT: Duration = Duration::from_secs(5 * 60);

/// 欠けた製品。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lack {
    pub product: Product,
    /// `unavailable`、`product_mismatch`、`unknown`、`no_data`、`busy`、`refused`、`no_actor`、`unreadable`
    pub why: &'static str,
    /// 相手の文。残さずに、その場で示す
    pub said: String,
}

/// 組に、まだ控えのない製品。
pub fn lacking(set: &BackupInfo, linked: &[Product]) -> Vec<Product> {
    let has = |product: &Product| {
        let mut all = set.together.iter();
        all.any(|one| one.product == product.name() && one.backup.is_some())
    };
    linked.iter().filter(|one| !has(one)).copied().collect()
}

/// `linked` のうち、まだない分を取り、組に足す。`by` は、製品ごとの、自動処理の名乗り。
pub fn join(
    peers: &Peers,
    backups: &Backups,
    mut set: BackupInfo,
    linked: &[Product],
    by: &dyn Fn(Product) -> Option<String>,
) -> Result<(BackupInfo, Vec<Lack>), StoreError> {
    let op = set.id.parse::<Ulid>().map_err(|_| StoreError::NoBackup)?;
    let mut lacks = vec![];
    for product in lacking(&set, linked) {
        let tried_at = SystemSource.now();
        let made = make(peers, product, op, by(product).as_deref());
        let missing = made.as_ref().err().map(|lack| lack.why.to_owned());
        let one = SetMember {
            product: product.name().into(),
            missing,
            tried_at,
            backup: match made {
                Ok(backup) => Some(backup),
                Err(lack) => {
                    lacks.push(lack);
                    None
                }
            },
        };
        set = backups.join(&set.id, one)?;
    }
    Ok((set, lacks))
}

fn make(peers: &Peers, product: Product, op: Ulid, by: Option<&str>) -> Result<TheirBackup, Lack> {
    let lack = |why, said: &str| Lack {
        product,
        why,
        said: said.into(),
    };
    let Some(by) = by else {
        return Err(lack("no_actor", "自動処理の担当が、まだない"));
    };
    let until = Instant::now() + LIMIT;
    let call = Call {
        words: &["backup", "create"],
        by: Some(by),
        reader: Some("index"),
        op: Some(op),
        input: None,
        until,
    };
    let reply = peers.call_long(product, call).map_err(|failed| {
        let why = match &failed {
            Failed::NotCalled(_) => "unavailable",
            Failed::OtherVersion(_) => "product_mismatch",
            Failed::Unknown(_) => "unknown",
            Failed::NoData(_) => "no_data",
            Failed::Refused { code, .. } => match code.as_str() {
                "busy" => "busy",
                "unavailable" => "unavailable",
                _ => "refused",
            },
        };
        lack(why, failed.why())
    })?;
    let version = match peers.version(product, until) {
        Version::Fits(version) => version,
        _ => String::new(),
    };
    read(&reply.data["backup"], version).ok_or_else(|| lack("unreadable", "返事を読めない"))
}

/// 約束の形のものだけを受ける。記録に、ほかの文字を入れない
fn read(backup: &Value, version: String) -> Option<TheirBackup> {
    let plain = |value: &Value, more: &str, most: usize| {
        let text = value.as_str()?;
        let fits = |one: char| one.is_ascii_alphanumeric() || more.contains(one);
        ((1..=most).contains(&text.len()) && text.chars().all(fits)).then(|| text.to_owned())
    };
    let id = plain(&backup["id"], "", 26)?;
    id.parse::<Ulid>().ok()?;
    Some(TheirBackup {
        id,
        at: plain(&backup["at"], "-:.", 40)?,
        position: plain(&backup["position"], ":", 100)?,
        version: plain(&version.into(), ".-+", 40).unwrap_or_default(),
    })
}

/// わけを、文にする。
pub fn why(symbol: &str) -> &'static str {
    match symbol {
        "unavailable" => "届かない",
        "product_mismatch" => "版が合わない",
        "unknown" => "返事がなく、取れたか分からない",
        "no_data" => "データが、まだない",
        "busy" => "ほかの操作が、データを使っている",
        "refused" => "断られた",
        "no_actor" => "自動処理の担当が、まだない",
        _ => "返事を読めない",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_promised_form_is_kept_in_a_set() {
        let good = json!({ "id": "01QAP8QZ0021Y437ZX1PCGV5ZZ", "at": "2030-04-01T10:40:00.000Z",
            "position": "01QAP30VM0WSGZ9J9NX2JTGCT9:412", "place": "架空の場所" });
        let kept = read(&good, "0.1.0".into()).unwrap();
        assert!(!format!("{kept:?}").contains("架空"));
        for (name, value) in [
            ("id", json!("x")),
            ("id", Value::Null),
            ("at", json!("架空の時刻")),
            ("position", json!("一つ目 二つ目")),
        ] {
            let mut odd = good.clone();
            odd[name] = value;
            assert_eq!(read(&odd, "0.1.0".into()), None, "{odd}");
        }
    }
}
