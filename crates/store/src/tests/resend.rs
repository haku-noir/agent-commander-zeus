//! 消去の送り直しと、途中で止まった消去の続き（ACZ-9、ACZ-46、ACZ-56）。消した文字列は残さないので、送り直しが
//! 同じ内容かは、確かめられないことがある。そのときは、消さない側に倒す。

use super::ahead::{break_file, restored};
use super::backup::take;
use super::redact::{cut, holding, one, run, saying, secrets, wish};
use super::results::{THREAD, save, talk};
use super::*;
use crate::{RedactError, Redacted, RestoreFrom, Wish, backups, pending_erasures};

const KEYS: [&str; 2] = ["hunter22-zz", "swordfish-77"];

/// 理由のない消去。同じ操作IDで、文字列だけを替えて送れる
fn plain(op: Ulid, key: &str) -> Wish {
    Wish {
        op,
        reason: None,
        ..wish(key)
    }
}

fn new_op() -> Ulid {
    Ids::new(SystemSource).next().unwrap()
}

/// 二つの鍵が、同じ文章にある。控えもある
fn both() -> (Place, Writer) {
    let place = talk();
    let mut writer = place.open().unwrap();
    let text = format!("鍵は {} と {} です", KEYS[0], KEYS[1]);
    saying(&mut writer, "agent", Some(&text));
    save(
        &mut writer,
        &format!("{text}{}{text}", "a行\n".repeat(5000)),
    )
    .unwrap();
    take(&mut writer);
    (place, writer)
}

/// 止まった消去の続きに、違う文字列を渡されたら、断って何も消さない。前の文字列が残ったまま、終わったことに
/// ならない。続ける道と、やめる道は残る
#[test]
fn another_string_does_not_go_on_under_the_same_operation() {
    for point in [
        "redact:noted",
        "redact:placed",
        "redact:committed",
        "redact:stored",
        "redact:compacted",
    ] {
        let (place, mut writer) = both();
        let op = new_op();
        cut(&mut writer, plain(op, KEYS[0]), point);
        drop(writer);
        let mut writer = place.open().unwrap();
        let before = holding(&place.root, KEYS[1]);
        let refused = writer.redact(plain(op, KEYS[1]));
        assert!(!holding(&place.root, KEYS[0]).is_empty(), "{point}");
        assert_eq!(refused.unwrap_err().code(), "op_mismatch", "{point}");
        assert_eq!(holding(&place.root, KEYS[1]), before, "{point}");
        // 続きだと言っても、違う文字列は断る
        let continues = |key| Wish {
            continues: Some(op),
            ..plain(new_op(), key)
        };
        let refused = writer.redact(continues(KEYS[1]));
        assert!(matches!(refused, Err(RedactError::NotTheSame)), "{point}");
        assert_eq!(pending_erasures(&place.root).unwrap().len(), 1, "{point}");

        // 同じ文字列なら、同じ操作IDでも、続きだと言っても、終わりまで行ける
        let done = match point {
            "redact:placed" | "redact:stored" => writer.redact(plain(op, KEYS[0])),
            _ => writer.redact(continues(KEYS[0])),
        };
        let done = done.unwrap().done();
        assert!(!done.pending && !done.unsure, "{point}: {done:?}");
        assert_eq!(holding(&place.root, KEYS[0]), [""; 0], "{point}");
        assert_eq!(pending_erasures(&place.root).unwrap(), [], "{point}");
        let left = format!("events WHERE text LIKE '%{}%'", KEYS[1]);
        assert!(place.count(&left) > 0, "{point}");
    }
}

/// 同じ文字列かは、残っている手がかりがどれか一つでも分かる。どの手がかりでも、同じ所に別の文字列があるだけでは、
/// 同じと見なさない
#[test]
fn each_place_left_tells_whether_it_is_the_same_string() {
    let text = format!("鍵は {} と {} です", KEYS[0], KEYS[1]);
    let half = "a行\n".repeat(5000);
    for (what, point) in [
        ("控えの文章", "redact:committed"),
        ("大きな結果", "redact:committed"),
        ("今のDB", "redact:placed"),
    ] {
        let place = talk();
        let mut writer = place.open().unwrap();
        if what == "大きな結果" {
            save(&mut writer, &format!("{half}{text}{half}")).unwrap();
        } else {
            saying(&mut writer, "agent", Some(&text));
        }
        if what != "今のDB" {
            take(&mut writer);
        }
        let op = new_op();
        cut(&mut writer, plain(op, KEYS[0]), point);
        for continues in [None, Some(op)] {
            let other = Wish {
                continues,
                ..plain(continues.map_or(op, |_| new_op()), KEYS[1])
            };
            let refused = writer.redact(other).unwrap_err();
            let wanted = if continues.is_none() {
                "op_mismatch"
            } else {
                "blocked"
            };
            assert_eq!(refused.code(), wanted, "{what}");
        }
        let done = writer.redact(plain(op, KEYS[0])).unwrap().done();
        assert!(!done.pending && !done.unsure, "{what}: {done:?}");
        assert_eq!(holding(&place.root, KEYS[0]), [""; 0], "{what}");
        assert!(!holding(&place.root, KEYS[1]).is_empty(), "{what}");
    }
}

/// 約束の3章：終わった消去の送り直し。どこにも見つからなければ最初の結果を返し、見つかれば断る
#[test]
fn a_finished_erasure_sent_again_erases_nothing() {
    let (place, mut writer) = both();
    let op = new_op();
    let done = writer.redact(plain(op, KEYS[0])).unwrap().done();
    assert!(!done.pending);
    let Redacted::Before(first) = writer.redact(plain(op, KEYS[0])).unwrap() else {
        panic!("前に消したと答えるはず")
    };
    // 違う文字列でも、どこにもなければ同じ。見つかれば断る
    let again = writer.redact(plain(op, "どこにもない文字列"));
    assert_eq!(again.unwrap(), Redacted::Before(first));
    let refused = writer.redact(plain(op, KEYS[1]));
    assert_eq!(refused.unwrap_err().code(), "op_mismatch");
    // また書かれたものは、送り直しでは消さない。新しい操作なら消える
    saying(&mut writer, "user", Some(&format!("また {}", KEYS[0])));
    let refused = writer.redact(plain(op, KEYS[0]));
    assert_eq!(refused.unwrap_err().code(), "op_mismatch");
    let left = format!("events WHERE text = 'また {}'", KEYS[0]);
    assert_eq!(place.count(&left), 1);
    writer.redact(plain(new_op(), KEYS[0])).unwrap().done();
    assert_eq!(holding(&place.root, KEYS[0]), [""; 0]);
}

/// 約束の3章：何も当たらなかった消去も、操作IDを覚える。後から書いた文章を、送り直しで消さない
#[test]
fn an_erasure_that_found_nothing_is_remembered() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let op = new_op();
    for _ in 0..2 {
        let done = writer.redact(plain(op, KEYS[0])).unwrap();
        assert!(matches!(done, Redacted::Nothing(_)), "{done:?}");
    }
    assert_eq!(place.count("requests"), 1);
    saying(&mut writer, "user", Some(KEYS[0]));
    let refused = writer.redact(plain(op, KEYS[0]));
    assert_eq!(refused.unwrap_err().code(), "op_mismatch");
    assert_eq!(
        place.count(&format!("events WHERE text = '{}'", KEYS[0])),
        1
    );
}

/// 控えから戻しても、済ませた消去を覚えている。送り直しで、後から書いた文章を消さない。消したことの変化も、
/// 続きに残す
#[test]
fn an_erasure_is_remembered_after_a_restore() {
    for how in ["読める", "壊れた", "印がない"] {
        let (place, mut writer) = both();
        let (op, empty_op) = (new_op(), new_op());
        writer.redact(plain(op, KEYS[0])).unwrap().done();
        writer
            .redact(plain(empty_op, "どこにもない文字列"))
            .unwrap();
        let kept = take(&mut writer);
        let before = writer.redact(plain(op, KEYS[0])).unwrap();
        let Redacted::Before(before) = before else {
            panic!()
        };
        drop(writer);
        match how {
            "壊れた" => break_file(&place.root.db()),
            "印がない" => fs::remove_file(place.root.backup().join("marks.jsonl")).unwrap(),
            _ => {}
        }
        let told = |op: Ulid| {
            let sql = format!(
                "SELECT ifnull(group_concat(seq || ':' || thread_id || ':' || first_turn), '')
                 FROM changes WHERE type = 'redacted' AND op_id = '{op}'"
            );
            one::<String>(&place, &sql)
        };
        // 印を書き始め直した後は、二度目からは、確かめを求められる
        for round in 0..if how == "印がない" { 1 } else { 2 } {
            let oldest = RestoreFrom::Here(backups(&place.root).unwrap()[0].id);
            let done = restored(&place, &oldest);
            let seq = done.position + 1;
            assert_eq!(told(op), format!("{seq}:{THREAD}:1"), "{how} {round}");
            assert_eq!(told(empty_op), "", "{how} {round}");

            let mut writer = place.open().unwrap();
            let Redacted::Before(again) = writer.redact(plain(op, KEYS[0])).unwrap() else {
                panic!("{how} {round}")
            };
            assert_eq!((&again.op, &again.items), (&before.op, &before.items));
            for (op, key) in [(op, KEYS[0]), (empty_op, "どこにもない文字列")] {
                let same = writer.redact(plain(op, key)).unwrap();
                assert!(!matches!(same, Redacted::Done(_)), "{how} {round}");
                saying(&mut writer, "user", Some(&format!("後で書いた {key}")));
                let refused = writer.redact(plain(op, key));
                assert_eq!(refused.unwrap_err().code(), "op_mismatch", "{how} {round}");
                let left = format!("events WHERE text = '後で書いた {key}'");
                assert_eq!(place.count(&left), 1);
                let next = Wish {
                    accept_unreachable: true,
                    ..plain(new_op(), key)
                };
                writer.redact(next).unwrap().done();
            }
            drop(writer);
        }
        if how == "印がない" {
            continue;
        }
        // 控えに入っている分は、重ねて知らせない
        let from = RestoreFrom::Here(kept.id.parse().unwrap());
        restored(&place, &from);
        assert_eq!(told(op).split(',').count(), 1, "{how}");
    }
}

/// 短い文字列は、今の会話などで当たる件数と、ちょうど同じ件数を渡したときだけ消す。控えの中の件数は含めない
#[test]
fn the_count_must_be_the_one_shown_now() {
    let place = talk();
    let mut writer = place.open().unwrap();
    save(&mut writer, "田中さんと田中さん").unwrap();
    take(&mut writer);
    let counted = |key: &str, shown| Wish { shown, ..wish(key) };
    let look = writer.redactor().look(&secrets(&["田中"])).unwrap();
    let sum: u64 = look.places.iter().map(|place| place.count).sum();
    assert_eq!((look.total, sum), (2, 2));
    assert_eq!(look.backups[0].1, 2);
    for shown in [None, Some(1), Some(3), Some(4)] {
        let refused = writer.redact(counted("田中", shown));
        assert!(
            matches!(refused, Err(RedactError::Many(2))),
            "{shown:?}: {refused:?}"
        );
    }
    // 長い文字列でも、渡せば確かめる
    let refused = writer.redact(counted("田中さんと", Some(2)));
    assert!(matches!(refused, Err(RedactError::Many(1))), "{refused:?}");

    // 用意した後に増えたら、消す直前にもう一度断る。途中の印も残さない
    let ready = writer
        .redactor()
        .prepare(counted("田中", Some(2)))
        .unwrap()
        .go();
    save(&mut writer, "田中さん").unwrap();
    let refused = writer.erase(ready).map(|_| ());
    assert!(matches!(refused, Err(RedactError::Many(3))), "{refused:?}");
    assert_eq!(place.count("events WHERE text LIKE '%田中%'"), 2);
    assert_eq!(pending_erasures(&place.root).unwrap(), []);

    // 消した後に止まっても、同じ件数のまま送り直せば終わる
    let op = new_op();
    let same = || Wish {
        op,
        ..counted("田中", Some(3))
    };
    cut(&mut writer, same(), "redact:compacted");
    drop(writer);
    let mut writer = place.open().unwrap();
    let done = writer.redact(same()).unwrap().done();
    assert!(!done.pending, "{done:?}");
    assert_eq!(holding(&place.root, "田中"), [""; 0]);
}

/// 今は開けないだけのファイルを、ないものとも、壊れたものとも見なさない
#[test]
fn a_file_in_use_is_not_passed_over() {
    // 大きな結果のファイルが、開けない
    let (place, mut writer) = both();
    let folder = place.root.results();
    let file = super::results::files(&place).pop().unwrap();
    let (file, aside) = (folder.join(file), place.root.path().join("aside"));
    fs::rename(&file, &aside).unwrap();
    fs::create_dir(&file).unwrap();
    let op = new_op();
    let done = writer.redact(plain(op, KEYS[0]));
    let told = match &done {
        Ok(Redacted::Done(done)) => done.pending && !done.unread.is_empty(),
        Ok(_) => false,
        Err(error) => error.code() == "unavailable",
    };
    assert!(told, "{done:?}");
    fs::remove_dir(&file).unwrap();
    fs::rename(&aside, &file).unwrap();
    let goes_on = Wish {
        continues: Some(op),
        ..plain(new_op(), KEYS[0])
    };
    let done = writer.redact(goes_on).unwrap().done();
    assert!(!done.pending, "{done:?}");
    assert_eq!(holding(&place.root, KEYS[0]), [""; 0]);

    // 控えを、ほかのプロセスが使っている。鍵が読むのを妨げないOSでは、そのまま消える
    let (place, mut writer) = both();
    let id = backups(&place.root).unwrap()[0].id;
    let body = place.root.backup().join(format!("{id}.sqlite3.gz"));
    let held = fs::File::options()
        .read(true)
        .write(true)
        .open(&body)
        .unwrap();
    held.lock().unwrap();
    let locked = fs::read(&body).is_err();
    let done = writer.redact(plain(op, KEYS[0]));
    if locked {
        assert_eq!(done.unwrap_err().code(), "unavailable");
        assert_eq!(
            place.count(&format!("events WHERE text LIKE '%{}%'", KEYS[0])),
            1
        );
    }
    drop(held);
    writer.redact(plain(op, KEYS[0])).unwrap();
    assert_eq!(holding(&place.root, KEYS[0]), [""; 0]);
}

/// 見つかった会話を、どのプロバイダにいつ最後に送ったかを示す。その側に残る分は、消えないため
#[test]
fn the_providers_that_got_the_talk_are_told() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let mut sql = String::new();
    for (n, provider) in ["claude", "codex", "claude"].iter().enumerate() {
        let turn = n + 2;
        sql += &format!(
            "INSERT INTO sessions (id, thread_id, provider, workspace_id, created_at)
                 SELECT '#s{n}', id, '{provider}', workspace_id, '@1' FROM threads;
             INSERT INTO turns (thread_id, number, state, created_at) VALUES ('{THREAD}', {turn}, 'waiting', '@1');
             INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
                 VALUES ('#i{n}', '{THREAD}', {turn}, 'user', 'x', '@1');
             UPDATE turns SET state = 'sent', sent_at = '@{turn}', session_id = '#s{n}', tokens = '[\"#t{n}\"]',
                 answer_order = {turn} WHERE number = {turn};
             UPDATE turns SET state = 'interrupted', why = 'stopped', ended_at = '@9' WHERE number = {turn};
             UPDATE sessions SET ended_at = '@9', end_reason = 'x' WHERE id = '#s{n}';"
        );
    }
    run(&mut writer, &sql);
    let look = |writer: &Writer| writer.redactor().look(&secrets(&[KEYS[0]])).unwrap().sent;
    assert_eq!(look(&writer), []);
    saying(&mut writer, "user", Some(KEYS[0]));
    let sent: Vec<_> = look(&writer)
        .into_iter()
        .map(|one| (one.provider, one.at))
        .collect();
    let at = |at: &str| crate::table_tests::fill(at);
    assert_eq!(
        sent,
        [("claude".into(), at("@4")), ("codex".into(), at("@3"))]
    );
    let done = writer.redact(plain(new_op(), KEYS[0])).unwrap().done();
    assert_eq!(done.sent.len(), 2);
}

/// 消した行の更新番号を進める。前に読んだ番号で、古い文を書き戻せないようにするため
#[test]
fn an_erased_row_gets_a_new_revision() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let key = KEYS[0];
    run(
        &mut writer,
        &format!(
            "UPDATE threads SET title = '{key}'; UPDATE profiles SET name = '{key}';
             UPDATE workspaces SET name = '{key}'"
        ),
    );
    let revs = || {
        ["threads", "profiles", "workspaces"]
            .map(|table| one::<i64>(&place, &format!("SELECT rev FROM {table}")))
    };
    let before = revs();
    writer.redact(wish(key)).unwrap().done();
    assert_eq!(revs(), before.map(|rev| rev + 1));
}

/// 濁点を分けた形など、Unicodeの別の書き方でも見つけて消す
#[test]
fn another_unicode_form_is_found() {
    // 「がぎぐ-é」の、まとめた形と、分けた形
    let forms = [
        "\u{304c}\u{304e}\u{3050}-\u{e9}",
        "\u{304b}\u{3099}\u{304d}\u{3099}\u{304f}\u{3099}-e\u{301}",
    ];
    for (given, written) in [(0, 1), (1, 0)] {
        let place = talk();
        let mut writer = place.open().unwrap();
        saying(
            &mut writer,
            "agent",
            Some(&format!("合言葉は {} です", forms[written])),
        );
        save(
            &mut writer,
            &format!("{}{}", "a行\n".repeat(5000), forms[written]),
        )
        .unwrap();
        take(&mut writer);
        let done = writer.redact(wish(forms[given])).unwrap().done();
        assert!(!done.pending && done.left.is_empty(), "{done:?}");
        assert_eq!(holding(&place.root, forms[written]), [""; 0]);
        let text = "SELECT text FROM events WHERE kind = 'agent'";
        assert_eq!(one::<String>(&place, text), "合言葉は ［消去］ です");
    }
}

/// 参照の種類や番号に見える形で書かれていても、残さない
#[test]
fn a_string_that_looks_like_a_kind_or_a_number_is_erased() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let key = "deadbeef77";
    let mut sql = String::new();
    for (n, reference) in [
        format!("{key}:memo"),
        format!("git:repo@{key}"),
        format!("wmh:doc/{key}#sec=1"),
        format!("https://{key}@host/r"),
    ]
    .iter()
    .enumerate()
    {
        sql += &format!(
            "INSERT INTO given_items (thread_id, turn, position, how, ref) VALUES ('{THREAD}', 1, {}, 'opened', '{reference}');",
            n + 1
        );
    }
    run(&mut writer, &sql);
    let done = writer.redact(wish(key)).unwrap().done();
    assert!(!done.pending && done.left.is_empty(), "{done:?}");
    assert!(!serde_json::to_string(&done).unwrap().contains(key));
    assert_eq!(holding(&place.root, key), [""; 0]);
    assert_eq!(place.count("given_items"), 4);
}
