//! WMHとKBPの「あなたの番」と、その対象を見る口（11章、12章）。本物のサーバーと、偽の `wmh`、`kbp` で動かす。

mod common;

use acz_fake_provider::peer::calls;
use serde_json::{Value, json};

use common::live::*;
use common::outside::*;
use common::wmh::{LEAD, USER};

const Q: &str = "wmh:question/00000000000000000000000071";
const P: &str = "kbp:proposal/00000000000000000000000074";
const RECORD: &str = "00000000000000000000000075";
const INBOX: &str = "/api/v1/inbox";

/// 「取得できない」と「ない」を分ける。片方が使えなくても、もう片方は見える
#[test]
fn what_cannot_be_read_is_never_shown_as_nothing() {
    let turn = json!({ "kind": "question_decide", "ref": format!("{Q}@1"), "title": "架空の問い", "rev": 1 });
    let good = data(json!({ "items": [turn] }));
    let cut =
        json!({ "data": { "items": [] }, "more": { "limited": 2, "withheld": 0, "next": null } });
    let house = house(&json!({ "inbox": good }), &json!({}));
    let _live = house.start();
    let person = ["inbox", "--as", USER, "--for", "human"];
    for (say, state, items) in [
        (data(json!({ "items": [] })), "read", json!([])),
        (refuse("busy"), "unavailable", Value::Null),
        (refuse("withheld"), "unavailable", Value::Null),
        (json!({ "raw": "壊れた答え" }), "unavailable", Value::Null),
        (data(json!({})), "unavailable", Value::Null),
        (cut, "unavailable", Value::Null),
    ] {
        set(&house, &json!({ "inbox": good }), &json!({ "inbox": say }));
        let all = house.get(INBOX)["products"].clone();
        assert_eq!(
            (&all[0]["product"], &all[0]["state"], &all[0]["items"]),
            (&json!("wmh"), &json!("read"), &json!([turn]))
        );
        assert_eq!(
            (&all[1]["state"], &all[1]["items"]),
            (&json!(state), &items),
            "{say}"
        );
        assert_eq!(all[1]["why"].is_null(), state == "read", "{say}");
        // 取得できなければ、最後に読めたものと時刻を示す。読めていれば、付けない
        let last = &all[1]["last"];
        assert_eq!(last["items"].is_null(), state == "read", "{say}");
        assert_eq!(last["at"].is_string(), state != "read", "{say}");
    }
    assert_eq!(sent(&house, "kbp", "inbox")[0].0[..5], person);
    // 対象を開くときも同じ
    let open = |wmh: &Value| {
        set(&house, wmh, &json!({}));
        let told = house.get(&format!("/api/v1/outside?ref={Q}"));
        (told["state"].clone(), told["item"].clone())
    };
    let item = json!({ "ref": Q, "status": "ok", "title": "架空の問い" });
    let shows = |item: &Value| json!({ "show": data(json!({ "items": [item] })) });
    assert_eq!(open(&shows(&item)), (json!("read"), item));
    assert_eq!(
        open(&shows(&json!({ "ref": Q, "status": "not_found" }))),
        (json!("read"), Value::Null)
    );
    assert_eq!(
        open(&json!({ "show": refuse("not_found") })),
        (json!("read"), Value::Null)
    );
    for wmh in [
        shows(&json!({ "ref": Q, "status": "unavailable" })),
        json!({ "show": refuse("unavailable") }),
    ] {
        assert_eq!(open(&wmh), (json!("unavailable"), Value::Null));
    }
    let body = json!({ "operation": new_operation() });
    assert_eq!(
        house
            .change("POST", "/api/v1/products/kbp/unlink", &body)
            .status,
        200
    );
    let all = house.get(&format!("{INBOX}?product=kbp"))["products"].clone();
    assert_eq!(
        (&all[0]["state"], &all[0]["items"]),
        (&json!("unlinked"), &Value::Null)
    );
    assert_eq!(all[0]["last"], Value::Null, "外せば忘れる");
}

/// 代理の記録の発端は「あなたの番」の行から、判断した人と理由は同じ `op` の記録から読む
#[test]
fn the_source_of_a_proxy_record_is_read_from_the_inbox_row() {
    let source = "acz:thread/00000000000000000000000021#turn=3";
    let other = "acz:thread/00000000000000000000000021#turn=9";
    let (op, elsewhere) = ("00000000000000000000000078", "00000000000000000000000077");
    let row = |reference: &str, source: Value, op: &str| {
        let judgment = match reference.starts_with("kbp:") {
            true => "proposal accept",
            false => "question reopen",
        };
        json!({ "kind": "proxy_review", "ref": format!("{reference}@1"), "record": RECORD, "since": "t2",
            "from": LEAD, "judgment": judgment, "source": source, "op": op })
    };
    // 一つの操作が二行になる。別の操作の行は、時刻と人が同じでも読まない
    let event = |op: &str, decided_by: &str, reason: Value| {
        json!({ "type": "state", "op": op, "at": "t2", "actor": LEAD, "decided_by": decided_by,
            "proxy": "unreviewed", "source": other, "reason": reason })
    };
    let history = data(json!({ "events": [
        event(elsewhere, LEAD, json!("別の操作")), event(op, USER, Value::Null), event(op, USER, json!("わけ")),
    ] }));
    let decision = |op: &str, reason: &str| {
        json!({ "record": RECORD, "op": op, "recorded_by": LEAD, "decided_by": USER, "source": other,
            "at": "t3", "reason": reason, "result": "accepted" })
    };
    let proposal = data(json!({ "ref": format!("{P}@1"),
        "decisions": [decision(elsewhere, "別の操作"), decision(op, "採用のわけ")] }));
    let wmh = |row: Value| json!({ "inbox": data(json!({ "items": [row] })), "history": history });
    let kbp =
        |row: Value| json!({ "inbox": data(json!({ "items": [row] })), "proposal show": proposal });
    let house = house(
        &wmh(row(Q, json!(source), op)),
        &kbp(row(P, json!(source), op)),
    );
    let _live = house.start();
    let find = |reference: &str, record: &str| {
        house.get(&format!("/api/v1/outside?ref={reference}&record={record}"))
    };
    for (reference, reason, kind) in [(Q, "わけ", "events"), (P, "採用のわけ", "decision")] {
        // 「あなたの番」の行の参照には、版が付いている
        let mut told = find(&format!("{reference}@1"), RECORD);
        let content = told["record"].as_object_mut().unwrap().remove("content");
        assert_eq!(content.unwrap()["kind"], json!(kind), "{told}");
        assert_eq!(
            told["record"],
            json!({ "by": LEAD, "decided_by": USER, "source": source, "at": "t2", "reason": reason }),
            "{told}"
        );
    }
    // もうない記録
    let gone = find(Q, "00000000000000000000000076");
    assert_eq!(
        (&gone["state"], &gone["record"]),
        (&json!("read"), &Value::Null)
    );

    // 行が `null` なら、ほかの記録から埋めない
    set(
        &house,
        &wmh(row(Q, Value::Null, op)),
        &kbp(row(P, Value::Null, op)),
    );
    for reference in [Q, P] {
        let told = find(reference, RECORD);
        assert_eq!(
            (
                &told["state"],
                &told["record"]["source"],
                &told["record"]["by"]
            ),
            (&json!("read"), &Value::Null, &json!(LEAD)),
            "{told}"
        );
    }

    // 項目のない行は、発端がないことにしない
    for missing in ["source", "op"] {
        let without = |reference: &str| {
            let mut row = row(reference, json!(source), op);
            row.as_object_mut().unwrap().remove(missing);
            row
        };
        set(&house, &wmh(without(Q)), &kbp(without(P)));
        for reference in [Q, P] {
            let told = find(reference, RECORD);
            assert_eq!(told["state"], json!("unavailable"), "{missing} {told}");
            assert_eq!(told["record"], Value::Null, "{missing} {told}");
            assert!(
                told["why"].as_str().unwrap().contains("取得できない"),
                "{told}"
            );
        }
    }

    // その操作の記録がなければ、記録した中身を読めていないとする
    let strange = "00000000000000000000000079";
    set(
        &house,
        &wmh(row(Q, json!(source), strange)),
        &kbp(row(P, json!(source), strange)),
    );
    for reference in [Q, P] {
        let told = find(reference, RECORD);
        assert_eq!(told["state"], json!("read"), "{told}");
        let record = &told["record"];
        assert_eq!(record["content"]["kind"], json!("unread"), "{told}");
        assert_eq!(record["reason"], Value::Null, "{told}");
    }
}

/// 形の違う参照は、製品を呼ばずに断る
#[test]
fn only_known_references_reach_a_product() {
    let house = house(&json!({}), &json!({}));
    let _live = house.start();
    let bearer = bearer(&house);
    let get = |path: &str| {
        house
            .call("GET", &[("Authorization", &bearer)], path, None)
            .unwrap()
    };
    for bad in [
        "acz:thread/00000000000000000000000021",
        "wmh:backup/00000000000000000000000071",
        "wmh:question/71",
        "git:r@c:a",
        "wmh:question/00000000000000000000000071@0",
        "wmh:question/00000000000000000000000071%23sec=a",
        "--help",
        "kbp:question/00000000000000000000000071",
    ] {
        let told = get(&format!("/api/v1/outside?ref={bad}"));
        assert_eq!(
            (told.status, &told.body["error"]),
            (400, &json!("invalid_input")),
            "{bad}"
        );
    }
    for source in [
        "acz:thread/00000000000000000000000021",
        "acz:thread/00000000000000000000000021%23turn=1-2",
        "wmh:question/00000000000000000000000071%23turn=1",
    ] {
        assert_eq!(
            get(&format!("/api/v1/outside/said?source={source}")).status,
            400,
            "{source}"
        );
    }
    let all = ["wmh", "kbp"].map(|name| calls(&house.at("conf"), name));
    let other = all.iter().flatten().filter(|call| {
        !["version", "changes", "links"].contains(&call["operation"].as_str().unwrap())
    });
    assert_eq!(other.count(), 0);
}

/// 会話がWMHとKBPに書いたものを、ページの終わりまで集める。取得できないときと、全部が見えないときは、ないとは言わない。巻き戻す
/// 前には、取り消す番号から後だけを尋ねる
#[test]
fn what_a_talk_wrote_outside_is_counted_whole_or_not_at_all() {
    let row = |reference: &str, role: &str| json!({ "ref": reference, "role": role, "title": "架空", "state": "open", "excerpt_bytes": 33 });
    let page = |items: Value, limited: u64, next: Value| json!({ "data": { "items": items }, "more": { "limited": limited, "withheld": 0, "next": next } });
    let kbp = |items: Value, limited: u64| json!({ "data": { "results": [{ "items": items }] }, "more": { "limited": limited, "withheld": 0, "next": null } });
    let wmh = json!({ "links": page(json!([row(Q, "source")]), 1, json!("a1")), "links --after a1": page(json!([row(P, "source"), row(Q, "reference")]), 0, Value::Null) });
    let house = house(
        &wmh,
        &json!({ "links": kbp(json!([row(P, "basis"), row(P, "origin")]), 0) }),
    );
    let _live = house.start();
    let path = house.thread("wrote");
    let all = house.get(&path)["products"].clone();
    assert_eq!(
        (&all[0]["state"], &all[0]["count"]),
        (&json!("read"), &json!(2)),
        "{all}"
    );
    assert_eq!(all[0]["items"].as_array().unwrap().len(), 3);
    assert_eq!(
        (&all[1]["count"], &all[1]["items"][0]["excerpt_bytes"]),
        (&json!(1), &json!(33))
    );
    house.get(&format!("{path}?from=4"));
    let own = format!("acz:thread/{}", house.one("SELECT id FROM threads"));
    let asked = sent(&house, "kbp", "links");
    let asked = asked
        .iter()
        .filter(|(words, _)| words.contains(&"human".to_owned()));
    let asked: Vec<&str> = asked.map(|(words, _)| words[1].as_str()).collect();
    assert_eq!(asked, [own.clone(), format!("{own}#turn=4-999999999")]);
    for (say, state, count) in [
        (kbp(json!([]), 0), "read", json!(0)),
        (kbp(json!([row(P, "basis")]), 3), "unavailable", Value::Null),
        (refuse("busy"), "unavailable", Value::Null),
        (data(json!({ "items": [] })), "unavailable", Value::Null),
    ] {
        set(&house, &wmh, &json!({ "links": say }));
        let all = house.get(&path)["products"].clone();
        assert_eq!(
            (&all[1]["state"], &all[1]["count"]),
            (&json!(state), &count),
            "{say}"
        );
        assert_eq!(all[1]["items"].is_null(), state != "read", "{say}");
        assert_eq!(all[0]["count"], json!(2), "もう片方は見える");
    }
}
