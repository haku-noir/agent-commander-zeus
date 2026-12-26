//! 控えから戻す（ACZ-42、ACZ-43、ACZ-44）。

use std::collections::{BTreeMap, BTreeSet};

use acz_rules::{Hold, NextStep, ThreadId, Time, next_step};

use super::backup::take;
use super::results::long;
use super::*;
use crate::turns::whole_board;
use crate::{
    BackupInfo, BackupReason, DataLack, Listed, MarksLack, NOTE_ITEMS, Previous, Reapplied,
    RestoreFrom, RestoreNote, Restored, Unsure, backups, broken_dbs,
};

/// `#名前` を26文字のULIDに、`@数` を時刻にする。ULIDにない文字は、似た数字に替える
pub(super) fn fill(sql: &str) -> String {
    let mut out = String::new();
    let mut in_name = false;
    for c in sql.chars() {
        in_name = c == '#' || (in_name && c.is_ascii_alphanumeric());
        out.push(match c.to_ascii_uppercase() {
            _ if !in_name => c,
            'I' | 'L' => '1',
            'O' => '0',
            'U' => 'V',
            upper => upper,
        });
    }
    crate::table_tests::fill(&out)
}

/// 会話の番号
fn talk_id(name: &str) -> ThreadId {
    let id: Ulid = fill(&format!("#{name}")).parse().unwrap();
    ThreadId(id.number())
}

/// 規則の側で読めて、止めてある
#[track_caller]
fn readable_and_stopped(place: &Place, talks: &[&str]) {
    let board = whole_board(&place.direct());
    for name in talks {
        let seat = board.seat(talk_id(name)).unwrap();
        let next = next_step(&seat.thread, Time(0));
        assert!(matches!(next, NextStep::Wait(_)), "{name}: {next:?}");
        assert!(seat.thread.holds().contains(Hold::Recovery), "{name}");
    }
}

pub(super) fn go(writer: &mut Writer, sql: &str) {
    let done = writer.change(|tx| Ok::<_, StoreError>(tx.conn().execute_batch(&fill(sql))?));
    done.unwrap_or_else(|error| panic!("{error}\n{sql}"));
}

/// 口を開けて行う
pub(super) fn erase(writer: &mut Writer, sql: &str) {
    go(
        writer,
        &format!("INSERT INTO erase_gate DEFAULT VALUES; {sql}; DELETE FROM erase_gate"),
    );
}

/// 会話を消す
pub(super) fn erase_talk(writer: &mut Writer, thread: &str) {
    let done = writer.change(|tx| {
        tx.conn()
            .execute("INSERT INTO erase_gate DEFAULT VALUES", [])?;
        crate::reapply::erase_talk(tx.conn(), &fill(thread), "2030-01-01T00:00:59.000Z")?;
        tx.conn().execute("DELETE FROM erase_gate", [])?;
        Ok::<_, StoreError>(())
    });
    done.unwrap();
}

pub(super) fn waiting(thread: &str, number: u64) -> String {
    format!(
        "INSERT INTO turns (thread_id, number, state, created_at) VALUES ('#{thread}', {number}, 'waiting', '@1');
         INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
             VALUES ('#i{thread}{number}', '#{thread}', {number}, 'user', '入力{number}', '@1');"
    )
}

fn sent(thread: &str, number: u64) -> String {
    format!(
        "UPDATE turns SET state = 'sent', sent_at = '@2', tokens = '[\"#t\"]',
             answer_order = (SELECT ifnull(max(answer_order), 0) + 1 FROM turns WHERE thread_id = '#{thread}')
             WHERE thread_id = '#{thread}' AND number = {number};
         UPDATE turns SET received_at = '@3' WHERE thread_id = '#{thread}' AND number = {number};"
    )
}

pub(super) fn done(thread: &str, number: u64) -> String {
    format!(
        "{} UPDATE turns SET state = 'completed', ended_at = '@4' WHERE thread_id = '#{thread}' AND number = {number};",
        sent(thread, number)
    )
}

pub(super) const ALLOW: &str = r#"{"all":"allow"}"#;
pub(super) const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;

/// 控えの前の状態。四つの会話がある
///
/// - a：Turn 1が終わり、2と3が待っている。bへ、まだ読まれていない依頼がある
/// - b：Turn 1が終わり、aからの依頼がTurn 2で待っている。cへ、読まれた質問がある
/// - c：Turn 1が終わり、2に応答中で、差し込みがある
/// - d：まだ何も送っていない
pub(super) fn story() -> (Place, BackupInfo) {
    let place = empty();
    let mut writer = Writer::create(&place.root, SystemSource).unwrap();
    let mut sql = String::from(
        "INSERT INTO workspaces (id, name, kind, path, path_key, created_at) VALUES ('#w', '写真', 'folder', 'p', 'p', '@0');
         INSERT INTO profiles (id, name, created_at) VALUES ('#p', 'リード', '@0');
         INSERT INTO profile_versions VALUES ('#p', 1, '', '', '{}', '{}', '[]', '{}', '@0');",
    );
    for thread in ["a", "b", "c", "d"] {
        sql += &format!(
            "INSERT INTO threads (id, title, workspace_id, profile_id, ai, created_at)
                 VALUES ('#{thread}', '題{thread}', '#w', '#p', '{ALLOW}', '@0');"
        );
    }
    for thread in ["a", "b", "c"] {
        sql += &waiting(thread, 1);
        sql += &done(thread, 1);
        sql += &format!(
            "INSERT INTO events (id, thread_id, turn, kind, at, text) VALUES ('#e{thread}', '#{thread}', 1, 'agent', '@3', '発言{thread}');
             INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at) VALUES ('#{thread}', 1, '{{\"x\":\"現在地{thread}\"}}', 'agent', 1, 0, 0, '@4');
             INSERT INTO given_texts VALUES ('#g{thread}', randomblob(32), '引き継ぎ{thread}', '@1');
             INSERT INTO given_items (thread_id, turn, position, how, ref, enforced_ai) VALUES ('#{thread}', 1, 1, 'given', 'wmh:doc/1', '{ALLOW}');
             INSERT INTO given_items (thread_id, turn, position, how, text_id) VALUES ('#{thread}', 1, 2, 'given', '#g{thread}');
             INSERT INTO turn_files VALUES ('#{thread}', 1, 'ファイル{thread}');
             INSERT INTO sessions (id, thread_id, provider, provider_session_id, workspace_id, pid, pid_started, created_at)
                 VALUES ('#s{thread}', '#{thread}', 'claude', '会話{thread}', '#w', 40, 41, '@1');"
        );
    }
    sql += &(waiting("a", 2) + &waiting("a", 3) + &waiting("c", 2) + &sent("c", 2));
    let message = |id: &str, kind: &str, from: &str, to: &str| {
        format!(
            "INSERT INTO messages (id, kind, from_thread, from_turn, reply_thread, to_thread, body, written_reads, stage, created_at)
                 VALUES ('#{id}', '{kind}', '#{from}', 1, '#{from}', '#{to}', '本文{id}', 0, 'open', '@5');"
        )
    };
    sql += &(message("m", "request", "a", "b") + &message("q", "question", "b", "c"));
    sql += "INSERT INTO turns (thread_id, number, state, created_at) VALUES ('#b', 2, 'waiting', '@5');
         INSERT INTO turn_inputs (id, thread_id, turn, kind, from_thread, message_id, written_turn, written_reads, created_at)
             VALUES ('#im', '#b', 2, 'request', '#a', '#m', 1, 0, '@5');
         INSERT INTO turn_inputs (id, thread_id, turn, kind, from_thread, message_id, written_turn, written_reads,
                 delivery, token, steer_state, created_at)
             VALUES ('#iq', '#c', 2, 'question', '#b', '#q', 1, 0, 'steer', '#k', 'saving', '@5');
         UPDATE turn_inputs SET steer_state = 'read' WHERE id = '#iq';
         INSERT INTO repositories VALUES ('r1', NULL, 'private', 'confirm', NULL, NULL);
         INSERT INTO repositories VALUES ('r2', NULL, 'private', 'confirm', NULL, NULL);
         INSERT INTO repositories VALUES ('r3', NULL, 'private', 'listed', '[\"main\",\"dev\"]', NULL);
         INSERT INTO push_grants VALUES ('#pg', 'r1', 'origin', 'main', NULL, '@1', '@30', NULL);
         INSERT INTO clearances VALUES ('#cl', '#a', 'codex', '[[1,1]]', '[]', 'wmh:actor/1', '@1', NULL, NULL);
         INSERT INTO approvals (id, thread_id, turn, kind, subject, state, created_at) VALUES ('#k1', '#a', 1, 'ask', '{}', 'waiting', '@5');
         INSERT INTO approvals (id, thread_id, turn, kind, subject, state, repository_id, remote, commits, findings, send_state, created_at, decided_at)
             VALUES ('#k2', '#a', 1, 'push', '{}', 'allowed', 'r1', 'origin', '[\"c\"]', '[]', 'sending', '@5', '@6');
         INSERT INTO browsers VALUES ('#br1', '机', zeroblob(32), '@1', '@1'), ('#br2', '電話', randomblob(32), '@1', '@1');
         INSERT INTO scan_words VALUES ('#sw1', 'video', '前の語', '@1');
         INSERT INTO path_rules VALUES ('k1', 'p1', '{\"all\":\"allow\"}', '@1');
         INSERT INTO tool_classes VALUES ('道具', 'read', '@1');
         INSERT INTO settings VALUES ('k', '1', '@1');
         INSERT INTO requests VALUES ('01JZZZZZZZ0000000000000009', 'send', zeroblob(32), '[]', '@1');
         INSERT INTO changes (type, thread_id, op_id, at) VALUES ('redacted', '#a', 'op', '@6');";
    go(&mut writer, &sql);
    let kept = writer.result_store().keep(&long()).unwrap();
    let talk = fill("#a").parse().unwrap();
    writer
        .change(|tx| tx.add_tool_result(talk, 1, &json!({}), &kept))
        .unwrap();
    let info = take(&mut writer);
    (place, info)
}

/// 控えの後にすること。会話を続け、厳しくし、消す
pub(super) fn later(place: &Place) {
    let mut writer = place.open().unwrap();
    let writer = &mut writer;
    // 待っていたTurnを送り、続けて新しいTurnを作る
    go(
        writer,
        &(done("a", 2) + &done("a", 3) + &waiting("a", 4) + &done("a", 4)),
    );
    go(
        writer,
        &(waiting("d", 1) + &done("d", 1) + "UPDATE threads SET rev = 30 WHERE id = '#d';"),
    );
    go(
        writer,
        &format!(
            "UPDATE threads SET ai = '{NO_CODEX}' WHERE id = '#b';
             UPDATE given_items SET enforced_ai = '{{\"all\":\"deny\"}}' WHERE thread_id = '#b' AND position = 1;"
        ),
    );
    erase_talk(writer, "#c");
    erase(
        writer,
        "UPDATE events SET text = '［消去］した発言a' WHERE id = '#ea';
         UPDATE threads SET title = '［消去］' WHERE id = '#a';
         UPDATE requests SET digest = NULL",
    );
    go(
        writer,
        "UPDATE repositories SET frozen_at = '@9' WHERE id = 'r1';
         UPDATE repositories SET push_policy = 'deny' WHERE id = 'r2';
         UPDATE repositories SET push_refs = '[\"main\"]' WHERE id = 'r3';
         INSERT INTO repositories VALUES ('r4', NULL, NULL, 'deny', NULL, NULL);
         DELETE FROM browsers WHERE id = '#br1';
         INSERT INTO scan_words VALUES ('#sw2', 'video', '後の語', '@9');
         INSERT INTO path_rules VALUES ('k2', 'p2', '{\"all\":\"deny\"}', '@9');
         UPDATE path_rules SET ai = '{\"all\":\"deny\"}' WHERE path_key = 'k1';
         UPDATE tool_classes SET class = 'external';
         INSERT INTO profile_versions VALUES ('#p', 2, '', '', '{}', '{}', '[]', '{}', '@9');
         INSERT INTO changes (type, thread_id, op_id, at) VALUES ('redacted', '#a', 'op', '@6');",
    );
}

pub(super) fn id(info: &BackupInfo) -> RestoreFrom {
    RestoreFrom::Here(info.id.parse().unwrap())
}

pub(super) fn back(place: &Place, info: &BackupInfo) -> Result<Restored, StoreError> {
    restore(
        &place.root,
        SystemSource,
        &id(info),
        Some("wmh:actor/1"),
        false,
    )
}

/// 利用者が取った、最も古い控えから戻す
pub(super) fn again(root: &DataRoot, accept_loss: bool) -> Result<Restored, StoreError> {
    let all = backups(root).unwrap().into_iter();
    let mut daily = all.filter(|one| one.info.as_ref().unwrap().reason == BackupReason::Daily);
    let from = RestoreFrom::Here(daily.next().unwrap().id);
    restore(root, SystemSource, &from, None, accept_loss)
}

/// 利用者が取った、最も新しい控えから戻す
pub(super) fn last(root: &DataRoot) -> Result<Restored, StoreError> {
    let all = backups(root).unwrap().into_iter();
    let mut daily = all.filter(|one| one.info.as_ref().unwrap().reason == BackupReason::Daily);
    let from = RestoreFrom::Here(daily.next_back().unwrap().id);
    restore(root, SystemSource, &from, None, false)
}

/// 本体の初めを壊す
pub(super) fn break_db(place: &Place) {
    let mut bytes = fs::read(place.root.db()).unwrap();
    bytes[..3000].iter_mut().for_each(|byte| *byte = !*byte);
    fs::write(place.root.db(), bytes).unwrap();
}

pub(super) fn text(place: &Place, sql: &str) -> String {
    let sql = fill(sql);
    let read = |row: &rusqlite::Row<'_>| row.get::<_, Option<String>>(0);
    let found = place.direct().query_row(&sql, [], read).unwrap();
    found.unwrap_or_else(|| "なし".into())
}

pub(super) fn numbers(place: &Place, sql: &str) -> Vec<i64> {
    let conn = place.direct();
    let mut read = conn.prepare(&fill(sql)).unwrap();
    let found = read.query_map([], |row| row.get(0)).unwrap();
    found.map(Result::unwrap).collect()
}

/// これまでに使った番号の、最も大きいもの
#[derive(Default)]
pub(super) struct Used {
    turns: BTreeMap<String, i64>,
    numbers: i64,
}

impl Used {
    pub(super) fn note(&mut self, place: &Place) {
        let conn = place.direct();
        let mut read = conn
            .prepare("SELECT thread_id, max(number) FROM turns GROUP BY thread_id")
            .unwrap();
        let rows = read.query_map([], |row| Ok((row.get(0)?, row.get(1)?)));
        for row in rows.unwrap() {
            let (thread, number): (String, i64) = row.unwrap();
            let most = self.turns.entry(thread).or_default();
            *most = number.max(*most);
        }
        let sql = "SELECT max(max(rev), (SELECT max(seq) FROM sqlite_sequence WHERE name = 'changes')) FROM threads";
        self.numbers = self.numbers.max(numbers(place, sql)[0]);
    }

    /// 戻した直後。控えにあった番号のほかは、使ったどの番号よりも大きい
    #[track_caller]
    pub(super) fn check(&self, place: &Place, in_backup: &BTreeMap<String, i64>) {
        for (thread, most) in &self.turns {
            let old = in_backup.get(thread).copied().unwrap_or(0);
            let sql =
                format!("SELECT number FROM turns WHERE thread_id = '{thread}' AND number > {old}");
            for new in numbers(place, &sql) {
                assert!(new > *most, "{thread}：{new} は、{most} までに使った");
            }
            let sql =
                format!("SELECT ifnull(max(last), 0) FROM lost_turns WHERE thread_id = '{thread}'");
            assert!(
                numbers(place, &sql)[0].max(old) >= *most,
                "{thread}：次の番号が重なる"
            );
        }
        assert!(numbers(place, "SELECT min(rev) FROM threads")[0] > self.numbers);
    }
}

pub(super) fn numbers_in(info: &BackupInfo, place: &Place) -> BTreeMap<String, i64> {
    // 控えの中の番号は、`story` で決まっている
    assert_eq!(info.counts["turns"], 7);
    let _ = place;
    [("a", 3), ("b", 2), ("c", 2), ("d", 0)]
        .map(|(thread, number)| (fill(&format!("#{thread}")), number))
        .into()
}

/// 戻した後に、いつも成り立つこと
#[track_caller]
pub(super) fn sound(place: &Place) {
    readable_and_stopped(place, &["a", "b", "d"]);
    for (what, sql) in [
        (
            "Session",
            "SELECT count(*) FROM sessions WHERE ended_at IS NULL OR pid IS NOT NULL",
        ),
        (
            "まとめての許し",
            "SELECT count(*) FROM push_grants WHERE revoked_at IS NULL",
        ),
        (
            "見て許した範囲",
            "SELECT count(*) FROM clearances WHERE ended_at IS NULL",
        ),
        (
            "許可待ち",
            "SELECT count(*) FROM approvals WHERE state = 'waiting' OR send_state = 'sending'",
        ),
        ("口", "SELECT count(*) FROM erase_gate"),
        (
            "準備中",
            "SELECT count(*) FROM turns WHERE prep_id IS NOT NULL",
        ),
        (
            "止めていない会話",
            "SELECT count(*) FROM threads WHERE deleted_at IS NULL AND id NOT IN (
             SELECT thread_id FROM thread_holds WHERE reason = 'recovery')",
        ),
    ] {
        assert_eq!(numbers(place, sql), [0], "{what}");
    }
}

/// `later` の後の控えから戻したときの、当て直しがそろっているか
#[track_caller]
pub(super) fn strict(place: &Place) {
    assert_eq!(
        text(place, "SELECT ai FROM threads WHERE id = '#b'"),
        NO_CODEX
    );
    let item = "SELECT enforced_ai FROM given_items WHERE thread_id = '#b' AND position = 1";
    assert_eq!(text(place, item), r#"{"all":"deny"}"#);
    // 消した会話の中身は、どの表にも残らない
    assert_ne!(
        text(place, "SELECT deleted_at FROM threads WHERE id = '#c'"),
        "なし"
    );
    for table in [
        "turn_inputs",
        "events",
        "notes",
        "given_items",
        "turn_files",
    ] {
        assert_eq!(
            place.count(&fill(&format!("{table} WHERE thread_id = '#c'"))),
            0,
            "{table}"
        );
    }
    assert_eq!(place.count("given_texts WHERE text LIKE '%引き継ぎc%'"), 0);
    // 消した文
    assert!(text(place, "SELECT text FROM events WHERE id = '#ea'").starts_with("［消去］"));
    assert!(text(place, "SELECT title FROM threads WHERE id = '#a'").starts_with("［消去］"));
    assert_eq!(place.count("requests WHERE digest IS NOT NULL"), 0);
    // リポジトリとブラウザ
    let repository = |id: &str| {
        text(
            place,
            &format!(
                "SELECT ifnull(push_policy, '未定') || iif(frozen_at IS NULL, '', '・凍結') FROM repositories WHERE id = '{id}'"
            ),
        )
    };
    assert_eq!(
        ["r1", "r2", "r3", "r4"].map(repository),
        ["confirm・凍結", "deny", "未定", "deny"]
    );
    assert_eq!(place.count(&fill("browsers WHERE id = '#br1'")), 0);
    assert_eq!(place.count("browsers"), 1);
}

/// 今のDBが読めれば、番号を引き継ぎ、設定も引き継ぐ
#[test]
fn a_readable_database_hands_over_everything() {
    let (place, info) = story();
    later(&place);
    let mut used = Used::default();
    used.note(&place);
    let generation = Reader::open(&place.root).unwrap().generation().unwrap();
    let done = back(&place, &info).unwrap();

    used.check(&place, &numbers_in(&info, &place));
    sound(&place);
    strict(&place);
    assert_eq!((done.skipped, done.accepted_loss), (false, false));
    assert_eq!(done.processes, [(40, 41), (40, 41)]);
    assert_eq!(done.backup, info);
    let opened = Reader::open(&place.root).unwrap().generation().unwrap();
    assert_eq!(done.generation, opened.to_string());
    assert_ne!(opened, generation);

    // aは4まで使った。待っていた2と3は失われ、入力は5と6へ移る
    let lost: Vec<_> = done
        .lost_turns
        .iter()
        .map(|lost| {
            let name = lost.thread.trim_start_matches('0').to_lowercase();
            format!("{name} {}-{}", lost.first, lost.last)
        })
        .collect();
    assert_eq!(lost, ["a 2-2", "a 3-3", "a 4-4", "b 2-2", "d 1-1"]);
    let moved =
        "SELECT turn FROM turn_inputs WHERE thread_id = '#a' AND withdrawn_at IS NULL AND turn > 1";
    assert_eq!(numbers(&place, moved), [5, 6]);
    assert_eq!(
        text(
            &place,
            "SELECT body FROM turn_inputs WHERE moved_from = '#ia3'"
        ),
        "入力3"
    );
    // 依頼の入力も移る。cが消えたので、bが出した質問は終わり、bに知らせる
    let kinds = "SELECT group_concat(kind) FROM (SELECT kind FROM turn_inputs WHERE thread_id = '#b' AND turn = 3 ORDER BY id)";
    assert_eq!(text(&place, kinds), "request,closed");
    assert_eq!(
        text(&place, "SELECT ending FROM messages WHERE id = '#q'"),
        "thread_gone"
    );
    assert_eq!(
        text(&place, "SELECT stage FROM messages WHERE id = '#m'"),
        "open"
    );
    // 更新番号は、使った最も大きい番号の次
    assert_eq!((done.position, used.numbers), (31, 30));

    // 今のDBにあった文と設定は、そのまま引き継ぐ
    assert_eq!(
        text(&place, "SELECT text FROM events WHERE id = '#ea'"),
        "［消去］した発言a"
    );
    assert_eq!(
        (
            place.count("scan_words"),
            place.count("path_rules WHERE ai LIKE '%deny%'")
        ),
        (2, 2)
    );
    assert_eq!(text(&place, "SELECT class FROM tool_classes"), "external");
    let settings = |table: &str, count| Reapplied::Settings {
        table: table.into(),
        count,
    };
    for one in [
        settings("scan_words", 1),
        settings("path_rules", 2),
        settings("tool_classes", 1),
    ] {
        assert!(done.reapplied.contains(&one), "{one:?}");
    }
    assert_eq!(
        (done.changed, done.repositories),
        (vec!["profile_versions".into()], vec!["r3".into()])
    );

    // 戻す前の控えがあり、それからも戻せる
    let Previous::Backup(previous) = done.previous else {
        panic!()
    };
    let previous = RestoreFrom::Here(previous.parse().unwrap());
    let undone = restore(&place.root, SystemSource, &previous, None, false).unwrap();
    assert_eq!((undone.skipped, undone.accepted_loss), (false, false));
    assert_eq!(
        text(
            &place,
            "SELECT state FROM turns WHERE thread_id = '#a' AND number = 4"
        ),
        "completed"
    );
    sound(&place);
}

/// 読めなければ、印から当て直し、番号は上限の先まで飛ばす
#[test]
fn a_broken_database_is_moved_and_the_marks_are_used() {
    for how in ["初め", "半分", "消えた", "空"] {
        let (place, info) = story();
        later(&place);
        let mut used = Used::default();
        used.note(&place);
        match how {
            "初め" => break_db(&place),
            "半分" => {
                let size = fs::metadata(place.root.db()).unwrap().len();
                let file = fs::File::options()
                    .write(true)
                    .open(place.root.db())
                    .unwrap();
                file.set_len(size / 2).unwrap();
            }
            "消えた" => fs::remove_file(place.root.db()).unwrap(),
            _ => fs::write(place.root.db(), "").unwrap(),
        }
        let bytes = fs::read(place.root.db()).ok();
        let done = back(&place, &info).unwrap();
        used.check(&place, &numbers_in(&info, &place));
        sound(&place);
        strict(&place);
        assert_eq!((done.skipped, done.accepted_loss), (true, false), "{how}");
        assert!(done.processes.is_empty());
        // 壊れたものは、移して残す
        match (bytes, &done.previous) {
            (Some(bytes), Previous::Broken(id)) => {
                let moved = place
                    .root
                    .sky()
                    .join(format!("broken-{id}"))
                    .join("acz.sqlite3");
                assert!(fs::read(moved).unwrap() == bytes, "{how}");
                assert_eq!(broken_dbs(&place.root).unwrap().len(), 1);
            }
            (None, Previous::None) => {}
            other => panic!("{how}: {other:?}"),
        }
        // 中身の書けない設定は、変わっていたことだけが分かる
        let changed = [
            "path_rules",
            "profile_versions",
            "scan_words",
            "tool_classes",
        ];
        assert_eq!(done.changed, changed.map(String::from), "{how}");
        assert_eq!(done.repositories, ["r3"]);
        // 開いて、使い続けられる
        let mut writer = place.open().unwrap();
        let next = numbers(
            &place,
            "SELECT max(last) + 9 FROM lost_turns WHERE thread_id = '#d'",
        )[0];
        go(&mut writer, &waiting("d", next as u64));
    }
}

/// 役割の実行設定と権限。`#p` は狭めた、`#q` は広げた、`#r` は片付けた、`#s` は変えていない
fn roles() -> (Place, BackupInfo) {
    let place = empty();
    let mut writer = Writer::create(&place.root, SystemSource).unwrap();
    let version = |profile: &str, version: i64, run: &str, permissions: &str| {
        format!(
            "INSERT INTO profile_versions VALUES ('#{profile}', {version}, '指示{version}', '', '{run}',
                 '{permissions}', '[]', '{{}}', '@{version}');"
        )
    };
    let wide = r#"{"start":["same_workspace"],"stop":["started"],"contact":["starter"]}"#;
    let keys = r#"{"env":["MY_KEY","OTHER"],"web_search":true}"#;
    let mut sql =
        String::from(r#"INSERT INTO settings VALUES ('pass_names', '["AAA","BBB"]', '@0');"#);
    for one in ["p", "q", "r", "s"] {
        sql += &format!(
            "INSERT INTO profiles (id, name, created_at) VALUES ('#{one}', '{one}', '@0');"
        );
        let (run, permissions) = if one == "q" {
            ("{}", "{}")
        } else {
            (keys, wide)
        };
        sql += &version(one, 1, run, permissions);
    }
    go(&mut writer, &sql);
    let info = take(&mut writer);
    let narrow = r#"{"start":["same_workspace"],"stop":["starter"],"contact":["starter"]}"#;
    let sql = version("p", 2, keys, "{}")
        + &version("p", 3, r#"{"env":["other","THIRD"]}"#, narrow)
        + &version("q", 2, keys, wide)
        + r#"UPDATE profiles SET archived_at = '@5' WHERE id = '#r';
             UPDATE settings SET value = '["BBB","CCC"]'"#;
    go(&mut writer, &sql);
    (place, info)
}

const ROLES: &str = "SELECT group_concat(substr(name, 1, 1) || version || permissions || (run ->> 'env')
                         || (run ->> 'web_search') || instructions || ifnull(archived_at, ''), ' ')
                     FROM (SELECT * FROM profiles JOIN profile_versions AS v ON v.profile_id = id
                           WHERE id IN ('#p', '#r', '#s') AND version = (SELECT max(version) FROM profile_versions
                                                                WHERE profile_id = id) ORDER BY id)";

/// ACZ-44：控えの後に狭めた権限と、渡さなくした環境変数は、戻した後も緩まない。広げたものは戻らない
#[test]
fn acz_44_narrowed_roles_stay_narrow() {
    let (place, info) = roles();
    let done = back(&place, &info).unwrap();
    let left = r#"{"contact":["starter"],"start":["same_workspace"]}["OTHER"]0指示1"#;
    let wide = r#"{"start":["same_workspace"],"stop":["started"],"contact":["starter"]}["MY_KEY","OTHER"]1指示1"#;
    let want = |version| format!("p{version}{left} r1{wide}{} s1{wide}", fill("@5"));
    assert_eq!(text(&place, ROLES), want(4), "今の版の次の番号を使う");
    let opened =
        "SELECT group_concat(version || permissions) FROM profile_versions WHERE profile_id = '#q'";
    assert_eq!(text(&place, opened), "1{}");
    let names = "SELECT value FROM settings WHERE key = 'pass_names'";
    assert_eq!(text(&place, names), r#"["BBB"]"#);
    let settings = |table: &str, count| Reapplied::Settings {
        table: table.into(),
        count,
    };
    for one in [settings("profile_versions", 2), settings("settings", 1)] {
        assert!(done.reapplied.contains(&one), "{:?}", done.reapplied);
    }
    // もう一度戻しても、同じ狭さになる
    back(&place, &info).unwrap();
    assert_eq!(text(&place, ROLES), want(5));
    assert_eq!(text(&place, names), r#"["BBB"]"#);
}

/// ACZ-44：承認モードは、控えと今の、多く尋ねる方になる。知らない名前は、最も多く尋ねるものとみなす
#[test]
fn acz_44_the_approval_mode_asks_no_less_than_either() {
    let table = [
        (
            Some("\"auto\""),
            Some("\"request_review\""),
            "\"request_review\"",
            true,
        ),
        (
            Some("\"full_access\""),
            Some("\"turbo\""),
            "\"turbo\"",
            true,
        ),
        (Some("\"auto\""), None, "\"default\"", true),
        (
            Some("\"auto\""),
            Some("\"知らない\""),
            "\"request_review\"",
            true,
        ),
        (Some("\"auto\""), Some("7"), "\"request_review\"", true),
        (None, Some("\"request_review\""), "\"request_review\"", true),
        (None, Some("\"turbo\""), "なし", false),
        (Some("\"default\""), Some("\"turbo\""), "\"default\"", false),
        (
            Some("\"知らない\""),
            Some("\"turbo\""),
            "\"知らない\"",
            false,
        ),
    ];
    let mode = "SELECT max(value) FROM settings WHERE key = 'approval_mode'";
    for (was, now, want, told) in table {
        let place = empty();
        let mut writer = Writer::create(&place.root, SystemSource).unwrap();
        let set = |writer: &mut Writer, value: Option<&str>| {
            let new = value.map(|value| {
                format!("INSERT INTO settings VALUES ('approval_mode', '{value}', '@1');")
            });
            let old = "DELETE FROM settings WHERE key = 'approval_mode';";
            go(writer, &format!("{old}{}", new.unwrap_or_default()));
        };
        set(&mut writer, was);
        let info = take(&mut writer);
        set(&mut writer, now);
        drop(writer);
        let done = back(&place, &info).unwrap();
        assert_eq!(text(&place, mode), want, "{was:?} {now:?}");
        let one = Reapplied::Settings {
            table: "settings".into(),
            count: 1,
        };
        assert_eq!(done.reapplied.contains(&one), told, "{was:?} {now:?}");
    }
}

/// 今のDBを読めなければ、狭めたことは分からない。変わっていたことだけを示す
#[test]
fn a_role_that_cannot_be_compared_is_told_as_changed() {
    let (place, info) = roles();
    break_db(&place);
    let done = back(&place, &info).unwrap();
    for table in ["profile_versions", "settings"] {
        assert!(done.changed.contains(&table.into()), "{:?}", done.changed);
    }
    let last = "SELECT CAST(max(version) AS TEXT) FROM profile_versions";
    assert_eq!(text(&place, last), "1");
}

/// 読めるときも読めないときも、当て直すことは同じ
#[test]
fn both_ways_reapply_the_same() {
    let all = [false, true].map(|broken| {
        let (place, info) = story();
        later(&place);
        if broken {
            break_db(&place);
        }
        let done = back(&place, &info).unwrap();
        let all = done.reapplied.into_iter();
        all.filter(|one| !matches!(one, Reapplied::Settings { .. }))
            .collect::<BTreeSet<_>>()
    });
    assert_eq!(all[0], all[1]);
    assert!(all[0].contains(&Reapplied::Talk { thread: fill("#c") }));
    assert!(all[0].contains(&Reapplied::PushDenied {
        repository: "r4".into()
    }));
}

/// ACZ-42、ACZ-44：どの段で落ちても、前のDBのままか、戻し終わったDBか、もう一度戻すまで開かないかの
/// どれか。使い続けても、もう一度戻しても、番号は重ならず、厳しさも緩まない
#[test]
fn a_kill_at_any_step_never_reuses_a_number() {
    let readable = [
        ("restore:unpacked", "old"),
        ("restore:fixed", "old"),
        ("restore:kept", "old"),
        ("restore:noted", "old"),
        ("restore:copying", "old"),
        ("restore:done", "new"),
    ];
    let broken = [
        ("restore:unpacked", "broken"),
        ("restore:fixed", "broken"),
        ("restore:noted", "broken"),
        ("restore:moved", "broken"),
        ("restore:cleared", "broken"),
        ("restore:done", "new"),
    ];
    std::thread::scope(|scope| {
        for (points, breaks) in [(&readable, false), (&broken, true)] {
            for (point, wanted) in points {
                scope.spawn(move || cut_off_at(point, wanted, breaks));
            }
        }
    });
}

fn cut_off_at(point: &str, wanted: &str, breaks: bool) {
    let (place, info) = story();
    later(&place);
    let mut used = Used::default();
    used.note(&place);
    let before = text(&place, "SELECT generation FROM meta");
    if breaks {
        break_db(&place);
    }
    drop(stopped(&place, "restore", point));
    let in_backup = numbers_in(&info, &place);
    match place.open() {
        Err(error) => {
            // 先頭が壊れたDBは、ACZのものとも分からない
            assert!(
                matches!(error, StoreError::NotAcz | StoreError::Damaged),
                "{point}"
            );
            assert_eq!(wanted, "broken", "{point}");
            if matches!(point, "restore:moved" | "restore:cleared") {
                assert!(matches!(error, StoreError::Damaged), "{point}");
            }
        }
        Ok(mut writer) => {
            let same = text(&place, "SELECT generation FROM meta") == before;
            assert_eq!(if same { "old" } else { "new" }, wanted, "{point}");
            assert!(!place.root.sky().join("restore.part").exists());
            if !same {
                used.check(&place, &in_backup);
                sound(&place);
            }
            // 使い続ける
            let next = "SELECT max(ifnull((SELECT max(number) FROM turns WHERE thread_id = '#d'), 0),
                             ifnull((SELECT max(last) FROM lost_turns WHERE thread_id = '#d'), 0)) + 1";
            let next = numbers(&place, next)[0] as u64;
            go(&mut writer, &(waiting("d", next) + &done("d", next)));
            drop(writer);
            used.note(&place);
        }
    }
    // もう一度、また、もう一度戻す
    for _ in 0..2 {
        let done = back(&place, &info).unwrap();
        used.check(&place, &in_backup);
        sound(&place);
        strict(&place);
        assert!(!done.accepted_loss, "{point}");
        used.note(&place);
    }
}

/// 同じ会話で、値を厳しくし、秘密を消し、会話を消した。どの順でも、どちらから読んでも、消えたままになる
#[test]
fn three_changes_to_the_same_talk_are_all_reapplied() {
    let tighten: &dyn Fn(&mut Writer) = &|writer| {
        go(
            writer,
            &format!("UPDATE threads SET ai = '{NO_CODEX}' WHERE id = '#a'"),
        );
    };
    let redact: &dyn Fn(&mut Writer) = &|writer| {
        erase(
            writer,
            "UPDATE events SET text = '［消去］' WHERE id = '#ea';
             UPDATE turn_inputs SET body = '［消去］' WHERE id = '#ia2'",
        );
    };
    let delete: &dyn Fn(&mut Writer) = &|writer| erase_talk(writer, "#a");
    for order in [
        [tighten, redact, delete],
        [redact, tighten, delete],
        [redact, delete, tighten],
        [delete, tighten, redact],
    ] {
        for breaks in [false, true] {
            let (place, info) = story();
            let mut writer = place.open().unwrap();
            order.iter().for_each(|change| change(&mut writer));
            drop(writer);
            if breaks {
                break_db(&place);
            }
            let done = back(&place, &info).unwrap();
            assert!(
                done.reapplied
                    .contains(&Reapplied::Talk { thread: fill("#a") })
            );
            assert_eq!(
                text(&place, "SELECT ai FROM threads WHERE id = '#a'"),
                NO_CODEX
            );
            for table in [
                "turn_inputs",
                "events",
                "notes",
                "given_items",
                "turn_files",
                "clearances",
                "approvals",
            ] {
                assert_eq!(
                    place.count(&fill(&format!("{table} WHERE thread_id = '#a'"))),
                    0,
                    "{table}"
                );
            }
            // bで待っていた依頼は、読まれる前に送り手が消えたので、待ちから外れる
            let left =
                "turn_inputs WHERE thread_id = '#b' AND kind = 'request' AND withdrawn_at IS NULL";
            assert_eq!(place.count(&fill(left)), 0);
            let told = "turn_inputs WHERE thread_id = '#b' AND kind = 'closed'";
            assert_eq!(
                place.count(&fill(told)),
                0,
                "読んでいない依頼は、知らせない"
            );
            assert_eq!(
                text(&place, "SELECT ending FROM messages WHERE id = '#m'"),
                "thread_gone"
            );
            readable_and_stopped(&place, &["b", "c", "d"]);
        }
    }
}

/// どちらも読めなければ止める。承知の上なら続けられ、分かる分は当て直す
#[test]
fn an_unknown_loss_is_not_restored_silently() {
    let (place, info) = story();
    later(&place);
    let mut used = Used::default();
    used.note(&place);
    let marks = place.root.backup().join("marks.jsonl");
    let whole = fs::read_to_string(&marks).unwrap();

    // 今のDBが読めれば、印がなくても戻せる。読んだ厳しさは、印に書き足す
    fs::remove_file(&marks).unwrap();
    let done = back(&place, &info).unwrap();
    assert!(!done.accepted_loss);
    strict(&place);
    used.check(&place, &numbers_in(&info, &place));
    used.note(&place);

    // 書き直した印は、控えの後のものが揃っているとは言えない。承知の上で戻せば、書き足した分が効く
    break_db(&place);
    let refused = back(&place, &info);
    assert!(matches!(refused, Err(StoreError::LossNotAccepted(_))));
    assert!(again(&place.root, true).unwrap().accepted_loss);
    strict(&place);
    used.check(&place, &numbers_in(&info, &place));
    used.note(&place);

    for (how, marks_left) in [
        ("ない", None),
        ("途中が壊れた", Some(whole.replacen("deny", "dent", 1))),
    ] {
        match &marks_left {
            None => fs::remove_file(&marks).unwrap(),
            Some(text) => fs::write(&marks, text).unwrap(),
        }
        break_db(&place);
        let files = || {
            let mut all = vec![];
            for folder in [place.root.sky(), place.root.backup()] {
                for file in fs::read_dir(folder).unwrap() {
                    let path = file.unwrap().path();
                    if path.is_file() && !path.ends_with("lock") {
                        all.push((path.clone(), fs::read(&path).unwrap()));
                    }
                }
            }
            all.sort();
            all
        };
        let before = files();
        let refused = back(&place, &info);
        assert!(
            matches!(refused, Err(StoreError::LossNotAccepted(_))),
            "{how}"
        );
        assert!(files() == before, "断っただけで、変えた");
        let done = again(&place.root, true).unwrap();
        assert!(done.accepted_loss, "{how}");
        used.check(&place, &numbers_in(&info, &place));
        sound(&place);
        used.note(&place);
        let known = text(
            &place,
            "SELECT count(*) || '' FROM threads WHERE deleted_at IS NOT NULL",
        );
        assert_eq!(known, if marks_left.is_some() { "1" } else { "0" }, "{how}");
    }
}

/// 上限が失われていれば、どの控えから戻しても、時刻から決めた数の先まで飛ばす
#[test]
fn a_backup_carried_to_another_place_skips_by_the_clock() {
    let (place, info) = story();
    later(&place);
    for with_all in [true, false] {
        let there = empty();
        fs::create_dir_all(there.root.sky()).unwrap();
        let folder = if with_all {
            there.root.backup()
        } else {
            there.root.sky().join("写し")
        };
        fs::create_dir_all(&folder).unwrap();
        for file in fs::read_dir(place.root.backup()).unwrap() {
            let path = file.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if with_all || name.starts_with(&info.id) {
                fs::copy(&path, folder.join(name)).unwrap();
            }
        }
        let from = if with_all {
            id(&info)
        } else {
            RestoreFrom::Folder(folder, info.id.parse().unwrap())
        };
        // 写した後に、元の場所で厳しくしたことは分からない
        let refused = restore(&there.root, SystemSource, &from, None, false);
        assert!(matches!(refused, Err(StoreError::LossNotAccepted(_))));
        let later_on = crate::id::ms_of(&info.at).unwrap() + 10 * 86_400_000 + 60_000;
        let source = Fixed([later_on].into(), 9);
        let done = restore(&there.root, source, &from, None, true).unwrap();
        assert!(done.skipped && done.accepted_loss);
        let first = numbers(
            &there,
            "SELECT min(turn) FROM turn_inputs WHERE moved_from IS NOT NULL",
        )[0];
        assert_eq!(first, by_clock(later_on) + 1);
        sound(&there);
        // 写した印にあった分は、当て直す
        assert_eq!(place.count("threads"), 4);
        let gone = there.count("threads WHERE deleted_at IS NOT NULL");
        assert_eq!(gone, i64::from(with_all));

        // 次からは、この場所で使い続けている上限になる
        let mut writer = there.open().unwrap();
        go(
            &mut writer,
            &format!("UPDATE threads SET ai = '{NO_CODEX}' WHERE id = '#d'"),
        );
        drop(writer);
        break_db(&there);
        // 元の場所で続けたことは、二度目も分からない。この場所で厳しくした分は当たる
        let second = restore(&there.root, SystemSource, &from, None, false);
        assert!(matches!(second, Err(StoreError::LossNotAccepted(_))));
        restore(&there.root, SystemSource, &from, None, true).unwrap();
        let next = numbers(
            &there,
            "SELECT min(turn) FROM turn_inputs WHERE moved_from IS NOT NULL",
        )[0];
        assert!(next > first && next < first + 5000, "{first} {next}");
        assert_eq!(
            text(&there, "SELECT ai FROM threads WHERE id = '#d'"),
            NO_CODEX
        );
    }
}

/// 使った番号が分からないときの、新しい上限（製品間の約束の5章）
fn by_clock(ms: u64) -> i64 {
    (ms - 1_767_225_600_000).div_ceil(100) as i64
}

/// 控えを、ほかの場所へ写す。`all` なら、上限と印も一緒に写す
pub(super) fn copy_out(place: &Place, info: &BackupInfo, all: bool) -> TempDir {
    let to = tempfile::tempdir().unwrap();
    for file in fs::read_dir(place.root.backup()).unwrap() {
        let path = file.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        if all || name.starts_with(&info.id) {
            fs::copy(&path, to.path().join(name)).unwrap();
        }
    }
    to
}

/// ACZ-42。すべてを失い、写しだけから立て直すことを繰り返す。写しを作った時刻の順に関わらず、同じ日に同じ写しを
/// 二度使っても、前の立て直しの後に使った番号と重ならない
#[test]
fn copies_of_different_times_never_meet() {
    const DAY: u64 = 86_400_000;
    let (place, info) = story();
    let made = crate::id::ms_of(&info.at).unwrap();
    let source = |ms: u64| Fixed([ms].into(), 3);
    let inside = numbers_in(&info, &place);
    let mut inside_newer = inside.clone();
    inside_newer.insert(fill("#d"), 1);
    let mut writer = Writer::open(&place.root, source(made + 9 * DAY)).unwrap();
    go(&mut writer, &(waiting("d", 1) + &done("d", 1)));
    let newer = take(&mut writer);
    drop(writer);
    assert!(crate::id::ms_of(&newer.at).unwrap() >= made + 9 * DAY);
    for all in [false, true] {
        let (old, new) = (copy_out(&place, &info, all), copy_out(&place, &newer, all));
        let mut used = Used::default();
        for (from, info, late) in [
            (&old, &info, 0),
            (&new, &newer, 3_600_000),
            (&new, &newer, 3_800_000),
            (&old, &info, 4_000_000),
        ] {
            let at = made + 10 * DAY + late;
            let there = empty();
            fs::create_dir_all(there.root.sky()).unwrap();
            let from = if all {
                fs::create_dir(there.root.backup()).unwrap();
                for file in fs::read_dir(from.path()).unwrap() {
                    let file = file.unwrap();
                    fs::copy(file.path(), there.root.backup().join(file.file_name())).unwrap();
                }
                id(info)
            } else {
                RestoreFrom::Folder(from.path().into(), info.id.parse().unwrap())
            };
            let done = restore(&there.root, source(at), &from, None, true).unwrap();
            assert!(done.skipped);
            assert_eq!(done.position as i64, by_clock(at) + 1);
            let least = "SELECT min(turn) FROM turn_inputs WHERE moved_from IS NOT NULL";
            assert_eq!(numbers(&there, least), [by_clock(at) + 1]);
            let inside = if info.id == newer.id {
                &inside_newer
            } else {
                &inside
            };
            used.check(&there, inside);
            // 上限の近くまで使う
            let next = by_clock(at) as u64 + 900;
            let mut writer = there.open().unwrap();
            go(
                &mut writer,
                &(waiting("d", next)
                    + &format!("UPDATE threads SET rev = {next};")
                    + "INSERT INTO changes (type, thread_id, op_id, at) VALUES ('redacted', '#a', 'op', '@6');"),
            );
            drop(writer);
            used.note(&there);
        }
    }
}

/// ACZ-42。時計が、控えを作った時刻か、2026年より前なら、写しだけからは戻さない。何も変えない
#[test]
fn a_clock_that_went_back_stops_a_recovery_from_a_copy() {
    let (place, info) = story();
    let made = crate::id::ms_of(&info.at).unwrap();
    let copy = copy_out(&place, &info, false);
    let from = RestoreFrom::Folder(copy.path().into(), info.id.parse().unwrap());
    let go_back = |root: &DataRoot, ms: u64| {
        let source = Fixed([ms].into(), 3);
        restore(root, source, &from, None, true)
    };
    for ms in [made - 1, 1_767_225_599_999] {
        let there = empty();
        let refused = go_back(&there.root, ms);
        assert!(matches!(refused, Err(StoreError::ClockBehind)));
        assert_eq!(code(refused), "unavailable");
        assert!(!there.root.db().exists());
        assert!(!there.root.backup().join("numbers.json").exists());
    }
    go_back(&empty().root, made).unwrap();
    // 番号を引き継げるときは、時計が戻っていても戻せる
    let source = Fixed([made - 1].into(), 3);
    let done = restore(&place.root, source, &id(&info), None, false).unwrap();
    assert!(!done.skipped);
}

/// ACZ-42。上限のファイルを失うか、古い写しに替わった後に、古いDBから作り直した上限は、使った番号を表さない。
/// ふつうに開いた後でも同じ。古いDBとの違いに、印が付いていなくても（`marked`）同じ
#[test]
fn a_ceiling_made_again_from_an_older_database_is_not_trusted() {
    for case in 0..8 {
        let (lost, opened, marked) = (case & 1 == 0, case & 2 == 0, case & 4 == 0);
        let (place, info) = story();
        let file = place.root.backup().join("numbers.json");
        let first = fs::read(&file).unwrap();
        let mut writer = place.open().unwrap();
        go(&mut writer, &waiting("d", 2_500));
        drop(writer);
        let old = place.root.sky().join("old");
        fs::copy(place.root.db(), &old).unwrap();
        let mut writer = place.open().unwrap();
        go(&mut writer, &waiting("d", 9_000));
        if marked {
            set_ai(&mut writer, "d", NO_CODEX);
        }
        drop(writer);
        let mut used = Used::default();
        used.note(&place);
        fs::copy(&old, place.root.db()).unwrap();
        if lost {
            fs::remove_file(&file).unwrap();
        } else {
            fs::write(&file, first).unwrap();
        }
        if opened {
            drop(place.open().unwrap());
        }
        let done = back(&place, &info).unwrap();
        assert!(done.skipped, "{lost} {opened} {marked}");
        used.check(&place, &numbers_in(&info, &place));
        used.note(&place);
        assert_eq!(ai_of(&place, "d") == NO_CODEX, marked);

        // 戻した後は、この場所の上限として続ける
        assert!(
            fs::read_to_string(&file)
                .unwrap()
                .contains(r#""guessed":false"#)
        );
        break_db(&place);
        back(&place, &info).unwrap();
        used.check(&place, &numbers_in(&info, &place));
    }
}

/// 手で古いものに替えられたDBの、最後の番号は信じない
#[test]
fn an_older_database_does_not_hand_over_its_numbers() {
    let (place, info) = story();
    let old = place.root.sky().join("old");
    fs::copy(place.root.db(), &old).unwrap();
    later(&place);
    let mut used = Used::default();
    used.note(&place);
    fs::copy(&old, place.root.db()).unwrap();
    let done = back(&place, &info).unwrap();
    assert!(done.skipped && !done.accepted_loss);
    used.check(&place, &numbers_in(&info, &place));
    sound(&place);
    strict(&place);
}

/// 古いDBしかなく、印もなければ、控えの後のことは分からない
#[test]
fn an_older_database_without_marks_is_an_unknown_loss() {
    let (place, info) = story();
    let old = place.root.sky().join("old");
    fs::copy(place.root.db(), &old).unwrap();
    later(&place);
    let mut writer = place.open().unwrap();
    for number in [1500, 3000] {
        go(&mut writer, &(waiting("d", number) + &done("d", number)));
    }
    drop(writer);
    fs::copy(&old, place.root.db()).unwrap();
    fs::remove_file(place.root.backup().join("marks.jsonl")).unwrap();
    let refused = back(&place, &info);
    assert!(matches!(refused, Err(StoreError::LossNotAccepted(_))));
}

/// 移す待ちのTurnが多くても、上限の中に収める
#[test]
fn many_waiting_turns_stay_under_the_ceiling() {
    let (place, _) = story();
    let mut writer = place.open().unwrap();
    go(
        &mut writer,
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1100)
             INSERT INTO turns (thread_id, number, state, created_at) SELECT '#d', i, 'waiting', '@1' FROM n;
         INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
             SELECT printf('%026d', number), thread_id, number, 'user', 'x', '@1' FROM turns WHERE thread_id = '#d'",
    );
    let info = take(&mut writer);
    drop(writer);
    back(&place, &info).unwrap();
    let most = numbers(&place, "SELECT max(number) FROM turns")[0];
    assert_eq!(most, 2200);
    assert!(numbers(&place, "SELECT turn_ceiling FROM meta")[0] >= most);
    drop(place.open().unwrap());
    assert!(numbers(&place, "SELECT turn_ceiling FROM meta")[0] >= most);
    sound(&place);
}

/// 控えの後にできた会話は、戻すと無くなる。その番号の上限も、下げない
#[test]
fn the_ceiling_never_goes_down() {
    let (place, info) = story();
    let mut writer = place.open().unwrap();
    go(
        &mut writer,
        &(format!(
            "INSERT INTO threads (id, workspace_id, profile_id, ai, created_at)
                 VALUES ('#n', '#w', '#p', '{ALLOW}', '@9');"
        ) + &waiting("n", 3000)
            + &done("n", 3000)),
    );
    let newer = take(&mut writer);
    go(&mut writer, &(waiting("n", 3500) + &done("n", 3500)));
    drop(writer);
    back(&place, &info).unwrap();
    assert_eq!(place.count(&fill("threads WHERE id = '#n'")), 0);
    assert!(numbers(&place, "SELECT turn_ceiling FROM meta")[0] >= 4000);
    // その会話のある控えに戻しても、使った番号の次から始まる
    back(&place, &newer).unwrap();
    let last = "SELECT max(last) FROM lost_turns WHERE thread_id = '#n'";
    assert!(numbers(&place, last)[0] >= 3500);
}

/// 開けるが中が壊れていて、WALに確定した変更が残っている。移している途中で落ちても、その変更の欠けたDBを
/// 開かせない
#[test]
fn a_database_broken_inside_is_never_opened_without_its_log() {
    let (place, info) = story();
    let wal = place.root.sky().join("acz.sqlite3-wal");
    // 別の接続が開いている間は、WALが残る
    let conn = place.direct();
    conn.query_row("SELECT count(*) FROM turns", [], |_| Ok(()))
        .unwrap();
    later(&place);
    let log = fs::read(&wal).unwrap();
    assert!(log.len() > 10_000);
    let mut bytes = fs::read(place.root.db()).unwrap();
    drop(conn);
    // 2ページ目からの表の中身を壊す。先頭のページは読める
    let root: i64 = {
        let sql = "SELECT rootpage FROM sqlite_schema WHERE name = 'thread_pairs'";
        place.direct().query_row(sql, [], |row| row.get(0)).unwrap()
    };
    let page = (root as usize - 1) * 4096;
    bytes[page..page + 4096].fill(0xFF);
    fs::write(place.root.db(), &bytes).unwrap();
    fs::write(&wal, &log).unwrap();

    drop(stopped(&place, "restore", "restore:moved"));
    assert!(!place.root.db().exists() && wal.exists());
    assert!(matches!(place.open(), Err(StoreError::Damaged)));
    let done = back(&place, &info).unwrap();
    assert!(!wal.exists() && matches!(done.previous, Previous::Broken(_)));
    assert_eq!(broken_dbs(&place.root).unwrap().len(), 2);
    sound(&place);
    strict(&place);
}

/// 一度も変化を知らせていない控えからも、更新番号の続きから始まる
#[test]
fn the_position_starts_after_the_used_numbers() {
    let place = super::results::talk();
    let mut writer = place.open().unwrap();
    let info = take(&mut writer);
    let thread = super::results::THREAD;
    let change = format!(
        "INSERT INTO changes (type, thread_id, op_id, at) VALUES ('redacted', '{thread}', 'op', '@1');"
    );
    go(&mut writer, &change.repeat(5));
    drop(writer);
    let done = back(&place, &info).unwrap();
    assert_eq!(done.position, 6);
    go(&mut place.open().unwrap(), &change);
    assert_eq!(numbers(&place, "SELECT seq FROM changes"), [7]);
}

/// 結果のファイルが欠けた控えからも戻せて、その結果だけが失われる
#[test]
fn a_lost_result_is_shown() {
    let (place, info) = story();
    fs::remove_dir_all(place.root.results()).unwrap();
    let done = back(&place, &info).unwrap();
    let [lost] = &done.lost_results[..] else {
        panic!("{:?}", done.lost_results)
    };
    assert_eq!((lost.thread.clone(), lost.turn), (fill("#a"), 1));
    let writer = place.open().unwrap();
    let event = lost.event.parse().unwrap();
    assert!(matches!(
        writer.full_result(event),
        Err(StoreError::ResultLost)
    ));
}

/// 読んでいる口があっても戻せる。読んでいる側は、前の内容のまま
#[test]
fn a_reader_does_not_stop_the_restore() {
    let (place, info) = story();
    later(&place);
    let reader = Reader::open(&place.root).unwrap();
    let conn = place.direct();
    conn.execute_batch("BEGIN").unwrap();
    let count = "SELECT count(*) FROM turns";
    let read = || {
        conn.query_row(count, [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let before = (read(), reader.generation().unwrap());
    back(&place, &info).unwrap();
    assert_eq!(read(), before.0);
    conn.execute_batch("COMMIT").unwrap();
    assert_ne!(reader.generation().unwrap(), before.1);
    sound(&place);
}

/// 戻す間は、ほかの操作を断る。使えない控えと、ほかの製品のDBには触らない
#[test]
fn a_restore_that_cannot_be_done_changes_nothing() {
    let (place, info) = story();
    let writer = place.open().unwrap();
    assert_eq!(code(back(&place, &info)), "busy");
    drop(writer);
    let missing = RestoreFrom::Here(OP.parse().unwrap());
    assert_eq!(
        code(restore(&place.root, SystemSource, &missing, None, true)),
        "not_found"
    );

    let running = stopped(&place, "restore", "restore:fixed");
    assert_eq!(
        (code(back(&place, &info)), code(place.open())),
        ("busy", "busy")
    );
    drop(running);

    let generation = text(&place, "SELECT generation FROM meta");
    let body = place.root.backup().join(format!("{}.sqlite3.gz", info.id));
    let good = fs::read(&body).unwrap();
    fs::write(&body, &good[..good.len() - 1]).unwrap();
    assert_eq!(code(back(&place, &info)), "internal");
    assert_eq!(text(&place, "SELECT generation FROM meta"), generation);
    fs::write(&body, &good).unwrap();

    fs::remove_file(place.root.db()).unwrap();
    place.raw("CREATE TABLE theirs (x)");
    let theirs = fs::read(place.root.db()).unwrap();
    assert_eq!(code(back(&place, &info)), "unsupported");
    assert!(fs::read(place.root.db()).unwrap() == theirs);
}

/// 壊れて移したDBがある間は、結果を消さない。利用者が消せば、また消せる
#[test]
fn a_broken_database_stops_the_removal_of_results() {
    let (place, info) = story();
    break_db(&place);
    back(&place, &info).unwrap();
    let writer = place.open().unwrap();
    writer.result_store().keep(&long().repeat(2)).unwrap();
    drop(writer);
    let writer = place.open().unwrap();
    let tidied = super::backup::tidy(&writer, "2030-01-01");
    assert_eq!((tidied.results, tidied.broken.len()), (0, 1));
    assert!(tidied.broken[0].bytes > 0);
    let broken = tidied.broken[0].id.parse().unwrap();
    writer.backups().remove_broken(broken).unwrap();
    assert_eq!(code(writer.backups().remove_broken(broken)), "not_found");
    let tidied = super::backup::tidy(&writer, "2030-01-01");
    assert_eq!((tidied.results, tidied.broken), (1, vec![]));
}

/// 形を変える前の控え
#[test]
fn a_backup_is_kept_before_the_form_changes() {
    let (place, _) = story();
    let writer = place.open().unwrap();
    let results = writer.result_store();
    let mut conn = place.direct();
    let forms = [FORMS[0], SECOND];
    let mut ids = Ids::new(SystemSource);
    let keep =
        |_: &Connection, ids: &mut Ids| crate::backup::before_form(&results, ids).map(|_| ());
    bring_up(&mut conn, &forms, &mut ids, keep).unwrap();
    let all: Vec<Listed> = backups(&place.root).unwrap();
    let kept = all.last().unwrap().info.as_ref().unwrap();
    assert_eq!((kept.reason, kept.form), (BackupReason::BeforeForm, 1));
    assert_eq!(kept.ceilings.turns, 1003);
    writer.backups().verify(kept.id.parse().unwrap()).unwrap();
}

/// 決めていない順で、使う、厳しくする、控える、壊す、戻すをくり返す
#[test]
fn numbers_and_values_hold_in_any_order() {
    std::thread::scope(|scope| {
        for seed in 1..=6 {
            scope.spawn(move || any_order(seed));
        }
    });
}

fn any_order(mut seed: u64) {
    let mut random = move |under: u64| {
        // 線形合同法。毎回同じ列になる
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(11);
        (seed >> 33) % under
    };
    let (place, info) = story();
    // 控えごとの、dの最後の番号
    let mut kept = vec![(info.id.clone(), 0)];
    let mut most = 0_i64;
    let mut seen: BTreeSet<i64> = BTreeSet::new();
    let mut denied = false;
    let last = "SELECT max(ifnull((SELECT max(number) FROM turns WHERE thread_id = '#d'), 0),
                    ifnull((SELECT max(last) FROM lost_turns WHERE thread_id = '#d'), 0))";
    for _ in 0..25 {
        match random(5) {
            0 | 1 => {
                let next = numbers(&place, last)[0] + 1;
                assert!(next > most, "{next} は、{most} までに使った");
                assert!(seen.insert(next));
                let next = next as u64;
                let mut writer = place.open().unwrap();
                go(&mut writer, &format!(
                    "INSERT INTO turns (thread_id, number, state, created_at) VALUES ('#d', {next}, 'waiting', '@1');
                     INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
                         VALUES (printf('%026d', {next}), '#d', {next}, 'user', 'x', '@1'); {}", done("d", next)));
                most = next as i64;
            }
            2 => {
                let mut writer = place.open().unwrap();
                go(
                    &mut writer,
                    &format!("UPDATE threads SET ai = '{NO_CODEX}' WHERE id = '#d'"),
                );
                denied = true;
            }
            3 => {
                let made = take(&mut place.open().unwrap());
                kept.push((made.id, numbers(&place, last)[0]));
            }
            _ => {
                if random(2) == 0 {
                    break_db(&place);
                }
                let (from, _) = &kept[random(kept.len() as u64) as usize];
                let from = RestoreFrom::Here(from.parse().unwrap());
                let done = restore(&place.root, SystemSource, &from, None, false).unwrap();
                assert!(!done.accepted_loss);
                assert!(numbers(&place, last)[0] >= most);
                let ai = text(&place, "SELECT ai FROM threads WHERE id = '#d'");
                assert_eq!(ai == NO_CODEX, denied, "{ai}");
                whole_board(&place.direct());
            }
        }
    }
}

/// 断られたわけ
#[track_caller]
pub(super) fn refused(place: &Place, info: &BackupInfo) -> Unsure {
    match back(place, info) {
        Err(StoreError::LossNotAccepted(unsure)) => unsure,
        other => panic!("{other:?}"),
    }
}

pub(super) fn set_ai(writer: &mut Writer, thread: &str, ai: &str) {
    go(
        writer,
        &format!("UPDATE threads SET ai = '{ai}' WHERE id = '#{thread}'"),
    );
}

pub(super) fn ai_of(place: &Place, thread: &str) -> String {
    text(
        place,
        &format!("SELECT ai FROM threads WHERE id = '#{thread}'"),
    )
}

/// 印のファイルが、行の切れ目で短い写しに替わったら、揃っていると見なさない。`place.json` がなくても、
/// 残っている控えの記録で気づく
#[test]
fn a_shorter_copy_of_the_marks_is_noticed() {
    let (place, info) = story();
    let marks = place.root.backup().join("marks.jsonl");
    let mut writer = place.open().unwrap();
    set_ai(&mut writer, "d", NO_CODEX);
    let old = fs::read(&marks).unwrap();
    set_ai(&mut writer, "b", NO_CODEX);
    erase_talk(&mut writer, "#a");
    drop(writer);
    let whole = fs::read(&marks).unwrap();
    fs::write(&marks, &old).unwrap();
    break_db(&place);
    let unsure = refused(&place, &info);
    let (data, marks_lack) = (DataLack::Unreadable, MarksLack::Short);
    assert_eq!((unsure.data, unsure.marks), (data, marks_lack));
    // 元に戻せば、揃っている
    fs::write(&marks, whole).unwrap();
    assert!(!back(&place, &info).unwrap().accepted_loss);
    assert_eq!(ai_of(&place, "b"), NO_CODEX);

    // 控えの記録だけが、もっと先の印を知っている
    let (place, info) = story();
    let files = [
        place.root.backup().join("marks.jsonl"),
        place.root.sky().join("place.json"),
    ];
    let mut writer = place.open().unwrap();
    set_ai(&mut writer, "d", NO_CODEX);
    let old = files.each_ref().map(|file| fs::read(file).unwrap());
    set_ai(&mut writer, "b", NO_CODEX);
    take(&mut writer);
    drop(writer);
    for (file, bytes) in files.iter().zip(old) {
        fs::write(file, bytes).unwrap();
    }
    break_db(&place);
    assert_eq!(refused(&place, &info).marks, MarksLack::Short);
}

/// 印を失って戻した後の番号を、前の世代の番号と比べない
#[test]
fn marks_of_another_generation_are_not_taken_as_inside() {
    // 印のファイルがなくなったか、場所の印もなくなって、番号が前に戻るか、初めの数行だけが残ったか
    for (broken, how) in [
        (false, "ない"),
        (true, "ない"),
        (true, "番号も戻る"),
        (false, "初めだけ"),
    ] {
        let (place, first) = story();
        let mut writer = place.open().unwrap();
        for _ in 0..5 {
            set_ai(&mut writer, "d", NO_CODEX);
            set_ai(&mut writer, "d", ALLOW);
        }
        let second = take(&mut writer);
        drop(writer);
        let marks = place.root.backup().join("marks.jsonl");
        let lines = fs::read_to_string(&marks).unwrap();
        fs::remove_file(&marks).unwrap();
        if how != "ない" {
            fs::remove_file(place.root.sky().join("place.json")).unwrap();
        }
        if how == "初めだけ" {
            let few: String = lines.split_inclusive('\n').take(2).collect();
            fs::write(&marks, few).unwrap();
        }
        break_db(&place);
        let lack = refused(&place, &first).marks;
        let wanted = if how == "初めだけ" {
            MarksLack::PlaceUnknown
        } else {
            MarksLack::Missing
        };
        assert_eq!(lack, wanted);
        let done = again(&place.root, true).unwrap();
        assert_eq!(done.unsure.unwrap().marks, wanted);

        let mut writer = place.open().unwrap();
        set_ai(&mut writer, "a", NO_CODEX);
        erase_talk(&mut writer, "#b");
        go(
            &mut writer,
            "UPDATE repositories SET push_policy = 'deny' WHERE id = 'r1';
             DELETE FROM browsers WHERE id = '#br1'",
        );
        for _ in 0..12 {
            set_ai(&mut writer, "d", NO_CODEX);
            set_ai(&mut writer, "d", ALLOW);
        }
        drop(writer);
        if broken {
            break_db(&place);
        }
        let unsure = refused(&place, &second);
        assert_eq!(unsure.marks, MarksLack::Renewed);
        let from = id(&second);
        let done = restore(&place.root, SystemSource, &from, None, true).unwrap();
        assert!(done.accepted_loss);
        assert_eq!(ai_of(&place, "a"), NO_CODEX);
        let gone = "threads WHERE id = '#b' AND deleted_at IS NOT NULL";
        assert_eq!(place.count(&fill(gone)), 1);
        let policy = "SELECT push_policy FROM repositories WHERE id = 'r1'";
        assert_eq!(text(&place, policy), "deny");
        assert_eq!(place.count(&fill("browsers WHERE id = '#br1'")), 0);
        readable_and_stopped(&place, &["a", "c", "d"]);
    }
}

/// 移した入力の値は、元の入力にも効く。何度戻しても緩まない。送り直した入力も同じ
#[test]
fn the_value_of_a_moved_input_stays() {
    for broken in [false, true] {
        let (place, _) = story();
        let mut writer = place.open().unwrap();
        go(
            &mut writer,
            &format!(
                "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, origin_ref, source_ai,
                         source_checked_at, enforced_ai, created_at)
                     VALUES ('#iw', '#a', 3, 'wmh', '回答', 'wmh:question/1', '{ALLOW}', '@1', '{ALLOW}', '@1')"
            ),
        );
        let info = take(&mut writer);
        drop(writer);
        let live = "SELECT id FROM turn_inputs WHERE kind = 'wmh' AND withdrawn_at IS NULL";
        let value =
            "SELECT enforced_ai FROM turn_inputs WHERE kind = 'wmh' AND withdrawn_at IS NULL";
        back(&place, &info).unwrap();
        // 戻した控えを、もう一度取って戻すと、二段になる
        let info = if broken {
            info
        } else {
            take(&mut place.open().unwrap())
        };
        back(&place, &info).unwrap();
        let moved = text(&place, live);
        let mut writer = place.open().unwrap();
        go(
            &mut writer,
            &format!(
                "UPDATE turn_inputs SET source_ai = '{NO_CODEX}', source_checked_at = '@9',
                     enforced_ai = '{NO_CODEX}' WHERE id = '{moved}'"
            ),
        );
        drop(writer);
        for _ in 0..2 {
            if broken {
                break_db(&place);
            }
            assert!(!back(&place, &info).unwrap().accepted_loss);
            assert_ne!(text(&place, live), moved);
            assert_eq!(text(&place, value), NO_CODEX);
        }
    }
}

/// 印を失っていても、今のDBから、移した入力の値を元の入力に当てる
#[test]
fn the_value_of_a_moved_input_is_read_from_the_database() {
    let (place, _) = story();
    let mut writer = place.open().unwrap();
    let waiting = format!(
        "INSERT INTO turns (thread_id, number, state, created_at) VALUES ('#d', 1, 'waiting', '@8');
         INSERT INTO turn_inputs (id, thread_id, turn, kind, body, origin_ref, enforced_ai, created_at)
             VALUES ('#x1', '#d', 1, 'wmh', '回答', 'wmh:question/1', '{ALLOW}', '@8')"
    );
    go(&mut writer, &waiting);
    let info = take(&mut writer);
    // 控えの後に、別の行へ移して厳しくした
    go(
        &mut writer,
        &format!(
            "UPDATE turn_inputs SET withdrawn_at = '@9' WHERE id = '#x1';
             INSERT INTO turns (thread_id, number, state, created_at) VALUES ('#d', 2, 'waiting', '@9');
             INSERT INTO turn_inputs (id, thread_id, turn, kind, body, origin_ref, enforced_ai, moved_from, created_at)
                 VALUES ('#x2', '#d', 2, 'wmh', '回答', 'wmh:question/1', '{NO_CODEX}', '#x1', '@9')"
        ),
    );
    drop(writer);
    fs::remove_file(place.root.backup().join("marks.jsonl")).unwrap();
    assert_eq!(back(&place, &info).unwrap().unsure, None);
    let value = "SELECT enforced_ai FROM turn_inputs WHERE kind = 'wmh' AND withdrawn_at IS NULL";
    assert_eq!(text(&place, value), NO_CODEX);
}

/// ACZ-31：許可して、まだ送っていなかったpushも、控えの後に送ったかもしれない
#[test]
fn an_allowed_push_is_not_sent_twice() {
    let (place, _) = story();
    let mut writer = place.open().unwrap();
    go(
        &mut writer,
        "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, repository_id, remote, commits,
                 findings, created_at, decided_at)
             VALUES ('#k3', '#a', 1, 'push', '{}', 'allowed', 'r1', 'origin', '[\"c3\"]', '[]', '@5', '@6');
         INSERT INTO approvals (id, thread_id, turn, kind, subject, state, created_at, decided_at)
             VALUES ('#k4', '#a', 1, 'run', '{}', 'allowed', '@5', '@6')",
    );
    let info = take(&mut writer);
    drop(writer);
    back(&place, &info).unwrap();
    let state = |name: &str| {
        let sql = format!("SELECT send_state FROM approvals WHERE id = '#{name}'");
        text(&place, &sql)
    };
    assert_eq!(
        ["k2", "k3", "k4"].map(state),
        ["unknown", "unknown", "なし"]
    );
    let mut writer = place.open().unwrap();
    let send = fill("UPDATE approvals SET send_state = 'sending' WHERE id = '#k3'");
    let again = writer.change(|tx| Ok::<_, StoreError>(tx.conn().execute(&send, [])?));
    assert_eq!(code(again), "internal");
}

/// 調べている途中のpushは、取り下げる。まだ読まれていない結果の知らせは、どのpushかを保ったまま移る。
/// その会話を消すと、知らせも許可も消える
#[test]
fn the_result_of_a_push_moves_and_is_erased_with_its_talk() {
    let (place, _) = story();
    let mut writer = place.open().unwrap();
    go(
        &mut writer,
        "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, repository_id, remote, commits,
                 created_at)
             VALUES ('#k5', '#a', 1, 'push', '{}', 'waiting', 'r1', 'origin', '[\"c5\"]', '@5');
         INSERT INTO turn_inputs (id, thread_id, turn, kind, approval_id, created_at)
             VALUES ('#p', '#a', 3, 'push', '#k2', '@5')",
    );
    let info = take(&mut writer);
    drop(writer);
    back(&place, &info).unwrap();
    let checking =
        "SELECT state || ifnull(findings, ' 調べていない') FROM approvals WHERE id = '#k5'";
    assert_eq!(text(&place, checking), "withdrawn 調べていない");
    let told = "SELECT count(*) FROM turn_inputs WHERE kind = 'push' AND approval_id = '#k2'
                AND withdrawn_at IS NULL AND moved_from = '#p'";
    assert_eq!(numbers(&place, told), [1]);
    erase_talk(&mut place.open().unwrap(), "#a");
    let left = "SELECT (SELECT count(*) FROM turn_inputs WHERE thread_id = '#a')
                + (SELECT count(*) FROM approvals WHERE thread_id = '#a')";
    assert_eq!(numbers(&place, left), [0]);
}

/// 何が欠けて止まったかを、型で返す
#[test]
fn what_is_lacking_is_told() {
    // 印を失っても、DBが控えの続きなら戻せる。続けて、それより前の控えへは、確かめられない
    let (place, first) = story();
    let mut writer = place.open().unwrap();
    set_ai(&mut writer, "d", NO_CODEX);
    let second = take(&mut writer);
    drop(writer);
    fs::remove_file(place.root.backup().join("marks.jsonl")).unwrap();
    assert_eq!(back(&place, &second).unwrap().unsure, None);
    let unsure = refused(&place, &first);
    let (data, marks) = (DataLack::RestoredSince, MarksLack::Renewed);
    assert_eq!((unsure.data, unsure.marks), (data, marks));
    let shown = StoreError::LossNotAccepted(unsure).to_string();
    assert!(shown.contains("控えから戻したもの") && shown.contains("書き始め直している"));

    let (place, info) = story();
    later(&place);
    fs::remove_file(place.root.sky().join("place.json")).unwrap();
    break_db(&place);
    assert_eq!(refused(&place, &info).marks, MarksLack::PlaceUnknown);

    let (place, info) = story();
    later(&place);
    let marks = place.root.backup().join("marks.jsonl");
    let bytes = fs::read_to_string(&marks).unwrap();
    fs::write(&marks, bytes.replacen("deny", "dent", 1)).unwrap();
    fs::remove_file(place.root.db()).unwrap();
    let unsure = refused(&place, &info);
    // DBがなくても、`backup/` に中身があるので、失われたものとして扱う
    let (data, marks) = (DataLack::Unreadable, MarksLack::Broken);
    assert_eq!((unsure.data, unsure.marks), (data, marks));
}

/// 題を読み直しただけなら、消したことにしない
#[test]
fn a_title_read_again_is_not_erased() {
    let (place, _) = story();
    let mut writer = place.open().unwrap();
    go(
        &mut writer,
        "UPDATE given_items SET title = '前の題' WHERE position = 1",
    );
    let info = take(&mut writer);
    go(
        &mut writer,
        "UPDATE given_items SET title = '新しい題' WHERE position = 1",
    );
    drop(writer);
    assert_eq!(back(&place, &info).unwrap().reapplied, []);
}

/// 読む口が残っていて動かせなければ、何も変えずに断る。閉じれば戻せる
#[test]
fn an_open_reader_of_a_broken_database_is_told() {
    let (place, info) = story();
    later(&place);
    let conn = place.direct();
    conn.query_row("SELECT count(*) FROM turns", [], |_| Ok(()))
        .unwrap();
    break_db(&place);
    // Windowsのほかでは、開いていても動かせる
    if let Err(error) = back(&place, &info) {
        assert_eq!(error.code(), "busy");
        assert!(matches!(error, StoreError::InUse));
        let names = fs::read_dir(place.root.sky()).unwrap();
        let mut names = names.map(|file| file.unwrap().file_name().into_string().unwrap());
        assert!(names.all(|name| !name.starts_with("broken-")));
        drop(conn);
        back(&place, &info).unwrap();
    }
    sound(&place);
    strict(&place);
}

/// 戻した結果は、戻したDBの中にも残る。長くても、並べる数は決まっている
#[test]
fn the_result_is_kept_in_the_restored_database() {
    let (place, _) = story();
    let mut writer = place.open().unwrap();
    go(
        &mut writer,
        &format!(
            "WITH RECURSIVE n(i) AS (SELECT 10 UNION ALL SELECT i + 1 FROM n WHERE i < 59)
                 INSERT INTO given_items (thread_id, turn, position, how, ref, enforced_ai)
                 SELECT t.thread_id, 1, i, 'given', 'wmh:doc/1', '{ALLOW}' FROM n, turns AS t WHERE number = 1;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 50)
                 INSERT INTO events (id, thread_id, turn, kind, at, text)
                 SELECT printf('%026d', i), '#a', 1, 'agent', '@3', '発言' FROM n"
        ),
    );
    let info = take(&mut writer);
    erase(
        &mut writer,
        "UPDATE events SET text = '［消去］' WHERE text = '発言'",
    );
    drop(writer);
    later(&place);
    drop(stopped(&place, "restore-last", "restore:done"));
    let note = |place: &Place| -> RestoreNote {
        let sql = "SELECT body FROM notifications WHERE kind = 'restored' AND read_at IS NULL";
        serde_json::from_str(&text(place, sql)).unwrap()
    };
    let told = note(&place);
    assert_eq!(
        (told.backup.as_str(), told.unsure),
        (info.id.as_str(), None)
    );
    assert_eq!(told.repositories.first, ["r3"]);
    assert!(told.changed.contains(&"profile_versions".into()));
    assert!(told.lost_turns.count >= 5);
    let events = told.reapplied.iter().find(
        |group| matches!(&group.first[0], Reapplied::Erased { table, .. } if table == "events"),
    );
    let events = events.unwrap();
    assert_eq!((events.count, events.first.len()), (51, NOTE_ITEMS));

    // 分からないまま戻したことも残る。返した結果と同じ中身になる
    fs::remove_file(place.root.backup().join("marks.jsonl")).unwrap();
    break_db(&place);
    let done = again(&place.root, true).unwrap();
    let told = note(&place);
    assert!(told.unsure.is_some() && told.unsure == done.unsure);
    assert_eq!(told, RestoreNote::new(&done));
    assert_eq!(told.lost_turns.count, done.lost_turns.len() as u64);
}
