//! 凍結の印。

use super::*;
use crate::{ChangeError, NewThread};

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
        // 片付けた会話は、返さない
        assert_eq!(writer.freeze_repository("r").unwrap(), [A, B]);
    }
    let waiting = "SELECT group_concat(CAST(id AS INTEGER)) FROM approvals WHERE state = 'waiting'";
    assert_eq!(place.one(waiting), "94");
    let told = "SELECT count(*) FROM turn_inputs WHERE kind = 'push'";
    assert_eq!(place.one(told), "3");
    assert_eq!(writer.frozen_repositories().unwrap(), ["r"]);

    let new = NewThread {
        title: None,
        workspace: number_of(7).parse().unwrap(),
        profile: number_of(1).parse().unwrap(),
        provider: "claude".into(),
        model: None,
        effort: None,
    };
    let input = json!({});
    let add = |writer: &mut Writer| writer.add_thread(&operation(&input), &new).map(drop);
    assert!(matches!(add(&mut writer), Err(ChangeError::Frozen)));
    assert_eq!(writer.thaw_repository("r").unwrap(), [A, B]);
    add(&mut writer).unwrap();
    for refused in [
        writer.freeze_repository("none"),
        writer.thaw_repository("none"),
    ] {
        assert!(matches!(refused, Err(ChangeError::NotThere(_))));
    }
}
