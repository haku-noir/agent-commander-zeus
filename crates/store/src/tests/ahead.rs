//! 今のDBと、`backup/` の印と控えの、どれが先に進んでいるか（ACZ-42、ACZ-44）。古いDBのまま戻しかけたり、
//! 使い続けたりしても、控えの後に厳しくしたことと消したことを、忘れない。

use super::backup::take;
use super::redact::{cut, holding, saying, wish};
use super::restore::{
    ALLOW, NO_CODEX, Used, ai_of, back, break_db, done, fill, go, id, later, numbers_in, refused,
    set_ai, sound, story, strict, text, waiting,
};
use super::results::talk;
use super::*;
use crate::{BackupInfo, BackupReason, DataLack, RestoreFrom, Wish, backups, pending_erasures};

/// 今のDBの写し。後で、手で古いものに替えたことにする
struct Old(Vec<u8>);

impl Old {
    fn keep(place: &Place) -> Self {
        // 開いて閉じると、WALの中身が本体へ移る
        drop(place.open().unwrap());
        Self(fs::read(place.root.db()).unwrap())
    }

    fn put(&self, place: &Place) {
        fs::write(place.root.db(), &self.0).unwrap();
    }
}

fn marks(place: &Place) -> std::path::PathBuf {
    place.root.backup().join("marks.jsonl")
}

fn place_json(place: &Place) -> std::path::PathBuf {
    place.root.sky().join("place.json")
}

/// ファイルの初めを壊す
pub(super) fn break_file(path: &std::path::Path) {
    let mut bytes = fs::read(path).unwrap();
    bytes[..3000].iter_mut().for_each(|byte| *byte = !*byte);
    fs::write(path, bytes).unwrap();
}

/// 確かめを求められずに、控えから戻す
pub(super) fn restored(place: &Place, from: &RestoreFrom) -> Restored {
    restore(&place.root, SystemSource, from, None, false).unwrap()
}

/// 1。古いDBから戻しかけて、戻す前の控えを取った所で止まっても、その控えが、入っていない印を持つと言わない
#[test]
fn a_backup_made_before_a_restore_does_not_hide_later_marks() {
    let (place, info) = story();
    let old = Old::keep(&place);
    later(&place);
    let mut used = Used::default();
    used.note(&place);
    old.put(&place);
    drop(stopped(&place, "restore", "restore:kept"));
    let all = backups(&place.root).unwrap().into_iter();
    let mut all = all.map(|one| one.info.unwrap());
    let before = all.find(|one| one.reason == BackupReason::BeforeRestore);
    break_db(&place);
    let done = back(&place, &before.unwrap()).unwrap();
    assert!(!done.accepted_loss);
    strict(&place);
    sound(&place);
    used.check(&place, &numbers_in(&info, &place));
}

/// 9。古いDBのまま使い続けて、ふつうの控えを取っても、その控えに入っていない印を忘れない。戻しかけて止まった
/// 後でも同じ
#[test]
fn a_backup_of_an_older_database_does_not_hide_later_marks() {
    for (stop, broken) in [(false, false), (false, true), (true, false), (true, true)] {
        let (place, _) = story();
        let old = Old::keep(&place);
        later(&place);
        old.put(&place);
        if stop {
            drop(stopped(&place, "restore", "restore:kept"));
        }
        let mut writer = place.open().unwrap();
        // 印の付く変更をする
        set_ai(&mut writer, "d", NO_CODEX);
        go(
            &mut writer,
            "INSERT INTO settings VALUES ('after', '1', '@9')",
        );
        let info = take(&mut writer);
        drop(writer);
        if broken {
            break_db(&place);
        }
        let done = back(&place, &info).unwrap();
        assert!(!done.accepted_loss);
        strict(&place);
        assert_eq!(ai_of(&place, "d"), NO_CODEX);
        sound(&place);
    }
}

/// 7。印の途中が欠け、場所の印もないか、DBと同じだけ古くても、読める行がDBより先にあるか、読めない行で終わって
/// いれば、最新とは見なさない
#[test]
fn a_broken_record_still_shows_that_it_is_ahead() {
    // 後ろから数えた、欠ける行。終わりの行だけなら、書きかけと見分けられない
    for (broken, without) in [
        (&[3][..], true),
        (&[2], true),
        (&[3, 2, 1], true),
        (&[3], false),
        (&[2], false),
        (&[3, 2, 1], false),
        // 一行も読めない
        (&[], true),
    ] {
        let (place, info) = story();
        let old = Old::keep(&place);
        let old_place = fs::read(place_json(&place)).unwrap();
        let mut writer = place.open().unwrap();
        for thread in ["a", "b", "d"] {
            set_ai(&mut writer, thread, NO_CODEX);
        }
        drop(writer);
        old.put(&place);
        if without {
            fs::remove_file(place_json(&place)).unwrap();
        } else {
            fs::write(place_json(&place), old_place).unwrap();
        }
        let lines = fs::read_to_string(marks(&place)).unwrap();
        let mut lines: Vec<String> = lines.lines().map(str::to_owned).collect();
        for from_last in broken {
            let line = lines.iter_mut().rev().nth(from_last - 1).unwrap();
            assert!(line.contains("deny"));
            *line = line.replacen("deny", "dent", 1);
        }
        let left = match broken {
            [] => "読めない\n".repeat(lines.len()),
            _ => lines.join("\n") + "\n",
        };
        fs::write(marks(&place), left).unwrap();
        // 何度尋ねても同じ
        for _ in 0..2 {
            assert_eq!(refused(&place, &info).data, DataLack::Old);
        }
    }
}

/// 10。印を書き始め直した後に、DBと場所の印だけが失われた。DBの覚えている世代が印になければ、時計が戻っていて
/// も、DBの方が新しいとは見なさない
#[test]
fn a_record_of_another_generation_is_taken_as_ahead() {
    for clock in [1_000_000_000_000, 4_000_000_000_000] {
        let (place, info) = story();
        let old = Old::keep(&place);
        fs::remove_file(marks(&place)).unwrap();
        let mut writer = Writer::open(&place.root, Fixed([clock].into(), 1)).unwrap();
        for thread in ["a", "b"] {
            set_ai(&mut writer, thread, NO_CODEX);
        }
        drop(writer);
        old.put(&place);
        fs::remove_file(place_json(&place)).unwrap();
        assert_eq!(refused(&place, &info).data, DataLack::Old, "{clock}");
    }
}

/// 13。印の付かない変更だけの違いでも、手元の控えがDBより先に進んでいれば、DBは古い。控えにある行を、
/// 消したものと取り違えず、使った番号も使い回さない
#[test]
fn a_backup_ahead_of_the_database_shows_that_it_is_old() {
    let (place, _) = story();
    let old = Old::keep(&place);
    let mut writer = place.open().unwrap();
    go(
        &mut writer,
        &(waiting("d", 1)
            + &done("d", 1)
            + "INSERT INTO events (id, thread_id, turn, kind, at, text)
                   VALUES ('#ed', '#d', 1, 'agent', '@3', '後の発言')"),
    );
    let newer = take(&mut writer);
    go(&mut writer, &(waiting("d", 2) + &done("d", 2)));
    drop(writer);
    let mut used = Used::default();
    used.note(&place);
    old.put(&place);
    // 使い続けて、控えの位置を追い越しても、疑いは残る
    let mut writer = place.open().unwrap();
    go(
        &mut writer,
        &"INSERT INTO changes (type, thread_id, op_id, at) VALUES ('redacted', '#a', 'op', '@6');"
            .repeat(9),
    );
    drop(writer);
    back(&place, &newer).unwrap();
    let kept = "SELECT text FROM events WHERE id = '#ed'";
    assert_eq!(text(&place, kept), "後の発言");
    let mut inside = numbers_in(&story().1, &place);
    inside.insert(fill("#d"), 1);
    used.check(&place, &inside);
}

/// 13。印と場所の印を失った後に、DBが古いものに替わっても、控えの記録から気づく
#[test]
fn a_lost_record_does_not_hide_an_older_database() {
    let (place, info) = story();
    let old = Old::keep(&place);
    let mut writer = place.open().unwrap();
    set_ai(&mut writer, "b", NO_CODEX);
    take(&mut writer);
    drop(writer);
    fs::remove_file(marks(&place)).unwrap();
    fs::remove_file(place_json(&place)).unwrap();
    old.put(&place);
    assert_eq!(refused(&place, &info).data, DataLack::Old);
}

/// 8。印を失い、DBが古くても、そのDBに残っている厳しさは当てる。次に戻すときのために、印にも残す
#[test]
fn an_older_database_still_tells_what_it_knows() {
    let (place, info) = story();
    later(&place);
    let old = Old::keep(&place);
    let mut writer = place.open().unwrap();
    for _ in 0..2 {
        set_ai(&mut writer, "d", NO_CODEX);
        set_ai(&mut writer, "d", ALLOW);
    }
    drop(writer);
    old.put(&place);
    fs::remove_file(marks(&place)).unwrap();
    assert_eq!(refused(&place, &info).data, DataLack::Old);
    for _ in 0..2 {
        let done = restore(&place.root, SystemSource, &id(&info), None, true).unwrap();
        assert!(done.accepted_loss);
        strict(&place);
        sound(&place);
        break_db(&place);
    }
}

/// 2。戻って来た行の元が、その後に送れなくなっていたら、同じ元を指す行にも伝える。もう一度戻しても緩まない
#[test]
fn what_a_source_became_reaches_the_rows_that_come_back() {
    let (place, first) = story();
    let given = |thread: &str, ai: &str, at: &str| {
        format!(
            "INSERT INTO given_items (thread_id, turn, position, how, ref, source_ai, source_checked_at, enforced_ai)
                 VALUES ('#{thread}', 1, 3, 'opened', 'wmh:doc/9', '{ai}', '{at}', '{ai}');"
        )
    };
    let input = format!(
        "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, origin_ref, source_ai,
                 source_checked_at, enforced_ai, created_at)
             VALUES ('#iw', '#a', 3, 'wmh', '回答', 'wmh:doc/9', '{ALLOW}', '@6', '{ALLOW}', '@6');"
    );
    let mut writer = place.open().unwrap();
    go(&mut writer, &(given("a", ALLOW, "@6") + &input));
    let newer = take(&mut writer);
    drop(writer);
    back(&place, &first).unwrap();
    assert_eq!(place.count("given_items WHERE ref = 'wmh:doc/9'"), 0);
    go(&mut place.open().unwrap(), &given("b", NO_CODEX, "@20"));
    for _ in 0..3 {
        back(&place, &newer).unwrap();
        for sql in [
            "SELECT enforced_ai FROM given_items WHERE thread_id = '#a' AND position = 3",
            "SELECT enforced_ai FROM turn_inputs WHERE origin_ref = 'wmh:doc/9' AND withdrawn_at IS NULL",
        ] {
            assert_eq!(text(&place, sql), NO_CODEX);
        }
        break_db(&place);
    }
}

/// 3。同じ文章から二つの秘密を別々に消した。どの控えを行き来しても、どちらも戻らない
#[test]
fn a_text_erased_twice_never_comes_back() {
    const KEYS: [&str; 2] = ["hunter22-zz", "swordfish-77"];
    let place = talk();
    let mut writer = place.open().unwrap();
    saying(
        &mut writer,
        "agent",
        Some(&format!("鍵は {} と {} です", KEYS[0], KEYS[1])),
    );
    let mut all = vec![take(&mut writer)];
    for key in KEYS {
        writer.redact(wish(key)).unwrap();
        all.push(take(&mut writer));
    }
    drop(writer);
    for at in [0, 2, 1, 0, 1, 2, 0] {
        if at != 1 {
            break_db(&place);
        }
        back(&place, &all[at]).unwrap();
        for key in KEYS {
            assert_eq!(holding(&place.root, key), [""; 0], "{at}");
        }
        assert_eq!(
            text(&place, "SELECT text FROM events"),
            "鍵は ［消去］ と ［消去］ です"
        );
    }
}

/// 3。止まった消去を続けた。続きの分も、控えの中まで直してあるので、もう一度当てて、秘密のない所まで消さない
#[test]
fn what_was_erased_in_the_second_pass_is_not_erased_again() {
    const KEY: &str = "hunter22-zz";
    let place = talk();
    let mut writer = place.open().unwrap();
    let title = |writer: &mut Writer, title: &str| {
        go(writer, &format!("UPDATE threads SET title = '{title}'"));
    };
    title(&mut writer, "写真の整理");
    saying(&mut writer, "agent", Some(&format!("鍵は {KEY} です")));
    let info = take(&mut writer);
    let first = wish(KEY);
    let same = Wish {
        op: first.op,
        ..wish(KEY)
    };
    cut(&mut writer, first, "redact:committed");
    drop(writer);
    let mut writer = place.open().unwrap();
    title(&mut writer, &format!("写真の整理 {KEY}"));
    assert!(!writer.redact(same).unwrap().done().pending);
    drop(writer);
    break_db(&place);
    back(&place, &info).unwrap();
    assert_eq!(text(&place, "SELECT title FROM threads"), "写真の整理");
    assert_eq!(
        text(&place, "SELECT text FROM events"),
        "鍵は ［消去］ です"
    );
}

/// 13。印も上限も場所の印も失っていても、手元の控えのどれか一つの値が進んでいれば、DBは古い
#[test]
fn each_value_of_a_backup_can_show_that_the_database_is_old() {
    let change =
        "INSERT INTO changes (type, thread_id, op_id, at) VALUES ('redacted', '#a', 'op', '@6')";
    let turn = waiting("d", 1);
    for (what, sql) in [
        ("位置", change),
        ("件数", turn.as_str()),
        (
            "印",
            "UPDATE repositories SET push_policy = 'deny' WHERE id = 'r2'",
        ),
        ("世代", ""),
        (
            "同じ",
            "UPDATE threads SET title = '新しい題' WHERE id = '#a'",
        ),
    ] {
        let (place, info) = story();
        let old = Old::keep(&place);
        if what == "世代" {
            back(&place, &info).unwrap();
        }
        let mut writer = place.open().unwrap();
        if !sql.is_empty() {
            go(&mut writer, sql);
        }
        take(&mut writer);
        drop(writer);
        old.put(&place);
        for file in [
            marks(&place),
            place_json(&place),
            place.root.backup().join("numbers.json"),
        ] {
            fs::remove_file(file).unwrap();
        }
        match back(&place, &info) {
            Err(StoreError::LossNotAccepted(unsure)) => {
                assert_eq!(
                    (unsure.data, what != "同じ"),
                    (DataLack::Old, true),
                    "{what}"
                );
            }
            // 印の要らない、題だけの違いは、控えからは分からない
            done => assert!(done.is_ok() && what == "同じ", "{what}: {done:?}"),
        }
    }
}

/// 8。古いDBにないブラウザのうち、そのDBより後に足したものは、外したことにしない
#[test]
fn a_browser_added_after_the_older_database_is_kept() {
    let (place, _) = story();
    let old = Old::keep(&place);
    let mut writer = place.open().unwrap();
    let new = Ids::new(SystemSource).next().unwrap();
    go(
        &mut writer,
        &format!("INSERT INTO browsers VALUES ('{new}', '新しい', randomblob(32), '@9', '@9')"),
    );
    set_ai(&mut writer, "d", NO_CODEX);
    let info = take(&mut writer);
    drop(writer);
    old.put(&place);
    fs::remove_file(marks(&place)).unwrap();
    restore(&place.root, SystemSource, &id(&info), None, true).unwrap();
    assert_eq!(place.count("browsers"), 3);
}

/// 3。使えなかった控えが直った後に、同じ操作IDで、どこにもない文字列を送った。その控えに、前の分も済んだとは
/// 言わず、前の文字列で続けるまで、途中の印も外さない
#[test]
fn a_repaired_backup_is_not_said_to_be_done_by_another_string() {
    const KEY: &str = "hunter22-zz";
    let place = talk();
    let mut writer = place.open().unwrap();
    saying(&mut writer, "agent", Some(&format!("鍵は {KEY} です")));
    let info = take(&mut writer);
    let (record, aside) = (
        place.root.backup().join(format!("{}.json", info.id)),
        place.root.sky().join("aside"),
    );
    let op = Ids::new(SystemSource).next().unwrap();
    let of = |op, key: &str| Wish {
        op,
        reason: None,
        accept_unreachable: true,
        ..wish(key)
    };
    fs::rename(&record, &aside).unwrap();
    assert!(writer.redact(of(op, KEY)).unwrap().done().pending);
    fs::rename(&aside, &record).unwrap();
    let done = writer.redact(of(op, "どこにもない文字列")).unwrap().done();
    assert!(done.unsure && done.pending, "{done:?}");
    drop(writer);
    assert_eq!(pending_erasures(&place.root).unwrap().len(), 1);
    break_db(&place);
    back(&place, &info).unwrap();
    let left = format!("events WHERE text LIKE '%{KEY}%'");
    assert_eq!(place.count(&left), 0);

    let mut writer = place.open().unwrap();
    let goes_on = Wish {
        continues: Some(op),
        ..of(Ids::new(SystemSource).next().unwrap(), KEY)
    };
    let done = writer.redact(goes_on).unwrap().done();
    // 壊れて移したDBだけが残る
    assert!(
        done.unusable.is_empty() && done.broken.len() == 1,
        "{done:?}"
    );
    let left = holding(&place.root, KEY);
    assert!(
        left.iter().all(|name| name.starts_with("broken-")),
        "{left:?}"
    );
}

/// 5、ACZ-56。返事が届かずに送り直しても、もう一度は戻さない。間に別の戻す操作が入っても同じ
#[test]
fn a_restore_sent_again_is_done_once() {
    let (place, info) = story();
    let from = id(&info);
    let run = |op: &str, from: &RestoreFrom, by: Option<&str>| {
        let wish = Restoring {
            op: op.parse().unwrap(),
            from,
            by,
            accept_loss: false,
        };
        crate::restore(&place.root, SystemSource, &wish)
    };
    let first = |done: Result<RestoreDone, StoreError>| match done.unwrap() {
        RestoreDone::First(done) => *done,
        again => panic!("{again:?}"),
    };
    let [one, two, three] = [1, 2, 3].map(|n| format!("01JZZZZZZZ000000000000000{n}"));

    let done = first(run(&one, &from, None));
    // 間に、仕事と、別の戻す操作が入る
    set_ai(&mut place.open().unwrap(), "d", NO_CODEX);
    let other = first(run(&two, &from, None));
    let mut writer = place.open().unwrap();
    go(
        &mut writer,
        "INSERT INTO settings VALUES ('after', '1', '@9')",
    );
    drop(writer);
    for (op, done) in [(&one, &done), (&two, &other), (&one, &done)] {
        let RestoreDone::Again(before) = run(op, &from, None).unwrap() else {
            panic!("もう一度戻した")
        };
        assert_eq!(
            (before.generation, before.position, before.backup),
            (done.generation.clone(), done.position, info.id.clone())
        );
    }
    let now = text(&place, "SELECT generation FROM meta");
    assert_eq!((now, place.count("settings")), (other.generation, 2));
    // 内容が違えば断る。ほかの操作に使った番号も断る
    let actor = Some("wmh:actor/1");
    assert_eq!(code(run(&one, &from, actor)), "op_mismatch");
    let used = "01JZZZZZZZ0000000000000009";
    assert_eq!(code(run(used, &from, None)), "op_mismatch");

    // 戻し終えた所で止まり、一度開いた後に、DBが壊れて別の戻す操作をしても、覚えている
    let four = "01JZZZZZZZ0000000000000004";
    crate::stop::cut_at(Some("restore:done"));
    let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(four, &from, None)));
    crate::stop::cut_at(None);
    assert!(cut.is_err());
    drop(place.open().unwrap());
    break_db(&place);
    first(run("01JZZZZZZZ0000000000000005", &from, None));
    assert!(matches!(run(four, &from, None), Ok(RestoreDone::Again(_))));

    // 断られたものは残らない。直せば、同じ番号で行える
    let missing = RestoreFrom::Here(used.parse().unwrap());
    assert_eq!(code(run(&three, &missing, None)), "not_found");
    first(run(&three, &from, None));
}

/// 5。どの段で止まっても、終わっていれば二度目は行わず、終わっていなければ、送り直しで戻す
#[test]
fn a_restore_cut_off_is_finished_by_sending_it_again() {
    for (point, broken, finished) in [
        ("restore:kept", false, false),
        ("restore:noted", false, false),
        ("restore:copying", false, false),
        ("restore:done", false, true),
        ("restore:moved", true, false),
        ("restore:cleared", true, false),
        ("restore:done", true, true),
    ] {
        for opened in [false, true] {
            let (place, info) = story();
            later(&place);
            if broken {
                break_db(&place);
            }
            let from = id(&info);
            let wish = Restoring {
                op: OP.parse().unwrap(),
                from: &from,
                by: None,
                accept_loss: false,
            };
            let run = || crate::restore(&place.root, SystemSource, &wish);
            crate::stop::cut_at(Some(point));
            let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
            crate::stop::cut_at(None);
            assert!(cut.is_err(), "{point} に着かない");
            if opened && let Ok(writer) = place.open() {
                drop(writer);
            }
            let again = run().unwrap();
            let was = matches!(again, RestoreDone::Again(_));
            assert_eq!(was, finished, "{point} {broken} {opened}");
            strict(&place);
            assert!(matches!(run().unwrap(), RestoreDone::Again(_)), "{point}");
        }
    }
}

/// 6。移した後に止まり、次の戻す操作が断られても、空のDBは作れない
#[test]
fn a_refused_restore_does_not_hide_an_unfinished_one() {
    for point in ["restore:moved", "restore:cleared"] {
        let (place, info) = story();
        later(&place);
        break_db(&place);
        drop(stopped(&place, "restore", point));
        assert!(!place.root.db().exists());
        let missing = RestoreFrom::Here(OP.parse().unwrap());
        let gone = restore(&place.root, SystemSource, &missing, None, true);
        assert_eq!(code(gone), "not_found");
        let lines = fs::read(marks(&place)).unwrap();
        fs::remove_file(marks(&place)).unwrap();
        refused(&place, &info);
        for _ in 0..2 {
            let made = Writer::create(&place.root, SystemSource);
            assert!(matches!(made, Err(StoreError::Damaged)), "{point}");
            assert!(matches!(place.open(), Err(StoreError::Damaged)), "{point}");
        }
        fs::write(marks(&place), lines).unwrap();
        assert!(!back(&place, &info).unwrap().accepted_loss);
        strict(&place);
    }
}

/// 11。読めないだけのファイルを、ないものとも、壊れたものとも見なさない。何も変えずに断る
#[test]
fn a_file_that_cannot_be_read_now_is_not_taken_as_lost() {
    for name in [
        "backup/marks.jsonl",
        "backup/numbers.json",
        "place.json",
        "acz.sqlite3",
    ] {
        let (place, info): (Place, BackupInfo) = story();
        later(&place);
        // フォルダは、どのOSでも、ファイルとして読めない
        let (file, aside) = (place.root.sky().join(name), place.root.sky().join("aside"));
        fs::rename(&file, &aside).unwrap();
        fs::create_dir(&file).unwrap();
        for accept in [false, true] {
            let refused = restore(&place.root, SystemSource, &id(&info), None, accept);
            assert_eq!(code(refused), "unavailable", "{name}");
            assert_eq!(code(place.open()), "unavailable", "{name}");
        }
        assert!(file.is_dir(), "{name}");
        fs::remove_dir(&file).unwrap();
        fs::rename(&aside, &file).unwrap();
        assert!(!back(&place, &info).unwrap().accepted_loss, "{name}");
        strict(&place);
    }
}
