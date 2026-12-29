//! 控えの後に当て直す印（ACZ-44）。何を拾うかと、拾い忘れがないこと。

use std::collections::BTreeSet;

use serde_json::json;

use super::erasing::{DIGESTS, ERASABLE, SECRET, filled, put_triggers_back, rows, through};
use super::{Db, fill};
use crate::marks::{
    CHANGED, ERASED, IN_THREAD, Mark, NUMBERS, REPOSITORY, VALUES, collect, used, watch,
};

/// 変わっても印にしない列と、その訳。`(訳, 表, 列)`
const LEFT: &[(&str, &str, &str)] = &[
    (
        "世代と、印と上限の控え。実行係の始まりと終わり。戻す操作が決め直す",
        "meta",
        "id generation mark_series mark turn_ceiling number_ceiling run_started_at run_ended_at crashed_at",
    ),
    (
        "受けた操作の記録。追記だけ",
        "requests",
        "op_id operation digest result at",
    ),
    ("リポジトリを指す番号", "repositories", "id root_commit"),
    (
        "作業場所の名前と場所。守りではない",
        "workspaces",
        "id name kind path path_key repository_id made_from making created_at archived_at",
    ),
    (
        "作業場所とProjectの対応。守りではない",
        "workspace_projects",
        "workspace_id project_ref",
    ),
    (
        "役割の名前。守りではない",
        "profiles",
        "id name created_at archived_at",
    ),
    (
        "指示の文と、版。権限は、版を足したときに拾う。版は、外から指されない",
        "profile_versions",
        "profile_id version instructions with_kbp run skills context at",
    ),
    (
        "指示の文と、版。守りではない",
        "shared_instructions",
        "workspace_id version text at",
    ),
    ("口は、確定するときに閉じている", "erase_gate", "id blocker"),
    (
        "口は、確定するときに閉じている",
        "fork_gate",
        "id thread_id blocker",
    ),
    (
        "会話の設定と、つながり。戻すと、どの会話も止まる",
        "threads",
        "id title workspace_id profile_id provider model effort started_by forked_from forked_turn continued_by left_out created_at archived_at",
    ),
    (
        "担当の結び付き。控えの時点に戻る。変わったことは、ほかの列で拾う",
        "thread_actors",
        "thread_id attached_at",
    ),
    (
        "戻すと、すべて終わらせる",
        "sessions",
        "id thread_id provider provider_session_id workspace_id profile_id profile_version shared_version workspace_version instructed_from pid pid_started needs_context opened created_at ended_at end_reason",
    ),
    (
        "失われた番号の範囲。終わりの番号は、使った番号として拾う",
        "lost_turns",
        "thread_id first at",
    ),
    (
        "Turnの進み。戻すと、どの会話も止まる。渡してよいかは、値の列を拾う",
        "turns",
        "thread_id state why stopped_by prep_id returned tokens created_at sent_at received_at ended_at session_id model actual_model effort profile_id profile_version resumed answer_order included end_note wmh_links kbp_links",
    ),
    (
        "入力までの値。Turnの値の一部で、送るか差し込むときに、一緒に書く。その後の分は、入力も書いた文も、戻すとなくなる",
        "turns",
        "ai_start",
    ),
    (
        "戻すと、すべての会話を止める",
        "thread_holds",
        "thread_id reason peer until tries at",
    ),
    (
        "依頼の進みと文。戻すと、どの会話も止まる",
        "messages",
        "id kind from_thread from_turn reply_thread to_thread reply_to reply_as task_ref task_version body written_reads stage ending confirm confirmed_at accepted_at reminded_at silence_told_at halted_turn created_at closed_at",
    ),
    (
        "相手から最後に読んだ値。使う値の方を拾う",
        "messages",
        "source_ai source_checked_at",
    ),
    ("往復の数。守りではない", "thread_pairs", "a b count"),
    (
        "入力の進みと文。待っていた入力は、利用者が確かめるまで送らない",
        "turn_inputs",
        "id thread_id turn kind body attachments from_thread message_id about_turn approval_id origin_ref read_at written_turn written_reads delivery token steer_state carried resent_from moved_from created_at withdrawn_at",
    ),
    (
        "相手から最後に読んだ値。使う値の方を拾う",
        "turn_inputs",
        "source_ai source_checked_at",
    ),
    (
        "会話の記録。追記だけ",
        "events",
        "seq id thread_id turn kind at text data result_head result_tail result_size result_digest",
    ),
    (
        "現在地。追記だけで、版は外から指されない",
        "notes",
        "thread_id version content author written_thread written_turn written_reads reflected at",
    ),
    ("渡した文。追記だけ", "given_texts", "id digest text at"),
    (
        "渡したものの一覧。追記だけ",
        "given_items",
        "thread_id turn position how section ref text_id range bytes count reason title",
    ),
    (
        "相手から最後に読んだ値。使う値の方を拾う",
        "given_items",
        "source_ai source_checked_at",
    ),
    (
        "変わったファイルの名前。追記だけ",
        "turn_files",
        "thread_id turn path",
    ),
    (
        "戻すと、すべて終わらせる",
        "clearances",
        "id thread_id provider turns denials actor at ended_at end_reason",
    ),
    (
        "戻すと、すべて取り消す",
        "push_grants",
        "id repository_id remote branch thread_id granted_at expires_at revoked_at",
    ),
    (
        "戻すと、待ちの許可は取り下げ、送り終えていないpushは、送れたか分からないものにする",
        "approvals",
        "id thread_id turn kind subject state answer repository_id remote commits deletes_ref findings grant_id send_state send_why handed created_at decided_at",
    ),
    (
        "足したことと、語と種類を変えたことを拾う",
        "scan_words",
        "id added_at",
    ),
    (
        "足したことと、分類を変えたことを拾う",
        "tool_classes",
        "tool decided_at",
    ),
    (
        "足したことと、値と場所を変えたことを拾う",
        "path_rules",
        "added_at",
    ),
    (
        "送る操作。同じ操作IDで送り直すので、二重にならない",
        "outbox",
        "op_id product command input actor thread_id state result created_at finished_at",
    ),
    (
        "確かめ直せていない印。戻した後は、全部を確かめ直す",
        "unsure_refs",
        "id product ref at changed",
    ),
    (
        "読んだ位置と、読み終えた時の世代。戻した後に、もう一度読む",
        "feed_positions",
        "product purpose position updated_at generation",
    ),
    (
        "届けた記録。戻した後に、もう一度届ける",
        "delivered",
        "op_id target_ref thread_id about at",
    ),
    (
        "待っている対象。戻した後に、読み直す",
        "awaited",
        "id thread_id target_ref asked_at ended_at",
    ),
    (
        "知らせた変化。戻すと世代が変わり、読む側は全体を読み直す",
        "changes",
        "type thread_id first_turn source actor op_id at",
    ),
    (
        "値の見直しの途中。値そのものの変化は、値の列から拾う",
        "value_moves",
        "thread_id turn old_ai op_id actor",
    ),
    (
        "消した記録。消した所は、消した行から拾う",
        "erasures",
        "op_id places reason actor at finished_at result outside",
    ),
    (
        "3製品から消した様子。戻すときに、今のDBから引き継ぐ",
        "erasures_elsewhere",
        "op_id product state shown reason result at updated_at",
    ),
    (
        "外したこと（行を消したこと）を拾う",
        "browsers",
        "id name key_digest added_at last_used_at",
    ),
    (
        "使用量。追記だけ",
        "usage_records",
        "id thread_id turn provider model input_tokens cached_tokens output_tokens at",
    ),
    (
        "利用者への知らせ。守りではない",
        "notifications",
        "id kind thread_id body once at read_at",
    ),
    (
        "添付の記録。消したことは、行から拾う",
        "attachments",
        "id thread_id name media_type bytes digest at",
    ),
    ("値を変えたことを拾う", "settings", "key updated_at"),
];

/// 拾う列
fn picked() -> BTreeSet<String> {
    let name = |table: &str, column: &str| format!("{table}.{column}");
    let mut all = BTreeSet::from([name("threads", "deleted_at"), name("turns", "undone")]);
    all.extend(VALUES.iter().map(|(table, _, column)| name(table, column)));
    all.extend(REPOSITORY.iter().map(|column| name("repositories", column)));
    all.extend(NUMBERS.iter().map(|(table, column, _)| name(table, column)));
    for (table, columns, _) in CHANGED {
        all.extend(columns.iter().map(|column| name(table, column)));
    }
    all
}

/// どの列も、印で拾うか、拾わない訳があるかのどちらかにする。表か列を足して、どちらにも書かなければ、
/// ここで落ちる
#[test]
fn every_column_is_picked_up_or_has_a_reason_not_to() {
    let db = Db::new();
    let sql =
        "SELECT s.name || '.' || c.name FROM sqlite_schema AS s, pragma_table_xinfo(s.name) AS c
               WHERE s.type = 'table' AND s.name NOT LIKE 'sqlite_%' AND c.hidden = 0";
    let mut all = db.0.prepare(sql).unwrap();
    let all: BTreeSet<String> = all
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();

    let picked = picked();
    let mut listed: Vec<String> = picked.iter().cloned().collect();
    for (_, table, columns) in LEFT {
        listed.extend(columns.split(' ').map(|column| format!("{table}.{column}")));
    }
    let set: BTreeSet<String> = listed.iter().cloned().collect();
    assert_eq!(set.len(), listed.len(), "二度書いた列がある");
    let missing: Vec<_> = all.difference(&set).collect();
    assert!(
        missing.is_empty(),
        "拾うか、拾わない訳を決めていない: {missing:?}"
    );
    let gone: Vec<_> = set.difference(&all).collect();
    assert!(gone.is_empty(), "もうない列: {gone:?}");
}

/// 秘密の入り得る列は、消したことを拾う。行を指すのに、秘密の入り得る列を使わない
#[test]
fn every_erasable_column_is_picked_up_when_erased() {
    let columns: BTreeSet<_> = ERASED
        .iter()
        .flat_map(|(table, _, columns)| columns.iter().map(|c| (*table, *c)))
        .collect();
    let wanted: BTreeSet<_> = ERASABLE
        .iter()
        .chain(DIGESTS)
        .map(|(table, column, _)| (*table, *column))
        .collect();
    assert_eq!(columns, wanted);
    for (table, row, _) in ERASED {
        for key in *row {
            assert!(
                !columns.contains(&(table, key)),
                "{table}.{key} には秘密が入り得る"
            );
        }
    }
    let db = Db::new();
    let sql = "SELECT s.name FROM sqlite_schema AS s, pragma_table_xinfo(s.name) AS c
               WHERE s.type = 'table' AND c.name = 'thread_id'";
    let mut found = db.0.prepare(sql).unwrap();
    let found: BTreeSet<String> = found
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for (table, ..) in ERASED {
        assert_eq!(IN_THREAD.contains(table), found.contains(*table), "{table}");
    }
}

/// 更新番号の列を足したら、上限にも入れる
#[test]
fn every_revision_is_under_the_ceiling() {
    let db = Db::new();
    let sql = "SELECT s.name FROM sqlite_schema AS s, pragma_table_xinfo(s.name) AS c
               WHERE s.type = 'table' AND c.name = 'rev' ORDER BY s.name";
    let mut found = db.0.prepare(sql).unwrap();
    let found: Vec<String> = found
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut wanted: Vec<_> = NUMBERS
        .iter()
        .filter(|(_, column, _)| *column == "rev")
        .map(|(t, ..)| *t)
        .collect();
    wanted.sort_unstable();
    assert_eq!(found, wanted);
}

fn watched(db: Db) -> Db {
    watch(&db.0).unwrap();
    db
}

/// `sql` を行い、拾った印
#[track_caller]
fn marks(db: &Db, sql: &str) -> Vec<Mark> {
    db.accept(sql);
    collect(&db.0).unwrap()
}

/// 消した列は、どれも場所だけが印になる。中身も、中身から作った値も入らない
#[test]
fn an_erased_place_is_marked_without_its_content() {
    let db = filled();
    for (table, column, value) in ERASABLE {
        let sql = format!(
            "UPDATE {table} SET {column} = ?1 WHERE {}",
            rows(table, column)
        );
        db.0.execute(&fill(&sql), [value]).unwrap();
    }
    put_triggers_back(&db);
    let db = watched(db);
    for (table, column, value) in ERASABLE.iter().chain(DIGESTS) {
        let set = if DIGESTS.contains(&(table, column, value)) {
            format!("{column} = {value} WHERE {column} IS NOT NULL")
        } else {
            format!(
                "{column} = replace({column}, '{SECRET}', '［消去］') WHERE {column} LIKE '%{SECRET}%'"
            )
        };
        let found = marks(&db, &through(&format!("UPDATE {table} SET {set}")));
        let hit = |mark: &Mark| {
            matches!(mark, Mark::Erased { table: t, columns, row }
                if t == table && columns == &[column.to_string()] && row.is_some() != (*table == "requests"))
        };
        assert!(found.iter().any(hit), "{table}.{column}: {found:?}");
        let text = serde_json::to_string(&found).unwrap();
        assert!(!text.contains(SECRET), "{text}");
    }
}

/// 会話を消したら、印は会話の一つだけ。ほかの会話の行を消した分は、別に残る
#[test]
fn a_deleted_talk_is_one_mark() {
    let db = watched(Db::new());
    ["a", "b"].iter().for_each(|thread| db.completed(thread, 1));
    collect(&db.0).unwrap();
    let found = marks(
        &db,
        &through(
            "UPDATE threads SET deleted_at = '@9', title = NULL WHERE id = '#a';
             DELETE FROM turn_inputs WHERE thread_id = '#a'",
        ),
    );
    let id = |id: &str| fill(&format!("#{id}"));
    // 題の列は、threads の行そのものにあるので、別に残る
    assert!(found.contains(&Mark::Gone { thread: id("a") }));
    assert!(
        found
            .iter()
            .all(|mark| !matches!(mark, Mark::Erased { table, .. } if table == "turn_inputs"))
    );

    let found = marks(
        &db,
        &through("DELETE FROM turn_inputs WHERE thread_id = '#b'"),
    );
    let row = Some(vec![json!(id("ib1"))]);
    let table = "turn_inputs".to_owned();
    assert_eq!(
        found,
        [Mark::Erased {
            table,
            row,
            columns: vec![]
        }]
    );
}

/// 添付は、口を開けなくても消せる。どちらでも拾う
#[test]
fn a_deleted_attachment_is_marked() {
    let db = watched(filled());
    let table = "attachments".to_owned();
    let row = Some(vec![json!(fill("#at"))]);
    let wanted = Mark::Erased {
        table,
        row,
        columns: vec![],
    };
    assert_eq!(marks(&db, "DELETE FROM attachments"), [wanted]);
}

/// ACZ-44：新しく送れなくなったときだけ、印にする
#[test]
fn only_a_stricter_value_is_marked() {
    let db = watched(Db::new());
    let set = |ai: &str| format!("UPDATE threads SET ai = '{ai}' WHERE id = '#a'");
    let (open, codex, closed) = (
        r#"{"all":"allow"}"#,
        r#"{"all":"allow","except":{"codex":"deny"}}"#,
        r#"{"all":"deny","except":{"agy":"allow"}}"#,
    );
    for (ai, wanted) in [
        (codex, true),
        (codex, false),
        (closed, true),
        // codex は送れないまま、ほかが緩む
        (codex, false),
        (open, false),
        (r#"{"all":"deny"}"#, true),
        (closed, false),
        // SQLiteは通すが、読めない値。どこにも送れないものとして残す
        (r#"{"all":"allow","all":"deny"}"#, true),
    ] {
        let found = marks(&db, &set(ai));
        assert_eq!(!found.is_empty(), wanted, "{ai}: {found:?}");
    }
    // 一つの確定の中で戻したら、印にしない
    db.accept(&set(open));
    collect(&db.0).unwrap();
    let there_and_back = format!("BEGIN; {}; {}; COMMIT", set(codex), set(open));
    assert_eq!(marks(&db, &there_and_back), []);
}

/// 値の列は、どの表でも拾う。値がなかった行に、送れない値が付いたときも拾う
#[test]
fn a_value_in_every_table_is_marked() {
    let db = filled();
    db.accept(
        "UPDATE turn_inputs SET enforced_ai = NULL, source_ai = NULL, source_checked_at = NULL",
    );
    let db = watched(db);
    let deny = r#"{"all":"deny"}"#;
    for (table, keys, column) in VALUES {
        let only = match *table {
            "turn_inputs" => "id = '#o'",
            "messages" => "id = '#m'",
            "turns" => "thread_id = '#a' AND number = 1",
            "threads" => "id = '#a'",
            _ => "1",
        };
        let found = marks(
            &db,
            &format!("UPDATE {table} SET {column} = '{deny}' WHERE {only}"),
        );
        let [Mark::Value { table: t, row, ai }] = &found[..] else {
            panic!("{table}: {found:?}");
        };
        assert_eq!(
            (t.as_str(), row.len(), ai.to_string().as_str()),
            (*table, keys.len(), deny)
        );
    }
}

/// 移した入力と、送り直した入力の印は、元の入力にも付く。戻した後は、元の行に戻るため
#[test]
fn the_origins_of_an_input_are_marked_too() {
    let db = Db::new();
    db.waiting("a", 1);
    db.waiting("a", 2);
    let copy = |id: &str, column: &str, from: &str| {
        format!(
            "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, origin_ref, {column}, created_at)
             VALUES ('#{id}', '#a', 2, 'wmh', '回答', 'wmh:question/1', '#{from}', '@2')"
        )
    };
    db.accept(
        "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, origin_ref, created_at)
             VALUES ('#first', '#a', 1, 'wmh', '回答', 'wmh:question/1', '@1')",
    );
    db.accept(&copy("again", "resent_from", "first"));
    db.accept("UPDATE turn_inputs SET withdrawn_at = '@3' WHERE id = '#again'");
    let moved = copy("moved", "moved_from", "again")
        .replace("moved_from,", "moved_from, resent_from,")
        .replace("'#again', '@2'", "'#again', '#first', '@2'");
    db.accept(&moved);
    let db = watched(db);
    let rows = |found: Vec<Mark>| -> BTreeSet<String> {
        let row = |mark: &Mark| match mark {
            Mark::Value { row, .. } | Mark::Erased { row: Some(row), .. } => {
                row[0].as_str().unwrap().trim_start_matches('0').to_owned()
            }
            other => panic!("{other:?}"),
        };
        found.iter().map(row).collect()
    };
    let all = BTreeSet::from(["first", "again", "moved"].map(String::from));
    let tighten = "UPDATE turn_inputs SET enforced_ai = '{\"all\":\"deny\"}' WHERE id = '#moved'";
    assert_eq!(rows(marks(&db, tighten)), all);
    let erase = through("UPDATE turn_inputs SET body = '［消去］' WHERE id = '#moved'");
    assert_eq!(rows(marks(&db, &erase)), all);
    // 元の方だけを変えても、移した先には付けない
    let first = "UPDATE turn_inputs SET enforced_ai = '{\"all\":\"deny\"}' WHERE id = '#first'";
    assert_eq!(
        rows(marks(&db, first)),
        BTreeSet::from(["first".to_owned()])
    );
}

/// ACZ-25、ACZ-35：禁止、凍結、狭めた範囲を拾う。緩めたものは拾わない
#[test]
fn a_stricter_repository_is_marked() {
    let db = watched(Db::new());
    let mark = |frozen, deny, ask| {
        let id = "r".into();
        vec![Mark::Repository {
            id,
            frozen,
            deny,
            ask,
        }]
    };
    let add = "INSERT INTO repositories VALUES ('r', NULL, 'private', 'confirm', NULL, NULL)";
    assert_eq!(marks(&db, add), []);
    let set = |set: &str| format!("UPDATE repositories SET {set}");
    for (change, wanted) in [
        ("frozen_at = '@1'", mark(true, false, false)),
        ("frozen_at = NULL", vec![]),
        (
            "push_policy = 'listed', push_refs = '[\"main\",\"dev\"]'",
            mark(false, false, true),
        ),
        ("push_refs = '[\"main\",\"dev\",\"x\"]'", vec![]),
        ("push_refs = '[\"main\"]'", mark(false, false, true)),
        ("push_policy = 'confirm', push_refs = NULL", vec![]),
        ("audience = 'public'", mark(false, false, true)),
        ("push_policy = 'deny'", mark(false, true, false)),
        ("push_policy = 'confirm'", vec![]),
        ("push_policy = NULL", mark(false, false, true)),
        (
            "audience = 'local', push_policy = 'deny', frozen_at = '@2'",
            mark(true, true, false),
        ),
    ] {
        assert_eq!(marks(&db, &set(change)), wanted, "{change}");
    }
    // 控えの後に登録したリポジトリの禁止も残す
    let add = "INSERT INTO repositories VALUES ('n', NULL, NULL, 'deny', NULL, NULL)";
    let id = "n".into();
    assert_eq!(
        marks(&db, add),
        [Mark::Repository {
            id,
            frozen: false,
            deny: true,
            ask: false
        }]
    );
}

#[test]
fn a_removed_browser_and_changed_settings_are_marked() {
    let db = watched(Db::new());
    let changed = |table: &str| {
        vec![Mark::Changed {
            table: table.into(),
        }]
    };
    let browser = "INSERT INTO browsers VALUES ('#br', '机', zeroblob(32), '@1', '@1')";
    assert_eq!(marks(&db, browser), []);
    let id = fill("#br");
    assert_eq!(marks(&db, "DELETE FROM browsers"), [Mark::Browser { id }]);
    for (sql, table) in [
        (
            "INSERT INTO scan_words VALUES ('#s1', 'video', 'x', '@1'), ('#s2', 'video', 'y', '@1')",
            "scan_words",
        ),
        (
            "INSERT INTO tool_classes VALUES ('t', 'external', '@1')",
            "tool_classes",
        ),
        (
            "INSERT INTO path_rules VALUES ('k', 'x', '{\"all\":\"deny\"}', '@1')",
            "path_rules",
        ),
        ("INSERT INTO settings VALUES ('k', '1', '@1')", "settings"),
        ("UPDATE settings SET value = '2'", "settings"),
        ("DELETE FROM settings", "settings"),
        (
            "INSERT INTO profile_versions VALUES ('#p', 2, '', '', '{}', '{}', '[]', '{}', '@0')",
            "profile_versions",
        ),
    ] {
        assert_eq!(marks(&db, sql), changed(table), "{sql}");
    }
}

/// 番号は、使った最も大きいものだけを数える。取り消した分は数えない
#[test]
fn used_numbers_are_counted() {
    let db = watched(Db::new());
    db.waiting("a", 7);
    db.accept("UPDATE threads SET rev = 40 WHERE id = '#a'");
    let now = |db: &Db| {
        used(&db.0)
            .map(|(turns, numbers, _)| (turns, numbers))
            .unwrap()
    };
    assert_eq!(now(&db), (7, 40));
    let change = "INSERT INTO changes (seq, type, thread_id, op_id, at) VALUES (90, 'lost', '#a', 'op', '@1')";
    db.0.execute_batch(&fill(&format!("BEGIN; {change}; ROLLBACK")))
        .unwrap();
    assert_eq!(now(&db), (7, 40));
    db.accept(change);
    db.accept("INSERT INTO lost_turns VALUES ('#a', 8, 60, '@1')");
    assert_eq!(now(&db), (60, 90));
}
