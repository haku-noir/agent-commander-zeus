//! 許可と確認。

use super::{Db, fill};

fn db() -> Db {
    let db = Db::with_request();
    db.accept(
        "INSERT INTO repositories VALUES ('r1', NULL, 'private', 'confirm', NULL, NULL);
         INSERT INTO repositories VALUES ('r2', NULL, 'public', 'confirm', NULL, NULL);
         INSERT INTO repositories VALUES ('r3', NULL, NULL, NULL, NULL, NULL)",
    );
    db
}

fn grant(id: &str, repository: &str, until: &str) -> String {
    format!(
        "INSERT OR REPLACE INTO push_grants
         VALUES ('#{id}', '{repository}', 'origin', 'main', '#a', '2030-01-01T00:00:00.000Z', '{until}', NULL)"
    )
}

/// ACZ-41。ACZ-26の例外は、非公開のリポジトリだけ
#[test]
fn pushes_are_permitted_together_only_for_a_while_and_in_private() {
    let db = db();
    let eight = "2030-01-01T08:00:00.000Z";
    db.accept(&grant("g", "r1", eight));
    db.refuse("ACZ-41", &grant("g2", "r2", eight));
    db.refuse("ACZ-41", &grant("g2", "r3", eight));
    db.refuse(
        "grant_is_short",
        &grant("g2", "r1", "2030-01-01T08:00:01.000Z"),
    );
    db.refuse(
        "grant_is_short",
        &grant("g2", "r1", "2030-01-01T00:00:00.000Z"),
    );
    db.refuse("grant_is_short", &grant("g2", "r1", "ずっと"));
    db.refuse("置き換えられない", &grant("g", "r1", eight));
    db.refuse_all(&[
        (
            "ACZ-41",
            "UPDATE push_grants SET expires_at = '2030-01-01T07:00:00.000Z'",
        ),
        ("ACZ-41", "UPDATE push_grants SET thread_id = NULL"),
        ("ACZ-41", "UPDATE push_grants SET branch = 'other'"),
        ("ACZ-41", "UPDATE push_grants SET repository_id = 'r2'"),
    ]);
    db.accept("UPDATE push_grants SET revoked_at = '@9'");
    db.refuse("ACZ-41", "UPDATE push_grants SET revoked_at = NULL");
}

/// ACZ-41：止める向きに変えたら、その時に許しが終わり、戻しても効かない。ほかの変更と、ほかのリポジトリでは残る
#[test]
fn a_grant_ends_when_its_repository_is_tightened() {
    let changes = [
        ("audience = 'public'", "audience = 'private'", true),
        ("audience = NULL", "audience = 'private'", true),
        (
            "audience = 'local', push_policy = 'deny'",
            "audience = 'private', push_policy = 'confirm'",
            true,
        ),
        ("push_policy = 'deny'", "push_policy = 'confirm'", true),
        ("frozen_at = '@1'", "frozen_at = NULL", true),
        (
            "push_policy = 'listed', push_refs = '[]'",
            "push_policy = NULL, push_refs = NULL",
            false,
        ),
        ("root_commit = 'c'", "root_commit = NULL", false),
    ];
    for (change, back, ends) in changes {
        let db = db();
        db.accept(&grant("g", "r1", "2030-01-01T08:00:00.000Z"));
        db.accept("INSERT INTO repositories VALUES ('r5', NULL, 'private', 'confirm', NULL, NULL)");
        db.accept(&grant("o", "r5", "2030-01-01T08:00:00.000Z"));
        db.accept(&format!("UPDATE repositories SET {change} WHERE id = 'r1'"));
        db.accept(&format!("UPDATE repositories SET {back} WHERE id = 'r1'"));
        let left = |id: &str| {
            let sql = format!(
                "SELECT count(*) FROM push_grants WHERE id = '#{id}' AND revoked_at IS NULL"
            );
            db.0.query_row(&fill(&sql), [], |row| row.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!((left("g"), left("o")), (i64::from(!ends), 1), "{change}");
    }
}

/// ACZ-41：まとめての許しで送った行は、その許しが効いている範囲の外では作れない
#[test]
fn a_push_is_recorded_under_a_grant_only_within_it() {
    let db = db();
    db.accept(
        "INSERT INTO repositories VALUES ('r4', NULL, 'private', 'confirm', NULL, NULL);
         INSERT INTO push_grants VALUES ('#g', 'r1', 'origin', 'refs/heads/main', '#a',
             '2030-01-01T00:00:00.000Z', '2030-01-01T01:00:00.000Z', NULL)",
    );
    let row = |id: &str, change: (&str, &str)| {
        let sql = format!(
            "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, repository_id, remote, commits,
                 findings, grant_id, send_state, created_at, decided_at)
             VALUES ('#{id}', '#a', 1, 'push', '{{\"refs\":[{{\"name\":\"refs/heads/main\"}}]}}', 'allowed',
                 'r1', 'origin', '[\"c\"]', '[]', '#g', 'sending', '@5', '2030-01-01T00:59:59.999Z')"
        );
        assert!(sql.contains(change.0), "{}", change.0);
        sql.replace(change.0, change.1)
    };
    db.accept(&row("k1", ("", "")));
    for change in [
        ("refs/heads/main", "refs/heads/b"),
        ("[{\"name\"", "[{\"name\":\"refs/heads/b\"},{\"name\""),
        ("'r1', 'origin'", "'r4', 'origin'"),
        ("'origin'", "'other'"),
        (
            "'[]', '#g'",
            "'[{\"kind\":\"key\",\"place\":\"a\",\"seen\":true}]', '#g'",
        ),
        ("00:59:59.999Z", "01:00:00.000Z"),
        ("2030-01-01T00:59:59.999Z", "2029-12-31T23:59:59.999Z"),
    ] {
        db.refuse("ACZ-41", &row("k2", change));
    }
    let waiting = row("k2", ("'allowed'", "'waiting'"));
    let waiting = waiting.replace("'sending'", "NULL");
    db.refuse(
        "ACZ-41",
        &waiting.replace("'2030-01-01T00:59:59.999Z')", "NULL)"),
    );
    // 許しが終わるのとは別に、設定も見る
    db.accept("DROP TRIGGER push_grants_end_when_tightened");
    for (change, back) in [
        ("audience = 'public'", "audience = 'private'"),
        ("frozen_at = '@1'", "frozen_at = NULL"),
    ] {
        db.accept(&format!("UPDATE repositories SET {change} WHERE id = 'r1'"));
        db.refuse("ACZ-41", &row("k2", ("", "")));
        db.accept(&format!("UPDATE repositories SET {back} WHERE id = 'r1'"));
    }
    db.accept(&row("k2", ("", "")));
    db.accept("UPDATE push_grants SET revoked_at = '@9'");
    db.refuse("ACZ-41", &row("k3", ("", "")));
}

fn ask(id: &str, kind: &str, columns: &str, values: &str) -> String {
    format!(
        "INSERT OR REPLACE INTO approvals (id, thread_id, turn, kind, subject, state, created_at{columns})
         VALUES ('#{id}', '#a', 1, '{kind}', '{{}}', 'waiting', '@5'{values})"
    )
}

fn push(id: &str, findings: &str) -> String {
    let columns = ", repository_id, remote, commits, findings";
    ask(
        id,
        "push",
        columns,
        &format!(", 'r1', 'origin', '[\"c1\"]', '{findings}'"),
    )
}

/// ACZ-31
#[test]
fn a_push_sends_the_shown_commits_once() {
    let db = db();
    db.accept(&push("k", "[]"));
    db.refuse("置き換えられない", &push("k", "[]"));
    let allow = "UPDATE approvals SET state = 'allowed', decided_at = '@6'";
    let send = |state: &str| format!("UPDATE approvals SET send_state = '{state}'");
    db.refuse("only_allowed_push_is_sent", &send("sending"));
    db.accept(allow);
    db.refuse_all(&[
        ("ACZ-31", "UPDATE approvals SET commits = '[\"c2\"]'"),
        ("ACZ-31", "UPDATE approvals SET remote = 'other'"),
        ("ACZ-31", "UPDATE approvals SET subject = '{\"x\":1}'"),
        ("ACZ-31", "UPDATE approvals SET repository_id = 'r2'"),
        ("ACZ-31", "UPDATE approvals SET state = 'denied'"),
        (
            "ACZ-31",
            "UPDATE approvals SET state = 'waiting', decided_at = NULL",
        ),
        ("ACZ-31", "DELETE FROM approvals"),
    ]);
    db.refuse("ACZ-31", &send("sent"));
    db.accept(&send("sending"));
    db.accept(&send("unknown', send_why = 'unreachable"));
    db.refuse("ACZ-31", &send("sending"));
    db.refuse("ACZ-31", "UPDATE approvals SET send_state = NULL");
    // 届いたと分かったら、分からなかったわけは残さない
    db.refuse("unsent_has_why", &send("sent"));
    db.refuse(
        "unsent_has_why",
        &send("failed', send_why = NULL, state = 'allowed"),
    );
    db.refuse("CHECK", &send("failed', send_why = '相手の返した文"));
    db.accept("UPDATE approvals SET send_state = 'sent', send_why = NULL");
    for state in ["sending", "failed", "unknown"] {
        db.refuse("ACZ-31", &send(state));
    }
}

/// 調べ終えるまで、許可できない。決めた後は、見つけたものも、確かめた印も変えられない（ACZ-31、ACZ-32）
#[test]
fn a_push_is_allowed_only_after_it_is_scanned() {
    let db = db();
    let scanning = |id: &str| push(id, "").replace("''", "NULL");
    let on = |set: &str, id: &str| format!("UPDATE approvals SET {set} WHERE id = '#{id}'");
    let allow = "state = 'allowed', decided_at = '@6'";
    for id in ["k", "d", "w"] {
        db.accept(&scanning(id));
    }
    db.refuse("push_is_whole", &on(allow, "k"));
    // 調べている間でも、断ることと、取り下げることはできる。その後で調べ終えても、残さない
    db.accept(&on("state = 'denied', decided_at = '@6'", "d"));
    db.accept(&on("state = 'withdrawn', decided_at = '@6'", "w"));
    for id in ["d", "w"] {
        db.refuse("ACZ-31", &on("findings = '[]'", id));
    }
    let found = |seen: bool| {
        format!("findings = '[{{\"kind\":\"key\",\"place\":\"a:1\",\"seen\":{seen}}}]'")
    };
    db.accept(&on(&found(false), "k"));
    db.accept(&on(&found(true), "k"));
    db.refuse("ACZ-31", &on("findings = NULL", "k"));
    db.accept(&on(allow, "k"));
    db.refuse("ACZ-31", &on(&found(false), "k"));
}

/// 確認したpushの結果は、pushした会話にだけ届く（ACZ-48）
#[test]
fn a_push_result_is_told_only_to_the_thread_that_pushed() {
    let db = db();
    db.accept(&push("k", "[]"));
    db.accept(&ask("r", "run", "", ""));
    db.waiting("a", 2);
    db.waiting("b", 2);
    let tell = |id: &str, to: &str, turn: u32, kind: &str, approval: &str| {
        format!(
            "INSERT INTO turn_inputs (id, thread_id, turn, kind, approval_id, created_at)
             VALUES ('#{id}', '#{to}', {turn}, '{kind}', {approval}, '@6')"
        )
    };
    db.refuse("ACZ-48", &tell("t", "b", 2, "push", "'#k'"));
    db.refuse("ACZ-48", &tell("t", "a", 2, "push", "'#r'"));
    db.refuse("input_approval", &tell("t", "a", 2, "push", "NULL"));
    db.refuse("input_approval", &tell("t", "a", 2, "resume", "'#k'"));
    db.accept(&tell("t", "a", 2, "push", "'#k'"));
    // 利用者の発言が指せるのは、問いだけ
    db.accept(&ask("q", "ask", "", ""));
    let say = |to: &str, approval: &str| {
        format!(
            "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, approval_id, created_at)
             VALUES ('#u', '#{to}', 2, 'user', '答え', {approval}, '@6')"
        )
    };
    db.refuse("ACZ-48", &say("a", "'#k'"));
    db.refuse("ACZ-48", &say("b", "'#q'"));
    db.accept(&say("a", "'#q'"));
    // 分からなかったものが、後で分かったときは、もう一度届く
    db.accept(&tell("t2", "a", 2, "push", "'#k'"));
    db.refuse(
        "ACZ-9",
        "UPDATE turn_inputs SET approval_id = NULL WHERE id = '#t'",
    );
}

/// 返せたかは、プロセスが待っている許可を決めた後に、一度だけ残す
#[test]
fn whether_an_answer_was_handed_over_is_kept_once() {
    let db = db();
    let handed =
        |id: &str, how: &str| format!("UPDATE approvals SET handed = '{how}' WHERE id = '#{id}'");
    db.accept(&ask("r", "run", "", ""));
    db.accept(&ask("q", "ask", "", ""));
    db.refuse("handed_after_an_answer", &handed("r", "yes"));
    db.accept("UPDATE approvals SET state = 'allowed', decided_at = '@6'");
    db.refuse("handed_after_an_answer", &handed("q", "yes"));
    db.refuse("CHECK", &handed("r", "maybe"));
    db.accept(&handed("r", "no"));
    db.refuse("ACZ-31", &handed("r", "yes"));
    db.refuse("ACZ-31", "UPDATE approvals SET handed = NULL");
}

/// ACZ-33
#[test]
fn findings_hold_no_found_value() {
    let db = db();
    let place = "{\"kind\":\"key\",\"place\":\"a.txt:3\",\"seen\":true}";
    db.accept(&push("k", &format!("[{place}]")));
    db.refuse(
        "ACZ-33",
        &push("k2", "[{\"kind\":\"key\",\"value\":\"x\"}]"),
    );
    db.refuse(
        "ACZ-33",
        &push("k2", &format!("[{place}, {{\"text\":\"x\"}}]")),
    );
    db.refuse("ACZ-33", &push("k2", "[12]"));
    db.refuse("malformed", &push("k2", "[\"x\"]"));
    // 入れ子にしても、残せない
    for bad in [
        "{\"kind\":\"key\",\"place\":{\"value\":\"x\"}}",
        "{\"kind\":\"key\",\"place\":[\"x\"]}",
        "{\"kind\":{\"x\":1},\"place\":\"a\"}",
        "{\"kind\":\"key\",\"place\":\"a\",\"seen\":\"x\"}",
    ] {
        db.refuse("ACZ-33", &push("k2", &format!("[{bad}]")));
        db.refuse(
            "ACZ-33",
            &format!("UPDATE approvals SET findings = '[{bad}]'"),
        );
    }
    db.refuse(
        "ACZ-33",
        "UPDATE approvals SET findings = '[{\"value\":\"x\"}]'",
    );
}

/// ブランチの削除。送るコミットはないが、確かめるのは1回ずつ（ACZ-26、ACZ-41）
#[test]
fn a_deletion_is_asked_without_commits() {
    let db = db();
    let columns = ", repository_id, remote, findings, deletes_ref, commits";
    let delete = |id: &str, values: &str| {
        ask(
            id,
            "push",
            columns,
            &format!(", 'r1', 'origin', '[]', {values}"),
        )
    };
    db.accept(&delete("d1", "1, NULL"));
    // 送るものと消すものが、一度に来ることもある
    db.accept(&delete("d2", "1, '[\"c1\"]'"));
    db.refuse("push_is_whole", &delete("d3", "0, NULL"));
    db.refuse("CHECK", &delete("d3", "1, '[]'"));
    db.refuse(
        "ACZ-31",
        "UPDATE approvals SET deletes_ref = 0 WHERE id = '#d2'",
    );
    db.refuse("push_is_whole", &ask("d3", "run", ", deletes_ref", ", 1"));
    db.accept(&grant("g", "r1", "2030-01-01T08:00:00.000Z"));
    let granted =
        delete("d4", "1, NULL").replace("deletes_ref, commits", "deletes_ref, commits, grant_id");
    let granted = granted.replace("1, NULL)", "1, NULL, '#g')");
    // 範囲の決まりが先に断るので、外して確かめる
    db.accept("DROP TRIGGER approvals_within_grant");
    db.refuse("deletion_is_asked_each_time", &granted);
}

#[test]
fn an_approval_has_the_columns_its_kind_needs() {
    let db = db();
    for kind in ["run", "tool", "external", "ask"] {
        db.accept(&ask(kind, kind, "", ""));
    }
    db.refuse("push_is_whole", &ask("k", "push", "", ""));
    db.refuse("push_is_whole", &ask("k", "run", ", remote", ", 'origin'"));
    db.refuse("CHECK", &ask("k", "deploy", "", ""));
    db.refuse("decided_has_time", "UPDATE approvals SET state = 'denied'");
}

#[test]
fn words_tools_and_paths_are_listed_once() {
    let db = db();
    db.accept(
        "INSERT INTO scan_words VALUES ('#s', 'personal', '架空の名前', '@1');
         INSERT INTO tool_classes VALUES ('mail.send', 'external', '@1');
         INSERT INTO path_rules VALUES ('k', '<場所>', '{\"all\":\"deny\"}', '@1')",
    );
    db.refuse_all(&[
        (
            "UNIQUE",
            "INSERT INTO scan_words VALUES ('#s2', 'video', '架空の名前', '@1')",
        ),
        // 空の語は、すべてに当たる
        (
            "CHECK",
            "INSERT INTO scan_words VALUES ('#s2', 'video', ' ', '@1')",
        ),
        (
            "UNIQUE",
            "INSERT INTO tool_classes VALUES ('mail.send', 'read', '@1')",
        ),
        ("CHECK", "UPDATE tool_classes SET class = 'maybe'"),
        (
            "UNIQUE",
            "INSERT INTO path_rules VALUES ('k', 'x', '{\"all\":\"deny\"}', '@1')",
        ),
        ("CHECK", "UPDATE path_rules SET ai = '{}'"),
    ]);
}

/// 答えを待つ許可は、判断のたびに探すので、索引で読む
#[test]
fn waiting_approvals_are_found_by_an_index() {
    let db = Db::new();
    let sql =
        "EXPLAIN QUERY PLAN SELECT 1 FROM approvals WHERE thread_id = 'x' AND state = 'waiting'";
    let plan: String = db.0.query_row(sql, [], |row| row.get(3)).unwrap();
    assert!(plan.contains("INDEX approvals_waiting"), "{plan}");
}
