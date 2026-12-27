//! 対象の履歴を読み、決まったことにする（docs/DETAIL.md 11章「変化を入力にする」）。
//!
//! WMHは、`history` に操作IDと状態の移り、`show` に答えの種類と中身がある。KBPは、`proposal show` の `decisions` と、その中の
//! `withdrawn` にある。どちらも、読む相手に送れない中身は、相手の製品が伏せて返す。

use std::collections::BTreeSet;

use acz_rules::{ActorId, OpId, Operator, Ruled, Ruling, Target, ThreadId};
use acz_store::{Ulid, target_ref};
use serde_json::Value;

use super::super::peers::{Failed, Reply};

/// 一度に読む履歴の件数と、読むページの上限。
const PAGE: &str = "200";
const PAGES: usize = 50;

/// 対象を読んだ結果。
pub(super) enum Looked {
    Seen(Box<Record>),
    /// 読む相手に送れない。自動処理で読んだなら、どのプロバイダにも送れない
    Hidden,
    /// 対象がないと確かめた
    Gone,
    /// 取れなかった
    Unavailable,
}

/// 決まったことの一つと、その中身。
#[derive(Debug, Clone)]
pub(super) struct Said {
    pub ruling: Ruling,
    /// 見出しと文
    pub lines: Vec<(&'static str, String)>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Record {
    pub said: Vec<Said>,
    /// 決まって、もう待つものがない
    pub over: bool,
    /// 対象を作った会話
    pub origin: Option<ThreadId>,
    /// 判断を待つ担当
    pub actors: Vec<ActorId>,
    /// 報告のTask。版を付けない参照
    pub task: Option<String>,
    pub title: Option<String>,
    pub ai: Value,
    /// 相手が、値を確かめ直せなかった
    pub stale: bool,
}

impl Record {
    pub fn rulings(&self) -> Vec<Ruling> {
        self.said.iter().map(|one| one.ruling).collect()
    }
}

/// 変化に出た版
#[derive(Debug, Clone)]
pub(super) enum Versions {
    These(BTreeSet<String>),
    /// 変化では知らされていないので、すべての版を読む。前の版に付いた判断を、消えたと取り違えない
    Every,
}

impl Default for Versions {
    fn default() -> Self {
        Self::These(BTreeSet::new())
    }
}

/// 対象を読む。`ask` は、一回の呼び出し。`ops` は、変化に出た操作
pub(super) fn look(
    target: Target,
    ops: &BTreeSet<OpId>,
    versions: &Versions,
    ask: &dyn Fn(&[&str]) -> Result<Reply, Failed>,
) -> Looked {
    let found = match target {
        Target::Proposal(_) => proposal(target, ops, versions, ask),
        _ => wmh(target, ask),
    };
    match found {
        Ok(record) => Looked::Seen(Box::new(record)),
        Err(looked) => looked,
    }
}

fn refused(failed: Failed) -> Looked {
    match &failed {
        Failed::Refused { code, .. } => match code.as_str() {
            "withheld" => Looked::Hidden,
            "not_found" | "lost" => Looked::Gone,
            _ => Looked::Unavailable,
        },
        _ => Looked::Unavailable,
    }
}

fn unread<T>(value: Option<T>) -> Result<T, Looked> {
    value.ok_or(Looked::Unavailable)
}

fn text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn op(value: &Value) -> Option<OpId> {
    Some(OpId(value.as_str()?.parse::<Ulid>().ok()?.number()))
}

pub(super) fn actor(value: &Value) -> Option<ActorId> {
    let id = value.as_str()?.strip_prefix("wmh:actor/")?;
    Some(ActorId(id.parse::<Ulid>().ok()?.number()))
}

/// `acz:thread/<番号>` の会話。TurnでもThreadでもよい
pub(super) fn thread(value: &Value) -> Option<ThreadId> {
    let id = value.as_str()?.strip_prefix("acz:thread/")?;
    let id = id.split('#').next()?.parse::<Ulid>().ok()?;
    Some(ThreadId(id.number()))
}

fn operator(value: &Value) -> Operator {
    let actor = actor(value).map(Operator::Actor);
    let actor = actor.or_else(|| thread(value).map(Operator::Thread));
    actor.unwrap_or(Operator::Nobody)
}

fn stale(reply: &Reply) -> bool {
    let all = reply.warnings.as_array();
    all.is_some_and(|all| all.iter().any(|one| one["code"] == "stale_source"))
}

// ── WMH ──

fn wmh(target: Target, ask: &dyn Fn(&[&str]) -> Result<Reply, Failed>) -> Result<Record, Looked> {
    let reference = target_ref(target);
    let shown = ask(&["show", &reference]).map_err(refused)?;
    let item = &shown.data["items"][0];
    match item["status"].as_str() {
        Some("ok") => {}
        Some("withheld") => return Err(Looked::Hidden),
        Some("not_found" | "lost") => return Err(Looked::Gone),
        _ => return Err(Looked::Unavailable),
    }
    let mut record = of_item(target, item).ok_or(Looked::Unavailable)?;
    record.stale = stale(&shown);
    let mut events: Vec<Value> = vec![];
    let mut after: Option<String> = None;
    for page in 0.. {
        if page == PAGES {
            return Err(Looked::Unavailable);
        }
        let mut words = vec!["history", &reference, "--limit", PAGE];
        words.extend(after.iter().flat_map(|after| ["--after", after.as_str()]));
        let reply = ask(&words).map_err(refused)?;
        events.extend(unread(reply.data["events"].as_array())?.iter().cloned());
        // 途中までの履歴で決めると、ないものを消えたとみなす
        match reply.more["limited"].as_u64() {
            Some(0) => break,
            _ => after = Some(unread(text(&reply.more["next"]))?),
        }
    }
    let mut before: Option<&Value> = None;
    for event in &events {
        let kind = event["type"].as_str().unwrap_or_default();
        let ours = match target {
            Target::Question(_) => matches!(kind, "answer" | "state"),
            Target::Report(_) => kind == "acceptance",
            _ => kind == "state",
        };
        if !ours {
            continue;
        }
        let said = unread(of_event(target, event, before, &item["detail"]))?;
        record.said.push(said);
        if kind != "answer" {
            before = Some(event);
        }
    }
    Ok(record)
}

/// `show` の1件から、様子だけを読む。
pub(super) fn of_item(target: Target, item: &Value) -> Option<Record> {
    let detail = &item["detail"];
    let state = item["state"].as_str()?;
    let mut actors: Vec<Option<ActorId>> = vec![];
    let over = match target {
        Target::Question(_) => {
            actors.push(actor(&detail["created_by"]));
            matches!(state, "resolved" | "withdrawn")
        }
        Target::Report(_) => {
            actors.extend([actor(&detail["executor"]), actor(&detail["requester"])]);
            state != "pending"
        }
        Target::Goal(_) => {
            let all = detail["criteria"].as_array();
            actors.extend(
                all.into_iter()
                    .flatten()
                    .map(|one| actor(&one["assessed_by"])),
            );
            matches!(state, "achieved" | "abandoned")
        }
        Target::Proposal(_) => return None,
    };
    let task = detail["task"]
        .as_str()
        .and_then(|task| task.split('@').next());
    let mut record = Record {
        over,
        origin: thread(&detail["source"]),
        actors: vec![],
        task: task.map(Into::into),
        title: text(&item["title"]),
        ai: item["ai"].clone(),
        ..Record::default()
    };
    for actor in actors.into_iter().flatten() {
        if !record.actors.contains(&actor) {
            record.actors.push(actor);
        }
    }
    Some(record)
}

/// 履歴の1件。`before` は、その前の、状態か受入の1件
fn of_event(target: Target, event: &Value, before: Option<&Value>, detail: &Value) -> Option<Said> {
    let number = op(&event["op"])?;
    let mine = |one: &&Value| op(&one["op"]) == Some(number);
    let mut lines = vec![];
    let mut add = |title, value: &Value| lines.extend(text(value).map(|text| (title, text)));
    // 前の判断が代理の記録で、本人が取り消した
    let undone = before
        .filter(|before| before["proxy"] == "rejected")
        .map(|before| Ruled::ProxyUndone {
            recorded_by: operator(&before["actor"]),
        });
    let (from, to) = (event["from"].as_str(), event["to"].as_str());
    let what = match (target, event["type"].as_str()?, from, to) {
        (Target::Question(_), "answer", ..) => {
            let all = detail["answers"].as_array();
            let answer = all.into_iter().flatten().find(mine);
            let counter = answer.is_some_and(|one| one["kind"] == "counter");
            add(
                if counter { "質問" } else { "答え" },
                answer.map_or(&Value::Null, |one| &one["text"]),
            );
            if counter {
                Ruled::AskedBack
            } else {
                Ruled::Answered
            }
        }
        (Target::Question(_), _, _, Some("resolved")) => {
            let end = Some(&detail["conclusion"]).filter(mine);
            let chosen = end.and_then(|end| {
                let all = detail["options"].as_array()?;
                all.iter().find(|one| one["no"] == end["choice"])
            });
            add(
                "選んだもの",
                chosen.map_or(&Value::Null, |one| &one["label"]),
            );
            for (title, name) in [("答え", "text"), ("範囲", "scope")] {
                add(title, end.map_or(&Value::Null, |end| &end[name]));
            }
            Ruled::Concluded
        }
        (Target::Question(_), _, _, Some("withdrawn")) => Ruled::QuestionWithdrawn,
        (Target::Question(_), _, Some("resolved"), Some("open")) => undone.unwrap_or(Ruled::Other),
        (Target::Report(_), _, _, Some("accepted")) => Ruled::Accepted,
        (Target::Report(_), _, Some("accepted"), Some("returned")) => {
            undone.unwrap_or(Ruled::AcceptanceUndone)
        }
        (Target::Report(_), _, _, Some("returned")) => Ruled::Returned,
        (Target::Goal(_), _, _, Some("achieved")) => Ruled::GoalJudged,
        // 達成の取り消しも、達成の判断
        (Target::Goal(_), _, Some("achieved"), Some("active")) => {
            undone.unwrap_or(Ruled::GoalJudged)
        }
        _ => Ruled::Other,
    };
    if matches!(target, Target::Goal(_)) {
        add("目標の状態", &event["to"]);
    }
    add("わけ", &event["reason"]);
    Some(Said {
        ruling: Ruling {
            op: number,
            what,
            by: operator(&event["actor"]),
        },
        lines,
    })
}

// ── KBP ──

fn proposal(
    target: Target,
    ops: &BTreeSet<OpId>,
    versions: &Versions,
    ask: &dyn Fn(&[&str]) -> Result<Reply, Failed>,
) -> Result<Record, Looked> {
    let reference = target_ref(target);
    let latest = ask(&["proposal", "show", &reference]).map_err(refused)?;
    let mut record = of_proposal(&latest.data).ok_or(Looked::Unavailable)?;
    record.stale = stale(&latest);
    let now = format!("{reference}@{}", latest.data["version"]);
    let versions = match versions {
        Versions::These(some) => some.clone(),
        Versions::Every => {
            let last = unread(latest.data["version"].as_u64())?;
            (1..last).map(|one| format!("{reference}@{one}")).collect()
        }
    };
    for version in versions.iter().filter(|version| **version != now) {
        let shown = ask(&["proposal", "show", version]).map_err(refused)?;
        let more = unread(of_proposal(&shown.data))?;
        for said in more.said {
            if !record
                .said
                .iter()
                .any(|one| one.ruling.op == said.ruling.op)
            {
                record.said.push(said);
            }
        }
    }
    // 判断は、すべて `decisions` にある。ないものは、取り下げか、直した版が出ただけ
    for op in ops {
        if !record.said.iter().any(|one| one.ruling.op == *op) {
            let ruling = Ruling {
                op: *op,
                what: Ruled::Other,
                by: Operator::Nobody,
            };
            record.said.push(Said {
                ruling,
                lines: vec![],
            });
        }
    }
    Ok(record)
}

pub(super) fn of_proposal(data: &Value) -> Option<Record> {
    let mut said = vec![];
    for one in data["decisions"].as_array()? {
        let what = match one["result"].as_str()? {
            "accepted" => Ruled::ProposalAccepted,
            "returned" => Ruled::ProposalReturned,
            "rejected" => Ruled::ProposalRejected,
            _ => Ruled::Other,
        };
        let mut add = |one: &Value, what| {
            let ruling = Ruling {
                op: op(&one["op"])?,
                what,
                by: operator(&one["recorded_by"]),
            };
            let reason = text(&one["reason"]).map(|text| ("わけ", text));
            let lines = reason.into_iter().collect();
            said.push(Said { ruling, lines });
            Some(())
        };
        add(one, what)?;
        if !one["withdrawn"].is_null() {
            let recorded_by = operator(&one["recorded_by"]);
            add(&one["withdrawn"], Ruled::ProxyUndone { recorded_by })?;
        }
    }
    let authors = data["authors"].as_array()?;
    Some(Record {
        said,
        over: matches!(
            data["state"].as_str()?,
            "accepted" | "rejected" | "withdrawn"
        ),
        origin: authors.iter().find_map(thread),
        actors: authors.iter().filter_map(actor).collect(),
        task: None,
        title: text(&data["title"]),
        ai: data["ai"].clone(),
        stale: false,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const AGENT: &str = "wmh:actor/0000000000000000000000000A";
    const USER: &str = "wmh:actor/00000000000000000000000001";

    fn ulid(number: u128) -> String {
        Ulid::from_number(number).to_string()
    }

    /// 本物の `wmh history` の1件の形
    fn event(kind: &str, op: u128, from: Value, to: Value, actor: &str, proxy: Value) -> Value {
        json!({ "type": kind, "op": ulid(op), "from": from, "to": to, "actor": actor, "proxy": proxy,
            "decided_by": USER, "reason": "架空のわけ", "source": null, "at": "x" })
    }

    fn read(target: Target, state: &str, detail: &Value, events: &[Value]) -> Vec<Ruled> {
        let ask = |words: &[&str]| {
            let data = match words[0] {
                "show" => {
                    json!({ "items": [{ "status": "ok", "state": state, "detail": detail }] })
                }
                _ => json!({ "events": events }),
            };
            Ok(Reply {
                data,
                warnings: json!([]),
                more: json!({ "limited": 0, "withheld": 0, "next": null }),
            })
        };
        match look(target, &BTreeSet::new(), &Versions::default(), &ask) {
            Looked::Seen(record) => record.rulings().iter().map(|one| one.what).collect(),
            _ => panic!("読めない"),
        }
    }

    #[test]
    fn each_step_of_a_question_is_told_apart() {
        let none = Value::Null;
        let detail = json!({ "answers": [
            { "op": ulid(1), "kind": "answer", "text": "こう" },
            { "op": ulid(2), "kind": "counter", "text": "何のこと" }] });
        let state = |op, from: &str, to: &str, actor, proxy| {
            event("state", op, json!(from), json!(to), actor, proxy)
        };
        let events = [
            event(
                "created",
                9,
                none.clone(),
                json!("open"),
                AGENT,
                none.clone(),
            ),
            event("answer", 1, none.clone(), none.clone(), USER, none.clone()),
            event("answer", 2, none.clone(), none.clone(), USER, none.clone()),
            state(3, "open", "deferred", USER, none.clone()),
            state(4, "deferred", "open", USER, none.clone()),
            state(5, "open", "resolved", AGENT, json!("rejected")),
            // 代理の記録を、本人が取り消した。同じ操作で、新しい版もできる
            event("version", 6, json!("1"), json!("2"), USER, none.clone()),
            state(6, "resolved", "open", USER, none.clone()),
            state(7, "open", "resolved", USER, none.clone()),
            // 本人の確定を、開き直した
            state(8, "resolved", "open", USER, none.clone()),
            state(10, "open", "withdrawn", AGENT, none),
        ];
        let recorded_by = Operator::Actor(actor(&json!(AGENT)).unwrap());
        assert_eq!(
            read(Target::Question(1), "withdrawn", &detail, &events),
            [
                Ruled::Answered,
                Ruled::AskedBack,
                Ruled::Other,
                Ruled::Other,
                Ruled::Concluded,
                Ruled::ProxyUndone { recorded_by },
                Ruled::Concluded,
                Ruled::Other,
                Ruled::QuestionWithdrawn,
            ]
        );
    }

    #[test]
    fn each_step_of_a_report_and_a_goal_is_told_apart() {
        let step = |kind: &str, op, from: &str, to: &str, proxy: Value| {
            event(kind, op, json!(from), json!(to), USER, proxy)
        };
        let accepted = |proxy: Value| {
            [
                step("acceptance", 1, "pending", "accepted", proxy),
                step("acceptance", 2, "accepted", "returned", Value::Null),
            ]
        };
        let report = |events: &[Value]| read(Target::Report(1), "returned", &json!({}), events);
        let returned = step("acceptance", 1, "pending", "returned", Value::Null);
        assert_eq!(report(&[returned]), [Ruled::Returned]);
        assert_eq!(
            report(&accepted(json!("confirmed"))),
            [Ruled::Accepted, Ruled::AcceptanceUndone]
        );
        let recorded_by = Operator::Actor(actor(&json!(USER)).unwrap());
        assert_eq!(
            report(&accepted(json!("rejected"))),
            [Ruled::Accepted, Ruled::ProxyUndone { recorded_by }]
        );
        let goal = [
            step("state", 1, "candidate", "active", Value::Null),
            step("state", 2, "active", "achieved", Value::Null),
            step("state", 3, "achieved", "active", Value::Null),
        ];
        assert_eq!(
            read(Target::Goal(1), "active", &json!({}), &goal),
            [Ruled::Other, Ruled::GoalJudged, Ruled::GoalJudged]
        );
    }

    /// 約束の例。代わりに記録された採用と、その取り消し。変化の操作は、二つとも見つかる
    #[test]
    fn the_examples_of_kbp_are_read() {
        let example = |name: &str| -> Value {
            let folder = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../contracts/kbp-io/examples"
            );
            let text = std::fs::read_to_string(format!("{folder}/{name}.json")).unwrap();
            serde_json::from_str::<Value>(&text).unwrap()["stdout"].take()
        };
        let shown = example("proposal-show.withdrawn");
        let changes = example("changes.withdrawn");
        let items = changes["data"]["items"].as_array().unwrap();
        let ops: BTreeSet<OpId> = items.iter().filter_map(|one| op(&one["op"])).collect();
        let reference = shown["data"]["ref"].as_str().unwrap();
        let target = acz_store::target_of(reference).unwrap();
        let ask = |_: &[&str]| {
            Ok(Reply {
                data: shown["data"].clone(),
                warnings: json!([]),
                more: json!({ "limited": 0 }),
            })
        };
        let Looked::Seen(record) = look(target, &ops, &Versions::default(), &ask) else {
            panic!("読めない");
        };
        let recorded_by = operator(&shown["data"]["decisions"][0]["recorded_by"]);
        let what: Vec<_> = record.rulings().iter().map(|one| one.what).collect();
        assert_eq!(
            what,
            [Ruled::ProposalAccepted, Ruled::ProxyUndone { recorded_by }]
        );
        assert!(record.said[1].lines[0].1.starts_with("まだ決めていない"));
        assert!(!record.over, "取り消されて、また判断を待つ");
        // 履歴にない操作は、取り下げか直した版。届けないが、見つかったことにする
        let more = BTreeSet::from([OpId(5)]);
        let Looked::Seen(record) = look(target, &more, &Versions::default(), &ask) else {
            panic!("読めない");
        };
        assert_eq!(record.rulings()[2].what, Ruled::Other);
    }
}
