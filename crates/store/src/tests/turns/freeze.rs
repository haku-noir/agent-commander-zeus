//! 凍結の印。

use std::sync::atomic::{AtomicU64, Ordering};

use acz_rules::{Audience, PushPolicy};

use super::*;
use crate::{ChangeError, NewThread, Operation, RepositoryChange};

fn number_of(id: u32) -> String {
    format!("{id:026}")
}

/// 履歴の混じったpushも取り下げ、ほかのリポジトリのものは残す。新しい会話は始められない
#[test]
fn freezing_withdraws_every_push_that_touches_it() {
    let place = a_is_answering();
    let push = |id: u32, repository: &str, roots: &str| {
        let id = number_of(id);
        format!(
            "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, repository_id, remote,
                 commits, findings, created_at)
             VALUES ('{id}', printf('%026d', 1), 1, 'push', '{{\"repositories\": {roots}}}', 'waiting',
                 '{repository}', 'origin', '[\"c1\"]', '[]', 'x');"
        )
    };
    place.raw(&format!(
        "INSERT INTO repositories (id, root_commit) VALUES ('r', 'root-r'), ('o', 'root-o');
         {} {} {} {}
         INSERT INTO workspaces (id, name, kind, path, path_key, repository_id, created_at)
             VALUES (printf('%026d', 7), 'x', 'git', 'p', 'p', 'r', 'x');
         UPDATE threads SET workspace_id = printf('%026d', 7);
         UPDATE threads SET archived_at = 'x' WHERE id = printf('%026d', 3)",
        push(91, "r", "[\"root-r\"]"),
        push(92, "o", "[\"root-o\", \"root-r\"]"),
        push(93, "o", "[\"root-o\", \"r\"]"),
        push(94, "o", "[\"root-o\"]"),
    ));
    let mut writer = place.open().unwrap();
    for _ in 0..2 {
        freeze(&mut writer, "r").unwrap();
        // 片付けた会話は、止めない
        assert_eq!(writer.repository_threads("r").unwrap(), [A, B]);
        assert_eq!(place.one(FROZEN), "1,2");
    }
    let waiting = "SELECT group_concat(CAST(id AS INTEGER)) FROM approvals WHERE state = 'waiting'";
    assert_eq!(place.one(waiting), "94");
    let told = "SELECT count(*) FROM turn_inputs WHERE kind = 'push'";
    assert_eq!(place.one(told), "3");
    assert_eq!(writer.frozen_repositories().unwrap(), ["r"]);

    let new = NewThread {
        title: None,
        workspace: number_of(7).parse().unwrap(),
        profile: Some(number_of(1).parse().unwrap()),
        provider: Some("claude".into()),
        model: None,
        effort: None,
    };
    let input = json!({});
    let add = |writer: &mut Writer| writer.add_thread(&operation(&input), &new).map(drop);
    assert!(matches!(add(&mut writer), Err(ChangeError::Frozen)));
    writer.thaw_repository("r").unwrap();
    assert_eq!(place.one(FROZEN), "なし");
    add(&mut writer).unwrap();
    let refused = [freeze(&mut writer, "none"), writer.thaw_repository("none")];
    for refused in refused {
        assert!(matches!(refused, Err(ChangeError::NotThere(_))));
    }
}

/// 理由を付けた会話。
const FROZEN: &str = "SELECT group_concat(n) FROM (SELECT CAST(thread_id AS INTEGER) AS n
    FROM thread_holds WHERE reason = 'frozen' ORDER BY n)";

/// 押すたびに、別の操作になる。
fn freeze(writer: &mut Writer, repository: &str) -> Result<(), ChangeError> {
    static NEXT: AtomicU64 = AtomicU64::new(1 << 40);
    let input = json!({});
    let id = Ulid::from_number(NEXT.fetch_add(1, Ordering::Relaxed).into());
    let operation = Operation {
        id,
        ..operation(&input)
    };
    writer.freeze_repository(&operation, repository).map(drop)
}

/// 会話が二つあり、Aだけが、リポジトリ `r` の作業場所で応答中
fn a_in_a_repository() -> Place {
    let place = a_is_answering();
    place.raw(
        "INSERT INTO repositories (id) VALUES ('r');
         INSERT INTO workspaces (id, name, kind, path, path_key, repository_id, created_at)
             VALUES (printf('%026d', 7), 'x', 'git', 'p', 'p', 'r', 'x');
         UPDATE threads SET workspace_id = printf('%026d', 7) WHERE id = printf('%026d', 1)",
    );
    place
}

/// 印と理由の片方だけが残っていても、始めるときに合う。記録の食い違った会話も、凍結と解除を妨げない
#[test]
fn acz_35_the_mark_and_the_reason_always_go_together() {
    let place = a_in_a_repository();
    place.raw("UPDATE repositories SET frozen_at = 'x'");
    let mut writer = place.open().unwrap();
    writer.start_run(&[]).unwrap();
    assert_eq!(place.one(FROZEN), "1");
    place.raw("UPDATE repositories SET frozen_at = NULL");
    writer.start_run(&[]).unwrap();
    assert_eq!(place.one(FROZEN), "なし");

    // 入力のない待ちのTurn
    place.raw(
        "INSERT INTO turns (thread_id, number, state, created_at)
         VALUES (printf('%026d', 1), 2, 'waiting', 'x')",
    );
    let broken = writer.turn(A, |_| Op::Hold(Hold::TooLarge), &With::default());
    assert!(matches!(broken, Err(TurnError::Mismatch(_))), "{broken:?}");
    freeze(&mut writer, "r").unwrap();
    assert_eq!(place.one(FROZEN), "1");
    writer.thaw_repository("r").unwrap();
    assert_eq!(place.one(FROZEN), "なし");
}

/// 応答をやめさせても、残る理由は「凍結」だけ。前から利用者が止めていたなら、その理由は外さない
#[test]
fn a_talk_stopped_by_freezing_is_held_only_by_it() {
    let reasons = "SELECT group_concat(reason, ' ') FROM (SELECT reason FROM thread_holds
                   WHERE CAST(thread_id AS INTEGER) = 1 ORDER BY reason)";
    let ended = "SELECT state || why || (end_note IS NOT NULL) FROM turns
                 WHERE CAST(thread_id AS INTEGER) = 1 AND number = 1";
    let place = a_in_a_repository();
    let mut writer = place.open().unwrap();
    freeze(&mut writer, "r").unwrap();
    writer.stop_frozen(A).unwrap();
    assert_eq!(place.one(ended), "interruptedstopped1");
    assert_eq!(place.one(reasons), "frozen");
    writer
        .turn(
            A,
            |_| Op::Hold(Hold::Stopped(Stopper::User)),
            &With::default(),
        )
        .unwrap();
    writer.stop_frozen(A).unwrap();
    assert_eq!(place.one(reasons), "frozen stopped");
}

/// 「このPCだけ」は、いつも禁止になる。区分だけを緩めても、禁止は残る。同じ操作は一度だけ
#[test]
fn acz_34_the_audience_and_the_policy_keep_their_rules() {
    let place = a_in_a_repository();
    let mut writer = place.open().unwrap();
    let now = "SELECT ifnull(audience, '-') || ' ' || ifnull(push_policy, '-') || ' '
               || ifnull(push_refs, '-') FROM repositories";
    let mut next = 1 << 50;
    let mut change = |audience, policy| {
        next += 1;
        let (input, id) = (json!({}), Ulid::from_number(next));
        let operation = Operation {
            id,
            ..operation(&input)
        };
        let change = RepositoryChange {
            audience,
            policy,
            seen: None,
        };
        writer.change_repository(&operation, "r", &change)
    };
    let listed = PushPolicy::Listed(vec!["refs/heads/a".into()]);
    for (audience, policy, want) in [
        (Some(Audience::Private), None, "private - -"),
        (None, Some(listed), "private listed [\"refs/heads/a\"]"),
        (Some(Audience::Local), None, "local deny -"),
        (Some(Audience::Public), None, "public deny -"),
        (None, Some(PushPolicy::Confirm), "public confirm -"),
    ] {
        change(audience, policy).unwrap();
        assert_eq!(place.one(now), want);
    }
    let refused = change(Some(Audience::Local), Some(PushPolicy::Confirm));
    assert!(matches!(refused, Err(ChangeError::LocalOnly)));
    assert_eq!(place.one(now), "public confirm -");
}
