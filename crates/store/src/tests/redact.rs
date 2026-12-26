//! 秘密を消す（ACZ-46）。

use std::path::{Path, PathBuf};

use super::backup::take;
use super::results::{THREAD, files, save, talk};
use super::*;
use crate::table_tests::{erasing, fill};
use crate::{
    Backups, Effect, Erased, Guard, RedactError, Redacted, RestoreFrom, Secrets, Wish, backups,
    pending_erasures, redact,
};

/// 引用符、逆斜線、日本語が入り、JSONの中では別の書き方になる
pub(super) const SECRET: &str = "sk-\"秘密\\9f";
impl crate::Ready {
    #[track_caller]
    pub(super) fn go(self) -> crate::Prepared {
        match self {
            Self::Go(prepared) => *prepared,
            _ => panic!("消すものがあるはず"),
        }
    }
}

impl Redacted {
    #[track_caller]
    pub(super) fn done(self) -> Erased {
        match self {
            Self::Done(done) => *done,
            other => panic!("消すはず: {other:?}"),
        }
    }
}

const PERSON: &str = "wmh:actor/1";

pub(super) fn secrets(all: &[&str]) -> Secrets {
    Secrets::new(all.iter().map(|one| (*one).to_owned())).unwrap()
}

pub(super) fn wish(secret: &str) -> Wish {
    Wish {
        op: Ids::new(SystemSource).next().unwrap(),
        secrets: secrets(&[secret]),
        reason: Some(format!("{secret} を貼り付けた")),
        by: Some(PERSON.into()),
        continues: None,
        accept_unreachable: false,
        shown: None,
        attachments: vec![],
    }
}

/// 途中の印があれば、その続きとして消す
pub(super) fn again(root: &DataRoot, accept: bool) {
    let before = pending_erasures(root).unwrap().pop();
    let mut writer = Writer::open(root, SystemSource).unwrap();
    let wish = Wish {
        continues: before.map(|one| one.op.unwrap().parse().unwrap()),
        accept_unreachable: accept,
        ..wish(SECRET)
    };
    writer.redact(wish).unwrap();
}

/// 部品を通さずに、`sky/` の全ファイルを見る。圧縮したものは広げる
pub(super) fn holding(root: &DataRoot, secret: &str) -> Vec<String> {
    let quoted = |text: &str| {
        let text = Value::from(text).to_string();
        text[1..text.len() - 1].to_owned()
    };
    let forms = [secret.to_owned(), quoted(secret), quoted(&quoted(secret))];
    let (mut found, mut folders) = (vec![], vec![root.sky()]);
    while let Some(folder) = folders.pop() {
        for file in fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            // 開いている間は、Windowsでは読めない。どちらも、文章は入らない
            let Ok(mut bytes) = fs::read(&path) else {
                assert!(
                    path.ends_with("lock") || path.ends_with("acz.sqlite3-shm"),
                    "{path:?}"
                );
                continue;
            };
            if path.extension().is_some_and(|kind| kind == "gz") {
                let mut plain = vec![];
                let mut read = flate2::read::GzDecoder::new(&bytes[..]);
                read.read_to_end(&mut plain).unwrap();
                bytes = plain;
            }
            let has = |form: &String| memchr::memmem::find(&bytes, form.as_bytes()).is_some();
            if forms.iter().any(has) {
                let name = path.strip_prefix(root.sky()).unwrap();
                found.push(name.to_str().unwrap().replace('\\', "/"));
            }
        }
    }
    found.sort();
    found
}

#[track_caller]
pub(super) fn clean(done: &Erased, root: &DataRoot) {
    assert_eq!(done.left, [], "{done:?}");
    assert!(
        done.searched.raw_checked && !done.pending && done.unread.is_empty(),
        "{done:?}"
    );
    assert_eq!(holding(root, SECRET), [""; 0]);
    assert_eq!(pending_erasures(root).unwrap(), []);
    // 返すものに、文字列を入れない
    assert!(!format!("{done:?}").contains("秘密"), "{done:?}");
    let shown = serde_json::to_string(done).unwrap();
    assert!(!shown.contains("秘密") && !shown.contains("9f"), "{shown}");
}

/// どの控えも、いつも使える
#[track_caller]
pub(super) fn usable(root: &DataRoot, writer: &Backups) {
    for one in backups(root).unwrap() {
        assert_eq!(writer.verify(one.id).unwrap(), 0, "{}", one.id);
    }
}

/// すべての列に秘密のある、今のDBと控え
fn full() -> (Place, Writer) {
    let place = empty();
    fs::create_dir_all(place.root.sky()).unwrap();
    erasing::full_of(SECRET, &place.root.db());
    let mut writer = place.open().unwrap();
    take(&mut writer);
    (place, writer)
}

/// 秘密の入り得るどの列からも、控えからも、WALからも消える
#[test]
fn every_column_is_erased_from_every_file() {
    let (place, mut writer) = full();
    let before = holding(&place.root, SECRET);
    assert!(
        before.iter().any(|name| name == "acz.sqlite3"),
        "{before:?}"
    );
    assert!(
        before.iter().any(|name| name.ends_with("sqlite3.gz")),
        "{before:?}"
    );

    let look = writer.redactor().look(&secrets(&[SECRET])).unwrap();
    for (table, column, _) in erasing::ERASABLE {
        let place = look.places.iter().find(|place| {
            let same = place.column == *column
                || (*table == "events"
                    && column.starts_with("result_")
                    && place.column == "result");
            place.table == *table && same
        });
        // 送らない場所の照合キーは、大文字と小文字をそろえた形でも探す
        assert!(
            place.is_some_and(|place| place.count > 0),
            "{table}.{column}"
        );
    }
    assert_eq!((look.backups.len(), look.fixed.len()), (1, 0), "{look:?}");
    assert!(!format!("{look:?}").contains("秘密"));
    assert_eq!(holding(&place.root, SECRET), before, "探すだけでは変えない");

    let done = writer.redact(wish(SECRET)).unwrap().done();
    clean(&done, &place.root);
    assert_eq!((done.backups, done.places.len()), (1, look.places.len()));
    // 全文が初めからない結果が、一つある
    let backup = backups(&place.root).unwrap()[0].id;
    assert_eq!(writer.backups().verify(backup).unwrap(), 1);
    let sql = "SELECT count(*) FROM requests WHERE digest IS NOT NULL AND operation <> 'redact'";
    assert_eq!(one::<i64>(&place, sql), 0);
    let reason = "SELECT reason FROM erasures WHERE op_id = (SELECT max(op_id) FROM erasures)";
    assert_eq!(one::<String>(&place, reason), "［消去］ を貼り付けた");
    // もう一度探しても、ない
    assert_eq!(
        writer.redactor().look(&secrets(&[SECRET])).unwrap().total,
        0
    );
    let again = writer.redact(wish(SECRET)).unwrap();
    assert!(matches!(again, Redacted::Nothing(how) if how.raw_checked && !how.trimmed));
}

pub(super) fn one<T: rusqlite::types::FromSql>(place: &Place, sql: &str) -> T {
    place
        .direct()
        .query_row(&fill(sql), [], |row| row.get(0))
        .unwrap()
}

/// 一つの列を消し忘れると、確かめで見つかり、終わったことにしない
#[test]
fn a_forgotten_column_is_told() {
    let columns = erasing::ERASABLE
        .iter()
        .map(|(table, column, _)| (*table, *column));
    let columns = columns.filter(|(table, column)| {
        // まとめて消すもの。全文の列と、照合キーと組の列
        *table != "path_rules" && *table != "turn_files" && !column.starts_with("result_")
    });
    let columns: Vec<_> = columns.collect();
    std::thread::scope(|scope| {
        for part in columns.chunks(columns.len().div_ceil(6)) {
            scope.spawn(move || {
                for (table, column) in part {
                    let (place, mut writer) = full();
                    redact::skip(Some((table, column)));
                    let done = writer.redact(wish(SECRET)).unwrap().done();
                    redact::skip(None);
                    let name = format!("{table}.{column}:");
                    let told = done.left.iter().any(|left| left.place.starts_with(&name));
                    let again = done.left.iter().any(|left| left.again);
                    assert!(told && !again && done.pending, "{name} {:?}", done.left);
                    assert_eq!(pending_erasures(&place.root).unwrap().len(), 1);
                }
            });
        }
    });
}

/// 切れ目にまたがる秘密のある、大きな結果。先頭の4 KBの境目に掛かる
pub(super) fn large(secret: &str) -> String {
    let half = secret.floor_char_boundary(secret.len() / 2);
    let head = "x".repeat(4096 - half);
    let body = "写真の日付\n".repeat(2000);
    let tail = "y".repeat(4096 - half);
    format!("{head}{secret}{body}{secret}{tail}")
}

/// 会話、控え二つ、外に置いた結果のあるデータ
pub(super) fn story() -> Place {
    let place = talk();
    let mut writer = place.open().unwrap();
    save(&mut writer, &format!("前 {SECRET} 後")).unwrap();
    save(&mut writer, &large(SECRET)).unwrap();
    save(&mut writer, &large("きれいな結果")).unwrap();
    take(&mut writer);
    let title = Value::from(SECRET).to_string();
    let sql = format!("UPDATE threads SET title = json_extract('{title}', '$')");
    writer
        .change(|tx| Ok::<_, StoreError>(tx.conn().execute_batch(&sql)?))
        .unwrap();
    take(&mut writer);
    // 今のDBでは、もう題を変えてある。控えだけに残る
    writer
        .change(|tx| {
            let sql = "UPDATE threads SET title = '新しい題'";
            Ok::<_, StoreError>(tx.conn().execute_batch(sql)?)
        })
        .unwrap();
    place
}

/// 本文と `results/` と、先頭と末尾の切れ目にまたがっていても消え、古いファイルも残らない
#[test]
fn a_large_result_is_placed_again_without_it() {
    let place = story();
    let mut writer = place.open().unwrap();
    assert_eq!(files(&place).len(), 2);
    let look = writer.redactor().look(&secrets(&[SECRET])).unwrap();
    let counts: Vec<_> = look
        .places
        .iter()
        .map(|p| (p.column.as_str(), p.count))
        .collect();
    assert_eq!(counts, [("text", 1), ("result", 2)]);
    let wanted = format!("acz:thread/{THREAD}#turn=1");
    assert!(
        look.places
            .iter()
            .all(|place| place.reference.as_ref() == Some(&wanted))
    );
    let done = writer.redact(wish(SECRET)).unwrap().done();
    clean(&done, &place.root);
    assert_eq!((files(&place).len(), done.backups), (2, 2));

    let ids = "SELECT group_concat(id, ' ') FROM events WHERE result_digest IS NOT NULL";
    for id in one::<String>(&place, ids).split(' ') {
        let text = writer.full_result(id.parse().unwrap()).unwrap().unwrap();
        let ends =
            format!("SELECT result_head || '|' || result_tail FROM events WHERE id = '{id}'");
        let ends: String = one(&place, &ends);
        let (head, tail) = ends.split_once('|').unwrap();
        assert!(text.starts_with(head) && text.ends_with(tail) && !text.contains("sk-"));
        assert!(!head.contains("sk-") && !tail.contains("9f"));
    }
    usable(&place.root, &writer.backups());
}

/// ACZ-46：どの段で落ちても、間に何が起きても、もう一度行えば終わる
#[test]
fn a_kill_at_any_step_is_finished_by_doing_it_again() {
    let between = ["nothing", "talk", "backup", "restore"];
    let all: Vec<_> = POINTS
        .iter()
        .flat_map(|point| between.iter().map(move |what| (*point, *what)))
        .collect();
    std::thread::scope(|scope| {
        for part in all.chunks(all.len().div_ceil(8)) {
            scope.spawn(|| part.iter().for_each(|(point, what)| cut_off(point, what)));
        }
    });
}

/// ACZ-46：続きが、また落ちても、もう一度行えば終わる。`first` と `second` で落とす
fn cut_off_twice(place: &Place, first: &str, second: &str) {
    let name = format!("{first} {second}");
    drop(stopped(place, "redact", first));
    drop(stopped(place, "redact", second));
    let writer = place.open().unwrap();
    usable(&place.root, &writer.backups());
    drop(writer);
    let stored = ["redact:committed", "redact:stored"];
    if stored.contains(&second) {
        // DBに確定してあれば、開いたときに詰め直しまで終わる
        let marker = fs::read_to_string(place.root.erasing()).unwrap();
        assert!(
            marker.contains(r#""stage":"compacted""#),
            "{name}: {marker}"
        );
    }
    again(&place.root, false);
    assert_eq!(holding(&place.root, SECRET), [""; 0], "{name}");
    assert_eq!(pending_erasures(&place.root).unwrap(), [], "{name}");
}

const POINTS: [&str; 14] = [
    "redact:noted",
    "redact:placed",
    "redact:changed",
    "commit:appended",
    "redact:committed",
    "redact:stored",
    "redact:compacted",
    "rewrite:changed",
    "rewrite:ready",
    "rewrite:body",
    "redact:backup",
    "redact:discarded",
    "redact:checked",
    "redact:finished",
];

/// 続きも、同じ所で落ちる。控えのある場合
#[test]
fn a_kill_at_the_same_step_twice_is_finished() {
    std::thread::scope(|scope| {
        for points in POINTS.chunks(2) {
            scope.spawn(move || {
                for point in points {
                    cut_off_twice(&story(), point, point);
                }
            });
        }
    });
}

/// 控えがなく、文字列がDBだけにある場合。確定の前に落ち、続きが確定のすぐ後に落ちると、もうどこにもない
#[test]
fn a_kill_after_a_kill_is_finished_without_a_backup() {
    let firsts = [
        "redact:noted",
        "redact:placed",
        "redact:changed",
        "redact:committed",
    ];
    let seconds = [
        "redact:noted",
        "redact:changed",
        "redact:committed",
        "redact:stored",
        "redact:compacted",
        "redact:checked",
    ];
    std::thread::scope(|scope| {
        for first in firsts {
            scope.spawn(move || {
                for second in seconds {
                    let place = talk();
                    save(&mut place.open().unwrap(), &format!("a {SECRET}")).unwrap();
                    cut_off_twice(&place, first, second);
                }
            });
        }
    });
}

/// 前の版で取った控えからも消せる。今の版で足した列が、控えにはない
#[test]
fn a_backup_of_a_former_form_is_erased_too() {
    use crate::db::use_forms;

    const COLUMN: &str = "    model         TEXT,\n    input_tokens";
    let old = FORMS[0].replace(COLUMN, "    input_tokens");
    assert_ne!(old, FORMS[0]);
    let old: &'static str = old.leak();
    let both: &'static [&'static str] =
        vec![old, "ALTER TABLE usage_records ADD COLUMN model TEXT"].leak();
    use_forms(Some(&both[..1]));
    let place = talk();
    let mut writer = place.open().unwrap();
    save(&mut writer, &format!("a {SECRET}")).unwrap();
    save(&mut writer, &large(SECRET)).unwrap();
    take(&mut writer);
    drop(writer);

    use_forms(Some(both));
    let mut writer = place.open().unwrap();
    assert_eq!(
        backups(&place.root).unwrap().len(),
        2,
        "形を変える前の控えも取る"
    );
    let done = writer.redact(wish(SECRET)).unwrap().done();
    clean(&done, &place.root);
    assert_eq!(done.backups, 2);
    usable(&place.root, &writer.backups());
    drop(writer);
    let from = RestoreFrom::Here(backups(&place.root).unwrap()[0].id);
    restore(&place.root, SystemSource, &from, None, false).unwrap();
    assert_eq!(holding(&place.root, SECRET), [""; 0]);
    use_forms(None);
}

/// 発言を一つ足す
pub(super) fn saying(writer: &mut Writer, kind: &str, text: Option<&str>) {
    writer
        .change(|tx| {
            let (id, at) = (tx.new_id()?.to_string(), tx.now());
            let sql = "INSERT INTO events (id, thread_id, turn, kind, at, text) VALUES (?1, ?2, 1, ?3, ?4, ?5)";
            tx.conn().execute(sql, (id, THREAD, kind, at, text))?;
            Ok::<_, StoreError>(())
        })
        .unwrap();
}

/// 渡し方と、書かれ方が少し違っても見つける。残っているのに「どこにもない」と答えない
#[test]
fn nothing_is_said_only_when_nothing_is_left() {
    const KEY: &str = "-----BEGIN TEST-----\nAAAABBBB\nCCCCDDDD\n-----END TEST-----";
    let title = |writer: &mut Writer, title: &str| {
        let sql = format!("UPDATE threads SET title = '{title}'");
        writer
            .change(|tx| Ok::<_, StoreError>(tx.conn().execute_batch(&sql)?))
            .unwrap();
    };
    type Put<'a> = &'a dyn Fn(&Place, &mut Writer);
    let cases: [(&str, &str, &str, Put<'_>); 8] = [
        (
            "終わりに改行の付いた文字列",
            "hunter-22\r\n",
            "hunter-22",
            &|_, w| {
                saying(w, "agent", Some("鍵は hunter-22 です"));
            },
        ),
        (
            "保存はCRLF、渡したのはLF",
            KEY,
            "CCCCDDDD",
            &|_, w| {
                saying(w, "agent", Some(&KEY.replace('\n', "\r\n")));
            },
        ),
        (
            "保存はLF、渡したのはCRLF",
            "a-1\r\nCCCCDDDD",
            "CCCCDDDD",
            &|_, w| {
                saying(w, "agent", Some("a-1\nCCCCDDDD"));
            },
        ),
        ("JSONの中のCRLF", KEY, "CCCCDDDD", &|_, w| {
            save(w, &json!({ "key": KEY.replace('\n', "\r\n") }).to_string()).unwrap();
        }),
        (
            "自分で書き換えた題",
            "hunter-22",
            "hunter-22",
            &|_, w| {
                title(w, "hunter-22");
                title(w, "別の題");
            },
        ),
        (
            "文のない記録が間に入る",
            "hunter-22",
            "-22",
            &|_, w| {
                saying(w, "agent", Some("鍵は hunter"));
                saying(w, "usage", None);
                saying(w, "agent", Some("-22 です"));
            },
        ),
        (
            "別の種類の発言が間に入る",
            "hunter-22",
            "-22",
            &|_, w| {
                saying(w, "agent", Some("鍵は hunter"));
                saying(w, "reasoning", Some("考え中"));
                saying(w, "agent", Some("-22 です"));
            },
        ),
        ("scratchだけにある", "hunter-22", "", &|place, _| {
            let folder = place.root.sky().join("scratch").join(THREAD);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("x.txt"), "a hunter-22").unwrap();
        }),
    ];
    for (name, given, left, put) in cases {
        let place = talk();
        let mut writer = place.open().unwrap();
        put(&place, &mut writer);
        let done = match writer.redact(wish(given)).unwrap() {
            Redacted::Done(done) => done,
            Redacted::Nothing(_) if name == "自分で書き換えた題" => {
                // 残っていたWALを空にしたので、もうない
                assert_eq!(holding(&place.root, left), [""; 0], "{name}");
                continue;
            }
            other => panic!("{name}: {other:?}"),
        };
        assert_eq!(done.searched.trimmed, given.ends_with('\n'), "{name}");
        if left.is_empty() {
            let shown: Vec<_> = done.left.iter().map(|left| left.place.clone()).collect();
            assert_eq!(shown, [format!("scratch/{THREAD}/x.txt")], "{name}");
            assert!(done.pending, "{name}");
        } else {
            assert_eq!(holding(&place.root, left), [""; 0], "{name}");
            assert!(!done.pending && done.left.is_empty(), "{name}: {done:?}");
        }
    }
}

/// `point` まで行って、そこで打ち切る
pub(super) fn cut(writer: &mut Writer, wish: Wish, point: &'static str) {
    crate::stop::cut_at(Some(point));
    let run = std::panic::AssertUnwindSafe(|| writer.redact(wish));
    let stopped = std::panic::catch_unwind(run);
    crate::stop::cut_at(None);
    assert!(stopped.is_err(), "{point} に着かない");
}

/// 控えに残っているのに、途中の印がないだけで、前に消し終えたと答えない
#[test]
fn an_unfinished_operation_is_not_told_as_finished() {
    for (how, point) in [
        ("外した", "redact:compacted"),
        ("壊れた", "redact:compacted"),
        ("外した", "redact:committed"),
        ("外した", "redact:checked"),
    ] {
        let place = story();
        let mut writer = place.open().unwrap();
        let first = wish(SECRET);
        let op = first.op;
        cut(&mut writer, first, point);
        drop(writer);
        let mut writer = place.open().unwrap();
        if how == "外した" {
            writer.dismiss_erasure(Some(op)).unwrap();
        } else {
            fs::write(place.root.erasing(), "{").unwrap();
        }
        let same = || Wish { op, ..wish(SECRET) };
        // どこかに残っていれば、同じ文字列か確かめられないので、新しい操作で消す
        if point != "redact:checked" {
            let refused = writer.redact(same());
            assert!(
                matches!(refused, Err(RedactError::SentAgain { ended: false })),
                "{how}"
            );
            writer.redact(wish(SECRET)).unwrap().done();
        }
        let done = writer.redact(same()).unwrap().done();
        assert!(
            done.before.is_some() && done.left.is_empty(),
            "{how} {point}: {done:?}"
        );
        assert_eq!(holding(&place.root, SECRET), [""; 0], "{how} {point}");
        let again = writer.redact(same()).unwrap();
        assert!(
            matches!(again, Redacted::Before(_)),
            "{how} {point}: {again:?}"
        );
    }
}

/// ACZ-56：消し終えた操作を送り直したら、前に消したことを返す。「なかった」とも、もう一度消したとも答えない
#[test]
fn a_finished_operation_sent_again_is_told_as_finished() {
    let place = story();
    let mut writer = place.open().unwrap();
    let first = wish(SECRET);
    let op = first.op;
    clean(&writer.redact(first).unwrap().done(), &place.root);
    let same = |secret| Wish { op, ..wish(secret) };
    let again = writer.redact(same(SECRET)).unwrap();
    let Redacted::Before(past) = &again else {
        panic!("前に消したと答えるはず: {again:?}")
    };
    assert_eq!(past.op, op.to_string());
    assert_eq!((past.items.len(), past.places.len()), (1, 4), "{past:?}");
    assert_eq!(one::<i64>(&place, "SELECT count(*) FROM erasures"), 1);
    // 理由の違う操作と、別の種類の操作の番号は、断る
    let mut other = same(SECRET);
    other.reason = None;
    assert_eq!(writer.redact(other).unwrap_err().code(), "op_mismatch");
    // その後に書かれていても、送り直しでは変えない
    save(&mut writer, &format!("また {SECRET}")).unwrap();
    assert_eq!(
        writer.redact(same(SECRET)).unwrap_err().code(),
        "op_mismatch"
    );
    writer.redact(wish(SECRET)).unwrap().done();
    // 後の消去で、照合値がなくなっても、同じに答える
    assert_eq!(writer.redact(same(SECRET)).unwrap(), again);
}

/// 担当のない人の消去は、担当を名乗った送り直しと取り違えない。控えから戻しても、担当は空のまま
#[test]
fn an_erasure_without_an_actor_is_not_taken_for_a_named_one() {
    let place = story();
    let mut writer = place.open().unwrap();
    take(&mut writer);
    let nobody = |op| Wish {
        op,
        by: None,
        ..wish(SECRET)
    };
    let op = wish(SECRET).op;
    writer.redact(nobody(op)).unwrap().done();
    let again = writer.redact(nobody(op)).unwrap();
    assert!(matches!(again, Redacted::Before(_)), "{again:?}");
    let named = || Wish { op, ..wish(SECRET) };
    assert_eq!(writer.redact(named()).unwrap_err().code(), "op_mismatch");
    // 後の消去で照合値がなくなっても、人の有る無しは分かる
    save(&mut writer, &format!("また {SECRET}")).unwrap();
    writer.redact(wish(SECRET)).unwrap().done();
    assert_eq!(writer.redact(nobody(op)).unwrap(), again);
    assert_eq!(writer.redact(named()).unwrap_err().code(), "op_mismatch");

    drop(writer);
    // 印がなければ、今のDBの記録から書き戻す
    fs::remove_file(place.root.backup().join("marks.jsonl")).unwrap();
    let oldest = RestoreFrom::Here(backups(&place.root).unwrap()[0].id);
    restore(&place.root, SystemSource, &oldest, None, true).unwrap();
    let kept = "SELECT count(*) FROM erasures WHERE actor IS NULL";
    assert_eq!(one::<i64>(&place, kept), 1);
    let told = "SELECT count(*) FROM changes WHERE type = 'redacted' AND actor = ''";
    assert_eq!(one::<i64>(&place, told), 0);
}

fn cut_off(point: &str, what: &str) {
    let place = story();
    drop(stopped(&place, "redact", point));
    let name = format!("{point} {what}");
    let pending = pending_erasures(&place.root).unwrap();
    assert_eq!(pending.len(), 1, "{name}");
    assert!(
        pending[0].op.is_some() && pending[0].waits_for.is_empty(),
        "{name}"
    );
    let marker = fs::read_to_string(place.root.erasing()).unwrap();
    assert!(
        !marker.contains("sk-") && !marker.contains("秘密"),
        "{marker}"
    );

    let mut writer = place.open().unwrap();
    usable(&place.root, &writer.backups());
    match what {
        "talk" => _ = save(&mut writer, &format!("また {SECRET}")).unwrap(),
        "backup" => _ = take(&mut writer),
        "restore" => {
            drop(writer);
            let oldest = RestoreFrom::Here(backups(&place.root).unwrap()[0].id);
            restore(&place.root, SystemSource, &oldest, None, false).unwrap();
            // DBから消し終えていれば、控えに残っていても、戻らない
            let before = [
                "redact:noted",
                "redact:placed",
                "redact:changed",
                "commit:appended",
            ];
            if !before.contains(&point) {
                let left = holding(&place.root, SECRET);
                assert!(
                    !left.iter().any(|name| name.starts_with("acz.")),
                    "{name}: {left:?}"
                );
            }
            writer = place.open().unwrap();
        }
        _ => {}
    }
    assert_eq!(pending_erasures(&place.root).unwrap().len(), 1, "{name}");
    drop(writer);
    again(&place.root, false);
    assert_eq!(holding(&place.root, SECRET), [""; 0], "{name}");
    assert_eq!(pending_erasures(&place.root).unwrap(), [], "{name}");
    usable(&place.root, &place.open().unwrap().backups());
}

/// 決めていない順で、書く、控える、戻す、消すを、いろいろな所で打ち切りながら続ける。いつでも控えは使え、
/// 続きとして消せば、必ず終わって、残らない
#[test]
fn any_order_with_cuts_ends_clean() {
    std::thread::scope(|scope| {
        for part in 0..8 {
            scope.spawn(move || (0..2).for_each(|seed| in_any_order(part * 100 + seed + 1)));
        }
    });
}

fn in_any_order(mut seed: u64) {
    const MORE: [&str; 5] = [
        "restore:fixed",
        "restore:noted",
        "restore:copying",
        "backup:placed",
        "commit:appended",
    ];
    let name = seed;
    let mut next = move |below: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % below
    };
    let place = story();
    let goes_on = || {
        let before = pending_erasures(&place.root).unwrap().pop();
        Wish {
            continues: before.and_then(|one| one.op).map(|op| op.parse().unwrap()),
            ..wish(SECRET)
        }
    };
    for step in 0..14 {
        let (what, pick) = (next(9), next(50));
        let all: Vec<_> = POINTS.iter().chain(&MORE).copied().collect();
        crate::stop::cut_at((next(3) > 0).then(|| all[next(all.len())]));
        let run = std::panic::AssertUnwindSafe(|| {
            let mut writer = place.open().unwrap();
            match what {
                0 => _ = save(&mut writer, &format!("また {SECRET} {step}")).unwrap(),
                1 => _ = save(&mut writer, &format!("{}{step}", large(SECRET))).unwrap(),
                2 => saying(&mut writer, "agent", Some(&format!("発言 {SECRET} {step}"))),
                3 => _ = take(&mut writer),
                4 => {
                    drop(writer);
                    let all = backups(&place.root).unwrap();
                    let from = RestoreFrom::Here(all[pick % all.len()].id);
                    restore(&place.root, SystemSource, &from, None, false).unwrap();
                }
                _ => {
                    if let Redacted::Done(done) = writer.redact(goes_on()).unwrap() {
                        assert_eq!(done.left, [], "{name} {step}");
                        assert_eq!(holding(&place.root, SECRET), [""; 0], "{name} {step}");
                    }
                }
            }
        });
        let done = std::panic::catch_unwind(run);
        crate::stop::cut_at(None);
        if let Err(error) = done
            && !error.is::<crate::stop::Cut>()
        {
            std::panic::resume_unwind(error);
        }
        usable(&place.root, &place.open().unwrap().backups());
    }
    for _ in 0..8 {
        place.open().unwrap().redact(goes_on()).unwrap();
        if pending_erasures(&place.root).unwrap().is_empty() {
            assert_eq!(holding(&place.root, SECRET), [""; 0], "{name}");
            return;
        }
    }
    panic!("{name}: 終わらない");
}

/// ACZ-44、ACZ-46：消した後に、どの控えから戻しても、戻らない
#[test]
fn a_restore_does_not_bring_it_back() {
    let place = story();
    let mut writer = place.open().unwrap();
    clean(&writer.redact(wish(SECRET)).unwrap().done(), &place.root);
    drop(writer);
    for one in backups(&place.root).unwrap() {
        let from = RestoreFrom::Here(one.id);
        let done = restore(&place.root, SystemSource, &from, None, false).unwrap();
        assert_eq!(done.lost_results, []);
        assert_eq!(holding(&place.root, SECRET), [""; 0]);
    }
}

/// 消している間に、また書かれたものは、残っているものと分ける
#[test]
fn what_is_written_again_is_told_apart() {
    let place = story();
    let mut writer = place.open().unwrap();
    let prepared = writer.redactor().prepare(wish(SECRET)).unwrap().go();
    // 探した後に届いたものは、一緒に消える
    save(&mut writer, &format!("{SECRET} 探した後")).unwrap();
    save(&mut writer, &format!("探した後{}", large(SECRET))).unwrap();
    let erasing = writer.erase(prepared).unwrap();
    assert!(matches!(
        writer.start_backup(None, crate::BackupReason::Daily),
        Err(StoreError::BackupRunning)
    ));
    let id = save(&mut writer, &format!("{SECRET} 消した後")).unwrap();
    let scratch = place.root.sky().join("scratch");
    fs::create_dir_all(&scratch).unwrap();
    fs::write(scratch.join("memo.txt"), format!("x {SECRET}")).unwrap();
    let done = erasing.finish().unwrap();
    let left: Vec<_> = done
        .left
        .iter()
        .map(|left| (left.place.as_str(), left.again))
        .collect();
    let event = format!("events.text:{id}");
    assert_eq!(left, [(event.as_str(), true), ("scratch/memo.txt", true)]);
    assert!(done.left.iter().all(|left| left.at.is_some()) && done.pending);

    fs::remove_dir_all(&scratch).unwrap();
    let continues = Some(done.op.parse().unwrap());
    let next = Wish {
        continues,
        ..wish(SECRET)
    };
    clean(&writer.redact(next).unwrap().done(), &place.root);
}

/// 前からあった一時ファイルは、消さずに、残っていると示す
#[test]
fn an_old_scratch_file_is_left_and_shown() {
    let place = story();
    let scratch = place.root.sky().join("scratch");
    fs::create_dir_all(&scratch).unwrap();
    let file = scratch.join("sk-old.txt");
    fs::write(&file, "sk-old").unwrap();
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let opened = fs::File::options().write(true).open(&file).unwrap();
    opened.set_modified(old).unwrap();
    drop(opened);
    let mut writer = place.open().unwrap();
    save(&mut writer, "a sk-old").unwrap();
    let done = writer.redact(wish("sk-old")).unwrap().done();
    let left: Vec<_> = done
        .left
        .iter()
        .map(|left| (left.place.as_str(), left.again))
        .collect();
    assert_eq!(left, [("scratch/［消去］.txt", false)]);
}

/// 控えの本体を壊す
fn break_backup(place: &Place, id: Ulid) -> PathBuf {
    let body = place.root.backup().join(format!("{id}.sqlite3.gz"));
    let mut bytes = fs::read(&body).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0xFF;
    fs::write(&body, bytes).unwrap();
    body
}

/// 使えない控えがあれば、先に示す。承知の上で続けたら、なくなるまで、途中のままにする
#[test]
fn an_unusable_backup_is_shown_first_and_waited_for() {
    let place = story();
    let mut writer = place.open().unwrap();
    let id = backups(&place.root).unwrap()[0].id;
    break_backup(&place, id);
    let before = holding_files(&place.root);
    let Err(RedactError::Unreachable { unusable, broken }) = writer.redact(wish(SECRET)) else {
        panic!("断るはず")
    };
    assert_eq!(
        (unusable.len(), unusable[0].lost_results, broken.len()),
        (1, Some(1), 0)
    );
    assert_eq!(holding_files(&place.root), before, "断ったら、何も変えない");

    let accepted = Wish {
        accept_unreachable: true,
        ..wish(SECRET)
    };
    let done = writer.redact(accepted).unwrap().done();
    assert!(
        done.left.is_empty() && done.pending && done.backups == 1,
        "{done:?}"
    );
    assert_eq!(files(&place).len(), 2, "この控えだけが指す、古い結果も消す");
    let waits = pending_erasures(&place.root).unwrap().remove(0).waits_for;
    assert_eq!(waits, [id.to_string()]);
    writer.backups().remove_unusable(id).unwrap();
    assert_eq!(pending_erasures(&place.root).unwrap(), []);
    drop(writer);
    place.open().unwrap();
    assert!(!place.root.erasing().exists());
}

fn holding_files(root: &DataRoot) -> Vec<(PathBuf, u64)> {
    let list = |folder: &Path| {
        let files = fs::read_dir(folder).unwrap().map(Result::unwrap);
        let files = files.map(|file| (file.path(), file.metadata().unwrap().len()));
        files
            .filter(|(path, _)| path.is_file() && !path.ends_with("lock"))
            .collect()
    };
    let mut all: Vec<_> = list(&root.sky());
    all.extend(list(&root.backup()));
    all.sort();
    all
}

/// 違う文字列では、前の続きにならない。続きと言わなければ、前の印は残る
#[test]
fn another_string_does_not_finish_the_former_one() {
    let place = story();
    save(&mut place.open().unwrap(), "別の other-key").unwrap();
    drop(stopped(&place, "redact", "redact:backup"));
    let mut writer = place.open().unwrap();
    let before = pending_erasures(&place.root).unwrap().remove(0).op.unwrap();
    let continues = Some(before.parse().unwrap());
    let other = || wish("other-key");
    let refused = writer.redact(Wish {
        continues,
        ..other()
    });
    assert!(
        matches!(refused, Err(RedactError::NotTheSame)),
        "{refused:?}"
    );
    let done = writer.redact(other()).unwrap().done();
    assert!(!done.pending && holding(&place.root, "other-key").is_empty());
    assert_eq!(
        pending_erasures(&place.root).unwrap()[0].op,
        Some(before.clone())
    );
    writer
        .dismiss_erasure(Some(before.parse().unwrap()))
        .unwrap();
    assert_eq!(pending_erasures(&place.root).unwrap(), []);
}

#[test]
fn a_short_string_needs_its_count() {
    let place = talk();
    let mut writer = place.open().unwrap();
    save(&mut writer, "田中さんと田中さん").unwrap();
    let short = |shown| Wish {
        shown,
        ..wish("田中")
    };
    let look = writer.redactor().look(&secrets(&["田中"])).unwrap();
    assert!(look.short && look.total == 2);
    for shown in [None, Some(1)] {
        let refused = writer.redact(short(shown));
        assert!(matches!(refused, Err(RedactError::Many(2))), "{refused:?}");
    }
    let done = writer.redact(short(Some(2))).unwrap().done();
    assert!(!done.pending && done.left.is_empty());
    let text = "SELECT text FROM events";
    assert_eq!(one::<String>(&place, text), "［消去］さんと［消去］さん");
}

/// 番号や、DBの定義にある言葉と重なる文字列は、列ごとにだけ確かめる
#[test]
fn a_string_like_a_number_is_checked_by_columns_only() {
    let place = talk();
    let mut writer = place.open().unwrap();
    for secret in ["00000", "thread_id"] {
        save(&mut writer, &format!("x {secret} y")).unwrap();
        let look = writer.redactor().look(&secrets(&[secret])).unwrap();
        let done = writer
            .redact(Wish {
                shown: Some(look.total),
                ..wish(secret)
            })
            .unwrap()
            .done();
        assert!(
            !done.searched.raw_checked && done.left.is_empty() && !done.pending,
            "{done:?}"
        );
        let sql = format!("SELECT count(*) FROM events WHERE text LIKE '%{secret}%'");
        assert_eq!(one::<i64>(&place, &sql), 0);
    }
    let look = writer.redactor().look(&secrets(&["00000"])).unwrap();
    assert!(look.fixed.iter().any(|(column, _)| column == "threads.id"));
}

pub(super) fn run(writer: &mut Writer, sql: &str) {
    let sql = fill(sql);
    writer
        .change(|tx| Ok::<_, StoreError>(tx.conn().execute_batch(&sql)?))
        .unwrap();
}

/// 会話ごとに1行。最初のTurnを示す。本文を受け取った会話にも知らせる
#[test]
fn each_talk_is_told_once_with_its_first_turn() {
    let place = empty();
    let mut writer = Writer::create(&place.root, SystemSource).unwrap();
    let mut sql = String::from(
        "INSERT INTO workspaces (id, name, kind, path, path_key, created_at) VALUES ('#w', 'w', 'folder', 'p', 'p', '@0');
         INSERT INTO profiles (id, name, created_at) VALUES ('#p', 'p', '@0');",
    );
    for thread in ["a", "b", "c", "d"] {
        sql += &format!(
            "INSERT INTO threads (id, title, workspace_id, profile_id, ai, created_at)
                 VALUES ('#{thread}', '題', '#w', '#p', '{{\"all\":\"allow\"}}', '@0');
             INSERT INTO turns (thread_id, number, state, created_at) VALUES ('#{thread}', 1, 'waiting', '@1'),
                 ('#{thread}', 2, 'waiting', '@1'), ('#{thread}', 3, 'waiting', '@1');"
        );
    }
    sql += "INSERT INTO events (id, thread_id, turn, kind, at, text) VALUES
                ('#e3', '#a', 3, 'agent', '@2', 'key-1234'), ('#e2', '#a', 2, 'agent', '@2', 'key-1234');
            INSERT INTO messages (id, kind, from_thread, from_turn, reply_thread, to_thread, body, written_reads,
                stage, created_at) VALUES ('#m', 'request', '#a', 3, '#a', '#b', 'use key-1234', 0, 'open', '@3');
            INSERT INTO turn_inputs (id, thread_id, turn, kind, from_thread, message_id, created_at)
                VALUES ('#i', '#b', 2, 'request', '#a', '#m', '@3');
            UPDATE threads SET title = 'key-1234' WHERE id = '#c';";
    run(&mut writer, &sql);
    let request = wish("key-1234");
    let op = request.op.to_string();
    writer.redact(request).unwrap().done();
    let sql = "SELECT group_concat(substr(thread_id, 26) || ifnull(first_turn, '-') || type || actor, ' ')
               FROM (SELECT * FROM changes ORDER BY thread_id)";
    let told = |thread, turn| format!("{thread}{turn}redacted{PERSON}");
    let wanted = [told("a", "2"), told("b", "2"), told("c", "-")].join(" ");
    assert_eq!(one::<String>(&place, sql), wanted);
    let sql = format!("SELECT count(*) FROM changes WHERE op_id = '{op}'");
    assert_eq!(one::<i64>(&place, &sql), 3);
    let places = "SELECT places FROM erasures";
    let places: Vec<String> = serde_json::from_str(&one::<String>(&place, places)).unwrap();
    let wanted = ["events:#e2", "events:#e3", "messages:#m", "threads:#c"].map(fill);
    assert_eq!(places, wanted);
}

/// 一つの発言が、いくつもの行に分かれていても見つかる。別のTurnとは、つながない
#[test]
fn a_string_over_two_rows_of_a_saying_is_found() {
    let place = talk();
    let mut writer = place.open().unwrap();
    run(
        &mut writer,
        &format!(
            "INSERT INTO turns (thread_id, number, state, created_at) VALUES ('{THREAD}', 2, 'waiting', 'x');
             INSERT INTO events (id, thread_id, turn, kind, at, text) VALUES
                 ('#1', '{THREAD}', 1, 'agent', '@1', 'key is hun'), ('#2', '{THREAD}', 1, 'agent', '@2', 'ter'),
                 ('#3', '{THREAD}', 1, 'agent', '@3', '-22, ok hun'), ('#4', '{THREAD}', 2, 'agent', '@4', 'ter-22')"
        ),
    );
    let done = writer.redact(wish("hunter-22")).unwrap().done();
    assert!(!done.pending && done.places.len() == 3, "{done:?}");
    let sql = "SELECT group_concat(text, '|') FROM (SELECT text FROM events ORDER BY seq)";
    let wanted = "key is ［消去］|［消去］|［消去］, ok hun|ter-22";
    assert_eq!(one::<String>(&place, sql), wanted);
}

/// 終わったTurnのわけからも消える。長さの上限いっぱいでも、わけが文字列だけでも
#[test]
fn the_note_of_an_ended_turn_is_erased() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let full = format!("{}key-12", "x".repeat(2042));
    let mut sql = String::new();
    for (turn, note) in [(2, "止まった key-12 です"), (3, &full), (4, "key-12")] {
        sql += &format!(
            "INSERT INTO turns (thread_id, number, state, why, created_at, sent_at, ended_at, tokens, answer_order, end_note)
                 VALUES ('{THREAD}', {turn}, 'interrupted', 'safety', '@1', '@2', '@3', '[\"t\"]', {turn}, '{note}');"
        );
    }
    run(&mut writer, &sql);
    let done = writer.redact(wish("key-12")).unwrap().done();
    assert!(!done.pending && done.places.len() == 3, "{done:?}");
    let notes = "SELECT group_concat(substr(end_note, -7), '|') FROM turns WHERE number IN (2, 4)";
    assert_eq!(one::<String>(&place, notes), "［消去］ です|［消去］");
    let full = "SELECT end_note FROM turns WHERE number = 3";
    assert_eq!(
        one::<String>(&place, full),
        format!("{}■", "x".repeat(2042))
    );
    assert_eq!(holding(&place.root, "key-12"), [""; 0]);
}

/// 一意の列は、同じになったら分け、引き継ぎ文とファイルの名前は、一つにまとめる
#[test]
fn names_that_became_the_same_are_kept_apart_or_joined() {
    let place = talk();
    let mut writer = place.open().unwrap();
    run(
        &mut writer,
        &format!(
            "INSERT INTO profiles (id, name, created_at) VALUES ('#p1', 'key-aaaa', '@1'), ('#p2', 'key-bbbb', '@1');
             INSERT INTO given_texts VALUES ('#g1', zeroblob(32), 'x key-aaaa', '@1'), ('#g2', randomblob(32), 'x key-bbbb', '@1');
             INSERT INTO given_items (thread_id, turn, position, how, text_id)
                 VALUES ('{THREAD}', 1, 1, 'given', '#g1'), ('{THREAD}', 1, 2, 'given', '#g2');
             INSERT INTO turn_files VALUES ('{THREAD}', 1, 'a/key-aaaa'), ('{THREAD}', 1, 'a/key-bbbb')"
        ),
    );
    let both = Wish {
        secrets: secrets(&["key-aaaa", "key-bbbb"]),
        ..wish("key-aaaa")
    };
    let done = writer.redact(both).unwrap().done();
    assert!(!done.pending && done.left.is_empty(), "{done:?}");
    let count = |sql: &str| one::<i64>(&place, sql);
    assert_eq!(
        count("SELECT count(DISTINCT name) FROM profiles WHERE name LIKE '［消去］%'"),
        2
    );
    assert_eq!(count("SELECT count(*) FROM given_texts"), 1);
    assert_eq!(count("SELECT count(DISTINCT text_id) FROM given_items"), 1);
    assert_eq!(
        one::<String>(&place, "SELECT group_concat(path) FROM turn_files"),
        "a/［消去］"
    );
    let digest: Vec<u8> = one(&place, "SELECT digest FROM given_texts");
    assert_eq!(digest, crate::digest::of("x ［消去］".as_bytes()));
}

/// 送らない場所は、消さずに、文字列を含まない上のフォルダへ広げる。どの読み方でも緩まない
#[test]
fn a_path_rule_is_widened_and_never_loosened() {
    use crate::{Access, AiValue};

    let base = if cfg!(windows) { "C:/work" } else { "/work" };
    let key = |path: &str| acz_os_platform::workspace_path_key(path);
    let rules = [
        ("", r#"{"all":"deny","except":{"claude":"allow"}}"#),
        (
            "/a/key-1234/b/c",
            r#"{"all":"allow","except":{"codex":"deny"}}"#,
        ),
        ("/a/open", r#"{"all":"allow"}"#),
        ("/a/closed", r#"{"all":"allow","except":{"agy":"deny"}}"#),
        ("/other/key-1234", r#"{"all":"allow"}"#),
        ("/ab", r#"{"all":"deny"}"#),
    ];
    let place = talk();
    let mut writer = place.open().unwrap();
    let mut sql = String::new();
    for (n, (path, ai)) in rules.iter().enumerate() {
        let path = format!("{base}{path}");
        sql += &format!(
            "INSERT INTO path_rules VALUES ('{}', '{path}', '{ai}', '@{n}');",
            key(&path)
        );
    }
    sql += "INSERT INTO path_rules VALUES ('key-1234', 'key-1234', '{\"all\":\"deny\"}', '@9');
            INSERT INTO tool_classes VALUES ('mcp_key-1234', 'external', '@1'), ('read_key-1234', 'read', '@2');
            INSERT INTO scan_words VALUES ('#s', 'personal', 'key-1234', '@1');";
    run(&mut writer, &sql);
    let read = |place: &Place| -> Vec<(String, AiValue)> {
        let conn = place.direct();
        let mut read = conn.prepare("SELECT path_key, ai FROM path_rules").unwrap();
        let all = read
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        all.map(Result::unwrap).collect()
    };
    let before = read(&place);

    let guards = writer
        .redactor()
        .look(&secrets(&["key-1234"]))
        .unwrap()
        .guards;
    let done = writer.redact(wish("key-1234")).unwrap().done();
    assert_eq!(done.guards, guards, "消す前にも、同じものを示す");
    let guard = |table: &str, row: &str, effect, loosens| Guard {
        table: table.into(),
        row: fill(row),
        effect,
        loosens,
    };
    let to = format!("{base}/a");
    let wanted = [
        guard("path_rules", "@1", Effect::Widened { to }, false),
        // 何も止めていなかった規則は、広げない
        guard("path_rules", "@4", Effect::Removed, false),
        guard("path_rules", "@9", Effect::Removed, true),
        guard("scan_words", "#s", Effect::Removed, true),
        guard("tool_classes", "@1", Effect::Removed, true),
        guard("tool_classes", "@2", Effect::Removed, false),
    ];
    assert_eq!(guards, wanted);
    assert!(!done.pending && done.left.is_empty(), "{done:?}");

    let after = read(&place);
    assert_eq!(after.len(), 5, "{after:?}");
    let covers = |rule: &str, path: &str| path == rule || path.starts_with(&format!("{rule}/"));
    for path in [
        "",
        "/a",
        "/a/x",
        "/a/key-1234/b/c",
        "/a/key-1234/b/c/d",
        "/a/open",
        "/a/closed/y",
        "/ab",
        "/other/z",
    ] {
        let path = key(&format!("{base}{path}"));
        for provider in ["claude", "codex", "agy", "new"] {
            let with = |rules: &[(String, AiValue)]| {
                let mut mine: Vec<_> = rules
                    .iter()
                    .filter(|(rule, _)| covers(rule, &path))
                    .collect();
                mine.sort_by_key(|(rule, _)| rule.len());
                let one = |ai: Option<&&(String, AiValue)>| {
                    ai.is_some_and(|(_, ai)| ai.of(provider) == Access::Deny)
                };
                // 遠い方、近い方、どれか一つでも止めるもの
                [
                    one(mine.first()),
                    one(mine.last()),
                    mine.iter().any(|rule| one(Some(rule))),
                ]
            };
            for (n, (old, new)) in with(&before).into_iter().zip(with(&after)).enumerate() {
                assert!(!old || new, "{path} {provider}：読み方{n}で緩んだ");
            }
        }
    }
}

/// 文字列に区切りが入っていても、広げた先に、その前半を残さない
#[test]
fn a_widened_path_stops_before_the_string() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let base = if cfg!(windows) { "C:/work" } else { "/work" };
    let path = format!("{base}/x-half/rest-1/y");
    let key = acz_os_platform::workspace_path_key(&path);
    let sql =
        format!("INSERT INTO path_rules VALUES ('{key}', '{path}', '{{\"all\":\"deny\"}}', '@1')");
    run(&mut writer, &sql);
    let done = writer.redact(wish("half/rest-1")).unwrap().done();
    let to = base.to_owned();
    assert_eq!(done.guards[0].effect, Effect::Widened { to });
    let left = "SELECT path || path_key FROM path_rules";
    assert!(!one::<String>(&place, left).contains("half"));
}

/// 文章の添付は中を消し、ほかは示して、選んだものだけを空にする
#[test]
fn attachments_are_erased_or_shown() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let folder = place.root.sky().join("attachments");
    fs::create_dir_all(&folder).unwrap();
    let wide: Vec<u8> = "\u{feff}鍵 key-1234"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let all: [(&str, &str, Vec<u8>); 4] = [
        ("1", "text/plain", b"a key-1234 b".to_vec()),
        ("2", "text/plain", wide),
        ("3", "image/png", b"\x89PNG\0\0key-1234".to_vec()),
        ("4", "image/png", b"\x89PNG\0\0".to_vec()),
    ];
    let id = |name: &str| fill(&format!("#{name}"));
    let file = |name: &str| match name {
        "1" | "2" => folder.join(format!("{}.txt", id(name))),
        _ => folder.join(format!("{}.png", id(name))),
    };
    for (name, kind, bytes) in &all {
        fs::write(file(name), bytes).unwrap();
        let sql = "INSERT INTO attachments VALUES (?1, ?2, '図', ?3, ?4, ?5, 'x')";
        let row = (
            id(name),
            THREAD,
            kind,
            bytes.len() as i64,
            crate::digest::of(bytes),
        );
        writer
            .change(|tx| Ok::<_, StoreError>(tx.conn().execute(sql, row)?))
            .unwrap();
    }
    run(
        &mut writer,
        &format!(
            "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, attachments, created_at)
                  VALUES ('#i', '{THREAD}', 1, 'user', 'x', '[\"{}\"]', 'x')",
            id("1")
        ),
    );
    take(&mut writer);
    let done = writer.redact(wish("key-1234")).unwrap().done();
    let others: Vec<_> = done
        .other_attachments
        .iter()
        .map(|o| (o.id.clone(), o.found))
        .collect();
    assert_eq!(others, [(id("3"), true), (id("4"), false)]);
    let left: Vec<_> = done.left.iter().map(|left| left.place.clone()).collect();
    assert_eq!(left, [format!("attachments/{}.png", id("3"))]);
    assert_eq!(one::<i64>(&place, "SELECT first_turn FROM changes"), 1);
    assert_eq!(fs::read_to_string(file("1")).unwrap(), "a ［消去］ b");

    let next = Wish {
        continues: Some(done.op.parse().unwrap()),
        attachments: vec![id("3").parse().unwrap()],
        ..wish("key-1234")
    };
    let done = writer.redact(next).unwrap().done();
    assert!(!done.pending && done.left.is_empty(), "{done:?}");
    assert_eq!(fs::read(file("3")).unwrap(), b"");
    // 控えの中の、大きさと照合値も合う
    drop(writer);
    let from = RestoreFrom::Here(backups(&place.root).unwrap()[0].id);
    restore(&place.root, SystemSource, &from, None, false).unwrap();
    let conn = place.direct();
    let mut read = conn
        .prepare("SELECT id, bytes, digest FROM attachments")
        .unwrap();
    let rows = read
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap();
    for row in rows {
        let (id, bytes, digest): (String, i64, [u8; 32]) = row.unwrap();
        let kept = crate::attachments::files_of(&place.root, &id).unwrap();
        let now = fs::read(&kept[0]).unwrap();
        assert_eq!(
            (now.len() as i64, crate::digest::of(&now)),
            (bytes, digest),
            "{id}"
        );
    }
}

/// 読んでいるものがあって、WALを空にできなければ、終わったことにしない
#[test]
fn an_open_reader_leaves_it_pending() {
    let place = story();
    let mut writer = place.open().unwrap();
    writer.conn.busy_timeout(std::time::Duration::ZERO).unwrap();
    let read = || {
        let reader = place.direct();
        reader
            .execute_batch("BEGIN; SELECT count(*) FROM events")
            .unwrap();
        reader
    };
    let reader = read();
    let done = writer.redact(wish(SECRET)).unwrap().done();
    assert!(done.pending && done.backups == 2, "{done:?}");
    drop(reader);

    let continues = Some(done.op.parse().unwrap());
    let next = Wish {
        continues,
        ..wish(SECRET)
    };
    let reader = read();
    let prepared = writer.redactor().prepare(next).unwrap().go();
    let erasing = writer.erase(prepared).unwrap();
    // 読み終わっていれば、控えの後でもう一度試して、終わる
    drop(reader);
    clean(&erasing.finish().unwrap(), &place.root);
}

/// ACZ-56：DBから消した後に止まり、同じ操作IDで送り直しても、続きを行う。間に書かれた分は、別の番号で記録する
#[test]
fn the_same_operation_goes_on_from_where_it_stopped() {
    let place = story();
    let mut writer = place.open().unwrap();
    let first = wish(SECRET);
    let op = first.op;
    let prepared = writer.redactor().prepare(first).unwrap().go();
    drop(writer.erase(prepared).unwrap());
    save(&mut writer, &format!("また {SECRET}")).unwrap();
    let same = Wish { op, ..wish(SECRET) };
    clean(&writer.redact(same).unwrap().done(), &place.root);
    let count = |sql: &str| one::<i64>(&place, sql);
    assert_eq!(count("SELECT count(finished_at) FROM erasures"), 2);
    assert_eq!(count("SELECT count(DISTINCT op_id) FROM changes"), 2);
    assert_eq!(count("SELECT count(*) FROM requests"), 1);
}

/// 消し終えた印を書く順番が回ってこなくても、誤りにしない。次に開いたときに書く
#[test]
fn an_end_that_cannot_be_written_is_written_at_the_next_start() {
    let place = story();
    let mut writer = place.open().unwrap();
    let first = wish(SECRET);
    let op = first.op;
    let prepared = writer.redactor().prepare(first).unwrap().go();
    let erasing = writer.erase(prepared).unwrap();
    let busy = place.direct();
    busy.execute_batch("BEGIN IMMEDIATE").unwrap();
    let done = erasing.finish().unwrap();
    assert!(done.left.is_empty() && !done.pending, "{done:?}");
    drop(busy);
    let ended = "SELECT count(finished_at) FROM erasures";
    assert_eq!(one::<i64>(&place, ended), 0);
    assert!(pending_erasures(&place.root).unwrap().is_empty());
    drop(writer);
    let mut writer = place.open().unwrap();
    assert_eq!(one::<i64>(&place, ended), 1);
    let same = Wish { op, ..wish(SECRET) };
    assert!(matches!(writer.redact(same).unwrap(), Redacted::Before(_)));
}

/// 控えを直して確かめている間も、会話の保存は断られず、待たされない
#[test]
fn talks_go_on_while_the_backups_are_rewritten() {
    let place = story();
    let mut writer = place.open().unwrap();
    (0..3).for_each(|_| _ = take(&mut writer));
    let prepared = writer.redactor().prepare(wish(SECRET)).unwrap().go();
    let erasing = writer.erase(prepared).unwrap();
    // 読んでいるものがあって、WALを空にするのを待つときも、止めない
    let reader = place.direct();
    reader
        .execute_batch("BEGIN; SELECT count(*) FROM events")
        .unwrap();
    let finishing = std::thread::spawn(move || erasing.finish());
    let (mut saved, mut longest) = (0, std::time::Duration::ZERO);
    while !finishing.is_finished() {
        let start = std::time::Instant::now();
        save(&mut writer, "きれいな発言").unwrap();
        longest = longest.max(start.elapsed());
        saved += 1;
    }
    let done = finishing.join().unwrap().unwrap();
    assert!(done.left.is_empty() && done.backups == 5, "{done:?}");
    // SQLiteの鍵を待ち切ると5秒で断られる。その前に、必ず書ける
    assert!(saved > 1 && longest.as_secs() < 4, "{saved}回、{longest:?}");
}

/// 100 MBのDBと控え10個で、何秒か。`--ignored --nocapture` で流す
#[test]
#[ignore = "時間を測るときだけ"]
fn how_long_it_takes() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let mut seed = 1_u64;
    let mut word = || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        format!("{:x} 写真 ", seed >> 40)
    };
    for n in 0..100 {
        let texts: Vec<String> = (0..128)
            .map(|at| {
                let text: String = (0..500).map(|_| word()).collect();
                if (n + at) % 50 == 0 {
                    format!("{text}{SECRET}")
                } else {
                    text
                }
            })
            .collect();
        writer
            .change(|tx| {
                for text in &texts {
                    let kept = tx.new_id()?;
                    let sql = "INSERT INTO events (id, thread_id, turn, kind, at, text) VALUES (?1, ?2, 1, ?1, 'x', ?3)";
                    tx.conn().execute(sql, (kept.to_string(), THREAD, text))?;
                }
                Ok::<_, StoreError>(())
            })
            .unwrap();
    }
    (0..10).for_each(|_| _ = take(&mut writer));
    let size = fs::metadata(place.root.db()).unwrap().len() >> 20;
    let start = std::time::Instant::now();
    let prepared = writer.redactor().prepare(wish(SECRET)).unwrap().go();
    let looked = start.elapsed();
    let erasing = writer.erase(prepared).unwrap();
    let stopped = start.elapsed() - looked;
    // 控えを直している間の、会話の保存
    let finishing = std::thread::spawn(move || erasing.finish());
    let (mut saved, mut longest) = (0, std::time::Duration::ZERO);
    while !finishing.is_finished() {
        let one = std::time::Instant::now();
        save(&mut writer, "きれいな発言").unwrap();
        longest = longest.max(one.elapsed());
        saved += 1;
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let done = finishing.join().unwrap().unwrap();
    println!("控えを直す間に {saved}回保存。最も待ったもの {longest:.1?}");
    println!(
        "DB {size} MB、控え {}個：探す {looked:.1?}、会話を止める {stopped:.1?}、全部で {:.1?}",
        done.backups,
        start.elapsed()
    );
    assert!(!done.pending);
}
