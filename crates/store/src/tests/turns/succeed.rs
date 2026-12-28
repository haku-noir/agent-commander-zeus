//! 担当を続ける、替える（7章）。担当は、いつも一つの会話だけにあり、終わっていないものは、失われない（ACZ-37）。

use super::actors::{LEAD, X, asked, choosing, existing, seated};
use super::values::arrive;
use super::*;
use crate::{
    ActorRefusal, ActorWish, Again, AiValue, Applied, ChangeError, Checked, Inherited, LeftBehind,
    Reading, Rehearsal, Replied, Role, Succeeding,
};

const C: ThreadId = ThreadId(3);
const ONLY_CLAUDE: &str = r#"{"all":"allow","except":{"agy":"deny","codex":"deny"}}"#;
const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;

pub(super) fn ids(who: ThreadId) -> String {
    Ulid::from_number(who.0).to_string()
}

fn message(writer: &mut Writer, from: ThreadId, to: ThreadId, kind: MessageKind) -> MessageId {
    let id = MessageId(new_id(writer));
    let send = MessageOp::Send { id, kind, from, to };
    run(writer, Ask::Message(send), &letter(1, "本文")).unwrap();
    id
}

/// 会話1（担当LEAD）が、いろいろ途中のまま止まっている。
///
/// - 3へ質問し、返事を待っている。3からの依頼が二つ、まだ読まれていない
/// - 2へ質問し、答えが、まだ読まれていない
/// - 利用者に尋ねて、答えを待っている。WMHの答えも待っていて、別の知らせが、まだ読まれていない
/// - 利用者の入力が一つ、まだ読まれていない。現在地に、未記録の決定がある
pub(super) fn half_done() -> Place {
    let place = seated();
    place.raw(
        r#"INSERT INTO profile_versions SELECT profile_id, 3, '', '', '{}', '{"start":["same_workspace"],
               "instruct":["same_workspace"],"contact":["same_workspace"],"stop":["same_workspace"]}',
               '[]', '{}', 'x' FROM profile_versions WHERE version = 2"#,
    );
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    let mine = answering(&mut writer, A);
    message(&mut writer, A, C, MessageKind::Question);
    let to_b = message(&mut writer, A, B, MessageKind::Question);
    let input = json!("ask");
    let ask = crate::Operation {
        input: &input,
        ..asked(700)
    };
    writer
        .ask_question(&ask, A, "どれにする", &["甲".into()])
        .unwrap();
    complete(&mut writer, A, mine);
    let theirs = answering(&mut writer, C);
    for _ in 0..2 {
        message(&mut writer, C, A, MessageKind::Request { confirm: false });
    }
    complete(&mut writer, C, theirs);
    let theirs = answering(&mut writer, B);
    let reply = MessageOp::Reply {
        id: to_b,
        by: B,
        answer: ReplyAs::Answer,
        lacking: false,
    };
    run(&mut writer, Ask::Message(reply), &letter(1, "答え")).unwrap();
    complete(&mut writer, B, theirs);
    say(&mut writer, A, "それと、もう一つ");
    let input = Input::new(InputId(new_id(&mut writer)), Source::Wmh);
    let open: AiValue = r#"{"all":"allow"}"#.parse().unwrap();
    let with = With {
        input: Some(Content {
            body: Some("差し戻し".into()),
            origin: Some("wmh:report/1".into()),
            value: Checked {
                source: None,
                enforced: Some(open),
            },
            ..Content::default()
        }),
        ..With::default()
    };
    let duplicate = false;
    run(
        &mut writer,
        Ask::Op(A, Op::Arrive { input, duplicate }),
        &with,
    )
    .unwrap();
    place.raw(
        r#"INSERT INTO awaited (id, thread_id, target_ref, asked_at)
               VALUES (printf('%026d', 9), printf('%026d', 1), 'wmh:question/1', 'x');
           INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at)
               VALUES (printf('%026d', 1), 1, '{"goal":[{"id":1,"text":"古い写真を並べる"}],
                   "decided":[{"id":2,"text":"日付順にする"}],"last":2}', 'agent', 1, 0, 5, 'x');"#,
    );
    stop(&mut writer);
    place
}

pub(super) fn stop(writer: &mut Writer) {
    let by = Stopper::User;
    let unwritten = None;
    op(writer, A, Op::Stop { by, unwritten });
}

pub(super) fn ask(keep: bool, wish: Option<ActorWish>) -> Succeeding<'static> {
    Succeeding {
        from: A,
        keep,
        by: Chooser::User,
        choosing: choosing(wish),
        title: None,
        workspace: None,
        profile: None,
        provider: None,
        model: None,
        effort: None,
        request: None,
    }
}

pub(super) fn go(
    writer: &mut Writer,
    number: u128,
    ask: &Succeeding<'_>,
) -> Result<ThreadId, String> {
    match writer.succeed(&asked(number), ask) {
        Ok(Applied::First(items) | Applied::Again(items)) => {
            let id = items[0].reference.rsplit('/').next().unwrap();
            Ok(ThreadId(number_of(id)))
        }
        Err(why) => Err(why.to_string()),
    }
}

fn number_of(id: &str) -> u128 {
    number(id.parse().unwrap())
}

/// 子プロセスで、続ける
pub(in crate::tests) fn keep(writer: &mut Writer) {
    go(writer, 900, &ask(true, None)).unwrap();
}

/// 前の会話が、次を準備しているときも応答しているときも、止める前に、続けられるかを確かめられる。何も変えない
#[test]
fn what_can_go_on_is_known_while_the_former_one_is_at_work() {
    let place = seated();
    let mut writer = place.open().unwrap();
    let ways = [
        ask(true, None),
        ask(false, Some(ActorWish::New { name: None })),
    ];
    let look = |writer: &mut Writer| {
        for ask in &ways {
            let got = writer.rehearse_succession(&asked(900), ask);
            assert!(matches!(got, Ok(Rehearsal::Fine(_))), "{got:?}");
        }
    };
    arrive(&mut writer, A, Some(r#"{"all":"allow"}"#));
    let prep = prepare(&mut writer, A);
    look(&mut writer);
    let kept = "SELECT prep_id FROM turns WHERE prep_id IS NOT NULL";
    assert_eq!(place.one(kept), Ulid::from_number(prep.0).to_string());
    commit(&mut writer, A, &With::default());
    arrive(&mut writer, A, Some(r#"{"all":"allow"}"#));
    look(&mut writer);
    assert_eq!(place.count("threads"), 3);
}

/// 待ちの入力。Turnごとに区切る。`#` は、前の会話から移したもの
pub(super) fn waiting(place: &Place, who: ThreadId) -> String {
    place.one(&format!(
        "SELECT group_concat(line, ' / ') FROM (SELECT group_concat(i.kind || iif(i.moved_from IS NULL, '', '#'), ' ' ORDER BY i.kind) AS line
             FROM turn_inputs AS i JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
             WHERE t.thread_id = '{}' AND t.state = 'waiting' AND i.withdrawn_at IS NULL
             GROUP BY t.number ORDER BY t.number)",
        ids(who)
    ))
}

/// 終わっていないやり取りの、種類、返信先、宛先。番号の終わりだけ
pub(super) fn open_messages(place: &Place) -> String {
    let sql = "SELECT group_concat(kind || ' ' || substr(reply_thread, -4) || '>' || substr(to_thread, -4)
                   || ' ' || substr(from_thread, -1), ', ') FROM (SELECT * FROM messages WHERE stage <> 'closed' ORDER BY id)";
    place.one(sql)
}

/// 一人の担当は、一つの会話だけにある
pub(super) fn seated_at(place: &Place, actor: &str) -> String {
    let sql = format!(
        "SELECT group_concat(thread_id) FROM thread_actors WHERE actor = '{actor}' AND detached_at IS NULL"
    );
    place.one(&sql)
}

/// 終わっていないものが、すべて新しい会話へ移る。利用者の入力だけは残り、その数が分かる。送った人の記録は変わらない
#[test]
fn acz_37_everything_unfinished_goes_with_the_actor() {
    let place = half_done();
    let mut writer = place.open().unwrap();
    let before = waiting(&place, A);
    assert_eq!(before, "reply request user wmh / request");
    let left = LeftBehind {
        inputs: 1,
        unrecorded: 1,
    };
    let whole = || {
        place.one("SELECT (SELECT count(*) FROM threads) || (SELECT count(*) FROM requests) || (SELECT sum(rev) FROM messages)")
    };
    let count = whole();
    let rehearsed = writer.rehearse_succession(&asked(900), &ask(true, None));
    assert_eq!(rehearsed.unwrap(), Rehearsal::Fine(left));
    assert_eq!(
        (whole(), waiting(&place, A)),
        (count, before),
        "下読みは、何も変えない"
    );

    let new = go(&mut writer, 900, &ask(true, None)).unwrap();
    assert_eq!(go(&mut writer, 900, &ask(true, None)), Ok(new), "送り直し");
    let again = writer.rehearse_succession(&asked(900), &ask(true, None));
    assert!(matches!(again.unwrap(), Rehearsal::Again(_)));
    assert_eq!(seated_at(&place, LEAD), ids(new));
    assert_eq!(waiting(&place, new), "reply# request# wmh# / request#");
    assert_eq!(waiting(&place, A), "user");
    let end = &ids(new)[22..];
    let want = format!("question {end}>0003 1, request 0003>{end} 3, request 0003>{end} 3");
    assert_eq!(open_messages(&place), want);
    assert_eq!(place.one("SELECT thread_id FROM awaited"), ids(new));
    let reader = Reader::open(&place.root).unwrap();
    assert_eq!(reader.left_behind(A).unwrap().inputs, 1);
    let note = reader.note(new).unwrap();
    assert_eq!(
        (note.version, note.unrecorded, note.author.as_deref()),
        (1, 1, Some("agent"))
    );
    // 前の会話は止まったまま。新しい会話は、すぐ始められる
    assert_eq!(writer.startable().unwrap().ready, [(new, TurnNo(1))]);
    let inherited = reader.inherited(new).unwrap().unwrap();
    let Inherited {
        from,
        messages,
        asks,
        dropped,
        cut,
        reading,
    } = inherited;
    assert_eq!((cut, reading), (None, vec![]));
    assert_eq!((from.number(), asks, dropped), (A.0, 1, 0));
    let seen: Vec<_> = messages
        .iter()
        .map(|m| (m.kind.as_str(), m.received, m.mine))
        .collect();
    assert_eq!(
        seen,
        [
            ("question", false, false),
            ("request", true, true),
            ("request", true, true)
        ]
    );

    // 読んで、答えて、終えられる
    let token = answering(&mut writer, new);
    assert_eq!(
        reader.inherited(new).unwrap(),
        None,
        "一度読まれたら、もう添えない"
    );
    complete(&mut writer, new, token);
    let token = answering(&mut writer, new);
    let reply = MessageOp::Reply {
        id: MessageId(messages[1].message.number()),
        by: new,
        answer: ReplyAs::Result,
        lacking: false,
    };
    run(&mut writer, Ask::Message(reply), &letter(2, "できた")).unwrap();
    complete(&mut writer, new, token);
    assert!(
        waiting(&place, C).contains("reply"),
        "{}",
        waiting(&place, C)
    );
    // 前の会話を、もう一度は続けられない
    let again = go(&mut writer, 901, &ask(true, None)).unwrap_err();
    assert!(again.contains("担当がない"), "{again}");
    let again = go(&mut writer, 901, &ask(false, existing(LEAD))).unwrap_err();
    assert!(again.contains("別の会話が続き"), "{again}");
}

/// ACZ-37：どこで落ちても、全部が移るか、何も移らない。同じ操作IDで、続きから行える
#[test]
fn acz_37_a_kill_while_moving_leaves_one_side_whole() {
    std::thread::scope(|all| {
        for (point, moved) in [
            ("apply:begun", false),
            ("apply:changed", false),
            ("apply:recorded", false),
            ("apply:committed", true),
        ] {
            all.spawn(move || {
                let place = half_done();
                let (inputs, open) = (waiting(&place, A), open_messages(&place));
                drop(stopped(&place, "keep-actor", point));
                assert_eq!(
                    place.count("thread_actors WHERE detached_at IS NULL"),
                    1,
                    "{point}"
                );
                if !moved {
                    assert_eq!(
                        (waiting(&place, A), open_messages(&place)),
                        (inputs, open),
                        "{point}"
                    );
                    assert_eq!(seated_at(&place, LEAD), ids(A), "{point}");
                }
                let mut writer = place.open().unwrap();
                restart(&mut writer);
                let new = go(&mut writer, 900, &ask(true, None)).unwrap();
                assert_eq!(place.count("threads"), 4, "{point}");
                assert_eq!(seated_at(&place, LEAD), ids(new), "{point}");
                assert_eq!(
                    waiting(&place, new),
                    "reply# request# wmh# / request#",
                    "{point}"
                );
                assert_eq!(waiting(&place, A), "user", "{point}");
            });
        }
    });
}

/// 利用者の答えは、尋ねた担当の、今の会話に届く（ACZ-48）。止めた会話は動き出さない。値の元も、尋ねた所までたどれる
#[test]
fn acz_48_an_answer_reaches_the_talk_that_goes_on() {
    let place = half_done();
    let mut writer = place.open().unwrap();
    let reader = Reader::open(&place.root).unwrap();
    // 尋ねたTurnは、Codexに送れないものを読んでいた
    place.raw(&format!("UPDATE turns SET ai = '{NO_CODEX}', ai_start = '{NO_CODEX}' WHERE thread_id = printf('%026d', 1)"));
    let new = go(&mut writer, 900, &ask(true, None)).unwrap();
    let question = place.one("SELECT id FROM approvals WHERE kind = 'ask'");
    assert_eq!(
        place.one("SELECT state || thread_id FROM approvals"),
        format!("waiting{}", ids(A))
    );
    let replied = writer.reply_question(question.parse().unwrap(), Some("甲"));
    assert_eq!(replied.unwrap(), Replied::Saved);
    assert_eq!(waiting(&place, new), "reply# request# user wmh# / request#");
    assert_eq!(waiting(&place, A), "user");
    assert_eq!(
        place.one("SELECT group_concat(reason) FROM thread_holds"),
        "stopped"
    );
    let inputs = writer.turn_inputs(new, TurnNo(1)).unwrap();
    let answer = inputs.iter().find(|one| one.kind == "user").unwrap();
    assert_eq!(answer.question.as_deref(), Some("どれにする"));
    let unsendable = |to| {
        let before = reader
            .before_sending(new, TurnNo(1), to, Again::All, None)
            .unwrap();
        before.unsendable.contains(&answer.id)
    };
    assert!(unsendable("codex"));
    assert!(!unsendable("claude"));

    // 前の会話を消しても、届いた答えは残り、送れるようにはならない
    writer.erase_talk(&asked(950), A, None, false).unwrap();
    let left = "SELECT subject || ifnull(answer, '') FROM approvals WHERE kind = 'ask'";
    assert_eq!(place.one(left), r#"{"reads":0}"#);
    assert!(waiting(&place, new).starts_with("reply request user"));
    assert!(unsendable("codex"));
    // 新しい会話を消せば、残した行を指すものはなくなる
    writer.erase_talk(&asked(951), new, None, false).unwrap();
}

/// 続きの会話が答えを待つ間は、催促しない。片付けたら、前の会話に残る問いも取り下げる
#[test]
fn a_question_left_behind_belongs_to_the_talk_that_goes_on() {
    let place = half_done();
    let mut writer = place.open().unwrap();
    place.raw("UPDATE awaited SET ended_at = 'x'");
    let new = go(&mut writer, 900, &ask(true, None)).unwrap();
    for _ in 0..2 {
        let token = answering(&mut writer, new);
        complete(&mut writer, new, token);
    }
    let own = || place.one("SELECT count(reminded_at) FROM messages WHERE kind = 'request'");
    writer.tend().unwrap();
    assert_eq!(own(), "0", "利用者の答えを待っている");
    run(
        &mut writer,
        Ask::Message(MessageOp::Remove { thread: new }),
        &With::default(),
    )
    .unwrap();
    assert_eq!(place.one("SELECT state FROM approvals"), "withdrawn");
    assert_eq!(seated_at(&place, LEAD), "なし");
}

/// 番が移るので、催促の印は戻る。引き継いだだけの依頼は、催促で、新しい会話が始める
#[test]
fn an_inherited_request_starts_the_new_talk_by_a_reminder() {
    let place = half_done();
    let mut writer = place.open().unwrap();
    place.raw("UPDATE awaited SET ended_at = 'x'; UPDATE approvals SET state = 'withdrawn', decided_at = 'x'");
    // Aは、依頼を読んだ後に止まった。もう催促も、返信なしの知らせも済んでいる
    let by = ReleasedBy::User;
    op(
        &mut writer,
        A,
        Op::Release {
            hold: Hold::Stopped(Stopper::User),
            by,
        },
    );
    for _ in 0..2 {
        let token = answering(&mut writer, A);
        complete(&mut writer, A, token);
    }
    place.raw("UPDATE messages SET reminded_at = 'x', silence_told_at = 'x', halted_turn = 1 WHERE kind = 'request';
               UPDATE messages SET reminded_at = 'y', silence_told_at = 'z' WHERE kind = 'question' AND stage = 'open'");
    stop(&mut writer);
    let new = go(&mut writer, 900, &ask(true, None)).unwrap();
    let marks = "SELECT group_concat(kind || ifnull(reminded_at, '') || ifnull(silence_told_at, '') || ifnull(halted_turn, ''), ' ')
                 FROM (SELECT * FROM messages WHERE stage = 'open' ORDER BY kind)";
    assert_eq!(place.one(marks), "questionyz request request");
    assert_eq!(waiting(&place, new), "なし");
    // 尋ねた3の返事も待っているので、答えが届くまでは、催促しない
    writer.tend().unwrap();
    assert_eq!(waiting(&place, new), "なし");
    let id = place.one("SELECT id FROM messages WHERE kind = 'question' AND stage = 'open'");
    let withdraw = MessageOp::Withdraw {
        id: MessageId(number_of(&id)),
        by: new,
    };
    run(&mut writer, Ask::Message(withdraw), &With::default()).unwrap();
    writer.tend().unwrap();
    assert_eq!(waiting(&place, new), "reminder reminder");
}

/// 写した現在地と、移した入力は、元の会話の値を持ち続ける。新しい会話はまだ何も読んでいないが、送れるものには
/// 見えない（ACZ-23、ACZ-24）
#[test]
fn acz_24_what_moves_keeps_its_origin() {
    let place = half_done();
    let mut writer = place.open().unwrap();
    let reader = Reader::open(&place.root).unwrap();
    // Aの現在地と、3からの依頼は、送れない相手のあるものを読んで書かれた。2の答えも、Aの質問を読んで書かれた
    for (who, ai) in [(1, ONLY_CLAUDE), (3, NO_CODEX)] {
        place.raw(&format!(
            "UPDATE turns SET ai = '{ai}', ai_start = '{ai}' WHERE thread_id = printf('%026d', {who})"
        ));
    }
    let to = Succeeding {
        provider: Some("codex".into()),
        ..ask(true, None)
    };
    let new = go(&mut writer, 900, &to).unwrap();
    let before = |turn, provider| {
        reader
            .before_sending(new, TurnNo(turn), provider, Again::All, None)
            .unwrap()
    };
    let codex = before(1, "codex");
    assert_eq!(
        (
            codex.unsendable.len(),
            codex.note.is_some(),
            codex.note_withheld
        ),
        (2, false, true)
    );
    assert!(!codex.denied && codex.talk.is_none());
    let claude = before(1, "claude");
    assert!(claude.unsendable.is_empty());
    let note = claude.note.unwrap();
    let given = note.given(new);
    assert_eq!(
        given.reference,
        Some(format!("acz:thread/{}#turn=1", ids(A)))
    );
    // 要点（目的）も、題も、送れない相手には出ない
    let refs = [format!("acz:thread/{}", ids(new))];
    let resolve = |to: &str| {
        let reading = Reading::by(acz_rules::Reader::Ai(Provider(to.into())));
        reader.resolve(&refs, &reading).unwrap().data.to_string()
    };
    for to in ["codex", "agy"] {
        assert!(!resolve(to).contains("古い写真"), "{to}: {}", resolve(to));
    }

    assert!(resolve("claude").contains("古い写真"));

    // 渡すと、Turnの値になる。利用者が直しても、元は残る
    prepare(&mut writer, new);
    let with = With {
        records: Some((
            TurnNo(1),
            Records {
                given: vec![given],
                ..Records::default()
            },
        )),
        ..With::default()
    };
    let then = commit(&mut writer, new, &with);
    assert!(!then.is_empty());
    let value = format!(
        "SELECT ai FROM turns WHERE thread_id = '{}' AND number = 1",
        ids(new)
    );
    assert!(place.one(&value).contains("agy"), "{}", place.one(&value));
    let seen = reader.note(new).unwrap().seen;
    let edit = NoteEdit::Add(NoteLine {
        kind: NoteKind::Next,
        text: "次".into(),
        about: None,
    });
    writer
        .change_note(
            &asked(960),
            new,
            crate::NoteBy::User,
            &seen,
            &edit,
            &|_| vec![],
        )
        .unwrap();
    let from = "SELECT group_concat(version || author || substr(written_thread, -1) || written_turn, ' ') FROM notes WHERE version > 0 AND thread_id = ";
    assert_eq!(
        place.one(&format!("{from} '{}'", ids(new))),
        "1agent11 2user11"
    );
}

/// 断るときは、何も変えない。止まっていない会話からは、移さない
#[test]
fn what_cannot_be_taken_over_stays_as_it_is() {
    let place = half_done();
    let mut writer = place.open().unwrap();
    let whole = || {
        place.one("SELECT (SELECT count(*) FROM threads) || (SELECT count(*) FROM requests) || (SELECT count(*) FROM outbox)")
    };
    let count = whole();
    let refused = |writer: &mut Writer, ask: &Succeeding<'_>, why: &str| {
        let got = go(writer, 900, ask).unwrap_err();
        assert!(got.contains(why), "{got}");
        assert_eq!(whole(), count);
    };
    let off = Succeeding {
        choosing: Default::default(),
        ..ask(true, None)
    };
    for keep in [true, false] {
        let off = Succeeding {
            keep,
            ..off.clone()
        };
        let got = writer.rehearse_succession(&asked(900), &off);
        assert!(
            matches!(got, Err(ChangeError::Actor(ActorRefusal::NotConnected))),
            "{got:?}"
        );
    }
    let plain = Succeeding {
        from: C,
        ..ask(true, None)
    };
    let got = writer.rehearse_succession(&asked(900), &plain);
    assert!(
        matches!(got, Err(ChangeError::Actor(ActorRefusal::NoActor))),
        "{got:?}"
    );
    refused(
        &mut writer,
        &ask(false, Some(ActorWish::Without)),
        "選べない",
    );
    refused(&mut writer, &ask(false, existing(LEAD)), "使われている");
    refused(&mut writer, &ask(false, existing(X)), "その担当はない");
    let none = Role::Name("ない役割");
    refused(
        &mut writer,
        &Succeeding {
            profile: Some(none),
            ..ask(true, None)
        },
        "Profile",
    );

    // CLIが残っている
    let session = writer.start_session(&NewSession {
        thread: A,
        provider: "claude".into(),
        name: None,
        workspace: Ulid::from_number(1),
        profile: None,
        shared: None,
        local: None,
    });
    let process = SessionChange::Process { pid: 1, started: 1 };
    writer.change_session(session.unwrap(), &process).unwrap();
    refused(&mut writer, &ask(true, None), "CLI");
    writer
        .change_session(session_of(&place), &SessionChange::Stopped)
        .unwrap();
    // 利用者の入力で、また動き出した
    say(&mut writer, A, "待って");
    refused(&mut writer, &ask(true, None), "動き出した");
    assert!(
        writer
            .rehearse_succession(&asked(900), &ask(true, None))
            .is_ok(),
        "止める前の下読み"
    );
    send(&mut writer, A);
    refused(&mut writer, &ask(true, None), "動き出した");
    // 届いたか分からないものが残っている
    restart(&mut writer);
    stop(&mut writer);
    refused(&mut writer, &ask(true, None), "届いたか分からない");
    assert_eq!(seated_at(&place, LEAD), ids(A));
}

fn session_of(place: &Place) -> Ulid {
    place.one("SELECT id FROM sessions").parse().unwrap()
}

/// 担当を替えるとき、新しい担当の登録を待つ間も、終わっていないものは、新しい会話で待つ。前の担当は空く
#[test]
fn a_new_actor_takes_over_after_it_is_registered() {
    let place = half_done();
    let mut writer = place.open().unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let new = go(&mut writer, 900, &ask(false, None)).unwrap();
    assert_eq!(writer.startable().unwrap().ready, []);
    assert_eq!(waiting(&place, new), "reply# request# wmh# / request#");
    assert_eq!(reader.free_actors().unwrap()[0].actor, LEAD);
    let op = reader.registrations().unwrap()[0].op;
    writer
        .registered(op, &crate::Registered::Made(X.into()))
        .unwrap();
    assert_eq!(seated_at(&place, X), ids(new));
    assert_eq!(writer.startable().unwrap().ready, [(new, TurnNo(1))]);
}

/// 起動した側は、止める権限のある、自分が起動した会話だけを、続けるか替えられる。続きをしている会話も、起動した側と
/// みなす（ACZ-15、ACZ-16）
#[test]
fn acz_15_only_the_starter_takes_over_its_own() {
    let place = half_done();
    let mut writer = place.open().unwrap();
    let kid = "INSERT INTO threads (id, workspace_id, profile_id, provider, started_by, ai, created_at)
        SELECT printf('%026d', 5), workspace_id, profile_id, provider, id, ai, 'x' FROM threads WHERE id = printf('%026d', 1);
        INSERT INTO thread_actors (thread_id, actor, attached_at) VALUES (printf('%026d', 5), 'wmh:actor/0000000000000000000000000K', 'x');
        INSERT INTO thread_holds (thread_id, reason, at) VALUES (printf('%026d', 5), 'stopped', 'x')";
    place.raw(kid);
    let of_kid = |by| Succeeding {
        from: ThreadId(5),
        by: Chooser::Agent(by),
        request: Some(("続きを頼む", false)),
        ..ask(true, None)
    };
    say(&mut writer, C, "続き");
    let token = answering(&mut writer, C);
    let got = go(&mut writer, 901, &of_kid(C)).unwrap_err();
    assert!(got.contains("NotPermitted"), "{got}");
    let own = Succeeding {
        from: C,
        ..of_kid(C)
    };
    assert!(
        go(&mut writer, 901, &own)
            .unwrap_err()
            .contains("自分の会話")
    );
    complete(&mut writer, C, token);

    // 利用者が、Aの続きを始めた。起動した相手は、続きの会話のものになる
    let lead = go(&mut writer, 902, &ask(true, None)).unwrap();
    answering(&mut writer, lead);
    let new = go(&mut writer, 903, &of_kid(lead)).unwrap();
    assert_eq!(waiting(&place, new), "request");
    let started = format!("SELECT started_by FROM threads WHERE id = '{}'", ids(new));
    assert_eq!(place.one(&started), ids(lead));
    // 止める権限がなければ、できない
    place.raw(r#"INSERT INTO profile_versions SELECT profile_id, 4, '', '', '{}', '{"start":["same_workspace"],"contact":["started"]}', '[]', '{}', 'x'
                 FROM profile_versions WHERE version = 3"#);
    let next = Succeeding {
        from: new,
        ..of_kid(lead)
    };
    assert!(
        go(&mut writer, 904, &next)
            .unwrap_err()
            .contains("NotPermitted")
    );
}

/// 起動した側が続けるときも、自分より広いProfileには替えられない
#[test]
fn acz_16_the_starter_cannot_continue_with_a_wider_profile() {
    let place = half_done();
    // 「担当」に、起動する側が持たない権限を足す
    place.raw(
        r#"INSERT INTO profile_versions SELECT profile_id, 2, '', '', '{}',
               '{"merge":["same_project"]}', '[]', '{}', 'x'
               FROM profile_versions WHERE profile_id = printf('%026d', 2);
           INSERT INTO threads (id, workspace_id, profile_id, provider, started_by, ai, created_at)
               SELECT printf('%026d', 5), workspace_id, profile_id, provider, id, ai, 'x' FROM threads WHERE id = printf('%026d', 1);
           INSERT INTO thread_actors (thread_id, actor, attached_at) VALUES (printf('%026d', 5), 'wmh:actor/0000000000000000000000000K', 'x');
           INSERT INTO thread_holds (thread_id, reason, at) VALUES (printf('%026d', 5), 'stopped', 'x')"#,
    );
    let mut writer = place.open().unwrap();
    let lead = go(&mut writer, 900, &ask(true, None)).unwrap();
    answering(&mut writer, lead);
    let of_kid = Succeeding {
        from: ThreadId(5),
        by: Chooser::Agent(lead),
        request: Some(("続きを頼む", false)),
        ..ask(true, None)
    };
    let wider = Succeeding {
        profile: Some(Role::Id(Ulid::from_number(2))),
        ..of_kid.clone()
    };
    let why = go(&mut writer, 901, &wider).unwrap_err();
    assert!(why.contains("自分より広いProfile"), "{why}");
    // 同じProfileのままなら、続けられる
    go(&mut writer, 902, &of_kid).unwrap();
}

/// 会話1（担当LEAD）が、二つ目の応答で利用者に尋ね、3からの依頼を読み、止まっている。ほかに待つものはない。会話1の
/// 応答は、Claudeにしか送れない
fn asked_and_stopped() -> Place {
    let place = seated();
    place.raw(
        r#"INSERT INTO profile_versions SELECT profile_id, 3, '', '', '{}',
               '{"instruct":["same_workspace"],"contact":["same_workspace"]}', '[]', '{}', 'x'
               FROM profile_versions WHERE version = 2"#,
    );
    let mut writer = place.open().unwrap();
    say(&mut writer, C, "始めて");
    let theirs = answering(&mut writer, C);
    say(&mut writer, A, "始めて");
    let mine = answering(&mut writer, A);
    complete(&mut writer, A, mine);
    let request = MessageKind::Request { confirm: false };
    message(&mut writer, C, A, request);
    complete(&mut writer, C, theirs);
    let mine = answering(&mut writer, A);
    let input = json!("ask");
    let ask = crate::Operation {
        input: &input,
        ..asked(700)
    };
    writer.ask_question(&ask, A, "どれにする", &[]).unwrap();
    complete(&mut writer, A, mine);
    stop(&mut writer);
    place.raw(&format!(
        r#"UPDATE turns SET ai = '{ONLY_CLAUDE}', ai_start = '{ONLY_CLAUDE}' WHERE thread_id = printf('%026d', 1);
           INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at)
               VALUES (printf('%026d', 1), 1, '{{"goal":[{{"id":1,"text":"古い写真を並べる"}}],"last":1}}', 'agent', 2, 0, 5, 'x')"#
    ));
    place
}

/// 返信を読んでいる途中で止めたら、その返信は、もう届かない。続きの会話に、番号と相手を伝える
#[test]
fn a_reply_read_by_a_cut_answer_is_not_forgotten() {
    let place = half_done();
    let mut writer = place.open().unwrap();
    let by = ReleasedBy::User;
    let hold = Hold::Stopped(Stopper::User);
    op(&mut writer, A, Op::Release { hold, by });
    // 受領を確かめる前に止めても、読まれたかもしれない
    send(&mut writer, A);
    stop(&mut writer);
    let new = go(&mut writer, 900, &ask(true, None)).unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let inherited = reader.inherited(new).unwrap().unwrap();
    assert_eq!(inherited.cut, Some(TurnNo(2)));
    let sent = place.one("SELECT id FROM messages WHERE kind = 'question' AND ending = 'answer'");
    let read: Vec<_> = inherited
        .reading
        .iter()
        .map(|one| (one.kind.as_str(), one.about.clone(), one.other.map(number)))
        .collect();
    let want = [
        ("reply", sent, Some(B.0)),
        ("wmh", "wmh:report/1".into(), None),
    ];
    assert_eq!(read, want);
}

/// まだ何も読んでいない続きの会話は、どこにも送れるように見える。写した現在地の目的は、会話の値より厳しいので、出さない
/// （ACZ-23）。現在地を読んだ後は、会話の値で決まる
#[test]
fn acz_23_a_copied_goal_is_not_shown_under_a_looser_value() {
    let place = asked_and_stopped();
    let mut writer = place.open().unwrap();
    let new = go(&mut writer, 900, &ask(true, None)).unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let refs = [format!("acz:thread/{}", ids(new))];
    let resolve = |to: &str| {
        let reading = Reading::by(acz_rules::Reader::Ai(Provider(to.into())));
        reader.resolve(&refs, &reading).unwrap().data.to_string()
    };
    for to in ["codex", "agy", "claude"] {
        let got = resolve(to);
        assert!(got.contains(r#""status":"ok""#), "{to}: {got}");
        assert!(!got.contains("古い写真"), "{to}: {got}");
    }
    say(&mut writer, new, "続けて");
    let before = reader.before_sending(new, TurnNo(1), "claude", Again::All, None);
    let given = vec![before.unwrap().note.unwrap().given(new)];
    prepare(&mut writer, new);
    let records = Records {
        given,
        ..Records::default()
    };
    let with = With {
        records: Some((TurnNo(1), records)),
        ..With::default()
    };
    commit(&mut writer, new, &with);
    assert!(resolve("claude").contains("古い写真"));
    assert!(!resolve("agy").contains("古い写真"));
}

/// 答えの値の元は、前の会話の、尋ねたTurn。続きの会話の、同じ番号のTurnと取り違えない。答えを待つ間は、引き継いだ
/// 依頼を催促しない
#[test]
fn acz_24_an_answer_is_traced_to_the_turn_that_asked() {
    let place = asked_and_stopped();
    let mut writer = place.open().unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let new = go(&mut writer, 900, &ask(true, None)).unwrap();
    assert!(!writer.tend().unwrap(), "利用者の答えを待っている");
    assert_eq!(waiting(&place, new), "なし");
    let question = place.one("SELECT id FROM approvals");
    let replied = writer.reply_question(question.parse().unwrap(), Some("甲"));
    assert_eq!(replied.unwrap(), Replied::Saved);
    assert_eq!(waiting(&place, new), "user");
    let unsendable = |to| {
        let before = reader.before_sending(new, TurnNo(1), to, Again::All, None);
        before.unwrap().unsendable.len()
    };
    assert_eq!([unsendable("codex"), unsendable("claude")], [1, 0]);
    // 送ったTurnに残る値も、同じ元からたどる
    send(&mut writer, new);
    let value = format!("SELECT ai FROM turns WHERE thread_id = '{}'", ids(new));
    assert!(place.one(&value).contains("codex"), "{}", place.one(&value));
}

/// 続きをする会話は、利用者が前の会話に付けた「送ってよい先」で始まる。そこに送れないプロバイダでは、前の会話を止める
/// 前に断る。起動した側には、わけを言わない（ACZ-23）
#[test]
fn acz_23_the_talk_that_goes_on_keeps_where_the_former_one_may_be_sent() {
    let place = half_done();
    let mut writer = place.open().unwrap();
    let value: AiValue = NO_CODEX.parse().unwrap();
    writer
        .set_thread_value(&asked(800), A, &value, None)
        .unwrap();
    let to_codex = Succeeding {
        provider: Some("codex".into()),
        ..ask(true, None)
    };
    let got = writer.rehearse_succession(&asked(900), &to_codex);
    assert!(matches!(got, Err(ChangeError::Denied)), "{got:?}");
    let got = writer.succeed(&asked(900), &to_codex);
    assert!(matches!(got, Err(ChangeError::Denied)), "{got:?}");
    assert_eq!(place.count("threads"), 3);

    let new = go(&mut writer, 901, &ask(true, None)).unwrap();
    let ai = |who| {
        let sql = format!("SELECT ai FROM threads WHERE id = '{}'", ids(who));
        place.one(&sql).parse::<AiValue>().unwrap()
    };
    assert_eq!(ai(new), value);
    // 後から前の会話を厳しくしても、続きの会話の値は変えない
    let closed: AiValue = r#"{"all":"deny"}"#.parse().unwrap();
    writer
        .set_thread_value(&asked(801), A, &closed, None)
        .unwrap();
    assert_eq!(ai(new), value);

    // 起動した会話の続きを、起動した側が頼むときも同じ
    let kid = "INSERT INTO threads (id, workspace_id, profile_id, provider, started_by, ai, created_at)
        SELECT printf('%026d', 5), workspace_id, profile_id, provider, printf('%026d', 1), ai, 'x'
        FROM threads WHERE id = printf('%026d', 2);
        INSERT INTO thread_actors (thread_id, actor, attached_at) VALUES (printf('%026d', 5), 'wmh:actor/0000000000000000000000000K', 'x');
        INSERT INTO thread_holds (thread_id, reason, at) VALUES (printf('%026d', 5), 'stopped', 'x')";
    place.raw(kid);
    writer
        .set_thread_value(&asked(802), ThreadId(5), &value, None)
        .unwrap();
    answering(&mut writer, new);
    let of_kid = Succeeding {
        from: ThreadId(5),
        by: Chooser::Agent(new),
        request: Some(("続きを頼む", false)),
        ..ask(true, None)
    };
    let refused = Succeeding {
        provider: Some("codex".into()),
        ..of_kid.clone()
    };
    let got = go(&mut writer, 902, &refused).unwrap_err();
    assert_eq!(got, "そのプロバイダでは、この会話の続きを始められない");
    let next = go(&mut writer, 903, &of_kid).unwrap();
    assert_eq!(ai(next), value);
}
