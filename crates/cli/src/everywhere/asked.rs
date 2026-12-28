//! 端末の `acz redact --everywhere`。サーバーに頼んでも、直に行っても、ここで答えを作る。
//!
//! 画面では、見せたものを覚えて、そのとおりに消す。端末は、見る呼び出しと消す呼び出しが別なので、覚えられない。代わりに、消す前に
//! もう一度見て、件数を確かめないと取り違える場合（短い文字列、件数の変わった続き）だけ、見た件数を渡してもらう。

use std::collections::{BTreeMap, BTreeSet};

use acz_store::Everywhere;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::run::is_used_up;
use super::{ACZ, Home, Job, Looked, ORDER, Reach, Shown, Told, UNREACHABLE, UNREAD, skipped};
use crate::ask::Warning;
use crate::backup::Missing;
use crate::peers::Product;
use crate::redact::{Ask, Reply, person, refused};

/// `--everywhere` のときだけの指定。
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    /// 見たときの、製品ごとの件数。
    pub counts: Option<BTreeMap<String, u64>>,
    /// 読めないまま残し、ほかを先に消してよい製品。
    pub unread: BTreeSet<String>,
}

impl Wanted {
    /// `--count wmh=3,kbp=1,acz=5` と、`--accept-unread wmh,kbp`。
    pub fn read(count: Option<&str>, unread: Option<&str>) -> Result<Self, &'static str> {
        const COUNT: &str =
            "`--everywhere` の `--count` は、`wmh=3,kbp=1,acz=5` のように、製品ごとに書く";
        let one = |part: &str| {
            let (name, count) = part.split_once('=').ok_or(COUNT)?;
            let known = ORDER.contains(&name);
            let count = count.parse().map_err(|_| COUNT)?;
            known.then(|| (name.to_owned(), count)).ok_or(COUNT)
        };
        let counts = count.map(|text| {
            let all: Vec<(String, u64)> = text.split(',').map(one).collect::<Result<_, _>>()?;
            let count = all.len();
            let all: BTreeMap<_, _> = all.into_iter().collect();
            (all.len() == count).then_some(all).ok_or(COUNT)
        });
        let unread: BTreeSet<String> = unread
            .into_iter()
            .flat_map(|text| text.split(','))
            .map(str::to_owned)
            .collect();
        if unread.iter().any(|name| Product::named(name).is_none()) {
            return Err("`--accept-unread` には、`wmh`、`kbp` を書く");
        }
        Ok(Self {
            counts: counts.transpose()?,
            unread,
        })
    }
}

fn shown_name(product: &str) -> &'static str {
    Product::named(product).map_or("ACZ", Product::shown)
}

fn lacking(code: &str, field: &str, message: String) -> Reply {
    Reply::Refused {
        code: code.into(),
        message: message.clone(),
        rule: None,
        look_first: false,
        missing: vec![Missing {
            field: field.into(),
            message,
        }],
    }
}

/// わけを決める。続きなら、初めのもの。
fn reason_of(ask: &Ask, before: Option<&Everywhere>) -> Result<String, Reply> {
    let given = ask.reason.as_ref();
    let given = given.map(|reason| reason.text().trim().to_owned());
    match (before, given) {
        (Some(before), None) => Ok(before.reason.clone()),
        (Some(before), Some(given)) if given == before.reason => Ok(given),
        (Some(_), Some(_)) => {
            let say = "この操作IDの消去は、別のわけで始めてある。続けるなら、`--reason` を省く";
            Err(refused("op_mismatch", say, None))
        }
        (None, None) => {
            let say = "`--reason` で、消すわけを書く。WMHとKBPにも残る";
            Err(lacking("invalid_input", "reason", say.into()))
        }
        (None, Some(given)) => {
            let plain = !given.is_empty() && !given.contains(['\r', '\n']);
            if !plain || given.chars().count() > 240 {
                let say = "わけを、240文字までの1行で書く";
                return Err(lacking("invalid_input", "reason", say.into()));
            }
            Ok(given)
        }
    }
}

/// 頼まれたことを行う。終わるまで返さない。
pub fn carry_out<H: Home>(
    ask: Ask,
    wanted: &Wanted,
    user: Option<&str>,
    home: &H,
) -> Result<Reply, H::Stop> {
    let op = match person(&ask, user) {
        Ok(op) => op,
        Err(reply) => return Ok(reply),
    };
    if ask.continues.is_some() {
        let say = "`--everywhere` の続きは、`--continues` ではなく、同じ `--op` で行う";
        return Ok(refused("invalid_input", say, None));
    }
    let secrets = match ask.word.secrets() {
        Ok(secrets) => secrets,
        Err(why) => return Ok(refused("invalid_input", why, None)),
    };
    let before = home.before(op)?;
    let left = |one: &Everywhere| -> Vec<&'static str> {
        let is_left = |name: &&str| {
            let mut all = one.products.iter();
            all.any(|side| side.product == **name && !side.is_done())
        };
        ORDER.into_iter().filter(is_left).collect()
    };
    let reason = match ask.dry_run {
        true => String::new(),
        false => {
            let reason = match reason_of(&ask, before.as_ref()) {
                Ok(reason) => reason,
                Err(reply) => return Ok(reply),
            };
            if before.is_none() && secrets.touches(&reason) {
                let say =
                    "わけに、消す文字列か、その一部が入っている。わけは、ほかの製品にも渡して残す";
                return Ok(refused("invalid_input", say, None));
            }
            if let Some(before) = before.as_ref().filter(|one| left(one).is_empty()) {
                return Ok(ended(before));
            }
            reason
        }
    };
    let looked = super::look_everywhere(home, &ask.word)?;
    let seen = Shown::from(&looked);
    let linked = ORDER
        .into_iter()
        .filter(|name| seen.sides.contains_key(name));
    let names = before.as_ref().map_or_else(|| linked.collect(), left);
    // 違う文字列かもしれないので、呼ばない製品
    let gone = match &before {
        Some(before) => skipped(home, op, before, &looked)?,
        None => vec![],
    };
    // 読めた製品の、今の件数
    let now: BTreeMap<String, u64> = seen
        .counts(&names)
        .into_iter()
        .filter_map(|(name, count)| Some((name.to_owned(), count?)))
        .collect();
    let differs = before.as_ref().is_some_and(|before| {
        let shown = |name: &str| {
            let side = before.products.iter().find(|one| one.product == name);
            side.and_then(|one| one.shown)
        };
        now.iter().any(|(name, count)| shown(name) != Some(*count))
    });
    let needs_count = !names.is_empty() && (seen.short || differs);
    let mut accept: BTreeSet<String> = wanted
        .unread
        .iter()
        .map(|one| format!("{one}_unread"))
        .collect();
    accept.extend(ask.accept_unreachable.then(|| UNREACHABLE.to_owned()));
    let needs = seen.needs(&names, &accept);
    if ask.dry_run {
        return Ok(tried(looked, before.as_ref(), &gone, needs_count, &needs));
    }
    if seen.is_blind(&names) {
        let say = "ACZのデータを、終わりまで読めない。まだ何も消していない";
        return Ok(refused("unavailable", say, None));
    }
    if let Some(need) = needs.first() {
        let unread = UNREAD.iter().find(|(_, word)| word == need);
        let (field, say) = match unread {
            None => (
                "accept_unreachable",
                "使えない控えか、壊れて移したDBがあり、その中は消せない。承知の上で続けるなら、`--accept-unreachable` を付ける。まだ何も消していない".to_owned(),
            ),
            Some((name, _)) => (
                "accept_unread",
                format!("{0}を読めないので、{0}では消せない。ほかを先に消すなら、`--accept-unread {name}` を付ける。まだ何も消していない", shown_name(name)),
            ),
        };
        return Ok(lacking("blocked", field, say));
    }
    // 呼ばない製品の件数は、書いても、書かなくてもよい
    let matches = |counts: &BTreeMap<String, u64>| {
        let is_gone = |name: &str| gone.contains(&name);
        let left = |all: &BTreeMap<String, u64>| {
            let all = all.iter().filter(|(name, _)| !is_gone(name));
            all.map(|(name, count)| (name.clone(), *count))
                .collect::<BTreeMap<_, _>>()
        };
        left(counts) == left(&now)
    };
    let given = wanted.counts.as_ref();
    if given.map_or(needs_count, |counts| !matches(counts)) {
        let how = (given.is_some(), seen.short);
        return Ok(uncounted(&now, before.as_ref(), &gone, how));
    }
    let begun = home.alone(op, || {
        if before.is_none() {
            home.begin(op, &reason, &seen.counts(&names))?;
        }
        let started = home.before(op)?.ok_or_else(H::broken)?;
        let resumed = before.is_some();
        let job = Job {
            op,
            word: ask.word,
            seen,
            reason,
            accept_unreachable: ask.accept_unreachable,
            attachments: vec![],
            before: before.unwrap_or(started),
            resumed,
        };
        job.run(home, &names);
        Ok(())
    })?;
    begun?;
    let done = home.before(op)?.ok_or_else(H::broken)?;
    Ok(ended(&done))
}

/// 続きで見つからない製品について言うこと。
fn lost(before: Option<&Everywhere>, name: &str) -> String {
    let mut all = before.iter().flat_map(|one| &one.products);
    let side = all.find(|one| one.product == name);
    if side.is_some_and(is_used_up) {
        return "前の続きで、何も見つからないまま、この操作IDを使っている。この操作では、もう消せない。残っているかもしれないなら、新しい消去として始める".into();
    }
    let first = match side.and_then(|one| one.shown) {
        Some(count) => format!("初めは{count}件あったが"),
        None => "初めは見られなかったが".into(),
    };
    format!("{first}、この文字列では見つからない。違う文字列かもしれないので、続けても消さない")
}

/// 件数を確かめないと、消してよいか決められない。`gone` は、件数を渡されても呼ばない製品なので、渡すように勧めない
fn uncounted(
    now: &BTreeMap<String, u64>,
    before: Option<&Everywhere>,
    gone: &[&str],
    (given, short): (bool, bool),
) -> Reply {
    let is_gone = |name: &String| gone.contains(&name.as_str());
    let left = now.iter().filter(|(name, _)| !is_gone(name));
    let left: Vec<_> = left
        .map(|(name, count)| format!("{name}={count}"))
        .collect();
    let mut says: Vec<_> = gone
        .iter()
        .map(|name| format!("{}は、{}", shown_name(name), lost(before, name)))
        .collect();
    let field = if left.is_empty() { "match" } else { "count" };
    if !left.is_empty() {
        let why = match (given, short) {
            (true, _) => "渡された件数と違う",
            (_, true) => "短い文字列なので、消す前に件数を確かめる",
            _ if !gone.is_empty() => "ほかの製品で続けるなら、消す前に件数を確かめる",
            _ => "初めに見せた件数と違う。先に消した製品の写しが減ったか、文字列が違うかもしれない",
        };
        let left = left.join(",");
        says.push(format!(
            "{why}。`--dry-run` で見直し、合っていれば `--count {left}` を付ける"
        ));
    }
    let message = format!("{}。まだ何も消していない", says.join("。"));
    Reply::Refused {
        code: "blocked".into(),
        message: message.clone(),
        rule: Some("ACZ-46".into()),
        look_first: true,
        missing: vec![Missing {
            field: field.into(),
            message,
        }],
    }
}

/// ACZの項目は、付けないときと同じ形。
fn own(found: &Value, outside: &Value) -> Value {
    let plain =
        |one: &Value| json!({ "kind": one["kind"], "place": one["place"], "at": one["at"] });
    let outside: Vec<_> = outside
        .as_array()
        .into_iter()
        .flatten()
        .map(plain)
        .collect();
    let found = found.as_array().cloned().unwrap_or_default();
    json!({ "found": found, "outside": outside })
}

/// KBPの `index_unavailable`
const UNSEARCHED: &str = "索引を開けないか、まだ読んでいないものがあるので、取り込み元の文書と、WMHの報告と文書に、同じ文字列があるかを調べきれていない。端末で `kbp sync` を実行してから、もう一度、消す文字列を探す（画面の「秘密を消す」か、`acz redact --everywhere --match - --dry-run`）。`kbp search <語>` でも確かめられるが、語は端末の履歴に残る";

fn named(product: &str, warnings: &Value) -> Vec<Warning> {
    let all: Vec<Warning> = serde_json::from_value(warnings.clone()).unwrap_or_default();
    let name = shown_name(product);
    all.into_iter()
        .map(|one| {
            // KBPの文は、KBPのコマンドを語だけで言う。ACZだけを使う人にも、何をするかが分かるように言い直す
            let message = match (product, one.code.as_str()) {
                ("kbp", "index_unavailable") => UNSEARCHED,
                _ => &one.message,
            };
            Warning {
                message: format!("{name}：{message}"),
                ..one
            }
        })
        .collect()
}

/// 見た結果。
fn tried(
    looked: Looked,
    before: Option<&Everywhere>,
    gone: &[&str],
    needs_count: bool,
    needs: &[&str],
) -> Reply {
    let mut warnings = vec![];
    let mut data = own(&Value::Null, &Value::Null);
    data["pending"] = json!(true);
    let mut products = vec![];
    for (name, side) in looked.sides {
        let mut one = json!({ "product": name });
        match side {
            Reach::Unlinked => one["state"] = json!("unlinked"),
            Reach::Unavailable(why) => {
                one["state"] = json!("unavailable");
                one["why"] = json!(why);
            }
            Reach::Read(told) => {
                one["state"] = json!("read");
                warnings.extend(named(name, &json!(told.warnings)));
                if name == ACZ {
                    data = own(&json!(told.found), &json!(told.outside));
                    data["pending"] = json!(told.pending);
                }
                add(&mut one, &told);
            }
        }
        let mut sides = before.iter().flat_map(|one| &one.products);
        if let Some(side) = sides.find(|one| one.product == name) {
            one["before"] = json!({ "state": side.state, "shown": side.shown });
        }
        if gone.contains(&name) {
            one["unsure"] = json!(true);
            warnings.push(Warning {
                code: "not_checked".into(),
                message: format!("{}：{}", shown_name(name), lost(before, name)),
                reference: None,
            });
        }
        products.push(one);
    }
    data["erased"] = json!(false);
    data["backups_erased"] = json!(0);
    data["products"] = products.into();
    data["needs_count"] = json!(needs_count);
    data["needs"] = json!(needs);
    Reply::Done { data, warnings }
}

fn add(one: &mut Value, told: &Told) {
    let all = json!(told);
    for (key, value) in all.as_object().into_iter().flatten() {
        if key != "warnings" {
            one[key] = value.clone();
        }
    }
}

/// 残してある様子から作る。送り直しにも、同じ答えになる。
fn ended(row: &Everywhere) -> Reply {
    let mut warnings = vec![];
    let mut products = vec![];
    let mut data = own(&Value::Null, &Value::Null);
    (data["erased"], data["backups_erased"]) = (json!(false), json!(0));
    for side in &row.products {
        let name = shown_name(&side.product);
        let mut say = |code: &str, message: String| {
            warnings.push(Warning {
                code: code.into(),
                message: format!("{name}：{message}"),
                reference: None,
            });
        };
        let result = side.result.clone().unwrap_or_else(|| json!({}));
        if !side.is_done() {
            let why = result["why"].as_str().map(|why| format!("（{why}）"));
            let next = match is_used_up(side) {
                true => "新しい操作IDで、初めから消す".into(),
                false => format!("同じ文字列と `--op {}` で続ける", row.op),
            };
            let close =
                "消えたと分かっているなら、画面の「秘密を消す」の「一覧から閉じる」で閉じられる";
            let why = why.unwrap_or_default();
            let message = format!("まだ消し終えていない{why}。{next}。{close}");
            say("erasure_unfinished", message);
        }
        if result["unsure"] == true {
            let say_ = "続きでは、何も見つからなかった。消えたのか、文字列が違うのかは分からない";
            say("not_checked", say_.into());
        }
        if let Some(count) = result["again"].as_u64() {
            say(
                "not_erased",
                format!("消した後に、また書かれている（{count}件）"),
            );
        }
        if result["unchecked"] == true {
            say(
                "not_checked",
                "消した後に、残っていないかを確かめられなかった".into(),
            );
        }
        warnings.extend(named(&side.product, &result["warnings"]));
        if side.product == ACZ {
            let count = result["backups_erased"].as_u64().unwrap_or(0);
            data = own(&result["found"], &result["outside"]);
            // 何も当たらなければ、消していない
            let hit = data["found"]
                .as_array()
                .is_some_and(|found| !found.is_empty());
            data["erased"] = json!(hit && matches!(side.state.as_str(), "done" | "pending"));
            data["backups_erased"] = json!(count);
        }
        let mut one = json!({ "product": side.product, "state": side.state, "shown": side.shown });
        for (key, value) in result.as_object().into_iter().flatten() {
            if key != "warnings" {
                one[key] = value.clone();
            }
        }
        products.push(one);
    }
    data["pending"] = json!(!row.products.iter().all(acz_store::ErasingSide::is_done));
    data["products"] = products.into();
    Reply::Done { data, warnings }
}
