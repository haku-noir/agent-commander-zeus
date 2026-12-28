//! 代理の記録で、何を記録したか。行の `op` と同じ `op` を持つ判断だけから読み、対象の今の様子からは推し量らない
//! （docs/DETAIL.md 12章）。
//!
//! 読めなければ `{"kind":"unread"}` を返す。画面は、そのときは認めさせない。

use serde_json::{Value, json};

use super::Desk;
use super::http::Refused;
use super::outside::{Pointed, Reach, pointed};
use super::peers::Product;

/// `judgment` ごとの、読む所。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Read {
    Conclusion,
    Answers,
    Criteria,
    Acceptance,
    Returned,
    Grant,
    /// 履歴の、その操作のもの
    Events,
    /// 履歴と、問いの先送りの条件
    Deferred,
    /// 履歴と、その操作で作った版の中身
    Made,
    /// KBPの `decisions`
    Decision,
}

/// 代理で記録できる操作の全部。ここにない `judgment` は、読めないとする
const JUDGMENTS: &[(&str, Read)] = &[
    ("question conclude", Read::Conclusion),
    ("question answer", Read::Answers),
    ("goal assess", Read::Criteria),
    ("task accept", Read::Acceptance),
    ("task return", Read::Returned),
    ("task correct", Read::Returned),
    ("grant give", Read::Grant),
    ("grant revoke", Read::Grant),
    ("question defer", Read::Deferred),
    ("goal add", Read::Made),
    ("goal edit", Read::Made),
    ("goal require", Read::Made),
    ("question ask", Read::Made),
    ("question edit", Read::Made),
    ("task add", Read::Made),
    ("task edit", Read::Made),
    ("doc add", Read::Made),
    ("doc revise", Read::Made),
    ("project add", Read::Made),
    ("project edit", Read::Made),
    ("actor add", Read::Made),
    ("actor edit", Read::Made),
    ("artifact add", Read::Made),
    ("artifact version", Read::Made),
    ("goal start", Read::Events),
    ("goal achieve", Read::Events),
    ("goal abandon", Read::Events),
    ("goal reopen", Read::Events),
    ("question withdraw", Read::Events),
    ("question reopen", Read::Events),
    ("task ready", Read::Events),
    ("task take", Read::Events),
    ("task wait", Read::Events),
    ("task depend", Read::Events),
    ("task cancel", Read::Events),
    ("task reopen", Read::Events),
    ("run start", Read::Events),
    ("run report", Read::Events),
    ("run settle", Read::Events),
    ("artifact integrated", Read::Events),
    ("visibility", Read::Events),
    ("link add", Read::Events),
    ("link remove", Read::Events),
    ("proposal accept", Read::Decision),
    ("proposal return", Read::Decision),
    ("proposal reject", Read::Decision),
];

/// 一度に開く参照の数と、版や報告をさかのぼる上限
const AT_ONCE: usize = 40;
const BACK: usize = 10;

/// 版の中身のうち、その版の定義の欄。答え、評価、進み具合は、この操作で作ったものではない
const DEFINITION: &[&str] = &[
    "kind",
    "text",
    "to",
    "person_only",
    "options",
    "recommended",
    "recommended_reason",
    "targets",
    "links",
    "group_title",
    "purpose",
    "outcome",
    "scope",
    "out_of_scope",
    "conditions",
    "criteria",
    "inputs",
    "integrate_into",
    "assignee",
    "parent",
    "parents",
    "goals",
    "projects",
    "depends_on",
    "body",
    "note",
    "place",
    "digest",
    "made_from",
];

/// 読めた中身か、読めないわけ
type Found = Result<Value, String>;

fn unread(why: &str) -> Found {
    Err(why.into())
}

fn base(reference: &str) -> &str {
    reference.split('@').next().unwrap_or(reference)
}

/// 返事の項目の版。版を指定せずに開けば、今の版。参照には、指定したときしか版が付かない
fn version(item: &Value) -> Option<u64> {
    item["version"].as_u64()
}

/// 画面に渡す形
pub(super) fn told(found: Found) -> Value {
    found.unwrap_or_else(|why| json!({ "kind": "unread", "why": why }))
}

impl Desk {
    /// `turn` は「あなたの番」の行。`events` は、その対象の履歴の全部（KBPでは、行の `op` の判断）
    pub(super) fn recorded(
        &self,
        one: &Pointed,
        turn: &Value,
        op: &str,
        events: &[Value],
    ) -> Result<Found, Refused> {
        let judgment = turn["judgment"].as_str().unwrap_or_default();
        let Some(&(_, read)) = JUDGMENTS.iter().find(|(name, _)| *name == judgment) else {
            return Ok(unread("知らない種類の操作"));
        };
        if (read == Read::Decision) != (one.product == Product::Kbp) {
            return Ok(unread("知らない種類の操作"));
        }
        let mine: Vec<&Value> = events.iter().filter(|event| event["op"] == op).collect();
        if mine.is_empty() {
            return Ok(unread("返事に、その操作の記録がない"));
        }
        let hidden = |one: &&Value| one["hidden"].as_array().is_some_and(|all| !all.is_empty());
        if mine.iter().any(hidden) {
            return Ok(unread("伏せられた所がある"));
        }
        let reference = base(&one.text);
        match read {
            Read::Decision => Ok(decision(judgment, mine[0], &one.text)),
            Read::Conclusion => self.conclusion(reference, op),
            Read::Answers => self.answers(reference, op),
            Read::Criteria => self.criteria(reference, op),
            Read::Acceptance => self.acceptance(reference, op),
            Read::Returned => self.returned(reference, op),
            Read::Grant => self.granted(reference, &mine),
            Read::Events => Ok(happened(&mine, Value::Null, Value::Null)),
            Read::Deferred => self.deferred(reference, op, events, &mine),
            Read::Made => self.made(&mine),
        }
    }

    /// まとめて開く。開けなかったものは、入れない
    fn shows(&self, refs: &[String]) -> Result<Result<Vec<Value>, String>, Refused> {
        let mut all = vec![];
        for some in refs.chunks(AT_ONCE) {
            let mut words = vec!["show"];
            words.extend(some.iter().map(String::as_str));
            let reply = match self.as_human(Product::Wmh, &words)? {
                Reach::Read(Some(reply)) => reply,
                Reach::Read(None) => continue,
                Reach::Unavailable(why) => return Ok(Err(why)),
                Reach::Unlinked => return Ok(Err("つないでいない".into())),
            };
            let Some(items) = reply.data["items"].as_array() else {
                return Ok(Err("WMHの返事を読めない".into()));
            };
            let open = items.iter().filter(|item| item["status"] == "ok");
            all.extend(open.cloned());
        }
        Ok(Ok(all))
    }

    fn show(&self, reference: &str) -> Result<Result<Value, String>, Refused> {
        let shown = self.shows(&[reference.into()])?;
        Ok(shown.and_then(|all| {
            let first = all.into_iter().next();
            first.ok_or_else(|| format!("{reference} を開けない"))
        }))
    }

    /// 今の版から、なければ前の版へさかのぼって、`has` に当たる版を探す
    fn in_versions(
        &self,
        reference: &str,
        has: impl Fn(&Value) -> bool,
    ) -> Result<Result<(Value, u64), String>, Refused> {
        let now = match self.show(reference)? {
            Ok(now) => now,
            Err(why) => return Ok(Err(why)),
        };
        let Some(current) = version(&now) else {
            return Ok(Err("WMHの返事を読めない".into()));
        };
        if has(&now) {
            return Ok(Ok((now, current)));
        }
        let before = (1..current).rev();
        let refs: Vec<String> = before.map(|at| format!("{reference}@{at}")).collect();
        Ok(self.shows(&refs)?.and_then(|all| {
            let found = all.into_iter().find(|item| has(item));
            let found = found.ok_or("その操作の判断が、対象にない")?;
            Ok((found, current))
        }))
    }

    fn conclusion(&self, reference: &str, op: &str) -> Result<Found, Refused> {
        let found = self.in_versions(reference, |item| item["detail"]["conclusion"]["op"] == op)?;
        let (item, current) = match found {
            Ok(found) => found,
            Err(why) => return Ok(Err(why)),
        };
        let own = &item["detail"]["conclusion"];
        let at = own["question_version"].as_u64();
        let (Some(at), choice, text) = (at, &own["choice"], &own["text"]) else {
            return Ok(unread("WMHの返事を読めない"));
        };
        if choice.is_null() && text.is_null() {
            return Ok(unread("答えが伏せられている"));
        }
        // 選択肢は、判断のときの版のもの
        let choice = match choice.is_null() {
            true => Value::Null,
            false => {
                let asked = match self.show(&format!("{reference}@{at}"))? {
                    Ok(asked) => asked,
                    Err(why) => return Ok(Err(why)),
                };
                let all = asked["detail"]["options"].as_array();
                let found = all.and_then(|all| all.iter().find(|one| one["no"] == *choice));
                let Some(found) = found else {
                    return Ok(unread("選んだ番号の選択肢がない"));
                };
                found.clone()
            }
        };
        Ok(Ok(json!({
            "kind": "conclusion", "choice": choice, "text": text, "scope": own["scope"],
            "version": at, "old": at != current,
        })))
    }

    fn answers(&self, reference: &str, op: &str) -> Result<Found, Refused> {
        let item = match self.show(reference)? {
            Ok(item) => item,
            Err(why) => return Ok(Err(why)),
        };
        let Some(current) = version(&item) else {
            return Ok(unread("WMHの返事を読めない"));
        };
        let all = item["detail"]["answers"].as_array().into_iter().flatten();
        let mine: Vec<&Value> = all.filter(|one| one["op"] == op).collect();
        let Some(at) = mine
            .first()
            .and_then(|one| one["question_version"].as_u64())
        else {
            return Ok(unread("その操作の回答が、問いにない"));
        };
        Ok(Ok(json!({
            "kind": "answers", "answers": mine,
            "version": at, "old": at != current,
        })))
    }

    fn criteria(&self, reference: &str, op: &str) -> Result<Found, Refused> {
        let mine = |item: &Value| {
            let all = item["detail"]["criteria"].as_array().into_iter().flatten();
            all.filter(|one| one["op"] == op)
                .cloned()
                .collect::<Vec<_>>()
        };
        let found = self.in_versions(reference, |item| !mine(item).is_empty())?;
        Ok(found.map(|(item, _)| {
            let mut all = mine(&item);
            // 代理の記録であることは、欄の見出しで分かる
            for one in all.iter_mut().filter_map(Value::as_object_mut) {
                one.remove("proxy");
                one.remove("recorded_by");
            }
            json!({ "kind": "criteria", "criteria": all })
        }))
    }

    /// 報告の題を添える。どの報告かが分からなければ、認めさせない
    fn report(&self, reference: &Value, mut content: Value) -> Result<Found, Refused> {
        let Some(reference) = reference.as_str() else {
            return Ok(unread("WMHの返事を読めない"));
        };
        Ok(self.show(reference)?.map(|report| {
            content["report"] = reference.into();
            content["title"] = report["title"].clone();
            content
        }))
    }

    /// 今の受入がこの操作のものでなければ（後で訂正した）、同じ `op` の受入が履歴にある報告を探す
    fn acceptance(&self, reference: &str, op: &str) -> Result<Found, Refused> {
        let task = match self.show(reference)? {
            Ok(task) => task,
            Err(why) => return Ok(Err(why)),
        };
        let own = &task["detail"]["acceptance"];
        if own["op"] == op {
            let content = json!({ "kind": "acceptance", "meets_current": own["meets_current"], "note": own["note"] });
            return self.report(&own["report"], content);
        }
        let reports = match self.reports(&task)? {
            Ok(reports) => reports,
            Err(why) => return Ok(Err(why)),
        };
        for report in reports {
            let Some(at) = report["ref"].as_str().and_then(|text| pointed(text).ok()) else {
                return Ok(unread("WMHの返事を読めない"));
            };
            let events = match self.events_of(&at)? {
                Reach::Read(events) => events.unwrap_or_default(),
                Reach::Unavailable(why) => return Ok(Err(why)),
                Reach::Unlinked => return Ok(unread("つないでいない")),
            };
            let accepted = |one: &Value| {
                one["op"] == op && one["type"] == "acceptance" && one["to"] == "accepted"
            };
            if events.iter().any(accepted) {
                return Ok(Ok(
                    json!({ "kind": "acceptance", "report": report["ref"], "title": report["title"] }),
                ));
            }
        }
        Ok(unread("その操作で受け入れた報告がない"))
    }

    /// 作業の実行の報告と、その訂正の元
    fn reports(&self, task: &Value) -> Result<Result<Vec<Value>, String>, Refused> {
        let runs = task["detail"]["runs"].as_array().into_iter().flatten();
        let runs: Vec<String> = runs.filter_map(Value::as_str).map(String::from).collect();
        let runs = match self.shows(&runs)? {
            Ok(runs) => runs,
            Err(why) => return Ok(Err(why)),
        };
        let first = runs
            .iter()
            .filter_map(|run| run["detail"]["report"].as_str());
        let mut next: Vec<String> = first.map(String::from).collect();
        let mut all = vec![];
        for _ in 0..BACK {
            if next.is_empty() {
                break;
            }
            let reports = match self.shows(&next)? {
                Ok(reports) => reports,
                Err(why) => return Ok(Err(why)),
            };
            let before = reports
                .iter()
                .filter_map(|one| one["detail"]["corrects"].as_str());
            next = before.map(String::from).collect();
            all.extend(reports);
        }
        Ok(Ok(all))
    }

    /// 差し戻しは、差し戻された報告が持つ
    fn returned(&self, reference: &str, op: &str) -> Result<Found, Refused> {
        let task = match self.show(reference)? {
            Ok(task) => task,
            Err(why) => return Ok(Err(why)),
        };
        Ok(self.reports(&task)?.and_then(|all| {
            let found = all.iter().find(|one| one["detail"]["returned"]["op"] == op);
            let found = found.ok_or("その操作で差し戻した報告がない")?;
            let own = &found["detail"]["returned"];
            Ok(json!({
                "kind": "returned", "report": found["ref"], "title": found["title"],
                "reason": own["reason"], "withdrawn": own["kind"] == "withdrawn",
            }))
        }))
    }

    /// 任せた権利。履歴の出来事に `grant` があれば、そこから読むので、取り消した後も読める。なければ、出来事の指す番号を、
    /// 今ある権利の一覧で引く（取り消したものは、一覧にない）
    fn granted(&self, reference: &str, mine: &[&Value]) -> Result<Found, Refused> {
        let rights = mine.iter().filter(|one| one["type"] == "rights");
        let mut all = None;
        let mut grants = vec![];
        for event in rights {
            let mut found = event["grant"].clone();
            if !found.is_object() {
                let Some(id) = event["to"].as_str() else {
                    continue;
                };
                if all.is_none() {
                    all = Some(match self.grants(None)? {
                        Reach::Read(all) => all,
                        Reach::Unavailable(why) => return Ok(Err(why)),
                        Reach::Unlinked => return Ok(unread("つないでいない")),
                    });
                }
                let mut listed = all.iter().flatten();
                let Some(one) = listed.find(|one| one["id"] == id) else {
                    return Ok(unread("任せた権利が、今の一覧にない"));
                };
                found = one.clone();
            }
            let Some(to) = found["to"].as_str() else {
                return Ok(unread("WMHの返事を読めない"));
            };
            let name = match self.show(to)? {
                Ok(actor) => actor["title"].clone(),
                Err(why) => return Ok(Err(why)),
            };
            // `answer` の権利で、誰宛ての問いか
            let behalf = match found["on_behalf_of"].as_str() {
                Some(behalf) => match self.show(behalf)? {
                    Ok(actor) => actor["title"].clone(),
                    Err(why) => return Ok(Err(why)),
                },
                None => Value::Null,
            };
            // 取り消した出来事は、後の番号を持たない
            let revoked = event["to"].is_null();
            grants.push(
                json!({ "right": found["right"], "to": to, "name": name, "target": reference,
                "may_delegate": found["may_delegate"], "on_behalf_of": behalf,
                "revoked": revoked, "reason": event["reason"] }),
            );
        }
        if grants.is_empty() {
            return Ok(unread("WMHの履歴からは、どの権利かを読めない"));
        }
        Ok(Ok(json!({ "kind": "grant", "grants": grants })))
    }

    /// 条件は、問いが持つ今のもの。この操作の後に状態が変わっていないときだけ、この記録のものと言える
    fn deferred(
        &self,
        reference: &str,
        op: &str,
        events: &[Value],
        mine: &[&Value],
    ) -> Result<Found, Refused> {
        let last = events.iter().rfind(|event| event["type"] == "state");
        if !last.is_some_and(|last| last["op"] == op && last["to"] == "deferred") {
            return Ok(unread("この後に状態が変わったので、条件を読めない"));
        }
        let item = match self.show(reference)? {
            Ok(item) => item,
            Err(why) => return Ok(Err(why)),
        };
        let condition = item["detail"]["deferred_until"].clone();
        if condition.is_null() {
            return Ok(unread("先送りの条件を読めない"));
        }
        Ok(happened(mine, condition, Value::Null))
    }

    fn made(&self, mine: &[&Value]) -> Result<Found, Refused> {
        let find = |kind: &str, wanted: fn(&str) -> bool| {
            let all = mine.iter().filter(|one| one["type"] == kind);
            let mut all = all.filter_map(|one| one["ref"].as_str());
            all.find(|one| wanted(one)).map(String::from)
        };
        // 目標の起票には、版の出来事がない。作ったものの初めの版
        let versioned = find("version", |one| one.contains('@'));
        let at = versioned.or_else(|| {
            let goal = find("created", |one| one.starts_with("wmh:goal/"));
            goal.map(|one| format!("{}@1", base(&one)))
        });
        let made = match at {
            Some(reference) => match self.show(&reference)? {
                Ok(made) => definition(made),
                Err(why) => return Ok(Err(why)),
            },
            None => Value::Null,
        };
        Ok(happened(mine, Value::Null, made))
    }
}

fn definition(mut made: Value) -> Value {
    if let Some(detail) = made.get_mut("detail").and_then(Value::as_object_mut) {
        detail.retain(|key, _| DEFINITION.contains(&key.as_str()));
        let criteria = detail.get_mut("criteria").and_then(Value::as_array_mut);
        for one in criteria.into_iter().flatten() {
            if let Some(one) = one.as_object_mut() {
                one.retain(|key, _| matches!(key.as_str(), "id" | "text" | "requires"));
            }
        }
    }
    made
}

/// 前後の様子と理由。どれも分からなければ、何を記録したかは分からない
fn happened(mine: &[&Value], condition: Value, made: Value) -> Found {
    let tells = |one: &&&Value| {
        ["from", "to", "reason"]
            .iter()
            .any(|name| !one[*name].is_null())
    };
    if condition.is_null() && made.is_null() && !mine.iter().any(|one| tells(&one)) {
        return unread("履歴からは、何が変わったかを読めない");
    }
    Ok(json!({ "kind": "events", "events": mine, "condition": condition, "made": made }))
}

fn decision(judgment: &str, own: &Value, proposal: &str) -> Found {
    let result = match judgment {
        "proposal accept" => "accepted",
        "proposal return" => "returned",
        _ => "rejected",
    };
    if own["result"] != result {
        return unread("行の操作と、判断の結果が違う");
    }
    Ok(json!({ "kind": "decision", "result": result, "proposal": proposal }))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn contract(name: &str) -> Value {
        let at = format!("{}/../../contracts/{name}", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_str(&std::fs::read_to_string(at).unwrap()).unwrap()
    }

    /// 代理の記録にならない操作。本人だけが行うもの（約束の3章）と、控えと書き出し
    const NOT_JUDGED: [&str; 7] = [
        "init",
        "backup create",
        "backup restore",
        "export",
        "review",
        "redact",
        "grant take-over",
    ];

    /// 約束の操作の表にある変える操作は、読む所があるか、代理の記録にならないもの。表にない名前は、足していない
    #[test]
    fn every_operation_that_can_be_recorded_for_me_has_a_place_to_read() {
        let ops = contract("wmh-io/ops.json");
        let changes = ops["ops"].as_array().unwrap().iter();
        let changes: BTreeSet<&str> = changes
            .filter(|one| one["type"] != "read")
            .map(|one| one["op"].as_str().unwrap())
            .collect();
        let kbp = contract("kbp-io/kbp.schema.json");
        let proposals = &kbp["$defs"]["inbox_proxy"]["properties"]["judgment"]["enum"];
        let proposals: BTreeSet<&str> = proposals
            .as_array()
            .unwrap()
            .iter()
            .map(|one| one.as_str().unwrap())
            .collect();
        let known: BTreeSet<&str> = JUDGMENTS.iter().map(|(name, _)| *name).collect();
        assert_eq!(known.len(), JUDGMENTS.len(), "同じ名前が二つある");
        let ours: BTreeSet<&str> = JUDGMENTS
            .iter()
            .filter(|(_, read)| *read != Read::Decision)
            .map(|(name, _)| *name)
            .collect();
        let wanted: BTreeSet<&str> = changes
            .iter()
            .copied()
            .filter(|name| !NOT_JUDGED.contains(name))
            .collect();
        assert_eq!(ours, wanted);
        let decisions: BTreeSet<&str> = known.difference(&ours).copied().collect();
        assert_eq!(decisions, proposals);
    }
}
