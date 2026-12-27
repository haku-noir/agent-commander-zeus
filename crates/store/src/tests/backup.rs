//! 控えを作る、確かめる、掃除する。

use super::ledger::tighten_and_send;
use super::results::{files, long, save, talk};
use super::*;
use crate::{BackupFault, BackupInfo, BackupReason, Day, Listed, Tidied, backups, digest, sealed};

pub(super) fn take(writer: &mut Writer) -> BackupInfo {
    let by = Some("wmh:actor/1");
    let started = writer.start_backup(by, BackupReason::Daily).unwrap();
    started.finish().unwrap()
}

fn day(text: &str) -> Day {
    let part = |at: std::ops::Range<usize>| text[at].parse::<u16>().unwrap();
    Day::new(i32::from(part(0..4)), part(5..7) as u8, part(8..10) as u8).unwrap()
}

pub(super) fn tidy(writer: &Writer, today: &str) -> Tidied {
    writer.backups().tidy(day(today), day).unwrap()
}

/// 2030年1月1日から `days` 日目に開く
fn open_on(place: &Place, days: u64) -> Writer {
    let at = 1_893_456_000_000 + days * 86_400_000;
    Writer::open(&place.root, Fixed([at].into(), days as u8)).unwrap()
}

fn path(place: &Place, id: &str, kind: &str) -> std::path::PathBuf {
    place.root.backup().join(format!("{id}.{kind}"))
}

fn id(info: &BackupInfo) -> Ulid {
    info.id.parse().unwrap()
}

/// `backup/` のファイルのうち、控えのもの
fn left(place: &Place) -> Vec<String> {
    let names = fs::read_dir(place.root.backup()).unwrap();
    let names = names.map(|file| file.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names
        .filter(|name| !["numbers.json", "marks.jsonl"].contains(&name.as_str()))
        .collect();
    names.sort();
    names
}

/// 控えを広げたDB
fn opened(place: &Place, info: &BackupInfo) -> (TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let packed = fs::File::open(path(place, &info.id, "sqlite3.gz")).unwrap();
    let mut plain = fs::File::create(dir.path().join("x")).unwrap();
    std::io::copy(&mut flate2::read::GzDecoder::new(packed), &mut plain).unwrap();
    let conn = Connection::open(dir.path().join("x")).unwrap();
    (dir, conn)
}

/// PCの暦の日は、記録にある時刻の日か、その隣
#[test]
fn a_written_time_has_a_day_on_this_pc() {
    let near = [day("2026-07-14"), day("2026-07-15"), day("2026-07-16")];
    let found = crate::local_day("2026-07-15T12:00:00.000Z");
    assert!(near[1..].contains(&found), "{found:?}");
    assert!(near.contains(&crate::local_day("2026-07-15T00:00:00.000Z")));
}

#[test]
fn a_backup_is_made_listed_and_verified() {
    let place = talk();
    let mut writer = place.open().unwrap();
    tighten_and_send(&mut writer).unwrap();
    save(&mut writer, &long()).unwrap();
    let info = take(&mut writer);
    assert_eq!(
        (info.by.as_deref(), info.reason),
        (Some("wmh:actor/1"), BackupReason::Daily)
    );
    assert_eq!(info.generation, writer.generation().unwrap().to_string());
    // 会話の値を厳しくしたので、変化が一つある
    assert_eq!((info.form, info.position, info.mark), (1, 1, 1));
    assert_eq!(
        (
            info.counts["turns"],
            info.counts["events"],
            info.results.len()
        ),
        (2, 1, 1)
    );
    assert_eq!((info.ceilings.turns, info.ceilings.numbers), (1002, 1001));

    let listed = Listed {
        id: id(&info),
        info: Ok(info.clone()),
    };
    assert_eq!(backups(&place.root).unwrap(), [listed]);
    assert_eq!(writer.backups().verify(id(&info)).unwrap(), 0);
    assert_eq!(left(&place).len(), 2);
    let none = writer.backups().verify(OP.parse().unwrap());
    assert_eq!(code(none), "not_found");

    // 圧縮を解けば、それだけで開ける一つのファイル
    let (_dir, conn) = opened(&place, &info);
    let mode: String = conn
        .pragma_query_value(None, "journal_mode", |r| r.get(0))
        .unwrap();
    assert_eq!((version(&conn), mode.as_str()), (1, "delete"));
}

/// 今日の分は、暦の日が替わるまで一つ。日ごとのものと「今すぐ取る」を数え、戻す前のものは数えない
#[test]
fn todays_backup_is_due_once_a_day() {
    let place = talk();
    // 日の決め方は、渡す。ここでは、時刻にある日
    let due = |writer: &mut Writer| writer.daily_due(day).unwrap();
    let mut writer = open_on(&place, 0);
    assert!(due(&mut writer));
    let before = writer.start_backup(None, BackupReason::BeforeRestore);
    before.unwrap().finish().unwrap();
    assert!(due(&mut writer));
    take(&mut writer);
    assert!(!due(&mut writer));
    drop(writer);
    let mut writer = open_on(&place, 1);
    assert!(due(&mut writer));
    let asked = writer.start_backup(None, BackupReason::Asked);
    asked.unwrap().finish().unwrap();
    assert!(!due(&mut writer));
}

/// 写している間も書ける。写し始めた後の変更は、値も印も入らない
#[test]
fn writing_goes_on_while_a_backup_is_made() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let started = writer.start_backup(None, BackupReason::Asked).unwrap();
    tighten_and_send(&mut writer).unwrap();
    let (go, wait) = std::sync::mpsc::channel();
    let making = std::thread::spawn(move || {
        wait.recv().unwrap();
        started.finish().unwrap()
    });
    save(&mut writer, "ほかの会話").unwrap();
    go.send(()).unwrap();
    for _ in 0..20 {
        save(&mut writer, "写している間").unwrap();
    }
    let info = making.join().unwrap();
    assert_eq!(
        (info.mark, info.counts["turns"], info.counts["events"]),
        (0, 1, 0)
    );
    let (_dir, conn) = opened(&place, &info);
    let ai: String = conn
        .query_row("SELECT ai FROM threads", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ai, r#"{"all":"allow"}"#);
    assert_eq!(place.count("events"), 21);
    writer.backups().verify(id(&info)).unwrap();
    // 次の控えには入る
    assert_eq!(take(&mut writer).mark, 1);
}

/// どこで落ちても、使える控えになるか、何も残らないか
#[test]
fn a_backup_cut_off_by_a_kill_is_whole_or_nothing() {
    for (point, made) in [
        ("backup:copied", 0),
        ("backup:packed", 0),
        ("backup:placed", 1),
    ] {
        let place = talk();
        save(&mut place.open().unwrap(), &long()).unwrap();
        drop(stopped(&place, "backup", point));
        assert!(!left(&place).is_empty(), "{point}");
        let mut writer = place.open().unwrap();
        assert_eq!(left(&place).len(), made * 2, "{point}");
        let listed = backups(&place.root).unwrap();
        assert_eq!(listed.len(), made, "{point}");
        for one in listed {
            writer.backups().verify(one.id).unwrap();
        }
        // 途中のものは数えないので、同じ日の分を、もう一度作る
        let taken = day(&writer.stamp());
        assert_eq!(writer.daily_due(|_| taken).unwrap(), made == 0, "{point}");
        let next = take(&mut writer);
        writer.backups().verify(id(&next)).unwrap();
    }
}

/// 置けなかった控えは、書きかけを残さない
#[test]
fn a_backup_that_cannot_be_placed_leaves_nothing() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let started = writer.start_backup(None, BackupReason::Daily).unwrap();
    // 記録を置く先を、フォルダでふさぐ
    let blocked = path(&place, started.id(), "json");
    fs::create_dir(&blocked).unwrap();
    started.finish().unwrap_err();
    assert_eq!(
        left(&place),
        [blocked.file_name().unwrap().to_str().unwrap()]
    );
}

/// 記録を書き終え、本体の名前を変える前に落ちた。本体がないので、控えには数えない
#[test]
fn a_record_without_its_body_is_thrown_away() {
    let place = talk();
    let info = take(&mut place.open().unwrap());
    for (from, to) in [("json", "json.part"), ("sqlite3.gz", "sqlite3.gz.part")] {
        fs::rename(path(&place, &info.id, from), path(&place, &info.id, to)).unwrap();
    }
    place.open().unwrap();
    assert_eq!(
        (left(&place).len(), backups(&place.root).unwrap()),
        (0, vec![])
    );
}

#[test]
fn a_broken_backup_is_shown_and_not_used() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let info = take(&mut writer);
    let (body, record) = (
        path(&place, &info.id, "sqlite3.gz"),
        path(&place, &info.id, "json"),
    );
    let (good, good_record) = (fs::read(&body).unwrap(), fs::read(&record).unwrap());
    let put_back = || {
        fs::write(&body, &good).unwrap();
        fs::write(&record, &good_record).unwrap();
    };
    let fault = || match writer.backups().verify(id(&info)) {
        Err(StoreError::BackupUnusable(fault)) => fault,
        other => panic!("{other:?}"),
    };
    let listed = || backups(&place.root).unwrap().remove(0).info.err();

    fs::remove_file(&record).unwrap();
    assert_eq!(
        (listed(), fault()),
        (Some(BackupFault::NoRecord), BackupFault::NoRecord)
    );
    put_back();
    fs::write(&record, &good_record[..good_record.len() - 9]).unwrap();
    assert_eq!(
        (listed(), fault()),
        (Some(BackupFault::NoRecord), BackupFault::NoRecord)
    );
    put_back();
    fs::remove_file(&body).unwrap();
    assert_eq!(
        (listed(), fault()),
        (Some(BackupFault::NoBody), BackupFault::NoBody)
    );
    fs::write(&body, &good[..good.len() / 2]).unwrap();
    assert_eq!(
        (listed(), fault()),
        (Some(BackupFault::Changed), BackupFault::Changed)
    );
    // 大きさが同じなら、一覧では分からず、確かめると分かる
    let mut bytes = good.clone();
    bytes[good.len() / 2] ^= 1;
    fs::write(&body, &bytes).unwrap();
    assert_eq!((listed(), fault()), (None, BackupFault::Changed));
    put_back();

    // 本体と記録の照合値は合うが、中身が記録と違うか、DBではない
    let mut other = info.clone();
    other.counts.insert("turns".into(), 99);
    sealed::write(&record, &other).unwrap();
    assert_eq!(fault(), BackupFault::Differs);
    let mut packed = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
    std::io::Write::write_all(&mut packed, &"DBではない".repeat(900).into_bytes()).unwrap();
    let packed = packed.finish().unwrap();
    let mut other = info.clone();
    (other.bytes, other.digest) = (packed.len() as u64, digest::hex(&digest::of(&packed)));
    fs::write(&body, &packed).unwrap();
    sealed::write(&record, &other).unwrap();
    assert_eq!(fault(), BackupFault::NotOpen);

    put_back();
    assert_eq!(writer.backups().verify(id(&info)).unwrap(), 0);
    assert_eq!(left(&place).len(), 2);
}

/// 結果が欠けていても、控えは使える。欠けた数を示す
#[test]
fn a_lost_result_is_counted() {
    let place = talk();
    let mut writer = place.open().unwrap();
    save(&mut writer, &long()).unwrap();
    save(&mut writer, &long().repeat(2)).unwrap();
    let info = take(&mut writer);
    let all = files(&place);
    fs::remove_file(&all[0]).unwrap();
    assert_eq!(writer.backups().verify(id(&info)).unwrap(), 1);
    // ファイルがあっても、中身が違えば、欠けたのと同じ
    fs::write(&all[1], "壊れた").unwrap();
    assert_eq!(writer.backups().verify(id(&info)).unwrap(), 2);
}

fn deny_and_allow(writer: &mut Writer) {
    for ai in [r#"{"all":"deny"}"#, r#"{"all":"allow"}"#] {
        let set = |tx: &mut WriteTx<'_>| {
            tx.conn().execute("UPDATE threads SET ai = ?1", [ai])?;
            Ok::<_, StoreError>(())
        };
        writer.change(set).unwrap();
    }
}

fn mark_lines(place: &Place) -> usize {
    let text = fs::read_to_string(place.root.backup().join("marks.jsonl")).unwrap();
    text.lines().count()
}

/// 残っている控えのどれにも要らない印は、掃除で捨てる。残った控えからは、承知なしで戻せる
#[test]
fn marks_older_than_every_backup_are_forgotten() {
    let place = talk();
    let mut writer = open_on(&place, 0);
    let old = take(&mut writer);
    // 古い方は、ほかの場所にも写しておく
    let elsewhere = tempfile::tempdir().unwrap();
    for kind in ["json", "sqlite3.gz"] {
        let from = path(&place, &old.id, kind);
        fs::copy(&from, elsewhere.path().join(from.file_name().unwrap())).unwrap();
    }
    drop(writer);
    let mut writer = open_on(&place, 1);
    (0..5).for_each(|_| deny_and_allow(&mut writer));
    let next = take(&mut writer);
    (0..3).for_each(|_| deny_and_allow(&mut writer));
    assert_eq!(mark_lines(&place), 9);
    // どちらの控えも残っている間は、捨てない
    assert_eq!(tidy(&writer, "2030-01-03").marks, 0);
    drop(writer);

    // 書き直す途中で落ちても、元のまま
    drop(stopped(&place, "tidy", "marks:written"));
    assert_eq!(mark_lines(&place), 9);
    let mut writer = open_on(&place, 2);
    assert_eq!(left(&place).len(), 2);
    let done = tidy(&writer, "2040-01-01");
    assert_eq!(
        (done.removed, done.marks, mark_lines(&place)),
        (vec![], 5, 4)
    );
    // 掃除の後も、続けて書ける
    deny_and_allow(&mut writer);
    drop(writer);
    drop(open_on(&place, 3));
    assert_eq!(mark_lines(&place), 5);

    fs::write(place.root.db(), "壊れた").unwrap();
    let from = |info: &BackupInfo| crate::RestoreFrom::Here(id(info));
    let done = restore(&place.root, SystemSource, &from(&next), None, false).unwrap();
    assert!(!done.accepted_loss && !done.reapplied.is_empty());
    let gone = restore(&place.root, SystemSource, &from(&old), None, true);
    assert_eq!(code(gone), "not_found");
    // 写してあった古い控えの後の印は、もう揃っていない
    fs::write(place.root.db(), "壊れた").unwrap();
    let old = crate::RestoreFrom::Folder(elsewhere.path().into(), id(&old));
    let refused = restore(&place.root, SystemSource, &old, None, false);
    let Err(StoreError::LossNotAccepted(unsure)) = refused else {
        panic!("{refused:?}")
    };
    assert_eq!(unsure.marks, crate::MarksLack::Renewed);
}

/// 使えない控えか、壊れて移したDBがある間は、印を捨てない
#[test]
fn marks_are_not_forgotten_while_something_is_unusable() {
    let place = talk();
    let mut writer = open_on(&place, 0);
    let broken = take(&mut writer);
    deny_and_allow(&mut writer);
    drop(writer);
    let mut writer = open_on(&place, 1);
    take(&mut writer);
    fs::write(path(&place, &broken.id, "json"), "壊れた").unwrap();
    assert_eq!(tidy(&writer, "2030-01-03").marks, 0);
    let folder = place.root.sky().join(format!("broken-{OP}"));
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("acz.sqlite3"), "x").unwrap();
    writer.backups().remove_unusable(id(&broken)).unwrap();
    assert_eq!(tidy(&writer, "2030-01-03").marks, 0);
    writer.backups().remove_broken(OP.parse().unwrap()).unwrap();
    assert_eq!(tidy(&writer, "2030-01-03").marks, 1);
}

/// 使えない控えは、利用者が選べば消せる。使える控えと、ない控えは断る
#[test]
fn only_an_unusable_backup_can_be_removed_by_choice() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let kept = take(&mut writer);
    for (kind, fault) in [
        ("json", BackupFault::NoRecord),
        ("sqlite3.gz", BackupFault::NoBody),
    ] {
        let info = take(&mut writer);
        fs::remove_file(path(&place, &info.id, kind)).unwrap();
        let found = backups(&place.root).unwrap().pop().unwrap();
        assert_eq!(found.info, Err(fault));
        writer.backups().remove_unusable(id(&info)).unwrap();
        assert_eq!(left(&place).len(), 2);
    }
    // 大きさの同じまま中身だけが壊れたものも、確かめてから消す
    let info = take(&mut writer);
    let body = path(&place, &info.id, "sqlite3.gz");
    let mut bytes = fs::read(&body).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    fs::write(&body, bytes).unwrap();
    writer.backups().remove_unusable(id(&info)).unwrap();
    assert_eq!(code(writer.backups().remove_unusable(id(&kept))), "blocked");
    assert_eq!(
        code(writer.backups().remove_unusable(id(&info))),
        "not_found"
    );
    writer.backups().verify(id(&kept)).unwrap();
}

/// 期限の過ぎた控えと、今のDBとどの控えからも指されていない結果だけを消す
#[test]
fn only_old_backups_and_unused_results_are_removed() {
    let place = talk();
    let mut writer = open_on(&place, 0);
    save(&mut writer, &long()).unwrap();
    let old = take(&mut writer);
    place.raw("DROP TRIGGER events_no_delete; DELETE FROM events");
    let first = files(&place).remove(0);
    // DBからは消えたが、控えが指している
    drop(writer);
    let mut writer = open_on(&place, 1);
    let next = take(&mut writer);
    save(&mut writer, &long().repeat(2)).unwrap();
    let done = tidy(&writer, "2030-01-02");
    assert_eq!(done, Tidied::default());
    assert!(first.exists());

    // 置いただけで、まだ指していない結果は、この口が残っている間は消さない
    let kept = writer.result_store().keep(&long().repeat(3)).unwrap();
    let again = writer.result_store().keep(&long()).unwrap();
    let done = tidy(&writer, "2031-01-01");
    assert_eq!((done.removed, done.results), (vec![id(&old)], 0));
    assert_eq!((files(&place).len(), left(&place).len()), (3, 2));
    writer
        .change(|tx| tx.add_tool_result(results::THREAD.parse()?, 1, &json!({}), &again))
        .unwrap();
    drop((kept, writer));

    let writer = open_on(&place, 2);
    let done = tidy(&writer, "2031-01-01");
    assert_eq!((done.removed.len(), done.results), (0, 1));
    assert_eq!(files(&place).len(), 2);
    assert!(first.exists());
    assert_eq!(backups(&place.root).unwrap()[0].id, id(&next));
}

/// 使えない控えは消さずに示す。一つでもあれば、何も指していない結果も消さない
#[test]
fn an_unusable_backup_stops_the_removal_of_results() {
    let place = talk();
    let mut writer = open_on(&place, 0);
    let first = take(&mut writer);
    drop(writer);
    let mut writer = open_on(&place, 0);
    let second = take(&mut writer);
    writer.result_store().keep(&long()).unwrap();
    drop(writer);
    let body = path(&place, &first.id, "sqlite3.gz");
    let mut bytes = fs::read(&body).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    fs::write(&body, bytes).unwrap();

    let writer = place.open().unwrap();
    // 壊れたものを「その日の最初の1個」に数えて、読めるものを消すことはない
    let done = tidy(&writer, "2030-01-05");
    let unusable = vec![(id(&first), BackupFault::Changed)];
    assert_eq!(
        done,
        Tidied {
            unusable,
            ..Tidied::default()
        }
    );
    assert_eq!((files(&place).len(), left(&place).len()), (1, 4));
    writer.backups().verify(id(&second)).unwrap();
}

#[test]
fn cleaning_and_making_a_backup_do_not_overlap() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let started = writer.start_backup(None, BackupReason::Asked).unwrap();
    let cleaner = writer.backups();
    assert_eq!(code(cleaner.tidy(day("2030-01-01"), day)), "busy");
    drop(started);
    let sweeping = writer.result_store().start_sweeping().unwrap();
    assert_eq!(code(writer.start_backup(None, BackupReason::Asked)), "busy");
    assert_eq!(code(writer.backups().verify(OP.parse().unwrap())), "busy");
    drop(sweeping);
    take(&mut writer);
    tidy(&writer, "2030-01-01");
    // 確かめる口が残っている間は、鍵を放さない
    drop(writer);
    assert_eq!(code(place.open()), "busy");
    drop(cleaner);
    place.open().unwrap();
}

/// 消している途中で落ちても、読めない控えとして残らない
#[test]
fn a_removal_cut_off_by_a_kill_is_finished() {
    let place = talk();
    for days in 0..2 {
        take(&mut open_on(&place, days));
    }
    drop(stopped(&place, "tidy", "tidy:removed"));
    assert_eq!(left(&place).len(), 4);
    place.open().unwrap();
    assert_eq!(
        (left(&place).len(), backups(&place.root).unwrap().len()),
        (2, 1)
    );
    assert!(backups(&place.root).unwrap()[0].info.is_ok());
}

/// 組の記録は、控えの中から秘密を消した後も残る。取れたものは替えない。欠けたものは、取れたら替わる
#[test]
fn a_set_keeps_its_members_through_an_erasure() {
    let place = super::redact::story();
    let mut writer = place.open().unwrap();
    let info = take(&mut writer);
    let member = |backup: Option<&str>| crate::SetMember {
        product: "wmh".into(),
        missing: backup.is_none().then(|| "busy".into()),
        backup: backup.map(|id| crate::TheirBackup {
            id: id.into(),
            at: "2030-01-01T00:00:00.000Z".into(),
            position: "g:1".into(),
            version: "0.1.0".into(),
        }),
        tried_at: "2030-01-01T00:00:00.000Z".into(),
    };
    let ids = |info: &BackupInfo| {
        let all = info.together.iter();
        all.map(|one| one.backup.as_ref().map(|one| one.id.clone()))
            .collect::<Vec<_>>()
    };
    let sweep = writer.backups();
    assert_eq!(ids(&sweep.join(&info.id, member(None)).unwrap()), [None]);
    for id in ["一つ目", "二つ目"] {
        assert_eq!(
            ids(&sweep.join(&info.id, member(Some(id))).unwrap()),
            [Some("一つ目".into())]
        );
    }
    assert!(matches!(
        sweep.join(&Ulid::from_number(1).to_string(), member(None)),
        Err(StoreError::NoBackup)
    ));
    // 消去と掃除も、同じ記録を書き直す。重ねない
    let sweeping = writer.result_store().start_sweeping().unwrap();
    let busy = sweep.join(&info.id, member(None));
    assert!(matches!(busy, Err(StoreError::BackupRunning)));
    drop(sweeping);
    writer
        .redact(super::redact::wish(super::redact::SECRET))
        .unwrap();
    let listed = backups(&place.root).unwrap();
    let mut all = listed.iter();
    let mine = all.find(|one| one.id.to_string() == info.id).unwrap();
    let kept = mine.info.as_ref().unwrap();
    assert!(kept.digest != info.digest, "控えの中を直した");
    assert_eq!(ids(kept), [Some("一つ目".into())]);
    assert_eq!(sweep.verify(mine.id).unwrap(), 0);
}
