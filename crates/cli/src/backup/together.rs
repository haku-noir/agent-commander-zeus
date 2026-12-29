//! 組に入っている、WMHとKBPの控えを、確かめる・戻す（docs/DETAIL.md 11章「控え、復元、書き出し」）。
//!
//! - 戻す前に、選んだ製品のすべてで試す。一つでも戻せなければ、どれも戻さない。
//! - 戻すのは、WMH、KBP、ACZの順。操作IDは3つとも同じ。途中で止まっても、同じ操作IDで続きから戻せる。済んだ製品は、最初の
//!   結果を返す。次の組を選ぶための履歴は、相手を戻すたびに確定する。
//! - 相手の返事のうち、返すのは、約束の項目だけ。

use std::time::{Duration, Instant};

use acz_rules::{PeerRestore, earlier_key};
use acz_store::{
    BackupInfo, DataRoot, RestoreHold, Restoring, SetMember, StoreError, Ulid, peer_place,
    peer_restores, time_ms,
};
use serde_json::{Value, json};

use super::{Lack, Missing, Reply, Warning, refused};
use crate::peers::{Call, Failed, Peers, Product, Reply as Said};
use crate::sets;

/// 試しと、一覧と、確かめを待つ上限。
const LOOK: Duration = Duration::from_secs(5 * 60);
/// 断る文に添えるだけの一覧を待つ上限。
const SOON: Duration = Duration::from_secs(10);
/// 戻し終えるのを待つ上限。
const RESTORE: Duration = Duration::from_secs(30 * 60);

/// 何を戻すか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Chosen {
    /// WMH、KBPの順。
    pub theirs: Vec<Product>,
    pub acz: bool,
}

impl Chosen {
    pub const ACZ: Self = Self {
        theirs: vec![],
        acz: true,
    };

    /// `--only` に書く形。
    pub fn text(&self) -> String {
        let theirs = self.theirs.iter().map(|one| one.name());
        let all: Vec<_> = theirs.chain(self.acz.then_some("acz")).collect();
        all.join(",")
    }
}

/// 組に、取れた控えがある製品。
fn taken(set: &BackupInfo) -> Vec<Product> {
    let has = |product: &Product| member(set, *product).is_some_and(|one| one.backup.is_some());
    Product::ALL.into_iter().filter(has).collect()
}

fn member(set: &BackupInfo, product: Product) -> Option<&SetMember> {
    let mut all = set.together.iter();
    all.find(|one| one.product == product.name())
}

pub(super) enum Choice {
    InSet,
    Missing(Option<Theirs>),
    Unknown,
}

type Nearest<'a> = dyn Fn(Product) -> Choice + 'a;

/// 選べるもののすべてと、組の分がない製品について言うこと。
fn choices(set: &BackupInfo, placed: bool, nearest: &Nearest<'_>) -> (Chosen, String) {
    let mut whole = Chosen::ACZ;
    let mut notes = String::new();
    for product in Product::ALL.into_iter().filter(|_| !placed) {
        let Some(member) = member(set, product) else {
            continue;
        };
        let name = product.shown();
        let why = if member.backup.is_none() {
            "取れていない"
        } else {
            "もうない"
        };
        match nearest(product) {
            Choice::InSet => {}
            Choice::Missing(None) => {
                notes += &format!("。{name}の分は{why}。代わりに使える前の控えもない");
                continue;
            }
            Choice::Missing(Some(one)) => {
                let apart = distance(minutes_apart(set, &one.at).unwrap_or(0));
                notes += &format!(
                    "。{name}の分は{why}。選ぶと、その前の控え（{}。{apart}）で戻す",
                    one.at
                );
                if one.changed {
                    notes += &format!("。{RETURNING}");
                }
            }
            Choice::Unknown => {
                notes += &format!("。{name}の分は{why}。前の控えがあるかは、今は確かめられない");
            }
        }
        whole.theirs.push(product);
    }
    (whole, notes)
}

/// `--only` を読む。組にWMHかKBPの控えがあるのに、書いてなければ断る。`placed` は、ほかの場所の控え。`nothing` は、何も
/// 戻していないことを言う文。
pub(super) fn chosen(
    only: Option<&str>,
    set: &BackupInfo,
    placed: bool,
    nearest: &Nearest<'_>,
    nothing: &str,
) -> Result<Chosen, Reply> {
    let taken = taken(set);
    let refuse = |message: String| {
        let (whole, notes) = choices(set, placed, nearest);
        let mut next = vec![format!("backup restore --only {}", whole.text())];
        let mut field = "ACZだけなら `--only acz`".to_owned();
        if whole != Chosen::ACZ {
            field = format!("全部なら `--only {}`、{field}", whole.text());
            next.push("backup restore --only acz".into());
        }
        Reply::Refused {
            code: "invalid_input".into(),
            message: format!("{message}{notes}。{nothing}"),
            missing: vec![Missing {
                field: "only".into(),
                message: field,
            }],
            next,
        }
    };
    let Some(only) = only else {
        if taken.is_empty() {
            return Ok(Chosen::ACZ);
        }
        let names: Vec<_> = taken.iter().map(|one| one.shown()).collect();
        let names = names.join("と");
        return Err(refuse(format!(
            "この控えには、{names}の控えも入っている。何を戻すかを `--only` で選ぶ"
        )));
    };
    let mut words: Vec<&str> = only.split(',').map(str::trim).collect();
    let count = words.len();
    words.sort_unstable();
    words.dedup();
    let known = |word: &&str| *word == "acz" || Product::named(word).is_some();
    if words.len() != count || !words.iter().all(known) {
        let say = "`--only` には、`wmh`、`kbp`、`acz` を、重ねずに `,` で並べる";
        return Err(refuse(say.into()));
    }
    let wants = |name: &str| words.contains(&name);
    let theirs = Product::ALL.into_iter().filter(|one| wants(one.name()));
    let chosen = Chosen {
        theirs: theirs.collect(),
        acz: wants("acz"),
    };
    if placed && !chosen.theirs.is_empty() {
        let say = format!("ほかの場所の控えから戻せるのは、ACZだけ。{nothing}");
        return Err(refused("unsupported", say));
    }
    let apart = chosen.theirs.iter();
    if let Some(none) = apart
        .copied()
        .find(|product| member(set, *product).is_none())
    {
        let say = format!("この控えを取ったとき、{}はつないでいなかった", none.shown());
        return Err(refuse(say));
    }
    Ok(chosen)
}

/// ACZの控えから、何分後に取ったか。前なら負。
fn minutes_apart(set: &BackupInfo, at: &str) -> Option<i64> {
    let ms = |text: &str| time_ms(text).map(u64::cast_signed);
    Some((ms(at)? - ms(&set.at)?).div_euclid(60_000))
}

/// 組の記録にある、WMHとKBPの控え。
pub(super) fn listed(set: &BackupInfo) -> Vec<Value> {
    let all = Product::ALL.into_iter();
    let all = all.filter_map(|product| member(set, product));
    let one = |one: &SetMember| {
        let kept = one.backup.as_ref();
        json!({
            "product": one.product,
            "id": kept.map(|kept| &kept.id),
            "at": kept.map(|kept| &kept.at),
            "position": kept.map(|kept| &kept.position),
            "version": kept.map(|kept| &kept.version),
            "minutes_apart": kept.and_then(|kept| minutes_apart(set, &kept.at)),
            "missing": one.missing,
        })
    };
    all.map(one).collect()
}

/// 相手の控えの、番号と時刻。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Theirs {
    id: String,
    at: String,
    changed: bool,
}

const RETURNING: &str =
    "この控えの後に製品を控えから戻している。そのとき捨てた内容が戻ることがある";

fn generation(position: &Value) -> Option<&str> {
    let (generation, number) = position.as_str()?.split_once(':')?;
    number.parse::<u64>().ok()?;
    (!generation.is_empty()).then_some(generation)
}

/// 相手を、利用者として呼ぶ。
pub(super) struct Callers<'a> {
    pub root: &'a DataRoot,
    pub peers: &'a Peers,
    pub by: &'a dyn Fn(Product) -> Option<String>,
}

impl Callers<'_> {
    fn call(
        &self,
        product: Product,
        words: &[&str],
        op: Option<(Ulid, &Value)>,
        limit: Duration,
    ) -> Result<Said, Failed> {
        let by = (self.by)(product);
        let call = Call {
            words,
            by: by.as_deref(),
            reader: Some("human"),
            op: op.map(|(op, _)| op),
            input: op.map(|(_, input)| input),
            until: Instant::now() + limit,
        };
        self.peers.call_long(product, call)
    }

    fn history(&self, product: Product, op: Option<Ulid>) -> Result<Vec<PeerRestore>, Failed> {
        peer_restores(self.root, product.name(), op).map_err(|error| {
            let why = match error {
                StoreError::Restoring => "前に戻した結果が分からない。同じ指定と同じ操作IDで続ける",
                _ => "控えから戻した記録を読めない。記録を確かめる",
            };
            Failed::NotCalled(why.into())
        })
    }

    /// 一覧の順は製品ごとに違う。同時刻なら戻し先、次に番号の大きい方。
    fn nearest(
        &self,
        product: Product,
        set: &BackupInfo,
        history: &[PeerRestore],
        limit: Duration,
    ) -> Result<Option<Theirs>, Failed> {
        let at = time_ms(&set.at).ok_or_else(|| Failed::NotCalled("組の時刻を読めない".into()))?;
        let said = self.call(product, &["backup", "list"], None, limit)?;
        let all = said.data["backups"].as_array().into_iter().flatten();
        let gone = member(set, product).and_then(|one| one.backup.as_ref());
        let keyed = all.filter_map(|value| {
            if gone.is_some_and(|kept| value["id"] == kept.id) {
                return None;
            }
            let id = value["id"].as_str()?.parse::<Ulid>().ok()?.number();
            let when = time_ms(value["at"].as_str()?)?;
            let place = value["place"].as_str().map(peer_place);
            let order = earlier_key(history, at, id, when, place)?;
            Some(((order, id), value))
        });
        let best = keyed.max_by_key(|(order, _)| *order);
        let Some((_, value)) = best else {
            return Ok(None);
        };
        // --after を渡さない changes は今の位置だけ。世代が不明でも、戻すことはできる。
        let changed = generation(&value["position"]).is_some_and(|old| {
            self.call(product, &["changes"], None, SOON)
                .is_ok_and(|now| {
                    generation(&now.data["position"]).is_some_and(|current| current != old)
                })
        });
        Ok(Some(Theirs {
            id: value["id"].as_str().expect("番号を確認済み").into(),
            at: value["at"].as_str().expect("時刻を確認済み").into(),
            changed,
        }))
    }

    /// 選び方を示すときも、組の分が既になければ代わりを探す。
    pub fn alternative(&self, product: Product, set: &BackupInfo) -> Choice {
        let own = member(set, product).and_then(|one| one.backup.as_ref());
        if let Some(kept) = own {
            let checked = self.call(product, &["backup", "verify", &kept.id], None, SOON);
            if !matches!(checked, Err(ref failed) if is_refused(failed, &["not_found"])) {
                return Choice::InSet;
            }
        }
        match self
            .history(product, None)
            .and_then(|history| self.nearest(product, set, &history, SOON))
        {
            Ok(one) => Choice::Missing(one),
            Err(_) => Choice::Unknown,
        }
    }

    /// 組の中の、WMHとKBPの控えを確かめる。確かめられなければ `null`。
    pub fn check(&self, set: &BackupInfo) -> Vec<Value> {
        let all = Product::ALL.into_iter();
        let all = all.filter_map(|product| Some((product, member(set, product)?)));
        all.map(|(product, one)| self.check_one(product, one, set))
            .collect()
    }

    fn check_one(&self, product: Product, one: &SetMember, set: &BackupInfo) -> Value {
        let unknown = |failed: &Failed| {
            let say = format!("{}に確かめられない（{}）", product.shown(), failed.why());
            (Value::Null, json!([say]))
        };
        let gone = match &one.backup {
            None => {
                let why = sets::why(one.missing.as_deref().unwrap_or_default());
                format!("取れていない（{why}）")
            }
            Some(kept) => match self.call(product, &["backup", "verify", &kept.id], None, LOOK) {
                Ok(said) => {
                    let good = said.data["good"].as_bool();
                    return shown_check(
                        product,
                        (good.into(), said.data["problems"].clone()),
                        None,
                    );
                }
                Err(Failed::Refused { code, .. }) if code == "not_found" => {
                    "控えが、もうない".into()
                }
                Err(failed) => return shown_check(product, unknown(&failed), None),
            },
        };
        // 一覧を読めなくても、取れていないか、もうないことは分かっている
        let nearest = self
            .history(product, None)
            .and_then(|history| self.nearest(product, set, &history, LOOK));
        let mut problems = vec![gone];
        let nearest = match nearest {
            Ok(one) => one,
            Err(failed) => {
                problems.push(format!("前の控えを確かめられない（{}）", failed.why()));
                None
            }
        };
        if nearest.as_ref().is_some_and(|one| one.changed) {
            problems.push(RETURNING.into());
        }
        let nearest = nearest.map(|one| {
            json!({ "id": one.id, "at": one.at, "minutes_apart": minutes_apart(set, &one.at) })
        });
        shown_check(product, (false.into(), json!(problems)), nearest)
    }
}

fn shown_check(
    product: Product,
    (good, problems): (Value, Value),
    nearest: Option<Value>,
) -> Value {
    json!({ "product": product.name(), "good": good, "problems": problems, "nearest": nearest })
}

/// 一つの製品を、試したか、戻した結果。
#[derive(Debug, Clone)]
pub(super) struct Part {
    product: Product,
    backup: Theirs,
    /// 組の分か。偽なら、それより前の控え。
    in_set: bool,
    /// 控えの後に厳しくしたことと消したことが、すべて分かるか。
    complete: bool,
    /// 戻すと、今の担当がWMHからいなくなる。
    relink: bool,
    data: Value,
    done: bool,
    /// 前の回に、同じ操作IDで戻し終えている。
    before: bool,
}

/// 断るか、止まったわけ。
pub(super) struct Stop {
    pub code: String,
    pub message: String,
}

impl Stop {
    fn of(product: Product, failed: &Failed) -> Self {
        let code = match failed {
            Failed::NotCalled(_) | Failed::Unknown(_) | Failed::NoData(_) => "unavailable",
            Failed::OtherVersion(_) => "unsupported",
            Failed::Refused { code, .. } => code,
        };
        let why = failed.why();
        let message = match failed {
            Failed::Unknown(_) => format!("{}の返事がない（{why}）", product.shown()),
            _ => format!("{}を戻せない（{why}）", product.shown()),
        };
        Self {
            code: code.into(),
            message,
        }
    }
}

fn wish(backup: &Theirs, accept: bool) -> Value {
    match accept {
        true => json!({ "backup": backup.id, "accept_loss": true }),
        false => json!({ "backup": backup.id }),
    }
}

fn is_refused(failed: &Failed, with: &[&str]) -> bool {
    matches!(failed, Failed::Refused { code, .. } if with.contains(&code.as_str()))
}

impl Callers<'_> {
    /// 何も変えずに試す。`actors` は、戻した後もWMHにいないと困る担当。
    pub fn rehearse(
        &self,
        product: Product,
        set: &BackupInfo,
        actors: &[String],
        op: Ulid,
    ) -> Result<Part, Stop> {
        let stop = |failed: Failed| Stop::of(product, &failed);
        let history = self.history(product, Some(op)).map_err(stop)?;
        let own = member(set, product).and_then(|one| one.backup.as_ref());
        let own = own.map(|kept| Theirs {
            id: kept.id.clone(),
            at: kept.at.clone(),
            changed: false,
        });
        let tried = own.map(|own| (self.try_one(product, &own, op), own));
        let (backup, in_set, (complete, data)) = match tried {
            Some((Ok(found), own)) => (own, true, found),
            Some((Err(failed), _)) if !is_refused(&failed, &["not_found"]) => {
                return Err(stop(failed));
            }
            _ => {
                let nearest = self.nearest(product, set, &history, LOOK).map_err(stop)?;
                let nearest = nearest.ok_or_else(|| Stop {
                    code: "not_found".into(),
                    message: format!("{}に、使える控えがない", product.shown()),
                })?;
                let found = self.try_one(product, &nearest, op).map_err(stop)?;
                (nearest, false, found)
            }
        };
        let later = |actor: &String| {
            let id = actor.strip_prefix("wmh:actor/")?.parse::<Ulid>().ok()?;
            // 番号の上の48ビットは、作った時刻
            let made = u64::try_from(id.number() >> 80).ok()?;
            Some(made > time_ms(&backup.at)?)
        };
        let relink = product == Product::Wmh && actors.iter().any(|one| later(one) == Some(true));
        Ok(Part {
            product,
            backup,
            in_set,
            complete,
            relink,
            // 済んだ操作を試すと、最初の結果が返る。まだなら `null`
            done: data["position"].is_string(),
            before: data["position"].is_string(),
            data,
        })
    }

    /// すべては分からないことを示すために、断られたら、承知したことにして試し直す。前に承知して済ませた操作の続きでも、
    /// 承知の有無が違えば断られる
    fn try_one(&self, product: Product, one: &Theirs, op: Ulid) -> Result<(bool, Value), Failed> {
        let words = ["backup", "restore", "--dry-run"];
        let ask = |accept| self.call(product, &words, Some((op, &wish(one, accept))), LOOK);
        let some = |data: &Value, key: &str| data[key].as_u64().is_some_and(|count| count > 0);
        match ask(false) {
            // KBPは、断らずに、分からないものの数を返す
            Ok(said) => {
                let lacks = some(&said.data, "unknown_count") || some(&said.data, "unknown_texts");
                Ok((said.data["complete"] != false && !lacks, said.data))
            }
            Err(failed) if is_refused(&failed, &["blocked", "op_mismatch"]) => {
                ask(true).map(|said| (false, said.data)).map_err(|_| failed)
            }
            Err(failed) => Err(failed),
        }
    }

    /// 戻す。同じ操作IDで済んでいれば、最初の結果が返る。
    pub fn restore(&self, hold: &RestoreHold, part: &mut Part, op: Ulid) -> Result<(), Stop> {
        let product = part.product.name();
        let save_error = |error: StoreError| Stop {
            code: error.code().into(),
            message: format!(
                "{}を戻す記録を保存できない。{}",
                part.product.shown(),
                super::stored(&error)
            ),
        };
        hold.begin_peer(product, op, &part.backup.id, &part.backup.at)
            .map_err(save_error)?;
        let words = ["backup", "restore"];
        let ask = |accept| {
            let input = wish(&part.backup, accept);
            self.call(part.product, &words, Some((op, &input)), RESTORE)
        };
        let said = match ask(!part.complete) {
            // 前に、承知の有無を変えて済ませてある。まだなら、こうは断られないので、新しく戻すことはない
            Err(failed) if is_refused(&failed, &["op_mismatch"]) => {
                ask(part.complete).map_err(|second| match second {
                    Failed::Unknown(_) | Failed::OtherVersion(_) => second,
                    _ => failed,
                })
            }
            said => said,
        };
        part.data = match said {
            Ok(said) => said.data,
            Err(failed) => {
                if !part.before && !matches!(failed, Failed::Unknown(_) | Failed::OtherVersion(_)) {
                    hold.finish_peer(product, op, Err(())).map_err(save_error)?;
                }
                return Err(Stop::of(part.product, &failed));
            }
        };
        part.done = true;
        hold.finish_peer(product, op, Ok(part.data["previous_place"].as_str()))
            .map_err(save_error)
    }
}

impl Part {
    /// 前の回で戻し終えていると分かったもの。
    pub fn was_done(&self) -> bool {
        self.before
    }

    /// まだ戻していないと言えるか。試しの返事に位置の項目がない版では、済んだかが分からない
    pub fn is_untouched(&self) -> bool {
        !self.before && self.data.get("position").is_some_and(Value::is_null)
    }

    /// 承知（`--accept-loss`）が要るわけ。要らないか、済んでいれば `None`。
    pub fn doubts(&self) -> Option<String> {
        if self.before {
            return None;
        }
        let mut all = vec![];
        if !self.in_set {
            all.push("組の分がなく、それより前の控えを使う");
            if self.backup.changed {
                all.push(RETURNING);
            }
        }
        if !self.complete {
            all.push("控えの後に厳しくしたものと消したものが、すべては分からない");
        }
        if self.relink {
            all.push("戻すと、今の担当がWMHからいなくなり、つなぎ直しが要る");
        }
        (!all.is_empty()).then(|| {
            let mut reason = format!("{}：{}", self.product.shown(), all.join("。"));
            if !self.in_set {
                reason += &format!("（控え {}、{}）", self.backup.id, self.backup.at);
            }
            reason
        })
    }

    pub fn generation_warning(&self) -> Option<Warning> {
        (!self.before && self.backup.changed).then(|| Warning {
            code: "restore_generation".into(),
            message: format!("{}：{RETURNING}", self.product.shown()),
            reference: None,
        })
    }

    pub fn shown(&self, set: &BackupInfo) -> Value {
        json!({
            "product": self.product.name(),
            "state": if self.done { "restored" } else { "tried" },
            "backup": { "id": self.backup.id, "at": self.backup.at },
            "in_set": self.in_set,
            "minutes_apart": minutes_apart(set, &self.backup.at),
            "position": if self.done { self.data["position"].clone() } else { Value::Null },
            "numbers": self.data["numbers"],
            "reapplied": self.data["reapplied"],
            "previous_place": if self.done { self.data["previous_place"].clone() } else { Value::Null },
            "complete": self.complete,
            "relink": self.relink,
            "accept_loss": self.doubts().is_some(),
        })
    }
}

/// 同じ操作IDでの、続きの指定。
pub(super) fn again(chosen: &Chosen, op: Ulid, accept: bool) -> String {
    let accept = if accept { " --accept-loss" } else { "" };
    format!("backup restore --only {}{accept} --op {op}", chosen.text())
}

/// 途中で止まった。済んだ製品と、まだの製品を示し、続け方を書く。
pub(super) fn stopped(stop: Stop, parts: &[Part], chosen: &Chosen, wish: &Restoring<'_>) -> Reply {
    let names = |done: bool| {
        let all = parts.iter().filter(|part| part.done == done);
        let all = all.map(|part| part.product.shown());
        let acz = (!done && chosen.acz).then_some("ACZ");
        all.chain(acz).collect::<Vec<_>>().join("と")
    };
    let done = names(true);
    let done = match done.is_empty() {
        true => "まだ、どれも戻し終えていない".to_owned(),
        false if names(false).is_empty() => format!("{done}は戻し終えた"),
        false => format!("{done}は戻し終えた。{}は、まだ", names(false)),
    };
    Reply::Refused {
        code: stop.code,
        message: format!(
            "{}。{done}。同じ指定と同じ `--op` で、もう一度行うと、続きから戻す",
            stop.message
        ),
        missing: vec![],
        next: vec![again(chosen, wish.op, wish.accept_loss)],
    }
}

/// 端末に出す、製品ごとの説明。
pub(super) fn about(product: &Value, dry: bool) -> Vec<String> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let name = Product::named(&text(&product["product"])).map_or("", Product::shown);
    let backup = &product["backup"];
    let apart = product["minutes_apart"].as_i64().unwrap_or(0);
    let count = |key: &str| product["reapplied"][key].as_u64().unwrap_or(0);
    let mut lines = vec![format!(
        "{name}: 控え {}（{}。{}）、当て直す記録 送れる先{}件、消した文{}件",
        text(&backup["id"]),
        text(&backup["at"]),
        distance(apart),
        count("visibility"),
        count("redacted"),
    )];
    let mut add = |shown: bool, say: &str| {
        if shown {
            lines.push(format!("  {say}"));
        }
    };
    add(
        dry && product["state"] == "restored",
        "前の回で戻し終えている",
    );
    add(
        product["in_set"] == false,
        "組の分が相手にないので、それより前の控えを使う",
    );
    add(
        product["complete"] == false,
        "控えの後に厳しくしたものと消したものは、すべては分からない",
    );
    add(
        product["relink"] == true,
        "今の担当がWMHからいなくなる。戻した後に、WMHとKBPをつなぎ直す",
    );
    if let Some(previous) = product["previous_place"].as_str() {
        lines.push(format!("  戻す前の内容: {previous}"));
    }
    lines
}

/// ACZの控えとの、時刻のずれ。
pub(super) fn distance(minutes: i64) -> String {
    match minutes {
        0 => "ACZの控えと同じ時".into(),
        1.. => format!("ACZの控えの{minutes}分後"),
        _ => format!("ACZの控えの{}分前", -minutes),
    }
}

/// 組が欠けたときの、`create` の知らせ。
pub(super) fn lack(one: &Lack) -> String {
    format!(
        "{}の控えは取れなかった（{}：{}）。同じ `--op` で、もう一度行うと、足りない分だけを取る",
        one.product.shown(),
        sets::why(one.why),
        one.said
    )
}
