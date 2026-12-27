//! 会話からの操作の権限（ACZ-15、ACZ-16）。

use super::*;
use crate::{
    Again, Applied, ChangeError, Choosing, NewThread, Operation, ProfileChange, Reader, RunAs,
    permissions_named,
};

const LEAD: u128 = 1;
const WORKER: u128 = 2;
/// ない会話
const NONE: ThreadId = ThreadId(99);

/// 会話1（リード）と、1が起動した2（同じ場所）と5（1の場所から作ったworktree）。3は関係のない場所、4は同じ
/// Projectのリード、6は1と同じ場所の、起動とは関係のない担当。どれも応答中
fn scene() -> (Place, Writer) {
    let place = empty();
    drop(Writer::create(&place.root, SystemSource).unwrap());
    place.raw(
        r#"INSERT INTO repositories (id) VALUES ('r');
        INSERT INTO workspaces (id, name, kind, path, path_key, repository_id, made_from, created_at)
            SELECT printf('%026d', value ->> 0), 'x', value ->> 1, 'p' || (value ->> 0), 'p' || (value ->> 0),
                   value ->> 2, iif(value ->> 3, printf('%026d', value ->> 3), NULL), 'x'
            FROM json_each('[[1,"git","r",null],[2,"worktree","r",1],[3,"folder",null,null],[4,"folder",null,null]]');
        INSERT INTO workspace_projects VALUES (printf('%026d', 1), 'wmh:project/1'), (printf('%026d', 4), 'wmh:project/1');
        INSERT INTO profiles (id, name, created_at) VALUES (printf('%026d', 1), 'リード', 'x'), (printf('%026d', 2), '担当', 'x');
        INSERT INTO profile_versions VALUES
            (printf('%026d', 1), 1, '', '', '{}', '{"start":["same_workspace","derived_worktree"],
                "instruct":["started","same_workspace","same_project"],"stop":["started"],
                "contact":["starter","started","same_workspace","same_project"]}', '[]', '{}', 'x'),
            (printf('%026d', 2), 1, '', '', '{}', '{"contact":["starter"]}', '[]', '{}', 'x');
        INSERT INTO threads (id, workspace_id, profile_id, started_by, provider, ai, created_at)
            SELECT printf('%026d', value ->> 0), printf('%026d', value ->> 1), printf('%026d', value ->> 2),
                   iif(value ->> 3, printf('%026d', value ->> 3), NULL), 'claude', '{"all":"allow"}', 'x'
            FROM json_each('[[1,1,1,null],[2,1,2,1],[3,3,2,null],[4,4,1,null],[5,2,2,1],[6,1,2,null]]');"#,
    );
    let mut writer = place.open().unwrap();
    for who in 1..=6 {
        say(&mut writer, ThreadId(who), "始めて");
        answering(&mut writer, ThreadId(who));
    }
    (place, writer)
}

const REQUEST: MessageKind = MessageKind::Request { confirm: false };

fn asked(number: u128, input: &serde_json::Value) -> Operation<'_> {
    Operation {
        id: Ulid::from_number(number),
        name: "agent",
        caller: "acz:thread/1",
        input,
    }
}

fn told(done: Result<Once, TurnError>) -> Result<bool, Refusal> {
    match done {
        Ok(done) => Ok(matches!(done, Once::First(_))),
        Err(TurnError::Refused(_, why)) => Err(why),
        Err(other) => panic!("{other:?}"),
    }
}

/// 一度だけ行う。`Ok(true)` なら今、`Ok(false)` なら前に行った
fn mail(
    writer: &mut Writer,
    number: u128,
    (from, to): (ThreadId, ThreadId),
    kind: MessageKind,
) -> Result<bool, Refusal> {
    let input = json!([from.0, to.0, format!("{kind:?}")]);
    let send = |new: &mut crate::Fresh<'_, '_>| MessageOp::Send {
        id: new.message(),
        kind,
        from,
        to,
    };
    told(writer.message_by(&asked(number, &input), from, send, "本文"))
}

fn stop(writer: &mut Writer, number: u128, by: ThreadId, to: ThreadId) -> Result<bool, Refusal> {
    let input = json!(["stop", by.0, to.0]);
    let stop = |_: &mut crate::Fresh<'_, '_>| Op::Stop {
        by: Stopper::Thread(by),
        unwritten: None,
    };
    told(writer.turn_once(&asked(number, &input), to, stop, &With::default()))
}

/// 保存したものの全部の数
fn whole(place: &Place) -> String {
    place.one(
        "SELECT (SELECT count(*) FROM messages) || '-' || (SELECT count(*) FROM turn_inputs) || '-'
             || (SELECT count(*) FROM requests) || '-' || (SELECT count(*) FROM threads) || '-'
             || (SELECT count(*) FROM turns) || '-' || (SELECT count(*) FROM thread_holds)",
    )
}

fn at(number: u128) -> ThreadId {
    ThreadId(number)
}

/// 権限のない送信と停止は、何も保存しない。何もできない相手は、ない相手と同じ答えになる
#[test]
fn acz_15_what_is_not_permitted_is_neither_saved_nor_delivered() {
    let (place, mut writer) = scene();
    let before = whole(&place);
    let unseen = Err(Refusal::NoSuchThread);
    let not = |act| Err(Refusal::NotPermitted(act));
    for (from, to, kind, want) in [
        (at(1), at(3), REQUEST, unseen.clone()),
        (at(1), at(3), MessageKind::Notice, unseen.clone()),
        (at(1), NONE, REQUEST, unseen.clone()),
        (at(2), at(1), REQUEST, not(Permit::Instruct)),
        // 同じ場所にいても、連絡できるのは起動元だけ
        (at(2), at(6), MessageKind::Question, unseen.clone()),
        (at(6), at(1), MessageKind::Notice, unseen.clone()),
        (at(2), NONE, MessageKind::Question, unseen.clone()),
    ] {
        assert_eq!(
            mail(&mut writer, 500, (from, to), kind),
            want,
            "{from:?} → {to:?}"
        );
    }
    for (by, to, want) in [
        (at(1), at(3), unseen.clone()),
        (at(1), NONE, unseen.clone()),
        (at(1), at(4), not(Permit::Stop)),
        (at(1), at(6), not(Permit::Stop)),
        (at(2), at(1), not(Permit::Stop)),
        (at(2), at(6), unseen.clone()),
    ] {
        assert_eq!(stop(&mut writer, 500, by, to), want, "{by:?} → {to:?}");
    }
    assert_eq!(whole(&place), before);

    let mut number = 600;
    let mut next = || {
        number += 1;
        number
    };
    for (from, to, kind) in [
        (at(1), at(2), REQUEST),
        (at(1), at(5), REQUEST),
        (at(1), at(4), MessageKind::Question),
        (at(1), at(6), MessageKind::Notice),
        (at(2), at(1), MessageKind::Notice),
        (at(5), at(1), MessageKind::Question),
    ] {
        assert_eq!(mail(&mut writer, next(), (from, to), kind), Ok(true));
    }
    assert_eq!(stop(&mut writer, next(), at(1), at(5)), Ok(true));
    assert_eq!(place.one("SELECT count(*) FROM messages"), "6");
}

/// 自分のものでないメッセージへの返信と取り下げは、ないものと同じ答えになる。ほかの会話としての操作もできない
#[test]
fn acz_15_a_message_of_others_is_as_good_as_none() {
    let (place, mut writer) = scene();
    mail(&mut writer, 600, (at(1), at(2)), REQUEST).unwrap();
    let known = place.one("SELECT id FROM messages");
    let known = MessageId(known.parse::<Ulid>().unwrap().number());
    let before = whole(&place);
    let mut act = |me: ThreadId, op: MessageOp| {
        let input = json!(format!("{op:?}"));
        told(writer.message_by(&asked(700, &input), me, |_| op, "x"))
    };
    let reply = |id, by| MessageOp::Reply {
        id,
        by,
        answer: ReplyAs::Decline,
        lacking: false,
    };
    for id in [known, MessageId(77)] {
        for by in [at(3), at(4), at(6)] {
            assert_eq!(act(by, reply(id, by)), Err(Refusal::NoSuchMessage));
            let withdraw = MessageOp::Withdraw { id, by };
            assert_eq!(act(by, withdraw), Err(Refusal::NoSuchMessage));
        }
    }
    assert_eq!(act(at(3), reply(known, at(2))), Err(Refusal::NotSender));
    let remove = MessageOp::Remove { thread: at(2) };
    assert_eq!(act(at(1), remove), Err(Refusal::NotSender));
    // 受けた側には取り下げられない。これは、あることを知っている相手なので、わけを返す
    let withdraw = MessageOp::Withdraw {
        id: known,
        by: at(2),
    };
    assert_eq!(act(at(2), withdraw), Err(Refusal::NotSender));
    assert_eq!(whole(&place), before);
}

fn permit(place: &Place, writer: &mut Writer, number: u128, profile: u128, all: serde_json::Value) {
    let reader = Reader::open(&place.root).unwrap();
    let profile = Ulid::from_number(profile);
    let rev = reader.profile(profile).unwrap().unwrap().rev;
    let all = permissions_named(&serde_json::from_value(all).unwrap()).unwrap();
    let change = ProfileChange {
        permissions: Some(all),
        ..ProfileChange::default()
    };
    let input = json!(number.to_string());
    let done = writer.change_profile(&asked(number, &input), profile, rev, &change);
    done.unwrap();
}

/// 権限を下げたら、次の操作から断る。前に済ませた操作の送り直しには、前の返事を返し、もう一度は行わない
#[test]
fn acz_15_a_lowered_permission_holds_from_the_next_operation() {
    let (place, mut writer) = scene();
    let pair = (at(1), at(2));
    assert_eq!(mail(&mut writer, 600, pair, REQUEST), Ok(true));
    permit(
        &place,
        &mut writer,
        800,
        LEAD,
        json!({ "contact": ["started"] }),
    );
    let before = whole(&place);
    assert_eq!(
        mail(&mut writer, 601, pair, REQUEST),
        Err(Refusal::NotPermitted(Permit::Instruct))
    );
    assert_eq!(mail(&mut writer, 600, pair, REQUEST), Ok(false), "送り直し");
    assert_eq!(whole(&place), before);
    // 断った操作IDは覚えない。権限が戻れば、同じ操作IDで行える
    permit(
        &place,
        &mut writer,
        801,
        LEAD,
        json!({ "instruct": ["started"] }),
    );
    assert_eq!(mail(&mut writer, 601, pair, REQUEST), Ok(true));
}

/// 関係は、操作のたびにDBから求める
#[test]
fn acz_15_the_relation_is_what_it_is_now() {
    let (place, mut writer) = scene();
    let unseen = Err(Refusal::NoSuchThread);
    let mut number = 600;
    let mut next = || {
        number += 1;
        number
    };
    let notice = MessageKind::Notice;
    // 起動した関係だけを見る。worktreeは、自分の対応がなければ、元の作業場所と同じProjectになる
    place.raw("INSERT INTO workspace_projects VALUES (printf('%026d', 2), 'wmh:project/2')");
    // 場所を移ると、同じ場所の相手ではなくなる。起動した相手は、移っても相手のまま
    assert_eq!(mail(&mut writer, next(), (at(1), at(6)), notice), Ok(true));
    place.raw("UPDATE threads SET workspace_id = printf('%026d', 3) WHERE id IN (printf('%026d', 6), printf('%026d', 2))");
    assert_eq!(mail(&mut writer, next(), (at(1), at(6)), notice), unseen);
    assert_eq!(mail(&mut writer, next(), (at(1), at(2)), notice), Ok(true));

    // 別の会話が、1の続きをする。起動した相手との関係は、続きの方へ移る
    place.raw(
        "INSERT INTO threads (id, workspace_id, profile_id, ai, created_at)
             SELECT printf('%026d', 7), printf('%026d', 3), profile_id, ai, 'x' FROM threads WHERE id = printf('%026d', 1);
         UPDATE threads SET continued_by = printf('%026d', 7) WHERE id = printf('%026d', 1)",
    );
    say(&mut writer, at(7), "続き");
    answering(&mut writer, at(7));
    assert_eq!(mail(&mut writer, next(), (at(7), at(5)), notice), Ok(true));
    assert_eq!(mail(&mut writer, next(), (at(5), at(7)), notice), Ok(true));
    assert_eq!(mail(&mut writer, next(), (at(1), at(5)), notice), unseen);
    assert_eq!(mail(&mut writer, next(), (at(5), at(1)), notice), unseen);
    assert_eq!(stop(&mut writer, next(), at(7), at(2)), Ok(true));

    // 片付けた相手には、片付けたと答える。消した相手は、ないのと同じ。片付けた会話からは、何もできない
    let archive = |writer: &mut Writer, who| {
        op(
            writer,
            who,
            Op::Stop {
                by: Stopper::User,
                unwritten: None,
            },
        );
        let remove = Ask::Message(MessageOp::Remove { thread: who });
        run(writer, remove, &With::default()).unwrap();
    };
    archive(&mut writer, at(5));
    assert_eq!(
        mail(&mut writer, next(), (at(7), at(5)), notice),
        Err(Refusal::ThreadGone)
    );
    assert_eq!(
        mail(&mut writer, next(), (at(5), at(7)), notice),
        Err(Refusal::ThreadGone)
    );
    let input = json!("erase");
    let erased = writer.erase_talk(&asked(next(), &input), at(5), None, false);
    assert!(erased.is_ok(), "{erased:?}");
    assert_eq!(mail(&mut writer, next(), (at(7), at(5)), notice), unseen);
}

fn begin(
    writer: &mut Writer,
    number: u128,
    me: ThreadId,
    (workspace, profile): (u128, u128),
) -> Result<Once, ChangeError> {
    let new = NewThread {
        title: None,
        workspace: Ulid::from_number(workspace),
        profile: None,
        provider: None,
        model: None,
        effort: None,
    };
    let input = json!([me.0, workspace.to_string(), profile.to_string()]);
    let name = match profile {
        LEAD => "リード",
        WORKER => "担当",
        _ => "ない役割",
    };
    let none = Choosing::default();
    let request = "最初の依頼";
    writer.start_thread(
        &asked(number, &input),
        me,
        &new,
        name,
        &none,
        false,
        request,
    )
}

/// 起動は、会話、最初の依頼、操作IDを一度に残す。断ったら、どれも残さない
#[test]
fn acz_16_a_start_is_whole_or_nothing() {
    let (place, mut writer) = scene();
    let before = whole(&place);
    let mut refused = |me, to| match begin(&mut writer, 500, me, to) {
        Err(why) => why.to_string(),
        Ok(done) => panic!("{done:?}"),
    };
    let not = ChangeError::NotPermitted.to_string();
    let nowhere = ChangeError::NotThere("作業場所").to_string();
    // 起動できない会話には、場所もProfileも、あるかどうかを答えない
    for to in [(1, WORKER), (9, WORKER), (1, 9)] {
        assert_eq!(refused(at(2), to), not);
    }
    // 名前は、起動してよい場所のときにだけ探す
    assert_eq!(
        refused(at(1), (1, 9)),
        ChangeError::NotThere("Profile").to_string()
    );
    // 自分の場所と、そこから作った場所のほかは、ない場所と同じ
    assert_eq!(refused(at(1), (3, WORKER)), nowhere);
    assert_eq!(refused(at(1), (4, WORKER)), nowhere);
    assert_eq!(refused(at(1), (9, WORKER)), nowhere);
    assert_eq!(refused(at(4), (2, WORKER)), nowhere);
    assert_eq!(whole(&place), before);

    // 依頼の権限がなくても、起動に付ける最初の依頼は送れる
    permit(
        &place,
        &mut writer,
        800,
        LEAD,
        json!({ "start": ["same_workspace", "derived_worktree"], "contact": ["starter"] }),
    );
    for (number, workspace) in [(601, 1), (602, 2)] {
        let done = begin(&mut writer, number, at(1), (workspace, WORKER)).unwrap();
        let Once::First(Answer::Changed { items, .. }) = done else {
            panic!()
        };
        assert!(items[0].created && items[0].reference.starts_with("acz:thread/"));
        let id = &items[0].reference["acz:thread/".len()..];
        let made = format!(
            "SELECT CAST(started_by AS INTEGER) || (SELECT kind || state FROM turn_inputs AS i JOIN turns AS t
                 ON (t.thread_id, t.number) = (i.thread_id, i.turn) WHERE i.thread_id = '{id}')
             FROM threads WHERE id = '{id}'"
        );
        assert_eq!(place.one(&made), "1requestwaiting");
        // Profileにプロバイダが書いていなければ、起動する側と同じ
        let provider = format!("SELECT provider FROM threads WHERE id = '{id}'");
        assert_eq!(place.one(&provider), "claude");
        let again = begin(&mut writer, number, at(1), (workspace, WORKER)).unwrap();
        assert!(matches!(again, Once::Again(all) if all == items));
    }
    assert_eq!(place.one("SELECT count(*) FROM threads"), "8");
}

/// 自分より広いProfileは起動できない。鍵を渡していなければ、鍵を持つ相手を通して使うこともできない
#[test]
fn acz_16_a_wider_profile_is_not_started() {
    let (place, mut writer) = scene();
    let mut number = 900;
    let mut run_as = |writer: &mut Writer, profile: u128, env: &[&str], web_search| {
        number += 1;
        let reader = Reader::open(&place.root).unwrap();
        let profile = Ulid::from_number(profile);
        let rev = reader.profile(profile).unwrap().unwrap().rev;
        let run = RunAs {
            env: env.iter().map(|name| name.to_string()).collect(),
            web_search,
            ..RunAs::default()
        };
        let change = ProfileChange {
            run: Some(run),
            ..ProfileChange::default()
        };
        let input = json!(number.to_string());
        let done = writer.change_profile(&asked(number, &input), profile, rev, &change);
        assert!(matches!(done, Ok(Applied::First(_))));
    };
    let start =
        |writer: &mut Writer, number, profile| match begin(writer, number, at(1), (1, profile)) {
            Ok(_) => true,
            Err(ChangeError::Wider) => false,
            Err(other) => panic!("{other}"),
        };
    assert!(start(&mut writer, 601, LEAD), "同じProfile");
    run_as(&mut writer, WORKER, &["PUBLISH_KEY"], false);
    assert!(!start(&mut writer, 602, WORKER));
    // 全部の会話に渡している名前か、自分のProfileにある名前なら、収まる
    writer.set_pass_names(&["publish_key".into()]).unwrap();
    assert!(start(&mut writer, 602, WORKER));
    writer.set_pass_names(&[]).unwrap();
    assert!(!start(&mut writer, 603, WORKER));
    run_as(&mut writer, LEAD, &["PUBLISH_KEY", "OTHER"], false);
    assert!(start(&mut writer, 603, WORKER));
    run_as(&mut writer, WORKER, &[], true);
    assert!(!start(&mut writer, 604, WORKER));
    run_as(&mut writer, LEAD, &[], true);
    assert!(start(&mut writer, 604, WORKER));
    permit(
        &place,
        &mut writer,
        800,
        WORKER,
        json!({ "contact": ["starter"], "merge": ["started"] }),
    );
    assert!(!start(&mut writer, 605, WORKER));
}

/// 書いたTurnと、それまでに読んだ数は、保存する時の、応答しているTurnのもの。応答していなければ、書いた所が
/// 決まらないので、何も保存しない。済ませたものの送り直しには、応答が終わった後も、前の返事を返す
#[test]
fn acz_24_a_letter_is_tied_to_what_was_read_when_it_was_saved() {
    let (place, mut writer) = scene();
    let (lead, worker) = (at(1), at(2));
    let written = || {
        place.one(
            "SELECT from_turn || '-' || written_reads || '-' || (SELECT written_turn || '-' || written_reads
                 FROM turn_inputs WHERE message_id = m.id) FROM messages AS m WHERE body = '本文' ORDER BY id DESC LIMIT 1",
        )
    };
    assert_eq!(mail(&mut writer, 600, (lead, worker), REQUEST), Ok(true));
    assert_eq!(written(), "1-0-1-0");
    let read = |how| GivenItem {
        reference: Some("wmh:task/1".into()),
        reason: Some("上限".into()),
        ..GivenItem::new(how)
    };
    let records = Records {
        given: vec![read(How::Given), read(How::Omitted), read(How::Opened)],
        ..Records::default()
    };
    writer.record(lead, TurnNo(1), &records).unwrap();
    assert_eq!(mail(&mut writer, 601, (lead, worker), REQUEST), Ok(true));
    assert_eq!(written(), "1-2-1-2", "省いたものは、読んでいない");

    let token = match writer.thread(lead).unwrap().unwrap().sent() {
        Some((_, Sent::Received { tokens, .. })) => tokens.as_slice()[0],
        other => panic!("{other:?}"),
    };
    complete(&mut writer, lead, token);
    let before = whole(&place);
    let not = Err(Refusal::NotAnswering);
    assert_eq!(mail(&mut writer, 602, (lead, worker), REQUEST), not);
    let start = begin(&mut writer, 603, lead, (1, WORKER));
    assert!(matches!(
        start,
        Err(ChangeError::Store(TurnError::Refused(
            _,
            Refusal::NotAnswering
        )))
    ));
    assert_eq!(mail(&mut writer, 601, (lead, worker), REQUEST), Ok(false));
    assert_eq!(whole(&place), before);

    // 次の応答からは、その応答のもの
    say(&mut writer, lead, "続き");
    answering(&mut writer, lead);
    assert_eq!(mail(&mut writer, 602, (lead, worker), REQUEST), Ok(true));
    assert_eq!(written(), "2-0-2-0");
}

/// 送れないものと、確かめられないものは、受け手のプロバイダに渡さない
#[test]
fn acz_23_24_what_cannot_be_given_is_found_before_the_turn() {
    let (place, mut writer) = scene();
    let (lead, worker) = (at(1), at(2));
    let value = |text: &str| {
        place.raw(&format!(
            "UPDATE turns SET ai = '{text}', ai_start = '{text}' WHERE thread_id = printf('%026d', 1)"
        ));
    };
    let held = |provider: &str| {
        let reader = Reader::open(&place.root).unwrap();
        reader
            .before_sending(worker, TurnNo(2), provider, Again::Changed, None)
            .unwrap()
            .unsendable
            .len()
    };
    // 送れないと分かったものがあるか
    let known = |provider: &str| {
        let reader = Reader::open(&place.root).unwrap();
        let before = reader.before_sending(worker, TurnNo(2), provider, Again::Changed, None);
        before.unwrap().unsendable_known
    };
    say(&mut writer, worker, "次");
    assert_eq!(
        held("claude"),
        0,
        "利用者の入力だけなら、確かめるものがない"
    );
    let notice = MessageKind::Notice;
    assert_eq!(mail(&mut writer, 600, (lead, worker), notice), Ok(true));
    assert_eq!(held("claude"), 0);
    value(r#"{"all":"deny"}"#);
    assert_eq!((held("claude"), known("claude")), (1, true));
    value(r#"{"all":"allow","except":{"codex":"deny"}}"#);
    assert_eq!((held("claude"), held("codex")), (0, 1));
    // 読んだものの記録が足りなければ、確かめられない。送ってよいとは扱わない
    let send = |new: &mut crate::Fresh<'_, '_>| MessageOp::Send {
        id: new.message(),
        kind: notice,
        from: lead,
        to: worker,
    };
    let mut unsure = letter(1, "記録の足りない連絡");
    unsure.letter.as_mut().unwrap().reads = 9;
    writer.message(send, &unsure).unwrap();
    assert_eq!((held("claude"), known("claude")), (1, false));
    // 送った後で、元の会話が厳しくなっても、渡す前に分かる
    place.raw(r#"UPDATE threads SET ai = '{"all":"deny"}' WHERE id = printf('%026d', 1)"#);
    assert_eq!(held("claude"), 2);
}

/// 送り手が片付けられた後の返信は、何も保存せずに断る。受け手には、終わったことが、もう届いている
#[test]
fn acz_11_a_reply_to_a_sender_who_is_gone_leaves_nothing() {
    let (place, mut writer) = scene();
    let (lead, worker) = (at(1), at(2));
    assert_eq!(mail(&mut writer, 600, (lead, worker), REQUEST), Ok(true));
    let known = place.one("SELECT id FROM messages").parse::<Ulid>();
    let id = MessageId(known.unwrap().number());
    // 受け手が読んで、答えようとしている間に、片付ける
    let token = match writer.thread(worker).unwrap().unwrap().sent() {
        Some((_, Sent::Received { tokens, .. })) => tokens.as_slice()[0],
        other => panic!("{other:?}"),
    };
    complete(&mut writer, worker, token);
    answering(&mut writer, worker);
    let by = Stopper::User;
    let stop = Op::Stop {
        by,
        unwritten: None,
    };
    op(&mut writer, lead, stop);
    let remove = Ask::Message(MessageOp::Remove { thread: lead });
    run(&mut writer, remove, &With::default()).unwrap();
    let before = whole(&place);
    let reply = MessageOp::Reply {
        id,
        by: worker,
        answer: ReplyAs::Result,
        lacking: false,
    };
    let done = writer.message_by(&asked(700, &json!("返信")), worker, |_| reply, "結果");
    assert_eq!(told(done), Err(Refusal::AlreadyDone));
    assert_eq!(whole(&place), before);
    let news = "SELECT group_concat(kind) FROM turn_inputs WHERE thread_id = printf('%026d', 2)";
    assert_eq!(place.one(news), "user,request,closed");
    // 知らせに、元の依頼の本文は付かない
    let [closed] = &writer.turn_inputs(worker, TurnNo(3)).unwrap()[..] else {
        panic!()
    };
    let about = closed.about.as_ref().unwrap();
    assert_eq!((&closed.body, about.message.number()), (&None, id.0));
    assert_eq!(
        (about.received, about.ending.as_deref()),
        (true, Some("thread_gone"))
    );
}

/// 送ってから受領するまでの間に送ったものは、前の応答の、裏の処理が書いたのかもしれない。そのTurnが待ちに戻って、
/// 会話の記録が外れても、前の応答で読んだものまでたどれる
#[test]
fn acz_24_a_letter_before_the_receipt_also_carries_the_answer_before_it() {
    let (place, mut writer) = scene();
    let (lead, worker) = (at(1), at(2));
    place.raw(
        r#"UPDATE threads SET ai = '{"all":"allow","except":{"codex":"deny"}}' WHERE id = printf('%026d', 1);
           UPDATE turns SET ai = threads.ai, ai_start = threads.ai FROM threads WHERE id = thread_id AND id = printf('%026d', 1)"#,
    );
    let token = match writer.thread(lead).unwrap().unwrap().sent() {
        Some((_, Sent::Received { tokens, .. })) => tokens.as_slice()[0],
        other => panic!("{other:?}"),
    };
    complete(&mut writer, lead, token);
    say(&mut writer, lead, "次");
    prepare(&mut writer, lead);
    let then = commit(&mut writer, lead, &With::default());
    let notice = MessageKind::Notice;
    assert_eq!(mail(&mut writer, 600, (lead, worker), notice), Ok(true));
    for act in then {
        if let (_, Act::Write(permit)) = act {
            op(
                &mut writer,
                lead,
                Op::Return(ReturnProof::Unwritten(permit)),
            );
        }
    }
    let state = "SELECT state FROM turns WHERE thread_id = printf('%026d', 1) AND number = 2";
    assert_eq!(place.one(state), "waiting");
    let reader = Reader::open(&place.root).unwrap();
    let held = |provider| {
        let held = reader.before_sending(worker, TurnNo(2), provider, Again::Changed, None);
        held.unwrap().unsendable.len()
    };
    assert_eq!((held("claude"), held("codex")), (0, 1));
}
