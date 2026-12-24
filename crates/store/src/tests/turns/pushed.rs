//! 許可したpushの保存と、会話への知らせ。

use super::*;
use crate::{Allowing, SendEnd};

const PUSH: &str = "00000000000000000000000090";
const STATE: &str = "SELECT state || ':' || ifnull(send_state, '') FROM approvals";
const TOLD: &str = "SELECT count(*) FROM turn_inputs WHERE kind = 'push'";
const NOTICES: &str = "SELECT count(*) FROM notifications";

fn push() -> Ulid {
    PUSH.parse().unwrap()
}

pub(in crate::tests) fn allow(writer: &mut Writer) {
    let done = writer.allow_push(push()).unwrap();
    assert!(matches!(done, Allowing::Sending(_)), "{done:?}");
}

pub(in crate::tests) fn end(writer: &mut Writer) {
    assert!(
        writer
            .end_push(&[push()], SendEnd::Unknown(None), false)
            .unwrap()
    );
}

/// Aが応答中で、そのpushが待っている
fn asked() -> Place {
    let place = a_is_answering();
    place.raw(&format!(
        "INSERT INTO repositories (id, audience, push_policy) VALUES ('r', 'private', 'confirm');
         INSERT INTO approvals (id, thread_id, turn, kind, subject, state, repository_id, remote,
             commits, findings, created_at)
         VALUES ('{PUSH}', printf('%026d', 1), 1, 'push', json('{{\"place\": \"x\",
             \"repositories\": [\"r\"], \"first_host\": false, \"by_hook\": false, \"mixed\": false,
             \"refs\": [{{\"name\": \"refs/heads/a\", \"step\": \"new\", \"after\": \"c1\"}}]}}'), 'waiting',
             'r', 'origin', '[\"c1\"]', '[]', 'x')"
    ));
    place
}

/// ACZ-31、ACZ-48：確定の途中で落ちたら、許可も結果も知らせも、何も残らない。もう一度行えば、一つずつ残る
#[test]
fn acz_48_a_kill_while_saving_leaves_nothing_behind() {
    let place = asked();
    drop(stopped(&place, "allow_push", "change:done"));
    assert_eq!(place.one(STATE), "waiting:");
    allow(&mut place.open().unwrap());
    drop(stopped(&place, "end_push", "change:done"));
    let now = || [STATE, TOLD, NOTICES].map(|sql| place.one(sql));
    assert_eq!(now(), ["allowed:sending", "0", "0"]);
    end(&mut place.open().unwrap());
    assert_eq!(now(), ["allowed:unknown", "1", "1"]);
}

/// まだ渡していない知らせがあれば、足さない。準備を始めた後なら、古い文を渡すかもしれないので足す
#[test]
fn a_later_result_replaces_the_notice_only_until_it_is_read() {
    for (prepared, wanted) in [(false, "1"), (true, "2")] {
        let place = asked();
        let mut writer = place.open().unwrap();
        allow(&mut writer);
        end(&mut writer);
        assert!(
            !writer
                .end_push(&[push()], SendEnd::Unknown(None), false)
                .unwrap()
        );
        assert_eq!(place.one(TOLD), "1");
        if prepared {
            let token = place.one("SELECT tokens ->> 0 FROM turns WHERE state = 'sent'");
            complete(&mut writer, A, Token(number(token.parse().unwrap())));
            prepare(&mut writer, A);
            // 分からないままなら、もう一度は知らせない
            assert!(
                !writer
                    .end_push(&[push()], SendEnd::Unknown(None), false)
                    .unwrap()
            );
            assert_eq!(place.one(TOLD), "1");
        }
        assert!(writer.end_push(&[push()], SendEnd::Sent, false).unwrap());
        assert_eq!(place.one(TOLD), wanted);
        assert_eq!(place.one(NOTICES), "1");
        assert!(
            !writer
                .end_push(&[push()], SendEnd::Unknown(None), false)
                .unwrap()
        );
        assert_eq!(place.one(STATE), "allowed:sent");
    }
}
