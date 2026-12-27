//! 秘密を消す（ACZ-46）。置き換える操作そのものは別に作る。ここでは、口を開けた間、表が断らないことを見る。

use std::collections::BTreeSet;

use super::ranges::bare;
use super::{Db, message};

pub(super) const SECRET: &str = "秘密";
const ERASED: &str = "［消去］";

/// すべての列に `secret` を入れたDBを、ACZのデータとして `to` に置く
pub(crate) fn full_of(secret: &str, to: &std::path::Path) {
    let db = filled();
    let quoted = serde_json::Value::from(secret).to_string();
    let quoted = &quoted[1..quoted.len() - 1];
    for (table, column, value) in ERASABLE {
        let json = value.starts_with(['{', '[', '"']);
        let value = value.replace(SECRET, if json { quoted } else { secret });
        let sql = format!(
            "UPDATE {table} SET {column} = ?1 WHERE {}",
            rows(table, column)
        );
        db.0.execute(&super::fill(&sql), [value]).unwrap();
    }
    put_triggers_back(&db);
    db.accept(&format!(
        "INSERT INTO meta (id, generation) VALUES (1, '#1');
         PRAGMA application_id = {}; PRAGMA user_version = 1",
        crate::db::APPLICATION
    ));
    db.0.execute("VACUUM INTO ?1", [to.to_str().unwrap()])
        .unwrap();
}

/// 口を開けて行う
pub(super) fn through(sql: &str) -> String {
    format!("BEGIN; INSERT INTO erase_gate DEFAULT VALUES; {sql}; DELETE FROM erase_gate; COMMIT")
}

/// 秘密が入り得るので、置き換えられなければならない列と、秘密の入った値の例
pub(crate) const ERASABLE: &[(&str, &str, &str)] = &[
    ("repositories", "push_refs", "[\"秘密\"]"),
    ("workspaces", "name", "秘密"),
    ("workspaces", "path", "秘密"),
    ("workspaces", "path_key", "秘密"),
    ("profiles", "name", "秘密"),
    ("profile_versions", "instructions", "秘密"),
    ("profile_versions", "with_kbp", "秘密"),
    ("profile_versions", "run", "{\"x\":\"秘密\"}"),
    ("profile_versions", "permissions", "{\"x\":\"秘密\"}"),
    ("profile_versions", "skills", "[\"秘密\"]"),
    ("profile_versions", "context", "{\"x\":\"秘密\"}"),
    ("shared_instructions", "text", "秘密"),
    ("threads", "title", "秘密"),
    ("threads", "model", "秘密"),
    ("threads", "effort", "秘密"),
    ("sessions", "end_reason", "秘密"),
    ("turns", "model", "秘密"),
    ("turns", "actual_model", "秘密"),
    ("turns", "effort", "秘密"),
    ("turns", "end_note", "秘密"),
    ("turn_inputs", "body", "秘密"),
    ("turn_inputs", "attachments", "[\"秘密\"]"),
    ("turn_inputs", "origin_ref", "wmh:doc/1#sec=秘密"),
    ("messages", "body", "秘密"),
    ("messages", "task_ref", "wmh:task/1#sec=秘密"),
    ("events", "text", "秘密"),
    ("events", "data", "{\"x\":\"秘密\"}"),
    ("events", "result_head", "秘密"),
    ("events", "result_tail", "秘密"),
    ("notes", "content", "{\"x\":\"秘密\"}"),
    ("given_texts", "text", "秘密"),
    ("given_items", "section", "秘密"),
    ("given_items", "ref", "wmh:doc/1#sec=秘密"),
    ("given_items", "range", "秘密"),
    ("given_items", "reason", "秘密"),
    ("given_items", "title", "秘密"),
    ("turn_files", "path", "秘密"),
    ("clearances", "end_reason", "秘密"),
    ("push_grants", "remote", "https://秘密@host/r"),
    ("push_grants", "branch", "秘密"),
    ("approvals", "subject", "{\"x\":\"秘密\"}"),
    ("approvals", "answer", "秘密"),
    ("approvals", "remote", "https://秘密@host/r"),
    (
        "approvals",
        "findings",
        "[{\"kind\":\"key\",\"place\":\"秘密\"}]",
    ),
    ("scan_words", "word", "秘密"),
    ("tool_classes", "tool", "秘密"),
    ("path_rules", "path_key", "秘密"),
    ("path_rules", "path", "秘密"),
    ("outbox", "input", "{\"x\":\"秘密\"}"),
    ("outbox", "actor", "name:秘密"),
    ("unsure_refs", "ref", "git:a@1:秘密"),
    ("outbox", "result", "{\"x\":\"秘密\"}"),
    ("changes", "source", "wmh:doc/1#sec=秘密"),
    ("erasures", "reason", "秘密"),
    ("erasures", "outside", "[{\"x\":\"秘密\"}]"),
    ("erasures_elsewhere", "reason", "秘密"),
    ("erasures_elsewhere", "result", "{\"x\":\"秘密\"}"),
    ("browsers", "name", "秘密"),
    ("usage_records", "model", "秘密"),
    ("notifications", "body", "秘密"),
    ("attachments", "name", "秘密"),
    ("attachments", "media_type", "秘密"),
    ("settings", "value", "\"秘密\""),
];

/// 利用者やエージェントの書いた文字列が入らない列と、その訳
const NO_SECRET: &[(&str, &[&str])] = &[
    (
        "ACZか、操作した側が作る番号（ULID）",
        &[
            "meta.generation",
            "feed_positions.generation",
            "unsure_refs.id",
            "meta.mark_series",
            "workspaces.id",
            "profiles.id",
            "threads.id",
            "sessions.id",
            "messages.id",
            "turn_inputs.id",
            "events.id",
            "given_texts.id",
            "clearances.id",
            "push_grants.id",
            "approvals.id",
            "scan_words.id",
            "awaited.id",
            "browsers.id",
            "usage_records.id",
            "notifications.id",
            "attachments.id",
            "turns.prep_id",
            "requests.op_id",
            "outbox.op_id",
            "delivered.op_id",
            "changes.op_id",
            "erasures.op_id",
            "erasures_elsewhere.op_id",
            "value_moves.op_id",
        ],
    ),
    (
        "入力の番号と、Turnの番号。後の二つは、書くときに番号だけかを見る",
        &[
            "turns.tokens",
            "turn_inputs.token",
            "turns.included",
            "threads.left_out",
            "clearances.turns",
        ],
    ),
    (
        "Gitのコミットの番号か、ACZが割り当てた番号",
        &[
            "repositories.id",
            "repositories.root_commit",
            "approvals.commits",
        ],
    ),
    (
        "担当と、対象の参照。箇所を付けないので、相手の製品が作った番号だけ",
        &[
            "thread_actors.actor",
            "clearances.actor",
            "changes.actor",
            "erasures.actor",
            "value_moves.actor",
            "workspace_projects.project_ref",
            "delivered.target_ref",
            "awaited.target_ref",
        ],
    ),
    (
        "プロバイダの名前と、プロバイダが作る番号",
        &[
            "threads.provider",
            "sessions.provider",
            "sessions.provider_session_id",
            "clearances.provider",
            "usage_records.provider",
        ],
    ),
    (
        "ACZのコードが決めた言葉と、番号から作る鍵、参照と状態、位置",
        &[
            "requests.operation",
            "requests.result",
            "outbox.command",
            "events.kind",
            "notifications.kind",
            "notifications.once",
            "feed_positions.position",
            "erasures.places",
            "erasures.result",
            "clearances.denials",
            "settings.key",
        ],
    ),
    (
        "指示欄に入れた版。ACZが作る番号と版の数だけ",
        &["sessions.opened"],
    ),
    ("乱数の鍵の照合値", &["browsers.key_digest"]),
];

/// 文章の照合値。元の文を消したら、新しい値か空にできなければならない
pub(super) const DIGESTS: &[(&str, &str, &str)] = &[
    ("requests", "digest", "NULL"),
    ("given_texts", "digest", "zeroblob(32)"),
    ("events", "result_digest", "randomblob(32)"),
    ("attachments", "digest", "randomblob(32)"),
];

/// すべての表に、値のそろった行があるDB。まだトリガーはない
pub(super) fn filled() -> Db {
    let db = bare();
    db.accept(
        "INSERT INTO turns (thread_id, number, state, why, created_at, sent_at, ended_at, tokens,
                 answer_order)
             VALUES ('#a', 9, 'interrupted', 'failed', '@1', '@2', '@3', '[\"t9\"]', 9);
         INSERT INTO requests VALUES ('#op', 'send', randomblob(32), '[]', '@1');
         INSERT INTO turn_inputs (id, thread_id, turn, kind, body, origin_ref, created_at)
             VALUES ('#o', '#b', 2, 'wmh', '回答', 'wmh:question/1', '@5');
         UPDATE messages SET task_ref = 'wmh:task/1', task_version = 1 WHERE id = '#m';
         INSERT INTO events (id, thread_id, turn, kind, at, result_head, result_tail, result_size,
                 result_digest)
             VALUES ('#e2', '#a', 1, 'tool_result', '@5', 'h', 't', 20000, randomblob(32));
         INSERT INTO given_texts VALUES ('#gt', randomblob(32), '文章', '@1');
         INSERT INTO turn_files VALUES ('#a', 1, 'x');
         INSERT INTO clearances VALUES ('#cl', '#a', 'codex', '[[1,1]]', '[]', 'wmh:actor/1', '@1', '@2', 'x');
         INSERT INTO sessions (id, thread_id, provider, workspace_id, created_at, ended_at, end_reason)
             VALUES ('#s2', '#a', 'claude', '#w', '@1', '@2', 'x');
         INSERT INTO workspace_projects VALUES ('#w', 'wmh:project/1');
         INSERT INTO attachments VALUES ('#at', '#a', '図', 'text/plain', 1, zeroblob(32), '@1');
         INSERT INTO awaited VALUES ('#aw', '#a', 'wmh:question/1', '@5', NULL);
         INSERT INTO unsure_refs VALUES ('#un', 'kbp', 'git:a@1:x', '@1');
         INSERT INTO value_moves VALUES ('#a', 0, NULL, NULL, NULL);
         INSERT INTO browsers VALUES ('#br', '机', zeroblob(32), '@1', '@1');
         INSERT INTO delivered VALUES ('op', 'wmh:question/1', '#a', 'ruling', '@1');
         INSERT INTO erasures VALUES ('#er', '[\"events:1\"]', 'x', 'wmh:actor/1', '@1', NULL, NULL, '[]');
         INSERT INTO erasures_elsewhere VALUES ('#er', 'wmh', 'done', 1, 'x', '{}', '@1', '@1')",
    );
    db
}

/// 値を入れる行。ほかの列との決まりで、入れられない行を除く
pub(super) fn rows(table: &str, column: &str) -> &'static str {
    match (table, column) {
        ("events", "text") => "id = '#e'",
        ("events", "result_head" | "result_tail") => "id = '#e2'",
        ("turn_inputs", "origin_ref") => "id = '#o'",
        ("messages", "task_ref") => "id = '#m'",
        ("sessions", "end_reason") => "id = '#s2'",
        ("turns", "end_note") => "state = 'interrupted'",
        _ => "1",
    }
}

pub(super) fn put_triggers_back(db: &Db) {
    let fresh = Db::new();
    let sql = "SELECT sql FROM sqlite_schema WHERE type = 'trigger'";
    let mut all = fresh.0.prepare(sql).unwrap();
    for sql in all.query_map([], |row| row.get::<_, String>(0)).unwrap() {
        db.0.execute_batch(&sql.unwrap()).unwrap();
    }
}

/// 文字列と照合値の列の、すべて。計算する列は除く
pub(super) fn columns(db: &Db) -> Vec<(String, String)> {
    let sql = "SELECT s.name, c.name FROM sqlite_schema AS s, pragma_table_xinfo(s.name) AS c
               WHERE s.type = 'table' AND s.name NOT LIKE 'sqlite_%' AND c.hidden = 0
               AND c.type IN ('TEXT', 'BLOB', 'ANY')";
    let mut all = db.0.prepare(sql).unwrap();
    let all = all.query_map([], |row| Ok((row.get(0)?, row.get(1)?)));
    all.unwrap().map(Result::unwrap).collect()
}

/// どの形で秘密を入れても、CHECKが断る列か。種類の名前や、AIに送ってよいかの値が当たる
fn takes_no_words(db: &Db, table: &str, column: &str) -> bool {
    let long = format!("{SECRET}{}", "x".repeat(24));
    let values = ["秘密", &long, "\"秘密\"", "{\"x\":\"秘密\"}", "[\"秘密\"]"];
    values.iter().all(|value| {
        let sql = format!("UPDATE {table} SET {column} = '{value}'");
        db.run(&sql).is_err_and(|error| {
            let error = error.to_string();
            error.contains("CHECK") || error.contains("malformed JSON")
        })
    })
}

/// 文字列の列は、必ず「置き換えられる」か「秘密が入らない訳がある」のどちらかにする。
/// 列を足して、どちらにも書かなければ、ここで落ちる
#[test]
fn every_column_is_erasable_or_has_no_secret() {
    let missing = undecided(&filled());
    assert!(
        missing.is_empty(),
        "消し方か、秘密が入らない訳を決めていない: {missing:?}"
    );
}

/// 列を足すと、気づく
#[test]
fn an_added_column_is_noticed() {
    let db = filled();
    db.accept("ALTER TABLE turns ADD COLUMN unsure TEXT");
    assert_eq!(undecided(&db), ["turns.unsure"]);
}

/// 消し方も、秘密が入らない訳も決めていない列
fn undecided(db: &Db) -> Vec<String> {
    let mut listed: Vec<String> = vec![];
    listed.extend(
        ERASABLE
            .iter()
            .map(|(table, column, _)| format!("{table}.{column}")),
    );
    listed.extend(
        DIGESTS
            .iter()
            .map(|(table, column, _)| format!("{table}.{column}")),
    );
    listed.extend(
        NO_SECRET
            .iter()
            .flat_map(|(_, all)| all.iter().map(|c| c.to_string())),
    );
    let set: BTreeSet<&String> = listed.iter().collect();
    assert_eq!(set.len(), listed.len(), "二度書いた列がある");

    let mut missing = vec![];
    let mut known = BTreeSet::new();
    for (table, column) in columns(db) {
        let name = format!("{table}.{column}");
        let sql =
            format!("SELECT count(*) FROM pragma_foreign_key_list('{table}') WHERE \"from\" = ?1");
        let points: i64 = db.0.query_row(&sql, [&column], |row| row.get(0)).unwrap();
        let time = column == "at" || column == "until" || column.ends_with("_at");
        if !set.contains(&name) && points == 0 && !time && !takes_no_words(db, &table, &column) {
            missing.push(name.clone());
        }
        known.insert(name);
    }
    let gone: Vec<_> = set.iter().filter(|name| !known.contains(**name)).collect();
    assert!(gone.is_empty(), "もうない列: {gone:?}");
    missing
}

/// すべての列に秘密を入れ、口を開けて置き換えると、DBのどこにも残らない
#[test]
fn nothing_keeps_a_secret_after_erasing() {
    let db = filled();
    for (table, column, value) in ERASABLE {
        let only = rows(table, column);
        db.accept(&format!(
            "UPDATE {table} SET {column} = NULL WHERE {column} IS NULL"
        ));
        // 一意の列があるので、一行だけに入れる
        let sql = format!("UPDATE {table} SET {column} = ?1 WHERE {only}");
        let sql = super::fill(&sql);
        let one: i64 =
            db.0.query_row(
                &super::fill(&format!("SELECT count(*) FROM {table} WHERE {only}")),
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(one > 0, "{table}.{column}：行がない");
        db.0.execute(&sql, [value])
            .unwrap_or_else(|error| panic!("{table}.{column}: {error}"));
    }
    put_triggers_back(&db);
    for (table, column, _) in ERASABLE {
        let sql = format!(
            "UPDATE {table} SET {column} = replace({column}, '{SECRET}', '{ERASED}')
             WHERE {column} LIKE '%{SECRET}%'"
        );
        db.accept(&through(&sql));
    }
    for (table, column, value) in DIGESTS {
        let sql = format!("UPDATE {table} SET {column} = {value} WHERE {column} IS NOT NULL");
        db.accept(&through(&sql));
    }
    let left: Vec<String> = db
        .dump()
        .into_iter()
        .filter(|row| row.contains(SECRET))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// 口を開けないままでは変えられない列。利用者が画面で直すものと、確かめ直すたびに変わるものは除く
#[test]
fn records_do_not_change_while_the_gate_is_shut() {
    let db = filled();
    put_triggers_back(&db);
    for (table, column) in [
        ("requests", "digest"),
        ("profile_versions", "instructions"),
        ("profile_versions", "permissions"),
        ("shared_instructions", "text"),
        ("sessions", "end_reason"),
        ("turn_inputs", "body"),
        ("turn_inputs", "origin_ref"),
        ("messages", "body"),
        ("messages", "task_ref"),
        ("events", "text"),
        ("notes", "content"),
        ("given_texts", "text"),
        ("given_items", "ref"),
        ("clearances", "end_reason"),
        ("push_grants", "remote"),
        ("push_grants", "branch"),
        ("approvals", "subject"),
        ("outbox", "result"),
        ("outbox", "actor"),
        ("changes", "source"),
        ("erasures", "reason"),
        ("erasures_elsewhere", "reason"),
    ] {
        let value = match (table, column) {
            ("requests", _) => "NULL",
            ("profile_versions", "permissions") | ("notes" | "approvals" | "outbox", _) => {
                "'{\"y\":1}'"
            }
            _ => "'別の文字'",
        };
        db.refuse("", &format!("UPDATE {table} SET {column} = {value}"));
    }
}

/// 口を開けていても、文字列のほかは変えられない
#[test]
fn the_gate_opens_only_the_words() {
    let db = filled();
    put_triggers_back(&db);
    for sql in [
        "UPDATE requests SET digest = NULL, result = '[1]'",
        "UPDATE requests SET digest = zeroblob(32)",
        "UPDATE profile_versions SET version = 9",
        "UPDATE shared_instructions SET version = 9",
        "UPDATE sessions SET ended_at = NULL, end_reason = NULL WHERE id = '#s2'",
        "UPDATE sessions SET provider_session_id = 'other' WHERE id = '#s2'",
        "UPDATE sessions SET needs_context = 0 WHERE id = '#s2'",
        "UPDATE clearances SET ended_at = NULL, end_reason = NULL",
        "UPDATE clearances SET turns = '[[1,2]]'",
        "UPDATE push_grants SET expires_at = '@3'",
        "UPDATE push_grants SET thread_id = '#a'",
        "UPDATE given_items SET how = 'opened'",
        "UPDATE messages SET task_version = 2 WHERE id = '#m'",
        "UPDATE changes SET first_turn = NULL",
        "UPDATE erasures SET places = '[\"x\"]'",
        "UPDATE erasures SET finished_at = '@9', result = '{}'; UPDATE erasures SET result = NULL",
        "UPDATE erasures_elsewhere SET shown = 2",
        "UPDATE erasures_elsewhere SET state = 'waiting'",
        "DELETE FROM erasures_elsewhere",
        "DELETE FROM requests",
        "DELETE FROM erasures",
        "DELETE FROM changes",
    ] {
        db.refuse("", &through(sql));
    }
}

/// 長さの上限を超えるときは「■」、それでも超えれば取り除く。取り除けば、必ず入る
#[test]
fn a_full_text_can_still_lose_its_secret() {
    let db = Db::with_request();
    let task = ", task_ref, task_version";
    let sized = |bytes: usize| format!("{}pw", "a".repeat(bytes - 2));
    let note = format!("{{\"x\":\"{}\"}}", sized(32_768 - 8));
    db.accept(&format!(
        "INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at) VALUES ('#a', 1, '{note}', 'agent', 1, 0, 0, '@5')"
    ));
    let event = "INSERT INTO events (id, thread_id, turn, kind, at, text)";
    let full = sized(16_384);
    db.accept(&format!(
        "{event} VALUES ('#e', '#a', 1, 'tool_result', '@5', '{full}')"
    ));
    let body = message("t", "request", "a", "b", task, ", 'wmh:task/1', 1");
    db.accept(&body.replace("'本文'", &format!("'{}'", sized(4096))));
    for (table, column, row) in [
        ("notes", "content", "version = 1"),
        ("events", "text", "id = '#e'"),
        ("messages", "body", "id = '#t'"),
    ] {
        let to = |mark: &str| {
            through(&format!(
                "UPDATE {table} SET {column} = replace({column}, 'pw', '{mark}') WHERE {row}"
            ))
        };
        db.refuse("CHECK", &to(ERASED));
        db.refuse("CHECK", &to("■"));
        db.accept(&to(""));
    }

    // 外に置いた結果が、置き換えて上限以下になったら、DBに入れる形に変えられる
    db.accept(
        "INSERT INTO events (id, thread_id, turn, kind, at, result_head, result_tail, result_size,
             result_digest)
         VALUES ('#l', '#a', 1, 'tool_result', '@5', 'h', 't', 16385, zeroblob(32))",
    );
    db.accept(&through(
        "UPDATE events SET text = '短くなった', result_head = NULL, result_tail = NULL,
             result_size = NULL, result_digest = NULL WHERE id = '#l'",
    ));
}

/// 置き換えて同じ文になった引き継ぎ文は、一つにまとめて指し直せる
#[test]
fn texts_that_became_the_same_are_joined() {
    let db = Db::with_request();
    db.accept(
        "INSERT INTO given_texts VALUES ('#g1', zeroblob(32), 'key=A', '@1');
         INSERT INTO given_texts VALUES ('#g2', randomblob(32), 'key=B', '@1');
         INSERT INTO given_items (thread_id, turn, position, how, text_id)
             VALUES ('#a', 1, 1, 'given', '#g1'), ('#a', 1, 2, 'given', '#g2')",
    );
    let point = "UPDATE given_items SET text_id = '#g1' WHERE text_id = '#g2'";
    db.refuse("ACZ-24", point);
    db.accept(&through(&format!(
        "UPDATE given_texts SET text = 'key=［消去］', digest = randomblob(32) WHERE id = '#g1';
         {point}; DELETE FROM given_texts WHERE id = '#g2'"
    )));
}

/// 会話を消すとき、ほかの会話から指されている入力も消せる
#[test]
fn an_input_pointed_from_another_talk_can_be_erased() {
    let db = Db::new();
    db.waiting("a", 1);
    db.waiting("b", 1);
    db.accept("UPDATE turn_inputs SET withdrawn_at = '@6' WHERE id = '#ia1'");
    let copy = |id: &str, column: &str| {
        format!(
            "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, {column}, created_at)
             VALUES ('#{id}', '#b', 1, 'user', '入力', '#ia1', '@5')"
        )
    };
    db.accept(&copy("m", "moved_from"));
    db.accept(&copy("r", "resent_from"));
    let forget =
        "UPDATE turn_inputs SET moved_from = NULL, resent_from = NULL WHERE thread_id = '#b'";
    db.refuse("ACZ-9", forget);
    db.refuse(
        "ACZ-9",
        &through("UPDATE turn_inputs SET moved_from = '#ib1' WHERE id = '#m'"),
    );
    db.refuse(
        "ACZ-9",
        &through("UPDATE turn_inputs SET resent_from = '#ib1' WHERE id = '#r'"),
    );
    for column in ["moved_from", "resent_from"] {
        let point = format!("UPDATE turn_inputs SET {column} = '#m' WHERE id = '#ib1'");
        db.refuse("ACZ-9", &through(&point));
    }
    db.accept(&through(&format!(
        "{forget}; DELETE FROM turn_inputs WHERE thread_id = '#a'"
    )));
}

/// 消した記録は、Threadのない所から消しても残せる。ほかの製品には、Threadに関わるときだけ知らせる
#[test]
fn an_erasure_is_recorded_apart_from_changes() {
    let db = Db::new();
    db.completed("a", 1);
    let record = |op: &str, places: &str| {
        format!(
            "INSERT OR REPLACE INTO erasures VALUES ('#{op}', '{places}', NULL, 'wmh:actor/1', '@6', NULL, NULL, NULL)"
        )
    };
    db.accept(&record("e1", "[\"settings:x\"]"));
    db.refuse("erasures", &record("e1", "[\"other\"]"));
    for bad in ["{}", "x"] {
        assert!(db.run(&record("e2", bad)).is_err(), "{bad}");
    }
    db.accept(&record("e3", "[]"));
    db.refuse("erasures", "UPDATE erasures SET at = '@9'");
    // 結果は、終わるまで書き直せる。終わった後は、口を開けて、届かない所の名前を消せるだけ
    db.accept("UPDATE erasures SET result = '{}', outside = '[]'");
    for bad in ["result = '[]'", "result = 'x'", "outside = '{}'"] {
        assert!(
            db.run(&format!("UPDATE erasures SET {bad}")).is_err(),
            "{bad}"
        );
    }
    db.accept("UPDATE erasures SET finished_at = '@7', result = '{\"pending\":false}'");
    db.refuse("erasures", "UPDATE erasures SET result = '{}'");
    db.refuse("erasures", "UPDATE erasures SET outside = '[1]'");
    db.refuse("erasures", "UPDATE erasures SET finished_at = '@8'");
    db.refuse("erasures", "UPDATE erasures SET finished_at = NULL");
    db.refuse("erasures", "DELETE FROM erasures");
    let change = |kind: &str, turn: &str| {
        format!(
            "INSERT INTO changes (type, thread_id, first_turn, op_id, at)
             VALUES ('{kind}', '#b', {turn}, 'op', '@6')"
        )
    };
    // 題だけを消したときは、Turnがない
    db.accept(&change("redacted", "NULL"));
    db.refuse("change_has_turn", &change("visibility", "NULL"));
    db.accept(&change("lost", "NULL"));
}

/// ACZ-56：照合値を消した後は、内容を比べられない。照合値のないまま新しく記録することはできない
#[test]
fn a_request_is_recorded_with_its_digest() {
    let db = Db::new();
    db.refuse(
        "requests",
        "INSERT INTO requests VALUES ('#op', 'send', NULL, '[]', '@1')",
    );
}

/// 消した会話には、どの表にも中身を足せない。消した後に届いた出力や問い合わせが、書き戻さないため。
/// 消す前と、口を開けた間（消去と、控えから戻すとき）は足せる
#[test]
fn nothing_is_added_to_an_erased_talk() {
    let rows = [
        (
            "turn_inputs",
            "(id, thread_id, turn, kind, body, created_at) VALUES ('#x', '#a', 2, 'user', 'x', '@5')",
        ),
        (
            "events",
            "(id, thread_id, turn, kind, at, text) VALUES ('#x', '#a', 1, 'agent', '@5', 'x')",
        ),
        (
            "notes",
            "VALUES ('#a', 1, '{}', 'user', NULL, NULL, NULL, 0, '@5')",
        ),
        (
            "given_items",
            "(thread_id, turn, position, how, ref) VALUES ('#a', 1, 1, 'given', 'x')",
        ),
        ("turn_files", "VALUES ('#a', 1, 'x')"),
        (
            "clearances",
            "(id, thread_id, provider, turns, denials, actor, at)
             VALUES ('#x', '#a', 'claude', '[[1,1]]', '[]', 'x', '@5')",
        ),
        (
            "approvals",
            "(id, thread_id, turn, kind, subject, state, created_at)
             VALUES ('#x', '#a', 1, 'run', '{}', 'waiting', '@5')",
        ),
        (
            "notifications",
            "VALUES ('#x', 'x', '#a', '{}', NULL, '@5', NULL)",
        ),
        (
            "thread_holds",
            "VALUES ('#a', 'stopped', NULL, NULL, NULL, '@5')",
        ),
        (
            "attachments",
            "VALUES ('#x', '#a', 'x', 'text/plain', 1, zeroblob(32), '@5')",
        ),
    ];
    let tried: BTreeSet<_> = rows.iter().map(|(table, _)| *table).collect();
    let emptied = crate::reapply::EMPTIED.into_iter().chain(["attachments"]);
    assert_eq!(tried, emptied.collect(), "消すと空にする表の、すべて");
    for (table, row) in rows {
        let add = format!("INSERT INTO {table} {row}");
        let talk = || {
            let db = Db::with_request();
            db.waiting("a", 2);
            db
        };
        talk().accept(&add);
        let db = talk();
        db.accept("UPDATE threads SET deleted_at = '@4', title = NULL WHERE id = '#a'");
        db.refuse("消した会話に、中身は足せない", &add);
        // ほかの会話には足せる
        if table == "notifications" {
            db.accept(&add.replace("'#a'", "NULL").replace("#x", "#z"));
        }
        if table != "turn_inputs" {
            db.accept(&add.replace("#a", "#b").replace("#x", "#y"));
        }
        db.accept(&through(&add));
    }
}
