//! 送らない場所を道具が読むとき、値を足す順（docs/DETAIL.md 9章）。どの場所を読むかの見分けは、サーバーの試験で見る。

mod common;

use std::sync::Arc;

use acz_provider_traits::link::{Break, Item, Permission, ToolAct};
use acz_store::{DataRoot, value_file};
use serde_json::json;

use common::play::*;
use common::puppet::Did;
use common::*;

fn guarded() -> Play {
    play_with(|setup| setup.gate = Arc::new(Guarding))
}

fn call(id: &str) -> Item {
    Item::ToolCall {
        call_id: id.into(),
        name: "Read".into(),
        input: json!({}),
        act: ToolAct::Read { path: "x".into() },
    }
}

fn result(id: &str, permission: Permission) -> Item {
    Item::ToolResult {
        call_id: id.into(),
        output: json!("中身"),
        failed: Some(false),
        permission,
    }
}

/// 値のファイルにある、Codexに送れないとする行の数
fn told(place: &Place) -> usize {
    let root = DataRoot::new(place.dir.path().join("cosmos")).unwrap();
    let text = std::fs::read_to_string(value_file(&root, A)).unwrap();
    text.lines().filter(|line| line.contains("codex")).count()
}

/// 許すと答えた時には、もう値が足してある。断った分は足さない。同じ場所は、一つのTurnに一度だけ
#[test]
fn acz_24_what_a_tool_reads_is_kept_before_it_is_allowed() {
    let play = guarded();
    let (stage, token) = play.answering();
    stage.ask("no", Some(token));
    assert_eq!(stage.did(), Did::Answered("no".into(), false));
    assert_eq!(play.place.one(GUARDED), "0");
    stage.ask("yes", Some(token));
    assert_eq!(stage.did(), Did::Answered("yes".into(), true));
    assert_eq!(play.place.one(GUARDED), "1");
    assert_eq!(play.place.one(NOT_TO_CODEX), "deny");
    // 同じTurnの中で、WMHとKBPに書くものにも効く
    assert_eq!(told(&play.place), 1);
    stage.ask("yes2", Some(token));
    assert_eq!(stage.did(), Did::Answered("yes2".into(), true));
    stage.completed(token);
    play.until_states("completed");
    // ACZの足した行を、エージェントが開いたものとは数えない
    let opened = "SELECT count(*) FROM given_items WHERE how = 'opened'";
    assert_eq!(play.place.one(opened), "1");
    play.finish();
}

/// 利用者に尋ねた分は、許されたときだけ足す
#[test]
fn what_a_person_allows_is_kept_and_what_they_refuse_is_not() {
    let play = guarded();
    let (stage, token) = play.answering();
    for (id, allow, kept) in [("q1", false, "0"), ("q2", true, "1")] {
        stage.ask(id, Some(token));
        let approval = waiting_approval(&play.place);
        assert_eq!(play.place.one(GUARDED), "0", "尋ねただけでは、読んでいない");
        play.runner.answer(A, approval, allow, None).unwrap();
        assert_eq!(stage.did(), Did::Answered(id.into(), allow));
        assert_eq!(play.place.one(GUARDED), kept, "{id}");
    }
    stage.completed(token);
    play.until_states("completed");
    play.finish();
}

/// 問い合わせなしで動いた道具は、その結果を見せる前に足す。断ったものと、許した後のものは、もう足さない
#[test]
fn a_tool_that_never_asked_is_kept_before_its_result() {
    let play = guarded();
    let (stage, token) = play.answering();
    for (id, permission) in [("c1", Permission::Denied), ("c2", Permission::Unanswered)] {
        stage.output(token, false, call(id));
        stage.output(token, false, result(id, permission));
    }
    let results = "SELECT count(*) FROM events WHERE kind = 'tool_result'";
    play.place.until(results, "2");
    assert_eq!(play.place.one(GUARDED), "0");
    stage.output(token, false, call("c3"));
    stage.output(token, false, result("c3", Permission::NeverAsked));
    play.place.until(results, "3");
    assert_eq!(play.place.one(GUARDED), "1");
    assert_eq!(play.place.one(NOT_TO_CODEX), "deny");
    stage.completed(token);
    play.until_states("completed");
    play.finish();
}

/// 結果が届かないまま終わった道具も、問い合わせが来ていなければ、読んだとみなす
#[test]
fn a_tool_without_a_result_is_taken_as_read() {
    for broken in [false, true] {
        let play = guarded();
        let (stage, token) = play.answering();
        // 断ったものは、結果が届かなくても、読んでいない
        stage.output(token, false, call("no"));
        stage.ask("no", Some(token));
        assert_eq!(stage.did(), Did::Answered("no".into(), false));
        stage.output(token, false, call("c1"));
        match broken {
            true => stage.broken(token, Break::Failed { message: None }),
            false => stage.completed(token),
        }
        play.until_states(if broken {
            "interrupted:failed"
        } else {
            "completed"
        });
        assert_eq!(play.place.one(GUARDED), "1");
        play.finish();
    }
}

/// 値のファイルに足せなければ、規則が許しても、利用者が許しても、動かさない
#[test]
fn what_cannot_be_kept_is_not_allowed() {
    let play = guarded();
    let (stage, token) = play.answering();
    let root = DataRoot::new(play.place.dir.path().join("cosmos")).unwrap();
    std::fs::remove_file(value_file(&root, A)).unwrap();
    stage.ask("yes", Some(token));
    assert_eq!(stage.did(), Did::Answered("yes".into(), false));
    play.runner.close();
}
