//! 秘密を消した後のこと：控えから戻す、行のない添付、続きの言い方、守りの設定、消しすぎ。

use super::backup::take;
use super::redact::{SECRET, clean, cut, holding, one, run, saying, secrets, story, wish};
use super::results::{THREAD, save, talk};
use super::*;
use crate::table_tests::fill;
use crate::{RedactError, Redacted, RestoreFrom, Restored, Wish, backups, pending_erasures};

const KEY: &str = "hunter22-zz";

/// 本体の初めを壊し、最も古い控えから戻す
fn break_and_restore(place: &Place) -> Restored {
    let mut bytes = fs::read(place.root.db()).unwrap();
    bytes[..3000].iter_mut().for_each(|byte| *byte = !*byte);
    fs::write(place.root.db(), bytes).unwrap();
    let oldest = RestoreFrom::Here(backups(&place.root).unwrap()[0].id);
    restore(&place.root, SystemSource, &oldest, None, false).unwrap()
}

/// 秘密のほかにも、大事な文がある
fn wordy() -> (Place, Writer) {
    let place = talk();
    let mut writer = place.open().unwrap();
    saying(
        &mut writer,
        "agent",
        Some(&format!("大事な説明。鍵は {KEY} です。続き")),
    );
    let base = if cfg!(windows) {
        "C:/acmebase"
    } else {
        "/acmebase"
    };
    let path = format!("{base}/{KEY}/in");
    run(
        &mut writer,
        &format!(
            "INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at) VALUES ('{THREAD}', 1, '{{\"goal\":\"大事な目的\",\"x\":\"{KEY}\"}}', 'agent', 1, 0, 0, 'x');
             INSERT INTO path_rules VALUES ('{}', '{path}', '{{\"all\":\"deny\"}}', '@1')",
            acz_os_platform::workspace_path_key(&path)
        ),
    );
    let half = "a行\n".repeat(5000);
    save(&mut writer, &format!("{half}{KEY}{half}")).unwrap();
    take(&mut writer);
    (place, writer)
}

/// 直し終えた控えから戻したら、直してある通りに戻る。印をもう一度当てて、秘密のない所まで消さない
#[test]
fn a_rewritten_backup_is_restored_as_it_was_rewritten() {
    let (place, mut writer) = wordy();
    clean_of(&writer.redact(wish(KEY)).unwrap().done(), &place);
    // 控えの後の、ほかの印は当てる
    run(&mut writer, "UPDATE threads SET ai = '{\"all\":\"deny\"}'");
    drop(writer);
    break_and_restore(&place);
    let text = "SELECT text FROM events WHERE kind = 'agent'";
    assert_eq!(
        one::<String>(&place, text),
        "大事な説明。鍵は ［消去］ です。続き"
    );
    let note = "SELECT content ->> 'goal' || (content ->> 'x') FROM notes";
    assert_eq!(one::<String>(&place, note), "大事な目的［消去］");
    let size = "SELECT max(result_size) FROM events";
    assert!(one::<i64>(&place, size) > 40_000);
    assert_eq!(
        one::<String>(&place, "SELECT ai FROM threads"),
        "{\"all\":\"deny\"}"
    );
    assert_eq!(one::<i64>(&place, "SELECT count(*) FROM path_rules"), 1);
    assert_eq!(holding(&place.root, KEY), [""; 0]);
}

#[track_caller]
fn clean_of(done: &crate::Erased, place: &Place) {
    assert!(!done.pending && done.left.is_empty(), "{done:?}");
    assert_eq!(holding(&place.root, KEY), [""; 0]);
}

/// 落ちて、続きで直した控えも同じ。直す前の控えなら、印を当てて消す
#[test]
fn a_backup_not_rewritten_yet_is_still_blanked() {
    for goes_on in [false, true] {
        let (place, mut writer) = wordy();
        let first = wish(KEY);
        let op = first.op;
        cut(&mut writer, first, "redact:committed");
        if goes_on {
            let continues = Some(op);
            let next = Wish {
                continues,
                ..wish(KEY)
            };
            clean_of(&writer.redact(next).unwrap().done(), &place);
        }
        drop(writer);
        break_and_restore(&place);
        let text: String = one(&place, "SELECT text FROM events WHERE kind = 'agent'");
        assert_eq!(text.contains("大事な説明"), goes_on, "{text}");
        assert!(!text.contains(KEY));
        // 広げた「送らない場所」は、どちらでも残る。元の規則だけが消えて、守りがなくなることはない
        let rules: String = one(
            &place,
            "SELECT group_concat(path || ai) FROM path_rules WHERE instr(ai, 'deny')",
        );
        assert!(
            rules.contains("acmebase") && !rules.contains(KEY),
            "{rules}"
        );
    }
}

/// 印に書いた広げた先にも、後で別の文字列が当たることがある
#[test]
fn a_widened_place_in_the_marks_is_erased_later() {
    let (place, mut writer) = wordy();
    clean_of(&writer.redact(wish(KEY)).unwrap().done(), &place);
    run(&mut writer, "DELETE FROM path_rules");
    let look = writer.redactor().look(&secrets(&["acmebase"])).unwrap();
    assert!(look.total > 0 || !look.elsewhere.is_empty(), "{look:?}");
    let done = writer.redact(wish("acmebase")).unwrap().done();
    assert!(!done.pending && done.left.is_empty(), "{done:?}");
    assert_eq!(holding(&place.root, "acmebase"), [""; 0]);
}

/// 添付より前の控えから戻すと、行だけがなくなり、ファイルが残る
#[test]
fn a_file_without_its_row_is_erased() {
    let id = "00000000000000000000000AT1";
    for in_backup in [false, true] {
        let place = talk();
        let mut writer = place.open().unwrap();
        let folder = place.root.attachments();
        fs::create_dir_all(&folder).unwrap();
        take(&mut writer);
        let text = format!("memo {KEY}");
        fs::write(folder.join(id), &text).unwrap();
        let digest = crate::digest::of(text.as_bytes());
        let sql = "INSERT INTO attachments VALUES (?1, ?2, 'a', 'text/plain', 16, ?3, 'x')";
        writer
            .change(|tx| Ok::<_, StoreError>(tx.conn().execute(sql, (id, THREAD, digest))?))
            .unwrap();
        if in_backup {
            take(&mut writer);
        }
        drop(writer);
        let oldest = RestoreFrom::Here(backups(&place.root).unwrap()[0].id);
        restore(&place.root, SystemSource, &oldest, None, false).unwrap();
        // 戻す前の控えも、その添付を指している。ないときの形にする
        if !in_backup {
            for one in backups(&place.root).unwrap().iter().skip(1) {
                for kind in ["json", "sqlite3.gz"] {
                    fs::remove_file(place.root.backup().join(format!("{}.{kind}", one.id)))
                        .unwrap();
                }
            }
        }
        let mut writer = place.open().unwrap();
        assert_eq!(place.count("attachments"), 0);
        let done = writer.redact(wish(KEY)).unwrap().done();
        clean_of(&done, &place);
        assert_eq!(folder.join(id).exists(), in_backup);
        if in_backup {
            // その控えから戻せば、記録とファイルが合う
            drop(writer);
            let from = RestoreFrom::Here(backups(&place.root).unwrap()[1].id);
            restore(&place.root, SystemSource, &from, None, false).unwrap();
            let kept: [u8; 32] = one(&place, "SELECT digest FROM attachments");
            assert_eq!(kept, crate::digest::of(&fs::read(folder.join(id)).unwrap()));
        }
    }
}

/// もうどこにもなければ、残りの段と確かめを行って終わりにする。同じ文字列かは確かめられないと返す
#[test]
fn a_string_that_is_nowhere_anymore_finishes_unsure() {
    let place = story();
    let mut writer = place.open().unwrap();
    let first = wish(SECRET);
    let op = first.op;
    cut(&mut writer, first, "redact:placed");
    // 続きと言わずに、消し終えた
    clean_but_pending(&writer.redact(wish(SECRET)).unwrap().done());
    assert_eq!(pending_erasures(&place.root).unwrap().len(), 1);
    let continues = Some(op);
    let next = |secret| Wish {
        continues,
        ..wish(secret)
    };
    let done = writer.redact(next(SECRET)).unwrap().done();
    assert!(done.unsure, "{done:?}");
    clean(&done, &place.root);

    // まだ直していない所があれば、違う文字列は断る
    let place = story();
    let mut writer = place.open().unwrap();
    let first = wish(SECRET);
    let continues = Some(first.op);
    cut(&mut writer, first, "redact:stored");
    let other = Wish {
        continues,
        ..wish("ほかの文字列")
    };
    let refused = writer.redact(other);
    assert!(
        matches!(refused, Err(RedactError::NotTheSame)),
        "{refused:?}"
    );
    let next = Wish {
        continues,
        ..wish(SECRET)
    };
    let done = writer.redact(next).unwrap().done();
    assert!(!done.unsure);
    clean(&done, &place.root);
}

fn clean_but_pending(done: &crate::Erased) {
    assert!(!done.pending && done.left.is_empty(), "{done:?}");
}

/// 作業場所の `path` と照合キーは、そろえて変える。大文字と小文字だけが違っても見落とさない
#[test]
fn a_path_and_its_key_change_together() {
    let key = acz_os_platform::workspace_path_key;
    let (path, secret) = if cfg!(windows) {
        ("C:\\dev\\Acmesoft\\app", "acmesoft")
    } else {
        ("/dev/Acmesoft/app", "Acmesoft")
    };
    let place = talk();
    let mut writer = place.open().unwrap();
    run(
        &mut writer,
        &format!(
            "UPDATE workspaces SET path = '{path}', path_key = '{}';
             INSERT INTO workspaces (id, name, kind, path, path_key, created_at)
                 VALUES ('#2', 'x', 'folder', '{}2', '{}', 'x');
             INSERT INTO path_rules VALUES ('{}', '{path}', '{{\"all\":\"deny\"}}', '@1')",
            key(path),
            path,
            key(&format!("{path}2")),
            key(path)
        ),
    );
    let look = writer.redactor().look(&secrets(&[secret])).unwrap();
    let paths = look.places.iter().filter(|place| place.column == "path");
    assert_eq!(paths.count(), 3, "{look:?}");
    let done = writer.redact(wish(secret)).unwrap().done();
    assert!(!done.pending && done.left.is_empty(), "{done:?}");
    let conn = place.direct();
    for table in ["workspaces", "path_rules"] {
        let sql = format!("SELECT path, path_key FROM {table}");
        let mut read = conn.prepare(&sql).unwrap();
        let rows = read
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        for row in rows {
            let (path, kept): (String, String) = row.unwrap();
            assert_eq!(key(&path), kept, "{table}");
            assert!(!path.to_lowercase().contains("acmesoft"), "{table}: {path}");
        }
    }
}

/// 数字だけの短い文字列は、件数を確かめてから。ACZの決めた項目の名前は変えずに示し、外から来た名前は消す
#[test]
fn digits_are_short_and_own_names_stay() {
    for (text, short) in [
        ("4821", true),
        ("1234567", true),
        ("12345678", false),
        ("a821", false),
    ] {
        assert_eq!(secrets(&[text]).short(), short, "{text}");
    }
    let place = talk();
    let mut writer = place.open().unwrap();
    run(
        &mut writer,
        &format!(
            "INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at) VALUES ('{THREAD}', 1, '{{\"next\":[{{\"text\":\"a text b\"}}]}}', 'agent', 1, 0, 0, 'x');
             INSERT INTO events (id, thread_id, turn, kind, at, data)
                 VALUES ('#E', '{THREAD}', 1, 'tool_call', 'x', '{{\"text\":\"x\",\"input\":{{\"text\":\"y\"}}}}');
             INSERT INTO settings VALUES ('k', '{{\"sk-text-9\":1}}', 'x')"
        ),
    );
    let look = writer.redactor().look(&secrets(&["text"])).unwrap();
    let names: Vec<_> = look.fixed.iter().map(|(name, _)| name.as_str()).collect();
    assert!(
        names.contains(&"notes.content") && names.contains(&"events.data"),
        "{names:?}"
    );
    let done = writer.redact(wish("text")).unwrap().done();
    assert!(!done.pending && done.left.is_empty(), "{done:?}");
    assert!(done.fixed.iter().any(|(name, _)| name == "notes.content"));
    assert_eq!(
        one::<String>(&place, "SELECT content FROM notes"),
        r#"{"next":[{"text":"a ［消去］ b"}]}"#
    );
    assert_eq!(
        one::<String>(&place, "SELECT data FROM events"),
        r#"{"text":"x","input":{"［消去］":"y"}}"#
    );
    // ACZの決めた名前に見えないものは、設定の中でも消す
    let value: String = one(&place, "SELECT value FROM settings");
    assert_eq!(value, r#"{"sk-［消去］-9":1}"#);
}

/// 理由に秘密を書いても、ログに出ない
#[test]
fn a_wish_does_not_show_its_reason() {
    let shown = format!("{:?}", wish(KEY));
    assert!(
        !shown.contains("hunter") && shown.contains(PERSON),
        "{shown}"
    );
}

const PERSON: &str = "wmh:actor/1";

#[test]
fn a_nothing_stays_nothing() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let done = writer.redact(wish(KEY)).unwrap();
    assert!(matches!(done, Redacted::Nothing(_)), "{done:?}");
    assert_eq!(fill("#1").len(), 26);
}
