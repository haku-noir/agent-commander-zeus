//! 落として起動し直した後に、いつでも成り立つべきこと。落ちても残る記録（[`Log`]）と、DBを照らす。

use std::collections::{HashMap, HashSet};

use acz_os_platform::{ProcessId, process_started_at, stop_same_process};
use serde_json::{Value, json};

use super::Place;
use super::halt::Log;

/// 入力と、それが今あるTurn。
const INPUTS: &str = "SELECT json_group_array(json_object('id', i.id, 'talk', CAST(i.thread_id AS INTEGER),
    'turn', i.turn, 'kind', i.kind, 'words', i.body, 'steer', i.steer_state, 'resent', i.resent_from,
    'gone', i.withdrawn_at IS NOT NULL, 'state', t.state, 'why', t.why,
    'received', t.received_at IS NOT NULL))
    FROM turn_inputs AS i JOIN turns AS t ON t.thread_id = i.thread_id AND t.number = i.turn";

fn json(place: &Place, sql: &str) -> Vec<Value> {
    serde_json::from_str(&place.one(sql)).unwrap()
}

fn str(one: &Value) -> &str {
    one.as_str().unwrap_or_default()
}

/// 強制終了の直後、起動し直す前に呼ぶ。
///
/// CLIを起動してから、その番号を保存するまでに落ちると、番号はDBにない。Windowsでは、OSが組ごと止める
/// （ACZ-10）。ここではその代わりに止め、**まだ何も書いていない**ことを確かめる。消した会話の番号も、閉じる前に
/// DBからなくなるが、その会話は、もう開かない。
#[track_caller]
pub fn after_the_kill(place: &Place) {
    let log = Log::of(place);
    let known = "SELECT ifnull(json_group_array(pid || '/' || pid_started), '[]') FROM sessions
                 WHERE pid IS NOT NULL";
    let known: Vec<String> = serde_json::from_str(&place.one(known)).unwrap();
    let all = log.read();
    for (at, one) in all.iter().enumerate() {
        let (Some(pid), Some(started)) = (one["pid"].as_u64(), one["started"].as_i64()) else {
            continue;
        };
        let pid = pid as u32;
        if process_started_at(pid) == Some(started) && !known.contains(&format!("{pid}/{started}"))
        {
            let put = all[at..]
                .iter()
                .find(|later| later.get("put").is_some() && later["talk"] == one["talk"]);
            let talk = str(&one["talk"]);
            let erased = place.one(&format!(
                "SELECT count(*) FROM threads WHERE id = printf('%026d', {talk}) AND deleted_at NOTNULL"
            ));
            let put = put.filter(|_| erased == "0");
            assert_eq!(put, None, "番号を保存していないプロセスに書いた\n{all:#?}");
            stop_same_process(ProcessId { pid, started }).unwrap();
        }
    }
}

/// 入力を見分ける、最初の語。後の語は、秘密を消すと変わる。
fn name(words: &Value) -> &str {
    str(words).split(' ').next().unwrap_or_default()
}

/// すべてが落ち着いた後に呼ぶ。
#[track_caller]
pub fn check(place: &Place) {
    place.assert_nothing_is_stuck();
    let wrong = wrong(place);
    assert!(
        wrong.is_empty(),
        "{wrong:#?}\n{}\n{:#?}",
        place.picture(),
        Log::of(place).read()
    );
}

/// 破られている決まり。
fn wrong(place: &Place) -> Vec<String> {
    let log = Log::of(place);
    let mut wrong = vec![];
    let inputs = json(place, INPUTS);
    let with = |talk: &str, words: &str| -> Vec<&Value> {
        let talk = talk.parse::<u64>().unwrap();
        let same = |i: &&Value| i["talk"] == talk && name(&i["words"]) == words;
        inputs.iter().filter(same).collect()
    };
    // 消した会話の中身は、残っていないことだけを見る
    let erased = "SELECT json_group_array(CAST(id AS INTEGER) || '') FROM threads
                  WHERE deleted_at IS NOT NULL";
    let erased = json(place, erased);
    let kept = |one: &Value| !erased.contains(&one["talk"]);

    // 受け付けた入力は、一度だけ残っている
    for said in log.all("said").iter().filter(|one| kept(one)) {
        let rows = with(str(&said["talk"]), name(&said["said"]));
        let first = rows.iter().filter(|i| i["resent"].is_null()).count();
        if first != 1 {
            wrong.push(format!("受け付けた入力が {first} 件: {said}"));
        }
    }

    // 返事のなかった頼みは、残っていてもいなくてもよいが、二つにはならない
    for asked in log.all("asking") {
        let rows = with(str(&asked["talk"]), name(&asked["asking"]));
        if rows.iter().filter(|i| i["resent"].is_null()).count() > 1 {
            wrong.push(format!("同じ頼みを二度保存した: {asked}"));
        }
    }

    // 届いた回数。書けなかったものと、何も出さずに終わったもの（一度だけ戻してよい）は数えない
    let not_read: HashSet<Value> = log
        .read()
        .iter()
        .flat_map(|one| [one["unput"].clone(), one["silent"].clone()])
        .filter(|token| !token.is_null())
        .collect();
    let mut tokens = HashSet::new();
    let mut got: HashMap<(String, String), usize> = HashMap::new();
    let mut delivered = vec![];
    for put in log.all("put") {
        if !tokens.insert(put["put"].clone()) {
            wrong.push(format!("同じ番号を二度書いた: {put}"));
        }
        if not_read.contains(&put["put"]) {
            continue;
        }
        for words in str(&put["words"]).split("\n\n") {
            let key = (str(&put["talk"]).into(), name(&json!(words)).into());
            *got.entry(key).or_default() += 1;
        }
        delivered.push(put);
    }
    for put in delivered.iter().filter(|one| kept(one)) {
        for words in str(&put["words"]).split("\n\n") {
            if words == "[resume]" {
                continue;
            }
            let (talk, words) = (str(&put["talk"]), json!(words));
            let rows = with(talk, name(&words));
            // まだ送っていないものを除いた行（利用者が送り直した分だけ増える）を超えて、届いていない
            let sent = rows.iter().filter(|i| i["state"] != "waiting").count();
            let times = got[&(talk.into(), name(&words).into())];
            if times > sent {
                wrong.push(format!("{words} が {times} 回届いた。送ったのは {sent} 回"));
            }
        }
    }

    for input in &inputs {
        let key = (input["talk"].to_string(), name(&input["words"]).into());
        let times = got.get(&key);
        let steered = !input["steer"].is_null();
        if input["state"] == "completed" && !steered && input["kind"] == "user" && times.is_none() {
            wrong.push(format!("届いていないのに完了した: {input}"));
        }
        // 落ちたことと計画した停止は、読まれたと確かめたときだけ中断にする。ほかは「不明」で尋ねる
        let cut = ["server_crash", "planned_stop"].contains(&str(&input["why"]));
        if cut && input["received"] == false && !steered {
            wrong.push(format!("読まれたか分からないのに中断にした: {input}"));
        }
        if input["steer"] == "saving" && input["state"] != "sent" {
            wrong.push(format!("差し込みの行き先が決まっていない: {input}"));
        }
    }

    for overlap in log.all("overlap") {
        wrong.push(format!("前のプロセスが生きている間に開いた: {overlap}"));
    }

    // 許したと保存してから、許したと返す
    let approvals = "SELECT json_group_array(json_object('call', subject ->> 'call_id', 'state', state,
        'called', EXISTS (SELECT 1 FROM events AS e WHERE e.thread_id = a.thread_id AND e.turn = a.turn
                          AND e.kind = 'tool_call' AND e.data ->> 'call_id' = a.subject ->> 'call_id')))
        FROM approvals AS a";
    let approvals = json(place, approvals);
    let asks = log.all("ask");
    let allowed = |a: &&Value| a["allow"] == true && kept(a);
    for answer in log.all("answer").iter().filter(allowed) {
        let ask = asks.iter().find(|a| a["ask"] == answer["answer"]).unwrap();
        let allowed = |a: &Value| a["call"] == ask["call"] && a["state"] == "allowed";
        if !approvals.iter().any(allowed) {
            wrong.push(format!("許した記録がないのに、許した: {answer}"));
        }
    }
    for asked in approvals.iter().filter(|a| a["called"] != 1) {
        wrong.push(format!("尋ねているのに、道具の呼び出しがない: {asked}"));
    }

    // 止めた会話で、その前に止まっていたTurnの続きを作らない
    for stop in log.all("stopped") {
        let (turns, resumes) = resumable(place, str(&stop["stopped"]));
        let before = (stop["turns"].as_u64(), stop["resumes"].as_u64());
        let (Some(old_turns), Some(old)) = before else {
            panic!("{stop}")
        };
        if resumes.saturating_sub(old) > turns - old_turns {
            wrong.push(format!("止めた後に「再開」を作った: {stop}"));
        }
    }

    // 「再開」は、上限か計画した停止で止めたTurnごとに一度だけ。「不明」を利用者が送り直した分は数えない
    let resumes = "SELECT group_concat(x) FROM (
        SELECT CAST(h.id AS INTEGER) || ':' || count(*) AS x FROM threads AS h
        JOIN turn_inputs AS t ON t.thread_id = h.id AND t.kind = 'resume' AND t.resent_from IS NULL
        GROUP BY h.id
        HAVING count(*) > (SELECT count(*) FROM turns AS u WHERE u.thread_id = h.id AND u.resumed = 1))";
    let resumes = place.one(resumes);
    if !resumes.is_empty() {
        wrong.push(format!("「再開」が多すぎる: {resumes}"));
    }

    for (what, sql) in [
        (
            "持ち主が異常に終わった",
            "SELECT count(*) FROM notifications WHERE kind = 'owner_failed'",
        ),
        ("消した会話に中身がある", ERASED_ROWS),
    ] {
        let count = place.one(sql);
        if count != "0" {
            wrong.push(format!("{what}: {count} 件"));
        }
    }
    for bad in log.all("wrong") {
        wrong.push(bad.to_string());
    }
    for gone in log.all("erased") {
        if !erased.contains(&gone["erased"]) {
            wrong.push(format!("消したはずの会話が残っている: {gone}"));
        }
    }

    // 完了したTurnには、完了の前に届いた文章がすべてある
    for said in log.all("of").iter().filter(|one| kept(one)) {
        let turn = place.one(&format!(
            "SELECT ifnull(group_concat(text, ''), '') || '/' FROM events AS e JOIN turns AS t
             ON t.thread_id = e.thread_id AND t.number = e.turn
             WHERE e.kind = 'agent' AND t.state = 'completed'
             AND EXISTS (SELECT 1 FROM json_each(t.tokens) WHERE lower(value) = '{}')",
            token_in_db(str(&said["of"]))
        ));
        let done = place.one(&format!(
            "SELECT count(*) FROM turns AS t, json_each(t.tokens) AS k
             WHERE t.state = 'completed' AND lower(k.value) = '{}'",
            token_in_db(str(&said["of"]))
        ));
        if done != "0" && !turn.contains(str(&said["words"])) {
            wrong.push(format!("完了しているのに、文章がない: {said}"));
        }
    }
    wrong
}

/// 消した会話に残っている中身。
const ERASED_ROWS: &str =
    "SELECT count(*) FROM threads AS t WHERE deleted_at IS NOT NULL AND (title NOTNULL
    OR EXISTS (SELECT 1 FROM turn_inputs WHERE thread_id = t.id)
    OR EXISTS (SELECT 1 FROM events WHERE thread_id = t.id)
    OR EXISTS (SELECT 1 FROM approvals WHERE thread_id = t.id)
    OR EXISTS (SELECT 1 FROM notifications WHERE thread_id = t.id)
    OR EXISTS (SELECT 1 FROM thread_holds WHERE thread_id = t.id)
    OR EXISTS (SELECT 1 FROM turns WHERE thread_id = t.id
               AND (state NOT IN ('completed', 'interrupted') OR end_note NOTNULL)))";

/// 続きを作り得るTurnの数と、作った「再開」の数。
pub fn resumable(place: &Place, talk: &str) -> (u64, u64) {
    let count = |sql: String| place.one(&sql).parse().unwrap();
    let who = format!("thread_id = printf('%026d', {talk})");
    let turns = count(format!(
        "SELECT count(*) FROM turns WHERE why IN ('usage_limit', 'planned_stop') AND {who}"
    ));
    let resumes = count(format!(
        "SELECT count(*) FROM turn_inputs WHERE kind = 'resume' AND resent_from IS NULL AND {who}"
    ));
    (turns, resumes)
}

/// 接続の番号の書き方を、DBの書き方（ULID）に直す。
fn token_in_db(token: &str) -> String {
    let token = acz_provider_traits::link::token_of(token).unwrap();
    let id = acz_store::Ulid::from_number(token.0);
    id.to_string().to_lowercase()
}
