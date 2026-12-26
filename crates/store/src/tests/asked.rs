//! 端末から頼む控え、書き出し、復元の試し。操作IDの送り直し。

use super::restore::{back, break_db, go, id, later, story};
use super::results::talk;
use super::*;
use crate::{
    BackupAsked, BackupInfo, Database, MarksLack, Previous, Reapplied, RestoreFrom, Restored,
    backups, rehearse_restore,
};

fn op(n: u8) -> Ulid {
    format!("01JAAAAAAAAAAAAAAAAAAAAAA{n}").parse().unwrap()
}

fn wish<'a>(op: Ulid, from: &'a RestoreFrom, accept_loss: bool) -> Restoring<'a> {
    Restoring {
        op,
        from,
        by: None,
        accept_loss,
    }
}

fn rehearse(place: &Place, info: &BackupInfo) -> Restored {
    let from = id(info);
    let wish = wish(op(1), &from, false);
    match rehearse_restore(&place.root, SystemSource, &wish).unwrap() {
        RestoreDone::First(found) => *found,
        RestoreDone::Again(before) => panic!("{before:?}"),
    }
}

fn state(place: &Place) -> (String, usize) {
    let conn = place.direct();
    let sql = "SELECT generation || (SELECT count(*) FROM turns) || (SELECT ifnull(max(rev), 0) FROM threads)
                   || (SELECT ifnull(group_concat(value), '') FROM settings) FROM meta";
    let found = conn.query_row(sql, [], |row| row.get(0)).unwrap();
    (found, backups(&place.root).unwrap().len())
}

/// 試すだけでは、何も変わらない。示すものは、戻したときと同じ
#[test]
fn a_rehearsal_tells_what_a_restore_would_do_and_changes_nothing() {
    let (place, info) = story();
    later(&place);
    let mut writer = place.open().unwrap();
    go(
        &mut writer,
        "INSERT INTO threads (id, title, workspace_id, profile_id, ai, created_at)
             VALUES ('#e', '控えの後', '#w', '#p', '{\"all\":\"allow\"}', '@7')",
    );
    drop(writer);
    drop(place.open().unwrap());
    let before = state(&place);

    let tried = rehearse(&place, &info);
    assert_eq!(state(&place), before);
    let left = fs::read_dir(place.root.sky()).unwrap();
    let left = left.map(|file| file.unwrap().file_name().into_string().unwrap());
    let left: Vec<_> = left.filter(|name| name.contains("restore.part")).collect();
    assert_eq!(left, Vec::<String>::new());
    assert_eq!(tried.database, Database::Readable);
    assert_eq!(
        (tried.generation.as_str(), &tried.previous),
        ("", &Previous::None)
    );
    assert_eq!(tried.lost_threads.len(), 1);
    assert!(tried.unsure.is_none() && !tried.accepted_loss);
    assert!(!tried.lost_turns.is_empty() && !tried.reapplied.is_empty());

    let done = back(&place, &info).unwrap();
    assert_eq!(
        (&done.lost_threads, &done.lost_turns, &done.changed),
        (&tried.lost_threads, &tried.lost_turns, &tried.changed)
    );
    assert_eq!(done.repositories, tried.repositories);
    assert_eq!(done.reapplied.len(), tried.reapplied.len());
    assert_eq!(done.skipped, tried.skipped);
}

/// 分からないことがあっても、試すのは断らず、何が分からないかを示す
#[test]
fn a_rehearsal_says_what_cannot_be_known() {
    let (place, info) = story();
    later(&place);
    break_db(&place);
    fs::remove_file(place.root.backup().join("marks.jsonl")).unwrap();
    let tried = rehearse(&place, &info);
    assert_eq!(tried.database, Database::Broken);
    assert_eq!(tried.unsure.map(|one| one.marks), Some(MarksLack::Missing));
    assert!(tried.lost_threads.is_empty() && tried.skipped);
    assert_eq!(code(back(&place, &info)), "blocked");
}

/// 同じ操作IDの送り直しには、最初と同じ結果を返す。壊れたDBを移した先の番号も同じ
#[test]
fn a_restore_sent_again_gives_the_same_result() {
    for broken in [false, true] {
        let (place, info) = story();
        later(&place);
        if broken {
            break_db(&place);
        }
        let from = id(&info);
        let wish = wish(op(2), &from, false);
        let run = || crate::restore(&place.root, SystemSource, &wish).unwrap();
        let RestoreDone::First(done) = run() else {
            panic!("初めてなのに、済んでいる")
        };
        assert_eq!(broken, matches!(done.previous, Previous::Broken(_)));
        let RestoreDone::Again(before) = run() else {
            panic!("もう一度戻した")
        };
        // 消した行のキーは、DBの外の記録に残さない。ほかは同じ
        assert_eq!(before.result, Some(Box::new(done.to_record())), "{broken}");
        let rows = |of: &Restored| {
            let erased = of.reapplied.iter().filter_map(|one| match one {
                Reapplied::Erased { row, .. } => Some(row.clone()),
                _ => None,
            });
            erased.collect::<Vec<_>>()
        };
        assert!(rows(&done).iter().any(|row| !row.is_empty()), "{broken}");
        assert!(rows(&done.to_record()).iter().all(String::is_empty));
        // 試すのも、済んでいることを答える
        let tried = rehearse_restore(&place.root, SystemSource, &wish).unwrap();
        assert!(matches!(tried, RestoreDone::Again(_)));
    }
}

/// ACZ-44：許すメールアドレスと、尋ねてよいホストは、控えと今の両方にあるものだけになる
#[test]
fn acz_44_allowed_lists_keep_only_what_both_have() {
    for broken in [false, true] {
        let place = empty();
        let mut writer = Writer::create(&place.root, SystemSource).unwrap();
        go(
            &mut writer,
            r#"INSERT INTO settings VALUES ('allowed_addresses', '["a.mail.example","b.mail.example"]', '@0');
               INSERT INTO settings VALUES ('push_hosts', '["one.example"]', '@0')"#,
        );
        let info = super::backup::take(&mut writer);
        go(
            &mut writer,
            r#"UPDATE settings SET value = '["B.mail.example","c.mail.example"]' WHERE key = 'allowed_addresses';
               DELETE FROM settings WHERE key = 'push_hosts'"#,
        );
        drop(writer);
        if broken {
            break_db(&place);
        }
        back(&place, &info).unwrap();
        let conn = place.direct();
        let sql = "SELECT group_concat(value, ' ') FROM (SELECT value FROM settings ORDER BY key)";
        let found: String = conn.query_row(sql, [], |row| row.get(0)).unwrap();
        let want = match broken {
            // 読めなければ、控えのまま。変わっていたことだけを示す
            true => r#"["a.mail.example","b.mail.example"] ["one.example"]"#,
            false => r#"["b.mail.example"] []"#,
        };
        assert_eq!(found, want, "{broken}");
    }
}

/// 同じ操作IDで頼み直しても、控えは一つ。違う頼み方と、ほかの操作で使った番号は断る
#[test]
fn a_backup_asked_again_is_the_same_one() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let by = Some("wmh:actor/1");
    let BackupAsked::New(backup) = writer.backup_asked(op(3), by).unwrap() else {
        panic!("初めてなのに、ある")
    };
    let made = backup.finish().unwrap();
    let BackupAsked::Before(found) = writer.backup_asked(op(3), by).unwrap() else {
        panic!("もう一つ作る")
    };
    assert_eq!(*found, made);
    assert_eq!(backups(&place.root).unwrap().len(), 1);
    let other = writer.backup_asked(op(3), Some("wmh:actor/2"));
    assert_eq!(code(other.map(drop)), "op_mismatch");
    let used = format!(
        "INSERT INTO requests (op_id, operation, digest, result, at)
                        VALUES ('{}', 'x', zeroblob(32), '[]', '@0')",
        op(4)
    );
    go(&mut writer, &used);
    assert_eq!(
        code(writer.backup_asked(op(4), by).map(drop)),
        "op_mismatch"
    );
}

/// 書き終えた書き出しは、同じ操作IDと同じ場所なら、同じ結果を返す
#[test]
fn an_export_asked_again_gives_the_same_result() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let out = place.root.path().parent().unwrap().join("out");
    assert_eq!(writer.exported_before(op(5), &out, None).unwrap(), None);
    let done = writer
        .start_export(&out)
        .unwrap()
        .for_op(op(5), None)
        .finish()
        .unwrap();
    let file = fs::read(out.join("acz.jsonl")).unwrap();
    assert_eq!(done.bytes, file.len() as u64);
    assert_eq!(done.sha256, crate::digest::hex(&crate::digest::of(&file)));
    assert_eq!(
        writer.exported_before(op(5), &out, None).unwrap(),
        Some(done)
    );
    let elsewhere = writer.exported_before(op(5), &out.with_extension("2"), None);
    assert_eq!(
        elsewhere.map_err(|error| error.code()).err(),
        Some("op_mismatch")
    );
}
