//! 日ごとの控え。時計と日の決め方を渡すので、実際の日付に頼らない。中身は架空。

use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::channel;

use acz_store::{BackupInfo, IdError, Reader, Ready, Secrets, Source, Wish};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;

/// 2030年1月1日0時（UTC）
const BASE: i64 = 1_893_456_000_000;
const HOUR: i64 = 3_600_000;

/// 2030年1月の日と時刻（UTC）。0日より前は、前の年
fn at(day: i64, hour: i64, minute: i64) -> u64 {
    (BASE + (day - 1) * 24 * HOUR + hour * HOUR + minute * 60_000) as u64
}

/// UTCより9時間進んだ所の暦
fn east(at: &str) -> Day {
    let number = |from: usize, to: usize| at[from..to].parse::<u16>().unwrap();
    let (year, month) = (i32::from(number(0, 4)), number(5, 7) as u8);
    let (day, hour) = (number(8, 10) as u8, number(11, 13));
    let same = Day::new(year, month, day).unwrap();
    if hour < 15 {
        return same;
    }
    let next = Day::new(year, month, day + 1);
    next.or_else(|| Day::new(year, month + 1, 1)).unwrap()
}

#[derive(Clone)]
struct Clock(Arc<AtomicU64>, Arc<AtomicU64>);

impl Source for Clock {
    fn now_ms(&mut self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    fn random(&mut self) -> Result<[u8; 10], IdError> {
        let mut bytes = [0; 10];
        bytes[2..].copy_from_slice(&self.1.fetch_add(1, Ordering::SeqCst).to_be_bytes());
        Ok(bytes)
    }
}

struct Place {
    writer: Writer,
    root: DataRoot,
    clock: Clock,
    daily: Daily,
    dir: TempDir,
}

fn place(now: u64) -> Place {
    let dir = tempfile::tempdir().unwrap();
    let root = DataRoot::new(dir.path().join("data")).unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    let clock = Clock(Arc::new(now.into()), Arc::default());
    let writer = Writer::create(&root, clock.clone()).unwrap();
    let daily = Daily::new(Changes::default(), Arc::new(east));
    Place {
        writer,
        root,
        clock,
        daily,
        dir,
    }
}

impl Place {
    fn set(&self, now: u64) {
        self.clock.0.store(now, Ordering::SeqCst);
    }

    /// Turnの準備の前に呼び、裏の仕事が終わるのを待つ
    fn turn(&mut self) {
        self.daily.before_turn(&mut self.writer);
        self.daily.wait();
    }

    fn take(&mut self, reason: BackupReason) -> BackupInfo {
        let started = self.writer.start_backup(None, reason).unwrap();
        started.finish().unwrap()
    }

    /// 使える控えを作ったわけ。古い順
    fn made(&self) -> Vec<BackupReason> {
        let listed = backups(&self.root).unwrap().into_iter();
        listed.map(|one| one.info.unwrap().reason).collect()
    }

    fn notices(&self) -> Vec<(String, Value)> {
        let (notices, _) = Reader::open(&self.root)
            .unwrap()
            .notices(false, 100)
            .unwrap();
        let mut all: Vec<_> = notices
            .into_iter()
            .map(|one| (one.kind, one.body))
            .collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }

    fn status(&mut self) -> Status {
        let now = self.writer.stamp();
        self.daily.status(&self.root, &now).unwrap()
    }

    fn before_finish(&self, hook: impl Fn() -> Result<(), StoreError> + Send + 'static) {
        *lock(&self.daily.0.before_finish) = Some(Box::new(hook));
    }
}

use BackupReason::{Asked, BeforeRestore, Daily as EveryDay};

/// 日はPCの暦で数える。同じ日には一つで、日が替わると、次を作る
#[test]
fn one_backup_is_made_for_each_local_day() {
    let mut place = place(at(10, 14, 0));
    place.turn();
    place.set(at(10, 14, 59));
    place.turn();
    assert_eq!(place.made(), [EveryDay]);
    // UTCでは同じ日でも、PCでは次の日
    place.set(at(10, 15, 0));
    place.turn();
    assert_eq!(place.made(), [EveryDay, EveryDay]);
    // サーバーを始め直しても、今日の分は作り直さない
    place.daily = Daily::new(Changes::default(), Arc::new(east));
    place.turn();
    assert_eq!(place.made().len(), 2);
    assert_eq!(place.notices(), []);
}

/// 写している間に、ほかの会話がその日の最初のTurnを始めても、控えは一つ
#[test]
fn two_starts_at_once_make_one_backup() {
    let mut place = place(at(10, 1, 0));
    let (go, wait) = channel::<()>();
    place.before_finish(move || {
        wait.recv().unwrap();
        Ok(())
    });
    place.daily.before_turn(&mut place.writer);
    place.daily.before_turn(&mut place.writer);
    // 二つ作っていても、止まらずに終わる
    go.send(()).unwrap();
    go.send(()).unwrap();
    place.daily.wait();
    assert_eq!(place.made(), [EveryDay]);
}

/// 作れなくても戻る。知らせは一日に一度で、次の時に、もう一度試す
#[test]
fn a_backup_that_fails_is_told_once_and_tried_again_later() {
    let mut place = place(at(10, 1, 0));
    let tries = Arc::new(AtomicUsize::new(0));
    let fault = Arc::new(AtomicU8::new(1));
    let (counted, broken) = (tries.clone(), fault.clone());
    place.before_finish(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        match broken.load(Ordering::SeqCst) {
            1 => Err(StoreError::Io(std::io::ErrorKind::StorageFull.into())),
            2 => panic!("架空の異常"),
            _ => Ok(()),
        }
    });
    let told = || vec![("backup_failed".to_owned(), json!({ "why": "no_space" }))];
    place.turn();
    // 同じ時の間は、試さない
    place.turn();
    assert_eq!(tries.load(Ordering::SeqCst), 1);
    assert_eq!(place.notices(), told());
    assert_eq!(place.status().failed, Some("no_space"));

    // 控えの処理の中の異常も、呼んだ側には出ない
    fault.store(2, Ordering::SeqCst);
    place.set(at(10, 2, 0));
    place.turn();
    place.turn();
    assert_eq!(tries.load(Ordering::SeqCst), 2);
    assert_eq!(place.status().failed, Some("internal"));
    assert_eq!(place.notices(), told());
    assert_eq!(place.made(), []);

    fault.store(0, Ordering::SeqCst);
    place.set(at(10, 3, 0));
    place.turn();
    assert_eq!(place.made(), [EveryDay]);
    let status = place.status();
    assert_eq!((status.failed, status.last.is_some()), (None, true));
}

/// 今日の分があれば作らないが、掃除はする
#[test]
fn old_backups_are_removed_on_the_first_turn_of_the_day() {
    let mut place = place(at(-60, 1, 0));
    place.take(EveryDay);
    place.set(at(-59, 1, 0));
    place.take(EveryDay);
    place.set(at(10, 1, 0));
    place.take(Asked);
    place.turn();
    // 前の月の分は、月の初めの一つを残す
    assert_eq!(place.made(), [EveryDay, Asked]);
}

/// 戻す前に取ったものは、今日の分に数えない
#[test]
fn a_backup_from_before_a_restore_is_not_todays() {
    let mut place = place(at(10, 1, 0));
    place.take(BeforeRestore);
    place.turn();
    assert_eq!(place.made(), [BeforeRestore, EveryDay]);
}

/// 書き出しの間は掃除できない。次の準備で行う
#[test]
fn cleaning_that_meets_an_export_is_done_later() {
    let mut place = place(at(-60, 1, 0));
    place.take(EveryDay);
    place.set(at(-59, 1, 0));
    place.take(EveryDay);
    place.set(at(10, 1, 0));
    let export = place.writer.start_export(&place.dir.path().join("out"));
    let export = export.unwrap();
    place.turn();
    assert_eq!(place.made(), [EveryDay; 3]);
    drop(export);
    place.turn();
    assert_eq!(place.made(), [EveryDay; 2]);
    assert_eq!(place.notices(), []);
}

/// 消去の間は作り始められない。知らせずに、次の準備で作る
#[test]
fn a_backup_that_meets_an_erasure_is_made_later() {
    let mut place = place(at(10, 1, 0));
    let secret = "kakuu-no-kagi-abcdefgh12345678";
    let notice = Notice {
        kind: "agent".into(),
        thread: None,
        body: json!({ "text": secret }),
        once: None,
    };
    place.writer.tell_once(&notice).unwrap();
    let wish = Wish {
        op: "01QAP30VM0M9AH7HZ0YVNAG2HM".parse().unwrap(),
        secrets: Secrets::new([secret.to_owned()]).unwrap(),
        reason: None,
        by: Some("wmh:actor/1".into()),
        continues: None,
        accept_unreachable: false,
        shown: None,
        attachments: vec![],
    };
    let Ready::Go(erasing) = place.writer.redactor().prepare(wish).unwrap() else {
        panic!("消すものがある")
    };
    place.turn();
    assert_eq!(place.made(), []);
    assert_eq!(place.status().failed, Some("busy"));
    assert!(place.notices().iter().all(|one| one.0 == "agent"));
    drop(erasing);
    place.turn();
    assert_eq!(place.made(), [EveryDay]);
}

/// 使えない控えと壊れて移したDBは、消さずに、一度ずつ知らせる
#[test]
fn what_cannot_be_read_is_kept_and_told() {
    let mut place = place(at(9, 1, 0));
    let old = place.take(EveryDay);
    let body = place
        .root
        .sky()
        .join("backup")
        .join(format!("{}.sqlite3.gz", old.id));
    let mut bytes = std::fs::read(&body).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&body, bytes).unwrap();
    let moved = "01QAP30VM0M9AH7HZ0YVNAG2HK";
    let folder = place.root.sky().join(format!("broken-{moved}"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("acz.sqlite3"), "架空").unwrap();

    place.set(at(10, 1, 0));
    place.turn();
    // 裏で見つけた分は、実行係がなければ、次の準備で書く
    place.turn();
    let told = vec![
        ("backup_broken".to_owned(), json!({ "id": moved })),
        ("backup_unusable".to_owned(), json!({ "id": old.id })),
    ];
    assert_eq!(place.notices(), told);
    let status = place.status();
    assert_eq!((status.unusable, status.broken), (1, 1));
    place.set(at(11, 1, 0));
    place.turn();
    place.turn();
    assert_eq!(place.notices(), told);
    assert!(body.exists() && folder.exists());
}
