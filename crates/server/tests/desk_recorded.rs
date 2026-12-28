//! 代理の記録で何を記録したかを返す口（12章）。行の `op` と同じ判断から読む。本物のサーバーと、偽の `wmh`、`kbp` で動かす。

mod common;

use serde_json::{Map, Value, json};

use common::live::*;
use common::outside::*;
use common::wmh::{LEAD, USER};

fn wmh(kind: &str, tail: u32) -> String {
    format!("wmh:{kind}/{}", id(tail))
}

fn id(tail: u32) -> String {
    format!("000000000000000000000{tail:05}")
}

/// 版を指定して開いた項目には `ref` に版が付く。指定しなければ付かず、`version` は今の版
fn item(reference: &str, version: u64, title: &str, detail: Value) -> Value {
    json!({ "ref": reference, "status": "ok", "version": version, "title": title, "detail": detail })
}

fn items(all: &[Value]) -> Value {
    data(json!({ "items": all }))
}

/// 台本と、「あなたの番」の行
#[derive(Default)]
struct World {
    script: Map<String, Value>,
    rows: Vec<Value>,
    events: Map<String, Value>,
}

impl World {
    /// `reference` への `judgment` を `op` で代理に記録した行。行の番号を返す
    fn row(&mut self, reference: &str, judgment: &str, op: u32) -> (String, String) {
        let record = id(900 + u32::try_from(self.rows.len()).unwrap());
        self.rows.push(json!({ "kind": "proxy_review", "ref": format!("{reference}@1"),
            "record": record, "since": "t2", "from": LEAD, "judgment": judgment, "source": null, "op": id(op) }));
        (reference.into(), record)
    }

    fn event(&mut self, reference: &str, op: u32, mut event: Value) {
        event["op"] = id(op).into();
        event["decided_by"] = USER.into();
        let all = self.events.entry(reference).or_insert_with(|| json!([]));
        all.as_array_mut().unwrap().push(event);
    }

    fn show(&mut self, key: &str, all: &[Value]) {
        self.script.insert(format!("show {key}"), items(all));
    }

    fn script(mut self) -> Value {
        for (reference, events) in self.events {
            let events = data(json!({ "events": events }));
            self.script.insert(format!("history {reference}"), events);
        }
        self.script
            .insert("inbox".into(), data(json!({ "items": self.rows })));
        Value::Object(self.script)
    }
}

fn state(from: &str, to: &str, reason: Value) -> Value {
    json!({ "type": "state", "from": from, "to": to, "reason": reason })
}

fn content(house: &House, (reference, record): &(String, String)) -> Value {
    let told = house.get(&format!("/api/v1/outside?ref={reference}&record={record}"));
    assert_eq!(told["state"], json!("read"), "{told}");
    told["record"]["content"].clone()
}

fn unread(house: &House, row: &(String, String), why: &str) {
    let content = content(house, row);
    assert_eq!(content["kind"], json!("unread"), "{content}");
    let told = content["why"].as_str().unwrap();
    assert!(told.contains(why), "{why}: {told}");
}

/// 後で別の判断が重なっていても、行の `op` の判断を、そのときの版の選択肢で出す
#[test]
fn a_record_is_read_from_the_judgment_with_the_same_op() {
    let mut world = World::default();
    let q = wmh("question", 1);
    let first = world.row(&q, "question conclude", 11);
    let second = world.row(&q, "question conclude", 12);
    for op in [11, 12] {
        world.event(&q, op, state("open", "resolved", Value::Null));
    }
    let conclusion = |op: u32, choice: u64, version: u64| json!({ "op": id(op), "choice": choice, "text": null, "scope": "屋外", "question_version": version });
    let options = |second: &str| json!([{ "no": 1, "label": "甲" }, { "no": 2, "label": second }]);
    let now = item(
        &q,
        3,
        "問い",
        json!({ "conclusion": conclusion(12, 1, 3), "options": options("丙") }),
    );
    let middle = item(
        &format!("{q}@2"),
        2,
        "問い",
        json!({ "conclusion": null, "options": options("丁") }),
    );
    let old = item(
        &format!("{q}@1"),
        1,
        "問い",
        json!({ "conclusion": conclusion(11, 2, 1), "options": options("乙") }),
    );
    world.show(&q, std::slice::from_ref(&now));
    world.show(&format!("{q}@2"), &[middle, old.clone()]);
    world.show(&format!("{q}@1"), &[old]);
    world.show(&format!("{q}@3"), &[now]);

    // 条件の評価も、前の版にあれば、前の版から
    let goal = wmh("goal", 2);
    let assessed = world.row(&goal, "goal assess", 13);
    world.event(&goal, 13, json!({ "type": "assessment" }));
    let criterion = |op: u32, result: &str| {
        json!({ "id": id(21), "text": "写真が出る", "result": result, "op": id(op),
            "proxy": "unreviewed", "recorded_by": LEAD })
    };
    world.show(
        &goal,
        &[item(
            &goal,
            2,
            "目標",
            json!({ "criteria": [criterion(14, "unmet")] }),
        )],
    );
    world.show(
        &format!("{goal}@1"),
        &[item(
            &format!("{goal}@1"),
            1,
            "目標",
            json!({ "criteria": [criterion(13, "met")] }),
        )],
    );

    // 回答は、同じ操作のものだけ
    let asked = wmh("question", 3);
    let answered = world.row(&asked, "question answer", 15);
    world.event(&asked, 15, json!({ "type": "answer" }));
    let answer = |op: u32, kind: &str, text: &str| json!({ "op": id(op), "kind": kind, "text": text, "question_version": 1 });
    let answers = json!([
        answer(15, "counter", "動画も数えますか"),
        answer(16, "answer", "三つ")
    ]);
    world.show(
        &asked,
        &[item(&asked, 2, "問い", json!({ "answers": answers }))],
    );

    let house = house(&world.script(), &json!({}));
    let _live = house.start();
    let told = content(&house, &first);
    assert_eq!(
        (
            &told["kind"],
            &told["choice"],
            &told["version"],
            &told["old"]
        ),
        (
            &json!("conclusion"),
            &json!({ "no": 2, "label": "乙" }),
            &json!(1),
            &json!(true)
        ),
        "{told}"
    );
    assert_eq!(told["scope"], json!("屋外"));
    let told = content(&house, &second);
    assert_eq!(
        (&told["choice"]["label"], &told["version"], &told["old"]),
        (&json!("甲"), &json!(3), &json!(false)),
        "{told}"
    );
    let told = content(&house, &assessed);
    assert_eq!(
        told["criteria"],
        json!([{ "id": id(21), "text": "写真が出る", "result": "met", "op": id(13) }])
    );
    let told = content(&house, &answered);
    assert_eq!(told["answers"].as_array().unwrap().len(), 1, "{told}");
    assert_eq!(
        (&told["answers"][0]["text"], &told["old"]),
        (&json!("動画も数えますか"), &json!(true))
    );
}

/// 受入、差し戻し、権利、先送り、版を作った操作、KBPの判断
#[test]
fn each_kind_of_record_is_read_from_its_own_place() {
    let mut world = World::default();
    let report = wmh("report", 1);
    let task = wmh("task", 2);
    let accepted = world.row(&task, "task accept", 31);
    world.event(&task, 31, state("in_review", "done", Value::Null));
    let acceptance =
        json!({ "op": id(31), "report": report, "meets_current": null, "note": "確かめた" });
    world.show(
        &task,
        &[item(&task, 1, "作業", json!({ "acceptance": acceptance }))],
    );
    world.show(&report, &[item(&report, 1, "日付の報告", json!({}))]);

    // 受入を後で訂正すると、作業には残らない。同じ `op` の受入が、報告の履歴にある
    let redone = wmh("task", 11);
    let earlier = world.row(&redone, "task accept", 39);
    world.event(&redone, 39, state("in_review", "done", Value::Null));
    let (run, first) = (wmh("run", 12), wmh("report", 13));
    world.show(
        &redone,
        &[item(
            &redone,
            1,
            "作業",
            json!({ "acceptance": null, "runs": [run] }),
        )],
    );
    world.show(&run, &[item(&run, 1, "実行", json!({ "report": first }))]);
    world.show(&first, &[item(&first, 1, "受け入れた方の報告", json!({}))]);
    world.event(
        &first,
        39,
        json!({ "type": "acceptance", "from": "pending", "to": "accepted" }),
    );

    // 差し戻した報告は、訂正の元にある
    let back = wmh("task", 3);
    let returned = world.row(&back, "task return", 32);
    world.event(&back, 32, state("in_review", "in_progress", Value::Null));
    let (run, newer, older) = (wmh("run", 4), wmh("report", 5), wmh("report", 6));
    world.show(&back, &[item(&back, 1, "作業", json!({ "runs": [run] }))]);
    world.show(&run, &[item(&run, 1, "実行", json!({ "report": newer }))]);
    let corrected = json!({ "returned": null, "corrects": older });
    world.show(&newer, &[item(&newer, 1, "直した報告", corrected)]);
    let own = json!({ "op": id(32), "kind": "withdrawn", "reason": "日付がない" });
    world.show(
        &older,
        &[item(&older, 1, "初めの報告", json!({ "returned": own }))],
    );

    let goal = wmh("goal", 7);
    let (holder, kept) = (id(51), wmh("actor", 8));
    let granted = world.row(&goal, "grant give", 33);
    world.event(&goal, 33, json!({ "type": "rights", "to": holder }));
    let revoked = world.row(&goal, "grant revoke", 34);
    world.event(&goal, 34, json!({ "type": "rights", "to": id(52) }));
    let grants = json!([{ "id": holder, "right": "plan", "to": kept, "target": goal, "may_delegate": true }]);
    // 出来事に権利が付いていれば、一覧にないもの（取り消した後）も読める
    let behalf = wmh("actor", 9);
    let carried = json!({ "id": id(53), "right": "answer", "to": kept, "may_delegate": false, "on_behalf_of": behalf });
    let given = world.row(&goal, "grant give", 39);
    world.event(
        &goal,
        39,
        json!({ "type": "rights", "to": id(53), "grant": carried }),
    );
    let taken = world.row(&goal, "grant revoke", 40);
    world.event(
        &goal,
        40,
        json!({ "type": "rights", "from": id(53), "to": null, "reason": "担当を替えた", "grant": carried }),
    );
    world.show(&behalf, &[item(&behalf, 1, "架空の依頼主", json!({}))]);
    world
        .script
        .insert("grant list".into(), data(json!({ "grants": grants })));
    world.show(&kept, &[item(&kept, 1, "実装担当", json!({}))]);

    let later = wmh("question", 9);
    let deferred = world.row(&later, "question defer", 35);
    world.event(&later, 35, state("open", "deferred", json!("撮影がまだ")));
    world.show(
        &later,
        &[item(
            &later,
            1,
            "問い",
            json!({ "deferred_until": "撮影が終わったら" }),
        )],
    );

    let edited = wmh("goal", 10);
    let made = world.row(&edited, "goal edit", 36);
    let version =
        json!({ "type": "version", "ref": format!("{edited}@2"), "from": "1", "to": "2" });
    world.event(&edited, 36, version);
    // 版を開くと、後で付いた評価も返る。作ったものには、入れない
    let written = |criterion: Value| json!({ "outcome": "写真が出る", "criteria": [criterion] });
    let mut detail =
        written(json!({ "id": id(21), "text": "出る", "result": "met", "note": "後で測った" }));
    detail["achievement"] = json!({ "note": "後で達成した" });
    let after = item(&format!("{edited}@2"), 2, "直した目標", detail);
    world.show(&format!("{edited}@2"), &[after]);
    let after = item(
        &format!("{edited}@2"),
        2,
        "直した目標",
        written(json!({ "id": id(21), "text": "出る" })),
    );

    let proposal = |tail: u32| format!("kbp:proposal/{}", id(tail));
    let proposed = |record: &str, op: u32, result: &str| {
        data(
            json!({ "ref": format!("{}@1", proposal(61)), "title": "変更案",
            "decisions": [{ "record": record, "op": id(op), "result": result }] }),
        )
    };
    let row = |tail: u32, judgment: &str, op: u32| {
        json!({ "kind": "proxy_review", "ref": format!("{}@1", proposal(tail)), "record": id(tail),
            "since": "t2", "from": LEAD, "judgment": judgment, "source": null, "op": id(op) })
    };
    let kbp = json!({
        "inbox": data(json!({ "items": [row(61, "proposal return", 37), row(62, "proposal accept", 38)] })),
        format!("proposal show {}@1", proposal(61)): proposed(&id(61), 37, "returned"),
        format!("proposal show {}@1", proposal(62)): proposed(&id(62), 38, "returned"),
    });

    let house = house(&world.script(), &kbp);
    let _live = house.start();
    assert_eq!(
        content(&house, &accepted),
        json!({ "kind": "acceptance", "report": report, "title": "日付の報告", "meets_current": null, "note": "確かめた" })
    );
    assert_eq!(
        content(&house, &earlier),
        json!({ "kind": "acceptance", "report": first, "title": "受け入れた方の報告" })
    );
    assert_eq!(
        content(&house, &returned),
        json!({ "kind": "returned", "report": older, "title": "初めの報告", "reason": "日付がない", "withdrawn": true })
    );
    assert_eq!(
        content(&house, &granted)["grants"],
        json!([{ "right": "plan", "to": kept, "name": "実装担当", "target": goal, "may_delegate": true,
            "on_behalf_of": null, "revoked": false, "reason": null }])
    );
    let answer = |revoked: bool, reason: Value| {
        json!([{ "right": "answer", "to": kept, "name": "実装担当", "target": goal, "may_delegate": false,
            "on_behalf_of": "架空の依頼主", "revoked": revoked, "reason": reason }])
    };
    assert_eq!(
        content(&house, &given)["grants"],
        answer(false, Value::Null)
    );
    assert_eq!(
        content(&house, &taken)["grants"],
        answer(true, json!("担当を替えた"))
    );
    unread(&house, &revoked, "今の一覧にない");
    let told = content(&house, &deferred);
    assert_eq!(
        (&told["condition"], &told["events"][0]["to"]),
        (&json!("撮影が終わったら"), &json!("deferred")),
        "{told}"
    );
    let told = content(&house, &made);
    assert_eq!(
        (&told["kind"], &told["made"]),
        (&json!("events"), &after),
        "{told}"
    );
    let of = |tail: u32| (proposal(tail), id(tail));
    assert_eq!(
        content(&house, &of(61)),
        json!({ "kind": "decision", "result": "returned", "proposal": format!("{}@1", proposal(61)) })
    );
    unread(&house, &of(62), "判断の結果が違う");
}

/// 読めない、`op` の合うものがない、知らない操作は、推し量らない。発端と記録した人は返して、取り消せるようにする
#[test]
fn what_cannot_be_read_is_said_to_be_unread() {
    let mut world = World::default();
    let q = wmh("question", 1);
    let detail = |conclusion: Value| json!({ "conclusion": conclusion, "options": [] });
    let strange = world.row(&q, "question bless", 41);
    let other_product = world.row(&q, "proposal accept", 41);
    let nowhere = world.row(&q, "question conclude", 42);
    let missing_choice = world.row(&q, "question conclude", 43);
    world.event(&q, 41, state("open", "resolved", Value::Null));
    world.event(&q, 43, state("open", "resolved", Value::Null));
    let conclusion = json!({ "op": id(43), "choice": 7, "text": null, "question_version": 1 });
    world.show(&q, &[item(&q, 1, "問い", detail(conclusion.clone()))]);
    world.show(
        &format!("{q}@1"),
        &[item(&format!("{q}@1"), 1, "問い", detail(conclusion))],
    );

    // 同じ対象の受入でも、別の操作のもの
    let task = wmh("task", 2);
    let replaced = world.row(&task, "task accept", 44);
    world.event(&task, 44, state("in_review", "done", Value::Null));
    let acceptance = json!({ "op": id(45), "report": wmh("report", 3) });
    world.show(
        &task,
        &[item(&task, 1, "作業", json!({ "acceptance": acceptance }))],
    );

    // 伏せられた所がある
    let hidden = wmh("goal", 4);
    let covered = world.row(&hidden, "goal abandon", 46);
    let mut event = state("active", "abandoned", Value::Null);
    event["hidden"] = json!(["reason"]);
    world.event(&hidden, 46, event);
    // 何も分からない履歴
    let bare = wmh("goal", 5);
    let silent = world.row(&bare, "goal start", 47);
    world.event(&bare, 47, json!({ "type": "state" }));
    // 先送りの後に、状態が変わった
    let again = wmh("question", 6);
    let passed = world.row(&again, "question defer", 48);
    world.event(&again, 48, state("open", "deferred", Value::Null));
    world.event(&again, 49, state("deferred", "open", Value::Null));
    // 対象を開けない
    let closed = wmh("question", 7);
    let shut = world.row(&closed, "question answer", 50);
    world.event(&closed, 50, json!({ "type": "answer" }));
    world
        .script
        .insert(format!("show {closed}"), refuse("withheld"));

    let house = house(&world.script(), &json!({}));
    let _live = house.start();
    unread(&house, &strange, "知らない種類の操作");
    unread(&house, &other_product, "知らない種類の操作");
    unread(&house, &nowhere, "その操作の記録がない");
    unread(&house, &missing_choice, "選択肢がない");
    unread(&house, &replaced, "受け入れた報告がない");
    unread(&house, &covered, "伏せられた所がある");
    unread(&house, &silent, "何が変わったかを読めない");
    unread(&house, &passed, "状態が変わった");
    unread(&house, &shut, "架空のわけ");
    let told = house.get(&format!(
        "/api/v1/outside?ref={}&record={}",
        strange.0, strange.1
    ));
    assert_eq!(
        (&told["record"]["by"], &told["record"]["decided_by"]),
        (&json!(LEAD), &json!(USER)),
        "{told}"
    );
}
