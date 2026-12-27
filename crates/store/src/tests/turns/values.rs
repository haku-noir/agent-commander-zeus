//! Turnの値の保存（docs/DETAIL.md 9章、ACZ-22・23・24）。

use proptest::prelude::*;

use super::*;
use crate::AiValue;
use crate::values::{Computed, to_rules};

pub(super) const OPEN: &str = r#"{"all":"allow"}"#;
pub(super) const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;
pub(super) const NO_AGY: &str = r#"{"all":"allow","except":{"agy":"deny"}}"#;
pub(super) const NEITHER: &str = r#"{"all":"allow","except":{"agy":"deny","codex":"deny"}}"#;
pub(super) const CLOSED: &str = r#"{"all":"deny"}"#;

pub(super) fn thread(who: ThreadId) -> String {
    format!("{:026}", who.0)
}

/// 保存してあるTurnの値
pub(super) fn stored(place: &Place, who: ThreadId, turn: u64) -> String {
    place.one(&format!(
        "SELECT ai FROM turns WHERE thread_id = '{}' AND number = {turn}",
        thread(who)
    ))
}

pub(super) fn opened(reference: &str, ai: Option<&str>) -> GivenItem {
    let mut item = GivenItem::new(How::Opened);
    item.reference = Some(reference.into());
    item.value.enforced = ai.map(|ai| ai.parse().unwrap());
    item
}

pub(super) fn add(writer: &mut Writer, who: ThreadId, turn: u64, given: Vec<GivenItem>) {
    let records = Records {
        given,
        ..Records::default()
    };
    writer.record(who, TurnNo(turn), &records).unwrap();
}

/// WMHから届いた入力
pub(super) fn arrive(writer: &mut Writer, who: ThreadId, ai: Option<&str>) {
    arrive_as(writer, who, "wmh:task/1", ai);
}

pub(super) fn arrive_as(writer: &mut Writer, who: ThreadId, reference: &str, ai: Option<&str>) {
    let input = Input::new(InputId(new_id(writer)), Source::Wmh);
    let with = With {
        input: Some(Content {
            origin: Some(reference.into()),
            value: crate::Checked {
                source: None,
                enforced: ai.map(|ai| ai.parse().unwrap()),
            },
            ..Content::default()
        }),
        ..With::default()
    };
    let duplicate = false;
    run(writer, Ask::Op(who, Op::Arrive { input, duplicate }), &with).unwrap();
}

/// `from` の今のTurnから `to` へ、`reads` 個を読んだ所で書いた依頼。IDを返す
pub(super) fn ask(
    writer: &mut Writer,
    from: ThreadId,
    turn: u64,
    reads: u64,
    to: ThreadId,
) -> String {
    let id = MessageId(new_id(writer));
    let mut with = letter(turn, "依頼");
    with.letter.as_mut().unwrap().reads = reads;
    let kind = MessageKind::Request { confirm: false };
    let send = MessageOp::Send { id, kind, from, to };
    run(writer, Ask::Message(send), &with).unwrap();
    Ulid::from_number(id.0).to_string()
}

/// 送ったときに値を書く。何も制限がなければ、どこにも送れる
#[test]
fn a_turn_gets_its_value_when_it_is_sent() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    assert_eq!(stored(&place, A, 1), "なし");
    let token = answering(&mut writer, A);
    assert_eq!(stored(&place, A, 1), OPEN);
    complete(&mut writer, A, token);

    // 届いたものの値を受け継ぎ、次のTurnにも残る
    arrive(&mut writer, A, Some(NO_CODEX));
    let token = answering(&mut writer, A);
    assert_eq!(stored(&place, A, 2), NO_CODEX);
    complete(&mut writer, A, token);
    place.raw(&format!("UPDATE threads SET ai = '{NO_AGY}'"));
    say(&mut writer, A, "続けて");
    let token = answering(&mut writer, A);
    // 会話自身の値は、保存せずに、使うときに合わせる。緩めても、読んだものの値より緩くはならない
    let now = || Computed::read(&place.direct()).unwrap().turn(&thread(A), 3);
    assert_eq!(stored(&place, A, 3), NO_CODEX);
    assert_eq!(now().to_string(), NEITHER);
    place.raw(&format!("UPDATE threads SET ai = '{OPEN}'"));
    assert_eq!(now().to_string(), NO_CODEX);
    complete(&mut writer, A, token);

    // 確かめたことのないものは、どこにも送れない（ACZ-23）
    arrive(&mut writer, A, None);
    answering(&mut writer, A);
    assert_eq!(stored(&place, A, 4), CLOSED);
}

/// 前のTurnの値は、会話に入っているものだけから受け継ぐ
#[test]
fn a_turn_takes_only_what_is_in_its_talk() {
    let place = talk();
    let mut writer = place.open().unwrap();
    for ai in [OPEN, NO_CODEX, OPEN] {
        arrive(&mut writer, A, Some(ai));
        let token = answering(&mut writer, A);
        complete(&mut writer, A, token);
    }
    assert_eq!(stored(&place, A, 3), NO_CODEX);
    let left_out = |writer: &mut Writer, turns: &[u64]| {
        say(writer, A, "続けて");
        let prep = prepare(writer, A);
        let left_out: TurnSet = turns.iter().copied().map(TurnNo).collect();
        let op = |new: &mut crate::Fresh<'_, '_>| Op::Commit {
            prep,
            token: new.token(),
            left_out,
        };
        let Answer::Changed { then, .. } = writer.turn(A, op, &With::default()).unwrap() else {
            panic!()
        };
        let [(_, Act::Write(permit))] = &then[..] else {
            panic!("{then:?}")
        };
        let token = permit.token();
        self::op(writer, A, Op::Ack { token });
        complete(writer, A, token);
    };
    // Turn 3は、2を含む会話で応答したので、2だけを抜いても、残る
    left_out(&mut writer, &[2]);
    assert_eq!(stored(&place, A, 4), NO_CODEX);
    left_out(&mut writer, &[2, 3, 4]);
    assert_eq!(stored(&place, A, 5), OPEN);
}

/// 応答中に開いたものと差し込みは、同じ保存でTurnの値を厳しくする
#[test]
fn what_is_read_while_answering_tightens_the_turn_at_once() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    let mut omitted = opened("wmh:task/9", Some(CLOSED));
    (omitted.how, omitted.reason) = (How::Omitted, Some("x".into()));
    add(
        &mut writer,
        A,
        1,
        vec![omitted, GivenItem::from_acz("知らせ".into())],
    );
    assert_eq!(stored(&place, A, 1), OPEN);
    add(
        &mut writer,
        A,
        1,
        vec![opened("wmh:task/1", Some(NO_CODEX))],
    );
    assert_eq!(stored(&place, A, 1), NO_CODEX);
    // 後で緩いものを開いても、緩まない
    add(&mut writer, A, 1, vec![opened("wmh:task/2", Some(NO_AGY))]);
    assert_eq!(stored(&place, A, 1), NEITHER);
    add(&mut writer, A, 1, vec![opened("wmh:task/3", None)]);
    assert_eq!(stored(&place, A, 1), CLOSED);
}

/// 差し込みは、書いたときに値を厳しくする（T13）。読まれずに続きのTurnへ移っても（T6）、自分から始まっても（T14）、
/// 送ったときと同じに値を決める
#[test]
fn every_way_to_start_or_steer_a_turn_gives_it_a_value() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    let id = InputId(new_id(&mut writer));
    let with = With {
        input: Some(Content {
            origin: Some("kbp:K-1".into()),
            value: crate::Checked {
                source: None,
                enforced: Some(NO_CODEX.parse().unwrap()),
            },
            ..Content::default()
        }),
        ..With::default()
    };
    let steer = |new: &mut crate::Fresh<'_, '_>| Op::Steer {
        input: Input::new(id, Source::Kbp),
        token: new.token(),
        supported: true,
    };
    writer.turn(A, steer, &with).unwrap();
    assert_eq!(stored(&place, A, 1), NO_CODEX);

    let talk = writer.thread(A).unwrap().unwrap();
    let tokens = vec![talk.sent().unwrap().1.tokens().as_slice()[0]];
    let unread = vec![id];
    op(&mut writer, A, Op::Complete { tokens, unread });
    let state = "SELECT state FROM turns WHERE number = 2";
    assert_eq!(place.one(state), "sent");
    assert_eq!(stored(&place, A, 2), NO_CODEX);

    place.raw(&format!("UPDATE threads SET ai = '{NO_AGY}'"));
    let start = |new: &mut crate::Fresh<'_, '_>| Op::SelfStart {
        token: new.token(),
        left_out: TurnSet::default(),
    };
    writer.turn(B, start, &With::default()).unwrap();
    assert_eq!(stored(&place, B, 1), OPEN);
    let values = Computed::read(&place.direct()).unwrap();
    assert_eq!(values.turn(&thread(B), 1).to_string(), NO_AGY);
}

/// 依頼の値は、書いた時までに読んだものだけから決まる。書いた後に開いたものは混ざらない
#[test]
fn a_request_carries_only_what_was_read_before_it() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    add(&mut writer, A, 1, vec![opened("wmh:task/1", Some(NO_AGY))]);
    let early = ask(&mut writer, A, 1, 1, B);
    add(
        &mut writer,
        A,
        1,
        vec![opened("wmh:task/2", Some(NO_CODEX))],
    );
    let late = ask(&mut writer, A, 1, 2, ThreadId(3));
    // 数が記録より多ければ、確かめられない
    let unsure = ask(&mut writer, A, 1, 3, ThreadId(3));
    assert_eq!(stored(&place, A, 1), NEITHER);
    let values = Computed::read(&place.direct()).unwrap();
    assert_eq!(values.message(&early).to_string(), NO_AGY);
    assert_eq!(values.message(&late).to_string(), NEITHER);
    assert_eq!(values.message(&unsure).to_string(), CLOSED);

    answering(&mut writer, B);
    assert_eq!(stored(&place, B, 1), NO_AGY);
    let token = answering(&mut writer, ThreadId(3));
    assert_eq!(stored(&place, ThreadId(3), 1), NEITHER);
    complete(&mut writer, ThreadId(3), token);
    answering(&mut writer, ThreadId(3));
    assert_eq!(stored(&place, ThreadId(3), 2), CLOSED);

    // ほかの会話のTurnと依頼を開いたときは、元の値を写しておく
    add(
        &mut writer,
        B,
        1,
        vec![opened(&format!("acz:message/{late}"), None)],
    );
    assert_eq!(stored(&place, B, 1), NEITHER);
    let kept = "SELECT enforced_ai FROM given_items WHERE ref LIKE 'acz:message/%'";
    assert_eq!(place.one(kept), NEITHER);
    // 記録のないTurnは、確かめられない
    let gone = format!("acz:thread/{}#turn=1-9", thread(A));
    add(&mut writer, B, 1, vec![opened(&gone, None)]);
    assert_eq!(stored(&place, B, 1), CLOSED);
}

/// 待ちに戻しても（T8）、値は残る。もう一度送るときに、その後の分を合わせる
#[test]
fn a_turn_sent_again_keeps_its_value() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    let token = send(&mut writer, A);
    add(
        &mut writer,
        A,
        1,
        vec![opened("wmh:task/1", Some(NO_CODEX))],
    );
    op(&mut writer, A, Op::Return(ReturnProof::SilentExit(token)));
    assert_eq!(place.one("SELECT state FROM turns"), "waiting");
    assert_eq!(stored(&place, A, 1), NO_CODEX);
    arrive(&mut writer, A, Some(NO_AGY));
    send(&mut writer, A);
    assert_eq!(stored(&place, A, 1), NEITHER);
}

/// 値を書く所と、読んだものを足す所は、一つずつ。ほかで書くと、値が厳しくならない
#[test]
fn values_and_given_items_are_written_in_one_place() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = vec![];
    let mut left = vec![src.clone()];
    while let Some(folder) = left.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path
                .strip_prefix(&src)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            if name.contains("tests") {
                continue;
            } else if path.is_dir() {
                left.push(path);
            } else if name.ends_with(".rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                for sign in [
                    "INTO given_items",
                    "UPDATE turns SET ai",
                    "INTO turn_inputs",
                    "?3, 'ask'",
                ] {
                    found.extend(text.matches(sign).map(|_| format!("{sign}: {name}")));
                }
            }
        }
    }
    found.sort();
    let expected = [
        // 問い。答えが受け継ぐ値の元（尋ねた所）は、ここで決める
        "?3, 'ask': turns/asks.rs",
        // 分岐。元のTurnを指す1件を足してから、元の行を写す。値は `of_reference` で決め、Turnの値にも合わせる
        "INTO given_items: turns/fork.rs",
        "INTO given_items: turns/fork.rs",
        "INTO given_items: turns/with.rs",
        // 待ちのTurnにだけ足す
        "INTO turn_inputs: reapply.rs",
        "INTO turn_inputs: reapply.rs",
        // 控えから戻して巻き戻しを当て直すとき。新しい待ちのTurnにだけ足す
        "INTO turn_inputs: reapply.rs",
        // 分岐。終わったTurnの入力を、値ごと写す
        "INTO turn_inputs: turns/fork.rs",
        "INTO turn_inputs: turns/save.rs",
        "INTO turn_inputs: turns/save.rs",
        "UPDATE turns SET ai: values.rs",
    ];
    assert_eq!(
        found, expected,
        "足したら、values.rs の `sent` か `opened` を通す"
    );
}

/// `long_talk` の会話を、10番から1,008番まで写す
pub(super) fn many_talks(place: &Place) {
    place.raw(
        "WITH RECURSIVE n(i) AS (SELECT 10 UNION ALL SELECT i + 1 FROM n WHERE i < 1008)
         INSERT INTO threads (id, workspace_id, profile_id, ai, created_at)
             SELECT printf('%026d', i), workspace_id, profile_id, ai, 'x' FROM n, threads WHERE id = printf('%026d', 1);",
    );
    fill(
        place,
        "INSERT INTO turns (thread_id, number, state, created_at, sent_at, received_at, ended_at, tokens,
             answer_order, included, ai)
         SELECT t.id, number, state, 'x', sent_at, received_at, ended_at, tokens, answer_order, included, turns.ai
         FROM threads AS t, turns WHERE t.id > printf('%026d', 9) ORDER BY t.id, number;
         INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
             SELECT substr(thread_id, -13) || printf('%013d', number), thread_id, number, 'user', 'x', 'x'
             FROM turns WHERE thread_id > printf('%026d', 9);",
    );
}

/// 値を決める時間を測る。`cargo test --release -p acz-store -- --ignored --nocapture how_long_values`
#[test]
#[ignore = "時間を測るだけ"]
fn how_long_values_take() {
    let median = |f: &mut dyn FnMut()| {
        let mut all: Vec<f64> = (0..21)
            .map(|_| {
                let start = std::time::Instant::now();
                f();
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        all.sort_by(f64::total_cmp);
        all[10]
    };
    for turns in [100, 1000, 10_000, 20_000] {
        let place = long_talk(turns);
        let conn = place.direct();
        let (me, last) = (thread(A), i64::from(turns));
        let sent = median(&mut || crate::values::sent(&conn, &me, last).unwrap());
        let no_codex = to_rules(&NO_CODEX.parse().unwrap());
        let one = [no_codex];
        let opened = median(&mut || crate::values::opened(&conn, &me, last, &one).unwrap());
        let whole = median(&mut || drop(Computed::read(&conn).unwrap()));
        println!(
            "一つの会話に {turns} Turn: 送る {sent:.2} ms、開く {opened:.2} ms、全部をたどる {whole:.1} ms"
        );
    }
    // 会話1,000本に、20 Turnずつ
    let place = long_talk(20);
    many_talks(&place);
    let conn = place.direct();
    let (me, count) = (thread(ThreadId(500)), place.count("turns"));
    let sent = median(&mut || crate::values::sent(&conn, &me, 20).unwrap());
    let whole = median(&mut || drop(Computed::read(&conn).unwrap()));
    println!("1,000本に {count} Turn: 送る {sent:.2} ms、全部をたどる {whole:.1} ms");
}

/// 会話の進み方の一つ。値の番号は、下の表から選ぶ
#[derive(Clone, Copy, Debug)]
enum Step {
    Say,
    Arrive(usize),
    Open(usize),
    OpenTurn(usize, u64),
    OpenMessage(usize),
    Ask(usize, bool),
    Withdraw(usize),
    Question,
    Reply(usize),
    Next,
}

fn steps() -> impl Strategy<Value = Vec<(usize, Step)>> {
    let ai = 0..5_usize;
    let step = prop_oneof![
        1 => Just(Step::Say),
        1 => ai.clone().prop_map(Step::Arrive),
        3 => ai.prop_map(Step::Open),
        1 => (0..3_usize, 1..4_u64).prop_map(|(who, turn)| Step::OpenTurn(who, turn)),
        1 => (0..6_usize).prop_map(Step::OpenMessage),
        2 => (0..3_usize, any::<bool>()).prop_map(|(to, all)| Step::Ask(to, all)),
        1 => (0..6_usize).prop_map(Step::Withdraw),
        2 => Just(Step::Question),
        2 => (0..3_usize).prop_map(Step::Reply),
        4 => Just(Step::Next),
    ];
    prop::collection::vec((0..3_usize, step), 1..30)
}

/// 三つの会話が、`steps` のとおりに進んだところ。開いたものと届いたものには、別々の参照が付く。`own` は会話の値
fn walked(steps: Vec<(usize, Step)>, own: Vec<usize>) -> Place {
    let place = talk();
    let mut writer = place.open().unwrap();
    let conn = place.direct();
    let count = |sql: String| {
        conn.query_row(&sql, [], |row| row.get::<_, i64>(0))
            .unwrap()
            .cast_unsigned()
    };
    let all = [A, B, ThreadId(3)];
    let values = [OPEN, OPEN, NO_CODEX, NO_AGY, CLOSED];
    for (who, own) in all.iter().zip(own) {
        place.raw(&format!(
            "UPDATE threads SET ai = '{}' WHERE id = '{}'",
            values[own],
            thread(*who)
        ));
    }
    let mut messages: Vec<String> = vec![];
    let mut senders: Vec<ThreadId> = vec![];
    let mut questions: Vec<Ulid> = vec![];
    for (at, (who, step)) in steps.into_iter().enumerate() {
        let me = all[who];
        let sent = writer
            .thread(me)
            .unwrap()
            .unwrap()
            .sent()
            .map(|(no, sent)| (no.0, sent.tokens().as_slice()[0]));
        match (step, sent) {
            (Step::Say, _) => say(&mut writer, me, "x"),
            (Step::Arrive(ai), _) => arrive_as(
                &mut writer,
                me,
                &format!("wmh:question/{at}"),
                Some(values[ai]),
            ),
            (Step::Next, None) => {
                if writer
                    .startable()
                    .unwrap()
                    .ready
                    .iter()
                    .any(|(ready, _)| *ready == me)
                {
                    answering(&mut writer, me);
                }
            }
            (Step::Next, Some((_, token))) => complete(&mut writer, me, token),
            // 知らせは届くが、本文は渡さないので、値は変わらない。もう終わった依頼では断られる
            (Step::Withdraw(n), _) => {
                if let Some(id) = messages.get(n) {
                    let id = MessageId(id.parse::<Ulid>().unwrap().number());
                    let withdraw = MessageOp::Withdraw { id, by: senders[n] };
                    let _ = run(&mut writer, Ask::Message(withdraw), &With::default());
                }
            }
            // 答えは、尋ねた所の値を受け継いで、次の入力になる
            (Step::Reply(n), _) => {
                if let Some(id) = questions.get(n) {
                    writer.reply_question(*id, Some("甲")).unwrap();
                }
            }
            (_, None) => continue,
            (Step::Question, Some(_)) => {
                let input = serde_json::json!({ "at": at });
                let id = Ulid::from_number(at as u128 + 1);
                let operation = crate::Operation {
                    id,
                    name: "ask",
                    caller: "試験",
                    input: &input,
                };
                // 待っている問いが多すぎれば、断られる
                if writer
                    .ask_question(&operation, me, "どれにする", &[])
                    .is_ok()
                {
                    let last = "SELECT max(id) FROM approvals WHERE kind = 'ask'";
                    questions.push(
                        conn.query_row(last, [], |row| row.get::<_, String>(0))
                            .unwrap()
                            .parse()
                            .unwrap(),
                    );
                }
            }
            (Step::Open(ai), Some((no, _))) => add(
                &mut writer,
                me,
                no,
                vec![opened(&format!("wmh:doc/{at}@1"), Some(values[ai]))],
            ),
            (Step::OpenTurn(of, turn), Some((no, _))) => {
                let reference = format!("acz:thread/{}#turn={turn}", thread(all[of]));
                // 応答中のTurnは、この後に読むものの分だけ、たどった値の方が厳しくなる
                let done = format!(
                    "SELECT count(*) FROM turns WHERE state = 'completed' AND thread_id = '{}' AND number = {turn}",
                    thread(all[of])
                );
                if count(done) == 1 {
                    add(&mut writer, me, no, vec![opened(&reference, None)]);
                }
            }
            (Step::OpenMessage(n), Some((no, _))) => {
                if let Some(id) = messages.get(n) {
                    add(
                        &mut writer,
                        me,
                        no,
                        vec![opened(&format!("acz:message/{id}"), None)],
                    );
                }
            }
            (Step::Ask(to, whole), Some((no, _))) => {
                if to != who {
                    let reads = count(format!(
                        "SELECT count(*) FROM given_items WHERE thread_id = '{}' AND turn = {no}",
                        thread(me)
                    ));
                    messages.push(ask(
                        &mut writer,
                        me,
                        no,
                        if whole { reads } else { reads / 2 },
                        all[to],
                    ));
                    senders.push(me);
                }
            }
        }
    }
    drop(writer);
    drop(conn);
    place
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, failure_persistence: None, ..ProptestConfig::default() })]

    /// 直接つながるものだけから決めた値は、保存した値を使わずに、全部の会話をたどった値と同じ
    #[test]
    fn the_stored_value_is_what_the_whole_record_says(steps in steps(), own in prop::collection::vec(0..5_usize, 3)) {
        let place = walked(steps, own);
        let conn = place.direct();
        // 保存した値を抜いて、元からたどる
        conn.execute_batch("BEGIN").unwrap();
        let mut read = conn.prepare("SELECT thread_id, number, ai FROM turns WHERE answer_order NOTNULL").unwrap();
        let rows = read.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).unwrap();
        let kept: Vec<(String, i64, AiValue)> = rows.map(Result::unwrap).collect();
        let with = Computed::read(&conn).unwrap();
        conn.execute_batch(&format!("UPDATE turns SET ai = '{OPEN}', ai_start = '{OPEN}';
            UPDATE given_items SET enforced_ai = '{OPEN}' WHERE ref LIKE 'acz:%'")).unwrap();
        let bare = Computed::read(&conn).unwrap();
        conn.execute_batch("ROLLBACK").unwrap();
        for (thread, turn, ai) in kept {
            // 会話自身の値は、保存していない
            let own = conn.query_row("SELECT ai FROM threads WHERE id = ?1", [&thread], |row| row.get::<_, AiValue>(0));
            let ai = ai.strictest(&own.unwrap());
            let [ai, bare, with] = [ai, bare.turn(&thread, turn), with.turn(&thread, turn)].map(|ai| to_rules(&ai));
            prop_assert_eq!(&ai, &bare, "{} {}", &thread, turn);
            prop_assert_eq!(&ai, &with, "{} {}", &thread, turn);
        }
    }

    /// 開き直す元の範囲は、値の計算がたどる範囲と、過不足なく同じ
    #[test]
    fn acz_22_the_origins_are_what_the_values_come_from(steps in steps()) {
        let place = walked(steps, vec![0; 3]);
        let conn = place.direct();
        let sql = "SELECT ref FROM given_items WHERE ref NOT LIKE 'acz:%'
                   UNION SELECT origin_ref FROM turn_inputs WHERE origin_ref NOT NULL";
        let all: Vec<String> = conn.prepare(sql).unwrap().query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect();
        let open = format!("UPDATE turns SET ai = iif(ai IS NULL, NULL, '{OPEN}'), ai_start = iif(ai_start IS NULL, NULL, '{OPEN}');
            UPDATE given_items SET enforced_ai = iif(enforced_ai IS NULL, NULL, '{OPEN}');
            UPDATE turn_inputs SET enforced_ai = iif(enforced_ai IS NULL, NULL, '{OPEN}')");
        let found = [A, B, ThreadId(3)].map(|who| (who, crate::values::origins(&conn, who).unwrap()));
        for reference in all {
            conn.execute_batch(&format!("BEGIN; {open};
                UPDATE given_items SET enforced_ai = '{CLOSED}' WHERE ref = '{reference}';
                UPDATE turn_inputs SET enforced_ai = '{CLOSED}' WHERE origin_ref = '{reference}'")).unwrap();
            let values = Computed::read(&conn).unwrap();
            conn.execute_batch("ROLLBACK").unwrap();
            for (who, found) in &found {
                let is_origin = found.iter().any(|one| one.reference == reference);
                let closes = values.thread(&thread(*who)).to_string() == CLOSED;
                prop_assert_eq!(is_origin, closes, "{:?} {}", who, reference);
            }
        }
    }
}
