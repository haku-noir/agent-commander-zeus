//! いろいろな状態の控えから戻しても、規則の側が食い違いなく読めること（ACZ-42、ACZ-43、ACZ-44）。
//!
//! 規則の性質の試験と同じ操作の列を、本物のDBに保存しながら流す。途中で控えを取り、列が終わったら、
//! 会話を一つ消したり、今のDBを壊したりしてから戻す。送信済み、不明、差し込み中、送り直しなどを含む。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use acz_rules::*;

use super::same::world::{Asked, Beside, explore};
use super::same::{BoardStore, Kinds, RealDb};
use crate::tests::restore;
use crate::turns::whole_board;
use crate::{BackupInfo, BackupReason, RestoreFrom, StoreError, SystemSource, Ulid, Writer};

/// 種ごとに流す列の数
const CASES: u32 = 6;

struct Restoring {
    db: RealDb,
    case: u64,
    saves: u64,
    backup: Option<BackupInfo>,
}

impl Beside for Restoring {
    fn asked(&mut self, before: &BoardStore, asked: Asked<'_>, now: Time, ids: &mut u128) {
        self.db.asked(before, asked, now, ids);
    }

    fn saved(&mut self, saves: &[BoardSave], after: &mut BoardStore, ids: &mut u128) {
        self.db.saved(saves, after, ids);
        self.saves += 1;
        // 差し込み中と不明は、まれか短い。列の一部では、そこを待って取る
        let had = |wanted: fn(&Save) -> bool| {
            let mut saves = saves.iter();
            saves.any(|s| matches!(s, BoardSave::Thread(_, save) if wanted(save)))
        };
        let here = match self.case % 4 {
            0 => had(|s| matches!(s, Save::AddSteer { .. })),
            1 => had(|s| matches!(s, Save::MarkUnknown { .. })),
            _ => self.saves >= 9 + self.case % 7 * 8,
        };
        if self.backup.is_none() && here {
            let started = self.db.writer().start_backup(None, BackupReason::Daily);
            let made = started.unwrap().finish().unwrap();
            // 控えもIDを使うので、規則の側も、その後から数える
            *ids = (*ids).max(made.id.parse::<Ulid>().unwrap().number());
            self.backup = Some(made);
        }
    }

    fn unchanged(&mut self, ids: &mut u128) {
        self.db.unchanged(ids);
    }

    fn spend(&mut self, permit: &WritePermit) -> Option<bool> {
        self.db.spend(permit)
    }

    fn tends_all(&self) -> bool {
        self.db.tends_all()
    }
}

/// 列が終わったときに戻す
impl Drop for Restoring {
    fn drop(&mut self) {
        if let Some(info) = self.backup.take()
            && !std::thread::panicking()
        {
            self.go_back(&info);
        }
    }
}

fn last_numbers(writer: &Writer) -> BTreeMap<String, i64> {
    let sql = "SELECT thread_id, max(number) FROM turns GROUP BY thread_id";
    let mut read = writer.conn.prepare(sql).unwrap();
    let found = read.query_map([], |row| Ok((row.get(0)?, row.get(1)?)));
    found.unwrap().map(Result::unwrap).collect()
}

impl Restoring {
    fn go_back(&mut self, info: &BackupInfo) {
        let root = self.db.place.root.clone();
        let mut gone = None;
        if !self.case.is_multiple_of(3) {
            let who = ThreadId(u128::from(self.case % 3));
            let id = Ulid::from_number(who.0).to_string();
            let erase = |tx: &mut crate::WriteTx<'_>| {
                tx.conn()
                    .execute("INSERT INTO erase_gate DEFAULT VALUES", [])?;
                crate::reapply::erase_talk(tx.conn(), &id, "2030-01-01T00:00:00.000Z")?;
                tx.conn().execute("DELETE FROM erase_gate", [])?;
                Ok::<_, StoreError>(())
            };
            self.db.writer().change(erase).unwrap();
            self.db.saw("会話を消した");
            gone = Some(who);
        }
        let used = last_numbers(self.db.writer());
        self.db.writer = None;
        if self.case.is_multiple_of(2) {
            let mut bytes = std::fs::read(root.db()).unwrap();
            bytes[..3000].fill(9);
            std::fs::write(root.db(), bytes).unwrap();
            self.db.saw("壊れていた");
        }
        let from = RestoreFrom::Here(info.id.parse().unwrap());
        let done = restore(&root, SystemSource, &from, None, false).unwrap();
        assert!(!done.accepted_loss);

        let mut writer = Writer::open(&root, SystemSource).unwrap();
        let board = whole_board(&writer.conn);
        for who in [1, 2, 3].map(ThreadId) {
            let thread = &board.seat(who).unwrap().thread;
            let wait = matches!(next_step(thread, Time(i64::MAX)), NextStep::Wait(_));
            assert!(wait, "{who:?} が、止まっていない");
            assert!(gone != Some(who) || thread.gone());
        }
        assert_eq!(writer.startable().unwrap().ready, []);
        for (what, sql) in [
            ("送信済み", "turns WHERE state = 'sent'"),
            ("不明", "turns WHERE state = 'unknown'"),
            ("差し込み中", "turn_inputs WHERE steer_state = 'saving'"),
            (
                "送り直し",
                "turn_inputs WHERE resent_from IS NOT NULL AND withdrawn_at IS NULL",
            ),
            (
                "移した入力",
                "turn_inputs WHERE moved_from IS NOT NULL AND withdrawn_at IS NULL",
            ),
        ] {
            let sql = format!("SELECT count(*) FROM {sql}");
            let found: i64 = writer.conn.query_row(&sql, [], |row| row.get(0)).unwrap();
            if found > 0 {
                self.db.saw(what);
            }
        }
        // 移した先は、使ったどの番号よりも大きい
        let sql = "SELECT thread_id, min(turn) FROM turn_inputs
                   WHERE moved_from IS NOT NULL AND withdrawn_at IS NULL GROUP BY thread_id";
        let mut read = writer.conn.prepare(sql).unwrap();
        let moved = read.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)));
        for one in moved.unwrap() {
            let (thread, turn): (String, i64) = one.unwrap();
            assert!(turn > used[&thread], "{thread} の {turn} は、使った番号");
        }
        self.db.saw("戻した");
    }
}

#[test]
fn any_state_is_restored_in_a_form_the_rules_can_read() {
    let kinds = Kinds::default();
    let runs: [(u8, &[&str]); 7] = [
        (11, &["steer", "steer-lost", "late-proof"]),
        (12, &["crash", "write-any", "commit", "resolve"]),
        (13, &["chat", "complete", "check"]),
        (14, &["steer", "planned-stop", "interrupt"]),
        (15, &["arrive", "crash", "user-drop"]),
        (16, &["self-start", "hold", "chat"]),
        (17, &["rewind", "chat", "complete"]),
    ];
    std::thread::scope(|all| {
        for (seed, often) in runs {
            let kinds = &kinds;
            let case = AtomicU64::new(u64::from(seed) * 1000);
            all.spawn(move || {
                explore(seed, often, CASES, || {
                    let case = case.fetch_add(1, Ordering::Relaxed);
                    Box::new(Restoring {
                        db: RealDb::new(kinds.clone(), case),
                        case,
                        saves: 0,
                        backup: None,
                    })
                })
            });
        }
    });
    let kinds = kinds.lock().unwrap();
    for name in [
        "戻した",
        "壊れていた",
        "会話を消した",
        "送信済み",
        "不明",
        "差し込み中",
        "送り直し",
        "移した入力",
    ] {
        assert!(kinds.contains_key(name), "{name} を試していない: {kinds:?}");
    }
}
