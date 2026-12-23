//! 規則と表のつなぎの試験。

use acz_rules::*;
use serde_json::json;

use super::{Place, Running, empty, operation, stopped};
use crate::turns::{
    Answer, Ask, Content, Letter, Mismatch, Removal, TurnError, With, measure, step,
};
use crate::{Applied, StoreError, SystemSource, Ulid, Writer};

mod same;

const A: ThreadId = ThreadId(1);
const B: ThreadId = ThreadId(2);

/// 作業場所、Profile、三つのThreadが入ったデータ
fn talk() -> Place {
    let place = empty();
    drop(Writer::create(&place.root, SystemSource).unwrap());
    place.raw(
        "INSERT INTO workspaces (id, name, kind, path, path_key, created_at)
             VALUES (printf('%026d', 1), '写真', 'folder', '<場所>', '<場所>', 'x');
         INSERT INTO profiles (id, name, created_at) VALUES (printf('%026d', 1), 'リード', 'x');
         INSERT INTO threads (id, workspace_id, profile_id, ai, created_at)
             SELECT printf('%026d', value), printf('%026d', 1), printf('%026d', 1),
                    '{\"all\":\"allow\"}', 'x' FROM json_each('[1,2,3]');",
    );
    place
}

fn number(id: Ulid) -> u128 {
    id.number()
}

/// 一回の操作を保存し、確定した後に行うことを返す
fn run(writer: &mut Writer, ask: Ask, with: &With) -> Result<Vec<(ThreadId, Act)>, TurnError> {
    match writer.change(|tx| step(tx, ask, with))? {
        Answer::Changed(then) => Ok(then),
        Answer::Recorded(rule) => panic!("変わるはず: {rule:?}"),
    }
}

fn op(writer: &mut Writer, who: ThreadId, op: Op) -> Vec<(ThreadId, Act)> {
    run(writer, Ask::Op(who, op), &With::default()).unwrap()
}

fn new_id(writer: &mut Writer) -> u128 {
    number(
        writer
            .change(|tx| Ok::<_, StoreError>(tx.new_id()?))
            .unwrap(),
    )
}

fn say(writer: &mut Writer, who: ThreadId, body: &str) {
    let input = Input::new(InputId(new_id(writer)), Source::User);
    let content = Content {
        body: Some(body.into()),
        ..Content::default()
    };
    let with = With {
        input: Some(content),
        ..With::default()
    };
    let duplicate = false;
    run(writer, Ask::Op(who, Op::Arrive { input, duplicate }), &with).unwrap();
}

/// 待ちのTurnを、送ると決めるまで進める
fn send(writer: &mut Writer, who: ThreadId) -> Token {
    let prep = PrepId(new_id(writer));
    op(writer, who, Op::Prepare { prep });
    let token = Token(new_id(writer));
    let left_out = TurnSet::default();
    let then = op(
        writer,
        who,
        Op::Commit {
            prep,
            token,
            left_out,
        },
    );
    assert!(matches!(then[..], [(_, Act::Write(_))]));
    token
}

fn answering(writer: &mut Writer, who: ThreadId) -> Token {
    let token = send(writer, who);
    op(writer, who, Op::Ack { token });
    token
}

fn complete(writer: &mut Writer, who: ThreadId, token: Token) {
    let (tokens, unread) = (vec![token], vec![]);
    op(writer, who, Op::Complete { tokens, unread });
}

fn letter(turn: u64, body: &str) -> With {
    With {
        letter: Some(Letter {
            turn: TurnNo(turn),
            reads: 0,
            body: body.into(),
            task: None,
            value: Default::default(),
        }),
        ..With::default()
    }
}

fn ask_b(id: u128) -> Ask {
    Ask::Message(MessageOp::Send {
        id: MessageId(id),
        kind: MessageKind::Request { confirm: false },
        from: A,
        to: B,
    })
}

/// AがBに依頼する。操作IDは決めてある
pub(super) fn send_once(writer: &mut Writer) -> Result<Applied, TurnError> {
    writer.apply(&operation(&json!({"text": "依頼"})), |tx| {
        let id = number(tx.new_id().map_err(StoreError::from)?);
        step(tx, ask_b(id), &letter(1, "依頼"))?;
        Ok(vec![])
    })
}

/// 起動し直したときの、全部のThreadの後始末
pub(super) fn restart(writer: &mut Writer) {
    writer
        .change(|tx| -> Result<(), TurnError> {
            for who in [A, B, ThreadId(3)] {
                let ask = Ask::Op(who, Op::Restart(RestartKind::Normal));
                step(tx, ask, &With::default())?;
            }
            Ok(())
        })
        .unwrap();
}

impl Place {
    /// 一つの値を文字列で読む
    fn one(&self, sql: &str) -> String {
        let sql = format!("SELECT ifnull(CAST(({sql}) AS TEXT), 'なし')");
        self.direct().query_row(&sql, [], |row| row.get(0)).unwrap()
    }
}

/// Aが応答中で、Bはまだ何もしていない
fn a_is_answering() -> Place {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    answering(&mut writer, A);
    place
}

/// Bが、Aの依頼を受けて応答中。Aは終わって、待っている
fn b_is_answering() -> (Place, Token) {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    send_once(&mut writer).unwrap();
    let token = place.one("SELECT tokens ->> 0 FROM turns WHERE state = 'sent'");
    complete(&mut writer, A, Token(number(token.parse().unwrap())));
    let token = answering(&mut writer, B);
    (place, token)
}

/// ACZ-11、ACZ-56：依頼の保存と配送は、どこで落ちても、両方残るか、どちらも残らない
#[test]
fn a_message_cut_off_by_a_kill_is_delivered_whole_or_not_at_all() {
    std::thread::scope(|all| {
        for (point, saved) in [
            ("apply:begun", false),
            ("apply:changed", false),
            ("apply:recorded", false),
            ("apply:committed", true),
        ] {
            all.spawn(move || {
                let place = a_is_answering();
                drop(stopped(&place, "message", point));
                let rows = || {
                    let of_b = "SELECT count(*) FROM turns JOIN turn_inputs ON turn = number
                                AND turn_inputs.thread_id = turns.thread_id WHERE message_id NOT NULL";
                    let deliveries = place.one(of_b);
                    (place.count("messages"), deliveries, place.count("requests"))
                };
                let whole = (1, "1".into(), 1);
                let none = (0, "0".into(), 0);
                assert_eq!(rows(), if saved { whole.clone() } else { none }, "{point}");
                // 同じ操作IDで送り直しても、一度だけになる
                let mut writer = place.open().unwrap();
                let again = send_once(&mut writer).unwrap();
                assert_eq!(matches!(again, Applied::Again(_)), saved, "{point}");
                assert_eq!(rows(), whole, "{point}");
            });
        }
    });
}

/// ACZ-7、ACZ-51：Bが応答中に落ちて、起動し直した。後始末の途中でまた落ちても、知らせは一度だけ
#[test]
fn a_restart_ends_the_former_turn_and_tells_the_waiting_side_once() {
    let (place, _) = b_is_answering();
    place.raw(
        "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, created_at)
         VALUES (printf('%026d', 9), printf('%026d', 2), 1, 'run', '{}', 'waiting', 'x')",
    );
    let state = || {
        place.one(
            "SELECT group_concat(state || ifnull(':' || why, ''), ' ') FROM
             (SELECT * FROM turns ORDER BY thread_id, number)",
        )
    };
    drop(stopped(&place, "restart", "change:done"));
    assert_eq!(state(), "completed sent");
    // 二度行っても、二度は知らせない
    let mut running = Running::start(&place, "restart", "");
    running.0.wait().unwrap();
    drop(running);
    let mut writer = place.open().unwrap();
    restart(&mut writer);
    assert_eq!(state(), "completed waiting interrupted:server_crash");
    let told = "SELECT group_concat(kind || about_turn) FROM turn_inputs WHERE kind = 'halted'";
    assert_eq!(place.one(told), "halted1");
    assert_eq!(place.one("SELECT halted_turn FROM messages"), "1");
    assert_eq!(place.one("SELECT stage FROM messages"), "open");
    assert_eq!(place.one("SELECT state FROM approvals"), "withdrawn");

    // 知らせてあるので、Bには催促しない（M3）
    let idle = writer.change(|tx| step(tx, Ask::FollowUp(B), &With::default()));
    assert!(matches!(idle, Ok(Answer::Recorded(Rule::M3))), "{idle:?}");
    // Aは、知らせを受けて次のTurnを始める
    let token = answering(&mut writer, A);
    complete(&mut writer, A, token);
}

/// 不明のTurnを送り直すと、同じ中身の新しい入力になる（T11）。許可も取り下げてある
#[test]
fn a_resent_input_has_the_same_content() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "写真の日付を読む");
    send(&mut writer, A);
    restart(&mut writer);
    let target = ResolveTarget::Turn(TurnNo(1));
    let resend = true;
    op(&mut writer, A, Op::Resolve { target, resend });
    let same = "SELECT group_concat(turn || body || (resent_from IS NOT NULL)) FROM
                (SELECT * FROM turn_inputs ORDER BY turn)";
    assert_eq!(place.one(same), "1写真の日付を読む0,2写真の日付を読む1");
}

/// 返信の入力は返信の行を指し、読むと、返した先の依頼になる
#[test]
fn a_reply_is_its_own_row_and_is_read_back_as_the_answer_to_the_request() {
    let (place, token) = b_is_answering();
    let mut writer = place.open().unwrap();
    let id = place.one("SELECT id FROM messages");
    let id = MessageId(number(id.parse().unwrap()));
    let reply = MessageOp::Reply {
        id,
        by: B,
        answer: ReplyAs::Result,
        lacking: false,
    };
    run(&mut writer, Ask::Message(reply), &letter(1, "結果")).unwrap();
    complete(&mut writer, B, token);
    let bodies = "SELECT group_concat(messages.kind || body || stage) FROM
                  (SELECT message_id FROM turn_inputs WHERE kind = 'reply') JOIN messages ON id = message_id";
    assert_eq!(place.one(bodies), "reply結果closed");
    assert_eq!(
        place.one("SELECT ending FROM messages WHERE kind = 'request'"),
        "result"
    );

    // 利用者が、Aへ送らないと決めた。返した先が分かるので、届けられなかったことだけが届く
    let input = place.one("SELECT id FROM turn_inputs WHERE kind = 'reply'");
    let input = InputId(number(input.parse().unwrap()));
    let withhold = MessageOp::Withhold { thread: A, input };
    run(&mut writer, Ask::Message(withhold), &With::default()).unwrap();
    let told = "SELECT messages.kind FROM turn_inputs JOIN messages ON messages.id = message_id
                WHERE turn_inputs.kind = 'undelivered'";
    assert_eq!(place.one(told), "request");
}

/// 差し込み二つが読まれないまま終わり、まとめた続きのTurnになる（T6）
fn two_carried() -> (Place, Writer, [Token; 2]) {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    let first = place.one("SELECT tokens ->> 0 FROM turns");
    let steers = ["一つ目", "二つ目"].map(|body| {
        let input = Input::new(InputId(new_id(&mut writer)), Source::User);
        let token = Token(new_id(&mut writer));
        let supported = true;
        let steer = Op::Steer {
            input,
            token,
            supported,
        };
        let content = Content {
            body: Some(body.into()),
            ..Content::default()
        };
        let with = With {
            input: Some(content),
            ..With::default()
        };
        run(&mut writer, Ask::Op(A, steer), &with).unwrap();
        (input.id, token)
    });
    let tokens = vec![Token(number(first.parse().unwrap()))];
    let unread = steers.iter().map(|s| s.0).collect();
    op(&mut writer, A, Op::Complete { tokens, unread });
    (place, writer, steers.map(|s| s.1))
}

const STEERS: &str = "SELECT group_concat(turn || body || ifnull(steer_state, '') || carried, ' ')
                      FROM (SELECT * FROM turn_inputs WHERE body <> '始めて' ORDER BY id)";

/// ACZ-2、ACZ-3：まとめたTurnの一部だけが読まれたら、残りは続きへ移る。途中で中断したら、不明になる
#[test]
fn steers_carried_together_are_kept_through_each_ending() {
    let (place, mut writer, [_, second]) = two_carried();
    assert_eq!(place.one(STEERS), "2一つ目0 2二つ目0");
    op(&mut writer, A, Op::Ack { token: second });
    assert_eq!(place.one(STEERS), "2一つ目saving1 2二つ目0");
    complete(&mut writer, A, second);
    assert_eq!(place.one(STEERS), "3一つ目0 2二つ目0");

    let (place, mut writer, [first, second]) = two_carried();
    let cause = Cause::ProcessExit;
    let token = first;
    op(&mut writer, A, Op::Interrupt { token, cause });
    assert_eq!(place.one(STEERS), "2一つ目unknown1 2二つ目unknown1");
    // 後から番号が届けば、読まれたと分かる。残りは、利用者が送り直す
    op(&mut writer, A, Op::Ack { token: second });
    let input = place.one("SELECT id FROM turn_inputs WHERE steer_state = 'unknown'");
    let target = ResolveTarget::Steer(TurnNo(2), InputId(number(input.parse().unwrap())));
    let resend = true;
    op(&mut writer, A, Op::Resolve { target, resend });
    assert_eq!(place.one(STEERS), "2一つ目resent1 2二つ目read1 3一つ目0");
}

/// 会話を片付けると、答え待ちが終わり、担当が空く（M8、7章）
#[test]
fn a_removed_talk_waits_for_nothing_and_frees_its_actor() {
    let (place, token) = b_is_answering();
    let mut writer = place.open().unwrap();
    complete(&mut writer, B, token);
    place.raw(
        "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, created_at)
             VALUES (printf('%026d', 9), printf('%026d', 2), 1, 'ask', '{}', 'waiting', 'x');
         INSERT INTO awaited (id, thread_id, target_ref, asked_at)
             VALUES (printf('%026d', 9), printf('%026d', 2), 'wmh:question/1', 'x');
         INSERT INTO thread_actors (thread_id, actor, attached_at)
             VALUES (printf('%026d', 2), 'wmh:actor/1', 'x');",
    );
    // 答えを待つ間は、催促しない（ACZ-50）
    let idle = writer.change(|tx| step(tx, Ask::FollowUp(B), &With::default()));
    assert!(matches!(idle, Ok(Answer::Recorded(Rule::M3))), "{idle:?}");
    let with = With {
        removal: Removal::Delete,
        ..With::default()
    };
    let remove = || Ask::Message(MessageOp::Remove { thread: B });
    run(&mut writer, remove(), &with).unwrap();
    let left = "SELECT (SELECT state FROM approvals) || (SELECT count(ended_at) FROM awaited)
                || (SELECT count(detached_at) FROM thread_actors) || (SELECT ending FROM messages)
                || (SELECT count(deleted_at) FROM threads) || (SELECT count(archived_at) FROM threads)";
    assert_eq!(place.one(left), "withdrawn11thread_gone10");
    let again = run(&mut writer, remove(), &with);
    let gone = matches!(
        again,
        Err(TurnError::Refused(Rule::M8, Refusal::ThreadGone))
    );
    assert!(gone, "{again:?}");
}

/// 会話が長くても、中身を読むTurnは増えない
#[test]
fn a_long_talk_is_read_only_where_needed() {
    let place = long_talk(300);
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "次");
    assert_eq!(measure(&writer, A, true), 301);
    // 待ちと、最後に送ったもの
    assert_eq!(measure(&writer, A, false), 2);
}

/// 断られた、食い違っている、保存できない、を見分けられる
#[test]
fn refusals_mismatches_and_failures_are_told_apart() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let prep = PrepId(new_id(&mut writer));
    let ask = || Ask::Op(A, Op::Prepare { prep });
    let refused = run(&mut writer, ask(), &With::default());
    let why = vec![Reason::NothingWaiting];
    assert!(
        matches!(&refused, Err(TurnError::Refused(Rule::T2, Refusal::CannotStart(r))) if *r == why),
        "{refused:?}"
    );
    // 本文のない利用者の入力は、表が断る。何も残さない
    let input = Input::new(InputId(new_id(&mut writer)), Source::User);
    let duplicate = false;
    let arrive = Ask::Op(A, Op::Arrive { input, duplicate });
    let refused = run(&mut writer, arrive, &With::default());
    assert!(
        matches!(refused, Err(TurnError::Mismatch(Mismatch::Table(_)))),
        "{refused:?}"
    );
    assert_eq!(place.count("turns"), 0);

    // 規則の検査に合わないDB。準備中なのは、一番小さい待ちではない
    for body in ["一つ目", "二つ目"] {
        say(&mut writer, A, body);
    }
    place.raw(
        "INSERT INTO turns (thread_id, number, state, created_at, prep_id)
         VALUES (printf('%026d', 1), 2, 'waiting', 'x', NULL);
         INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
         VALUES (printf('%026d', 5), printf('%026d', 1), 2, 'user', 'x', 'x');
         UPDATE turns SET prep_id = printf('%026d', 6) WHERE number = 2;",
    );
    let broken = run(&mut writer, ask(), &With::default());
    let wanted = Mismatch::Thread(A, Broken::PreparingNotFirst(TurnNo(2)));
    assert!(
        matches!(&broken, Err(TurnError::Mismatch(m)) if *m == wanted),
        "{broken:?}"
    );

    // ほかの接続が書く権利を持っている
    let other = place.direct();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    writer.conn.busy_timeout(std::time::Duration::ZERO).unwrap();
    let failed = run(&mut writer, ask(), &With::default());
    assert!(
        matches!(failed, Err(TurnError::Store(StoreError::Busy))),
        "{failed:?}"
    );
}

/// 同じThreadに同時に届いても、後の方は、先の方を保存した後の状態で判断する
#[test]
fn of_two_operations_at_once_the_later_one_sees_the_earlier() {
    let place = talk();
    let writer = std::sync::Mutex::new(place.open().unwrap());
    let together = std::sync::Barrier::new(2);
    let race = |one: &(dyn Fn(&mut Writer) -> bool + Sync)| {
        let go = || {
            together.wait();
            one(&mut writer.lock().unwrap())
        };
        std::thread::scope(|all| {
            let both = [all.spawn(go), all.spawn(go)];
            both.map(|one| one.join().unwrap())
                .iter()
                .filter(|ok| **ok)
                .count()
        })
    };
    let said = race(&|w| {
        say(w, A, "入力");
        true
    });
    assert_eq!(
        (said, place.count("turns"), place.count("turn_inputs")),
        (2, 1, 2)
    );
    for _ in 0..5 {
        // 準備を始められるのは一人だけ
        let prepared = race(&|w| {
            let prep = PrepId(new_id(w));
            run(w, Ask::Op(A, Op::Prepare { prep }), &With::default()).is_ok()
        });
        assert_eq!(prepared, 1);
        restart(&mut writer.lock().unwrap());
    }
}

/// Aに、終わったTurnが `turns` 件ある
fn long_talk(turns: u32) -> Place {
    let place = talk();
    let conn = place.direct();
    // 一件ずつ確かめるトリガーは、まとめて入れる間だけ外す
    let sql = "SELECT name, sql FROM sqlite_schema WHERE type = 'trigger' AND tbl_name IN ('turns', 'turn_inputs')";
    let mut triggers = conn.prepare(sql).unwrap();
    let triggers = triggers
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap();
    let triggers: Vec<(String, String)> = triggers.map(Result::unwrap).collect();
    let drop: String = triggers
        .iter()
        .map(|(name, _)| format!("DROP TRIGGER {name};"))
        .collect();
    let make: String = triggers.iter().map(|(_, sql)| format!("{sql};")).collect();
    let body = "本文".repeat(300);
    conn.execute_batch(&format!(
        "BEGIN; {drop}
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {turns})
         INSERT INTO turns (thread_id, number, state, created_at, sent_at, received_at, ended_at,
             tokens, answer_order, included, ai)
         SELECT printf('%026d', 1), i, 'completed', 'x', 'x', 'x', 'x', json_array(printf('%026d', i)),
             i, iif(i = 1, '[]', json_array(json_array(1, i - 1))), '{{\"all\":\"allow\"}}' FROM n;
         INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
         SELECT printf('%026d', number), thread_id, number, 'user', '{body}', 'x' FROM turns;
         {make} COMMIT;"
    ))
    .unwrap();
    place
}

/// 一回の判断と保存の時間を測る。`cargo test --release -p acz-store -- --ignored --nocapture how_long`
#[test]
#[ignore = "時間を測るだけ"]
fn how_long_a_decision_takes_in_a_long_talk() {
    for turns in [100, 1000, 5000, 10_000] {
        let place = long_talk(turns);
        let mut writer = place.open().unwrap();
        let mut took: Vec<(&str, Vec<f64>)> = vec![];
        for round in 0..30 {
            let mut at = 0;
            let mut time = |name, f: &mut dyn FnMut()| {
                let start = std::time::Instant::now();
                f();
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                if round == 0 {
                    took.push((name, vec![]));
                }
                took[at].1.push(ms);
                at += 1;
            };
            time("全部を読む（保存なし）", &mut || {
                assert!(measure(&writer, A, true) > 0)
            });
            time("要る分だけ読む（保存なし）", &mut || {
                assert!(measure(&writer, A, false) > 0)
            });
            let input = Input::new(InputId(new_id(&mut writer)), Source::User);
            let with = With {
                input: Some(Content {
                    body: Some("入力".into()),
                    ..Content::default()
                }),
                ..With::default()
            };
            let duplicate = false;
            time("T1 届く", &mut || {
                let arrive = Ask::Op(A, Op::Arrive { input, duplicate });
                run(&mut writer, arrive, &with).unwrap();
            });
            let prep = PrepId(new_id(&mut writer));
            time("T2 準備", &mut || {
                drop(op(&mut writer, A, Op::Prepare { prep }))
            });
            let token = Token(new_id(&mut writer));
            time("T3 送る", &mut || {
                let left_out = TurnSet::default();
                let commit = Op::Commit {
                    prep,
                    token,
                    left_out,
                };
                drop(op(&mut writer, A, commit));
            });
            time("T5 受領", &mut || {
                drop(op(&mut writer, A, Op::Ack { token }))
            });
            time("T6 完了", &mut || complete(&mut writer, A, token));
        }
        println!("== 終わったTurn {turns} 件（30回の中央値。ms）");
        for (name, mut ms) in took {
            ms.sort_by(f64::total_cmp);
            println!("{name}: {:.2}", ms[ms.len() / 2]);
        }
    }
}
