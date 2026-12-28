//! 控えの後に増えたものを消した後でも、その控えに戻せること（ACZ-43・44・46）。
//!
//! 控えには、後にできた会話、Turn、入力、添付などの行がない。当て直すときに、ない行を指す行を書くと、外部キーに反して、
//! 戻せなくなる。書く所を一つずつ数えると漏れるので、すべての表に行のあるDBから、早い控えへ戻して確かめる。

use super::backup::take;
use super::redact::holding;
use super::restore::{back, break_db};
use super::*;
use crate::marks::VALUES;
use crate::table_tests::{erasing, fill};
use crate::{BackupInfo, Wish};

const SECRET: &str = "秘密の架空の合言葉";
const OP: &str = "01QAP8QZ00M6V3H9Q2E7J5S0YD";

/// 控えを取った時点。会話もない、会話だけがある、最初のTurnまである
const BEFORE: [&str; 3] = [
    "",
    "INSERT INTO workspaces (id, name, kind, path, path_key, created_at) VALUES ('#w', '写真', 'folder', 'p', 'p', '@0');
     INSERT INTO profiles (id, name, created_at) VALUES ('#p', 'リード', '@0');
     INSERT INTO profile_versions VALUES ('#p', 1, '', '', '{}', '{}', '[]', '{}', '@0');
     INSERT INTO threads (id, title, workspace_id, profile_id, ai, created_at)
         SELECT value, '題', '#w', '#p', '{\"all\":\"allow\"}', '@0' FROM json_each('[\"#a\",\"#b\",\"#c\"]');",
    "INSERT INTO turns (thread_id, number, state, created_at) SELECT id, 1, 'waiting', '@1' FROM threads;
     INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
         SELECT CASE id WHEN '#a' THEN '#xa' WHEN '#b' THEN '#xb' ELSE '#xc' END, id, 1, 'user', '入力', '@1' FROM threads;",
];

fn run(writer: &mut Writer, sql: &str) {
    let done = writer.change(|tx| Ok::<_, StoreError>(tx.conn().execute_batch(&fill(sql))?));
    done.unwrap_or_else(|error| panic!("{error}\n{sql}"));
}

/// 早い控えと、その後に、すべての表に行ができて、すべての列に文字列が入ったDB
fn grown(steps: usize) -> (Place, BackupInfo) {
    let place = empty();
    let mut writer = Writer::create(&place.root, SystemSource).unwrap();
    for sql in &BEFORE[..=steps] {
        run(&mut writer, sql);
    }
    let info = take(&mut writer);
    drop(writer);
    let next = place.root.sky().join("next");
    erasing::full_of(SECRET, &next);
    // 同じ場所で使い続けてきたDBに見せる
    let old = place.root.db().to_str().unwrap().to_owned();
    let conn = Connection::open(&next).unwrap();
    conn.execute("ATTACH ?1 AS old", [&old]).unwrap();
    conn.execute_batch(
        "DELETE FROM main.meta; INSERT INTO main.meta SELECT * FROM old.meta; DETACH old",
    )
    .unwrap();
    drop(conn);
    for kind in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{old}{kind}"));
    }
    std::fs::rename(next, old).unwrap();
    (place, info)
}

fn erase(writer: &mut Writer) {
    let wish = Wish {
        op: OP.parse().unwrap(),
        secrets: crate::Secrets::new([SECRET.to_owned()]).unwrap(),
        reason: Some("架空".into()),
        by: None,
        continues: None,
        accept_unreachable: false,
        shown: None,
        attachments: vec![],
    };
    writer.redact(wish).unwrap();
}

/// 控えの後にしたことの、どれを当て直しても、戻せる。二度戻しても同じ。消したことは、一度だけ知らせる
#[test]
fn acz_46_a_backup_before_what_was_erased_can_be_restored() {
    std::thread::scope(|all| {
        for steps in 0..BEFORE.len() {
            for broken in [false, true] {
                all.spawn(move || {
                    let (place, info) = grown(steps);
                    let mut writer = place.open().unwrap();
                    for (table, _, column) in VALUES {
                        run(&mut writer, &format!("UPDATE {table} SET {column} = '{{\"all\":\"deny\"}}' WHERE {column} IS NOT NULL"));
                    }
                    erase(&mut writer);
                    let talks = "SELECT count(DISTINCT thread_id) FROM changes WHERE type = 'redacted' AND op_id = '01QAP8QZ00M6V3H9Q2E7J5S0YD'";
                    let count = |sql: &str| -> i64 { place.direct().query_row(sql, [], |row| row.get(0)).unwrap() };
                    assert!(count(talks) >= 2, "いくつもの会話から消した");
                    let gone = writer.change(|tx| {
                        tx.conn().execute("INSERT INTO erase_gate DEFAULT VALUES", [])?;
                        crate::reapply::erase_talk(tx.conn(), &fill("#b"), "2030-01-01T00:00:59.000Z")?;
                        tx.conn().execute("DELETE FROM erase_gate", [])?;
                        Ok::<_, StoreError>(())
                    });
                    gone.unwrap();
                    drop(writer);
                    if broken {
                        break_db(&place);
                    }
                    for round in 0..2 {
                        let done = back(&place, &info);
                        assert!(done.is_ok(), "{steps} {broken} {round}: {done:?}");
                        assert_eq!(holding(&place.root, SECRET), [""; 0]);
                        // 消した会話は、失われたことを知らせてある
                        let left = count("SELECT count(*) FROM threads WHERE deleted_at IS NULL");
                        assert_eq!(count(talks), left, "{steps} {broken} {round}");
                        let twice = "SELECT count(*) - count(DISTINCT thread_id) FROM changes WHERE type = 'redacted'";
                        assert_eq!(count(twice), 0);
                    }
                });
            }
        }
    });
}

/// 当て直す所で、DBの決まりに反した。空きや権限のせいにせず、ACZの側の誤りだと言う。今のDBは変わらない
#[test]
fn a_broken_rule_while_reapplying_is_told_as_our_fault() {
    let place = empty();
    let mut writer = Writer::create(&place.root, SystemSource).unwrap();
    run(&mut writer, BEFORE[1]);
    // 控えの写しに、知らせを足させない
    place.raw("CREATE TRIGGER odd BEFORE INSERT ON changes BEGIN SELECT RAISE(ABORT, '架空の決まり'); END");
    let info = take(&mut writer);
    place.raw("DROP TRIGGER odd");
    run(
        &mut writer,
        &format!("UPDATE threads SET title = '{SECRET}' WHERE id = '#a'"),
    );
    erase(&mut writer);
    drop(writer);
    let before = std::fs::read(place.root.db()).unwrap();
    let why = back(&place, &info).unwrap_err();
    let say = why.to_string();
    assert_eq!(why.code(), "internal");
    assert!(
        say.contains("ACZの側の誤り") && say.contains("ConstraintViolation"),
        "{say}"
    );
    assert!(!say.contains("架空の決まり"), "{say}");
    assert_eq!(std::fs::read(place.root.db()).unwrap(), before);
}
