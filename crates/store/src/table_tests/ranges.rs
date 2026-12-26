//! 値の範囲と一意。トリガーをすべて外し、CHECKと索引だけで守れることを見る。

use super::{Db, message};

/// すべての表に行があり、トリガーのないDB
pub(super) fn bare() -> Db {
    let db = Db::with_request();
    db.waiting("b", 2);
    db.answering("c", 2);
    db.accept(&message(
        "r",
        "reply",
        "b",
        "a",
        ", reply_to, reply_as",
        ", '#m', 'accept'",
    ));
    db.accept(
        "INSERT INTO repositories VALUES ('r', NULL, 'private', 'listed', '[\"main\"]', NULL);
         INSERT INTO shared_instructions VALUES (NULL, 1, '', '@1');
         INSERT INTO thread_actors VALUES ('#a', 'wmh:actor/1', '@1', NULL);
         INSERT INTO sessions (id, thread_id, provider, workspace_id, created_at)
             VALUES ('#s', '#a', 'claude', '#w', '@1');
         INSERT INTO lost_turns VALUES ('#a', 2, 3, '@1');
         INSERT INTO thread_holds VALUES ('#a', 'materials', NULL, '@2', 1, '@1');
         INSERT INTO turn_inputs (id, thread_id, turn, kind, from_thread, message_id, written_turn,
                 written_reads, created_at)
             VALUES ('#q', '#b', 2, 'request', '#a', '#m', 1, 0, '@5');
         INSERT INTO turn_inputs (id, thread_id, turn, kind, body, delivery, token, steer_state,
                 created_at)
             VALUES ('#t', '#c', 2, 'user', '', 'steer', 't', 'saving', '@5');
         INSERT INTO events (id, thread_id, turn, kind, at, data)
             VALUES ('#e', '#a', 1, 'tool_call', '@5', '{}');
         INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at) VALUES ('#a', 1, '{}', 'agent', 1, 0, 0, '@5');
         INSERT INTO given_items (thread_id, turn, position, how, ref, bytes)
             VALUES ('#a', 1, 1, 'given', 'x', 1);
         INSERT INTO push_grants VALUES ('#g', 'r', 'origin', 'main', NULL, '@1', '@2', NULL);
         INSERT INTO approvals (id, thread_id, turn, kind, subject, state, repository_id, remote, commits,
                 findings, send_state, created_at, decided_at)
             VALUES ('#k', '#a', 1, 'push', '{}', 'allowed', 'r', 'origin', '[\"c\"]', '[]', 'sending',
                 '@5', '@6');
         INSERT INTO scan_words VALUES ('#sw', 'video', 'x', '@1');
         INSERT INTO tool_classes VALUES ('t', 'read', '@1');
         INSERT INTO path_rules VALUES ('k', 'x', '{\"all\":\"deny\"}', '@1');
         INSERT INTO outbox VALUES ('#o', 'wmh', 'x', '{}', 'x', NULL, 'done', '{}', '@1', '@2');
         INSERT INTO feed_positions VALUES ('wmh', 'inputs', 'x', '@1', NULL);
         INSERT INTO changes (type, thread_id, first_turn, op_id, at)
             VALUES ('redacted', '#a', 1, 'op', '@6');
         INSERT INTO usage_records VALUES ('#u', '#a', 1, 'claude', NULL, 1, 1, 1, '@5');
         INSERT INTO notifications VALUES ('#n', 'x', NULL, '', NULL, '@1', NULL);
         INSERT INTO settings VALUES ('k', '1', '@1');",
    );
    let names = db.names("trigger");
    assert!(!names.is_empty());
    for name in names {
        db.accept(&format!("DROP TRIGGER {name}"));
    }
    db
}

#[test]
fn values_stay_in_their_range() {
    let db = bare();
    // 文字列、数、JSONの配列とオブジェクト
    let (word, below, zero, two) = ("'other'", "-1", "0", "2");
    let (empty, list, object) = ("''", "'[]'", "'{}'");
    for (table, column, bad) in [
        ("repositories", "id", empty),
        ("repositories", "audience", word),
        ("repositories", "push_policy", word),
        ("repositories", "push_refs", object),
        ("workspaces", "kind", word),
        ("workspaces", "making", word),
        ("profiles", "name", empty),
        ("profile_versions", "version", zero),
        ("profile_versions", "run", list),
        ("profile_versions", "permissions", list),
        ("profile_versions", "skills", object),
        ("profile_versions", "context", list),
        ("shared_instructions", "version", zero),
        ("threads", "forked_turn", "1"),
        ("thread_actors", "actor", empty),
        ("sessions", "needs_context", two),
        ("lost_turns", "first", zero),
        ("turns", "number", zero),
        ("turns", "why", word),
        ("turns", "resumed", two),
        ("turns", "included", object),
        ("turns", "answer_order", zero),
        ("turns", "undone", two),
        ("turns", "ai", object),
        ("thread_holds", "tries", zero),
        ("messages", "kind", word),
        ("messages", "reply_as", word),
        ("messages", "written_reads", below),
        ("messages", "stage", word),
        ("messages", "ending", word),
        ("messages", "confirm", two),
        ("turn_inputs", "kind", word),
        ("turn_inputs", "attachments", object),
        ("turn_inputs", "written_reads", below),
        ("turn_inputs", "delivery", word),
        ("turn_inputs", "steer_state", word),
        ("turn_inputs", "carried", two),
        ("turn_inputs", "withdrawn_at", "'@6'"),
        ("events", "kind", empty),
        ("events", "data", list),
        ("notes", "version", zero),
        ("notes", "author", word),
        ("notes", "written_reads", below),
        ("notes", "reflected", below),
        ("given_items", "position", zero),
        ("given_items", "bytes", below),
        ("push_grants", "remote", empty),
        ("push_grants", "branch", empty),
        ("approvals", "subject", list),
        ("approvals", "state", word),
        ("approvals", "commits", list),
        ("approvals", "findings", object),
        ("approvals", "deletes_ref", two),
        ("approvals", "send_state", word),
        ("approvals", "handed", word),
        ("scan_words", "kind", word),
        ("tool_classes", "tool", empty),
        ("path_rules", "path", empty),
        ("outbox", "command", empty),
        ("outbox", "input", list),
        ("outbox", "state", word),
        ("outbox", "result", "'壊れた'"),
        ("feed_positions", "product", "'acz'"),
        ("changes", "type", word),
        ("usage_records", "cached_tokens", below),
        ("usage_records", "output_tokens", below),
        ("notifications", "kind", empty),
        ("settings", "key", empty),
    ] {
        // ほかのCHECKではなく、その列の範囲が断ったことを見る
        let reason = match bad {
            _ if bad == word || bad == two => format!("{column} IN"),
            _ if bad == below || bad == zero => format!("{column} >="),
            _ => "CHECK".into(),
        };
        db.refuse(&reason, &format!("UPDATE {table} SET {column} = {bad}"));
    }
}

/// ACZ-2：差し込みの列は、そろっているか、どれもないか
#[test]
fn a_steer_is_whole_without_triggers() {
    let db = bare();
    for (reason, set) in [
        ("steer_is_whole", "steer_state = NULL"),
        ("steer_is_whole", "token = NULL"),
        ("steer_is_whole", "delivery = 'with_turn'"),
        ("steer_is_not_withdrawn", "withdrawn_at = '@6'"),
    ] {
        let sql = format!("UPDATE turn_inputs SET {set} WHERE id = '#t'");
        db.refuse(reason, &sql);
    }
    db.refuse(
        "only_steer_is_carried",
        "UPDATE turn_inputs SET carried = 1 WHERE id = '#q'",
    );
    let steer = "delivery = 'steer', token = 't', steer_state = 'saving'";
    db.refuse(
        "not_steerable",
        &format!("UPDATE turn_inputs SET {steer} WHERE id = '#q'"),
    );
}

/// ACZ-3、ACZ-6、ACZ-21：トリガーがなくても、索引と主キーが守る
#[test]
fn unique_things_stay_unique_without_triggers() {
    let db = bare();
    db.accept("UPDATE sessions SET pid = 1, pid_started = 1");
    let resent = |id: &str| {
        format!(
            "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, resent_from, created_at)
             VALUES ('#{id}', '#b', 2, 'user', '', '#t', '@5')"
        )
    };
    db.accept(&resent("r1"));
    db.refuse("UNIQUE", &resent("r2"));
    db.refuse_all(&[
        (
            "UNIQUE",
            "INSERT INTO turns SELECT * FROM turns WHERE thread_id = '#a'",
        ),
        ("UNIQUE", "INSERT INTO notes SELECT * FROM notes"),
        (
            "UNIQUE",
            "INSERT INTO shared_instructions SELECT * FROM shared_instructions",
        ),
        (
            "UNIQUE",
            "INSERT INTO turn_inputs (id, thread_id, turn, kind, from_thread, message_id, created_at)
             VALUES ('#q2', '#b', 2, 'request', '#a', '#m', '@5')",
        ),
        (
            "UNIQUE",
            "INSERT INTO sessions (id, thread_id, provider, workspace_id, pid, pid_started, created_at)
             VALUES ('#s2', '#a', 'claude', '#w', 2, 2, '@1')",
        ),
    ]);
}
