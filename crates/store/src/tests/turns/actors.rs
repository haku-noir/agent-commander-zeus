//! 会話と担当の結び付け（ACZ-37）。登録は、どこで落ちても、一人だけで、忘れない。

use super::*;
use crate::{ActorRefusal, ActorWish, Applied, ChangeError, Choosing, NewThread, Registered};

pub(super) const LEAD: &str = "wmh:actor/0000000000000000000000000A";
const ME: &str = "wmh:actor/0000000000000000000000000B";
pub(super) const X: &str = "wmh:actor/0000000000000000000000000X";
const Y: &str = "wmh:actor/0000000000000000000000000Y";
/// 試験の会話のうち、担当なしのもの
const C: ThreadId = ThreadId(3);

/// 利用者の担当を結んである。会話1（リード）には担当があり、起動もできる
pub(super) fn seated() -> Place {
    let place = talk();
    place.raw(&format!(
        "INSERT INTO settings VALUES ('user_actor', '\"{ME}\"', 'x');
         INSERT INTO thread_actors (thread_id, actor, attached_at) VALUES (printf('%026d', 1), '{LEAD}', 'x');
         UPDATE threads SET provider = 'claude';
         INSERT INTO profiles (id, name, created_at) VALUES (printf('%026d', 2), '担当', 'x');
         INSERT INTO profile_versions VALUES (printf('%026d', 2), 1, '', '', '{{}}', '{{}}', '[]', '{{}}', 'x');
         INSERT INTO profile_versions SELECT profile_id, 2, '', '', '{{}}',
             '{{\"start\":[\"same_workspace\"],\"contact\":[\"started\"]}}', '[]', '{{}}', 'x'
             FROM profile_versions WHERE profile_id = printf('%026d', 1)"
    ));
    place
}

fn new_thread(profile: u128) -> NewThread {
    NewThread {
        title: None,
        workspace: Ulid::from_number(1),
        profile: Some(Ulid::from_number(profile)),
        provider: Some("claude".into()),
        model: None,
        effort: None,
    }
}

pub(super) fn choosing(wish: Option<ActorWish>) -> Choosing {
    Choosing {
        revived: Default::default(),
        connected: true,
        wish,
    }
}

fn new() -> Option<ActorWish> {
    Some(ActorWish::New { name: None })
}

pub(super) fn existing(actor: &str) -> Option<ActorWish> {
    Some(ActorWish::Existing(actor.into()))
}

pub(super) fn asked(number: u128) -> crate::Operation<'static> {
    static INPUT: serde_json::Value = serde_json::Value::Null;
    crate::Operation {
        id: Ulid::from_number(number),
        name: "actor",
        caller: "acz:browser/1",
        input: &INPUT,
    }
}

fn talk_of(done: Applied) -> ThreadId {
    let (Applied::First(items) | Applied::Again(items)) = done;
    let id = items[0].reference.rsplit('/').next().unwrap();
    ThreadId(number(id.parse().unwrap()))
}

/// 利用者が会話を作る。操作IDは決めてある
pub(in crate::tests) fn make(writer: &mut Writer) -> Applied {
    let done = writer.add_thread_with(&asked(900), &new_thread(2), &choosing(new()));
    done.unwrap()
}

fn made(actor: &str) -> Registered {
    Registered::Made(actor.into())
}

fn declined() -> Registered {
    Registered::Refused {
        code: "invalid_input".into(),
        message: "名前が長い".into(),
    }
}

/// 待っている登録に、Xと答える
pub(in crate::tests) fn answer(writer: &mut Writer) {
    let reader = Reader::open(writer.results.root()).unwrap();
    for one in reader.registrations().unwrap() {
        writer.registered(one.op, &made(X)).unwrap();
    }
}

fn begin(
    writer: &mut Writer,
    number: u128,
    wish: Option<ActorWish>,
) -> Result<ThreadId, ActorRefusal> {
    let done = writer.start_thread(
        &asked(number),
        A,
        &new_thread(2),
        "担当",
        &choosing(wish),
        false,
        "頼む",
    );
    match done {
        Ok(Once::First(Answer::Changed { items, .. }) | Once::Again(items)) => {
            Ok(talk_of(Applied::First(items)))
        }
        Err(ChangeError::Actor(why)) => Err(why),
        other => panic!("{other:?}"),
    }
}

fn attach(
    writer: &mut Writer,
    number: u128,
    who: ThreadId,
    wish: Option<ActorWish>,
) -> Result<(), ActorRefusal> {
    match writer.attach_actor(&asked(number), who, &choosing(wish)) {
        Ok(_) => Ok(()),
        Err(ChangeError::Actor(why)) => Err(why),
        other => panic!("{other:?}"),
    }
}

/// 担当と会話の結び付きの全部
const SEATED: &str = "SELECT group_concat(ltrim(thread_id, '0') || '=' || substr(actor, -1) || iif(detached_at IS NULL, '', '-'), ' ')
    FROM (SELECT * FROM thread_actors ORDER BY thread_id)";
/// 登録の状態
const ASKED: &str =
    "SELECT group_concat(state, ' ') FROM (SELECT state FROM outbox ORDER BY op_id)";
const TOLD: &str =
    "SELECT group_concat(kind || body, ' ') FROM (SELECT * FROM notifications ORDER BY id)";

fn count(place: &Place, who: ThreadId) -> (String, String) {
    let who = Ulid::from_number(who.0);
    let one = |sql: String| place.one(&sql);
    (
        one(format!(
            "SELECT count(*) FROM thread_actors WHERE thread_id = '{who}' AND detached_at IS NULL"
        )),
        one(format!(
            "SELECT count(*) FROM thread_holds WHERE thread_id = '{who}' AND reason = 'actor_pending'"
        )),
    )
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.into(), b.into())
}

/// 登録の操作IDは、会話と同じ保存で残る。答えが分かるまで送らず、分かれば、結び付けと、止めを外すことが同時に残る
#[test]
fn acz_37_nothing_is_sent_until_the_registration_is_known() {
    let place = seated();
    let mut writer = place.open().unwrap();
    let who = talk_of(make(&mut writer));
    say(&mut writer, who, "始めて");
    assert_eq!(count(&place, who), pair("0", "1"));
    assert_eq!(writer.startable().unwrap().ready, []);
    let reader = Reader::open(&place.root).unwrap();
    let waiting = reader.registrations().unwrap();
    assert_eq!(
        (waiting[0].name.as_str(), waiting[0].by.as_str()),
        ("担当1", ME)
    );
    assert_eq!(reader.registering(who).unwrap().unwrap().state, "pending");
    assert_eq!(reader.free_actors().unwrap(), []);

    assert_eq!(
        writer.registered(waiting[0].op, &made(X)).unwrap(),
        Some(who)
    );
    assert_eq!(count(&place, who), pair("1", "0"));
    assert_eq!(writer.startable().unwrap().ready, [(who, TurnNo(1))]);
    assert_eq!(reader.thread_actor(who).unwrap().as_deref(), Some(X));
    assert_eq!(
        reader.gate_facts(who).unwrap().unwrap().actor.as_deref(),
        Some(X)
    );
    assert_eq!(reader.registrations().unwrap(), []);
    // 遅れて、もう一度答えが来ても、何も変わらない
    assert_eq!(writer.registered(waiting[0].op, &made(Y)).unwrap(), None);
    assert_eq!(writer.registered(waiting[0].op, &declined()).unwrap(), None);
    assert_eq!(count(&place, who), pair("1", "0"));
    let seats = reader.seated_actors().unwrap();
    let seat = &seats[&Ulid::from_number(who.0).to_string()];
    assert_eq!(
        (seat.actor.as_str(), seat.name.as_deref()),
        (X, Some("担当1"))
    );
}

/// ACZ-37、ACZ-56：会話を作る途中と、答えを残す途中の、どこで落ちても、操作IDは一つ、担当は一人、結び付きは一つ
#[test]
fn acz_37_a_kill_at_any_step_registers_one_and_binds_one() {
    std::thread::scope(|all| {
        for (act, point, talks, bound) in [
            ("make-actor", "apply:begun", 0, "0"),
            ("make-actor", "apply:changed", 0, "0"),
            ("make-actor", "apply:recorded", 0, "0"),
            ("make-actor", "apply:committed", 1, "0"),
            ("answer-actor", "change:done", 1, "0"),
            ("answer-actor", "change:committed", 1, "1"),
        ] {
            all.spawn(move || {
                let place = seated();
                if act == "answer-actor" {
                    make(&mut place.open().unwrap());
                }
                let op = || place.one("SELECT group_concat(op_id) FROM outbox");
                let before = op();
                drop(stopped(&place, act, point));
                assert_eq!(place.count("threads") - 3, talks, "{point}");
                assert_eq!(place.count("outbox"), talks, "{point}");
                let bound_now = place.one("SELECT count(*) - 1 FROM thread_actors");
                assert_eq!(bound_now, bound, "{point}");

                // 始め直して、画面は同じ操作を送り直し、係は待っている登録を呼び直す
                let mut writer = place.open().unwrap();
                restart(&mut writer);
                let who = talk_of(make(&mut writer));
                if act == "answer-actor" {
                    assert_eq!(op(), before, "同じ操作IDのまま");
                }
                answer(&mut writer);
                answer(&mut writer);
                assert_eq!(place.count("outbox"), 1, "{point}");
                assert_eq!(count(&place, who), pair("1", "0"), "{point}");
                assert_eq!(place.count("thread_actors"), 2, "{point}");
                assert_eq!(place.one(ASKED), "done", "{point}");
            });
        }
    });
}

/// 断られたら、止めたまま、わけを知らせる。自動では呼び直さず、選び直せる
#[test]
fn a_refused_registration_stays_held_until_someone_chooses() {
    for choose in ["again", "other", "without"] {
        let place = seated();
        let mut writer = place.open().unwrap();
        let reader = Reader::open(&place.root).unwrap();
        let who = talk_of(make(&mut writer));
        say(&mut writer, who, "始めて");
        // 分からない間は、もう一人を登録させない
        assert_eq!(
            attach(&mut writer, 901, who, new()),
            Err(ActorRefusal::Unsettled)
        );
        let op = reader.registrations().unwrap()[0].op;
        writer.registered(op, &declined()).unwrap();
        assert_eq!(count(&place, who), pair("0", "1"));
        assert_eq!(writer.startable().unwrap().ready, []);
        assert_eq!(reader.registrations().unwrap(), [], "呼び直さない");
        let row = reader.registering(who).unwrap().unwrap();
        let why = (
            row.state.as_str(),
            row.code.as_deref(),
            row.message.as_deref(),
        );
        assert_eq!(why, ("refused", Some("invalid_input"), Some("名前が長い")));
        assert_eq!(place.one(TOLD), r#"actor_refused{"code":"invalid_input"}"#);
        let ready = match choose {
            "again" => {
                let name = Some("短い名".into());
                attach(&mut writer, 902, who, Some(ActorWish::New { name })).unwrap();
                let again = &reader.registrations().unwrap()[0];
                assert_ne!(again.op, op);
                assert_eq!(again.name, "短い名");
                assert_eq!(writer.startable().unwrap().ready, []);
                writer.registered(again.op, &made(Y)).unwrap();
                "1"
            }
            "other" => {
                place.raw(&format!(
                    "INSERT INTO thread_actors VALUES (printf('%026d', 2), '{X}', 'x', 'y')"
                ));
                attach(&mut writer, 902, who, existing(X)).unwrap();
                "1"
            }
            _ => {
                let (hold, by) = (Hold::ActorPending, ReleasedBy::User);
                op_of(&mut writer, who, Op::Release { hold, by });
                "0"
            }
        };
        assert_eq!(count(&place, who), pair(ready, "0"), "{choose}");
        assert_eq!(
            writer.startable().unwrap().ready,
            [(who, TurnNo(1))],
            "{choose}"
        );
    }
}

fn op_of(writer: &mut Writer, who: ThreadId, one: Op) {
    super::op(writer, who, one);
}

/// 待つのをやめた後に登録できていたら、結び付けず、空いた担当として知らせる。その担当は、後で選べる
#[test]
fn an_actor_registered_after_all_is_kept_as_a_free_one() {
    let place = seated();
    let mut writer = place.open().unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let who = talk_of(make(&mut writer));
    let op = reader.registrations().unwrap()[0].op;
    let (hold, by) = (Hold::ActorPending, ReleasedBy::User);
    op_of(&mut writer, who, Op::Release { hold, by });
    // やめた後も、結果が分かるまでは、もう一人を登録させない
    assert_eq!(
        attach(&mut writer, 901, who, new()),
        Err(ActorRefusal::Unsettled)
    );
    writer.registered(op, &made(X)).unwrap();
    assert_eq!(count(&place, who), pair("0", "0"));
    assert_eq!(place.one(TOLD), format!(r#"actor_free{{"actor":"{X}"}}"#));
    let free = reader.free_actors().unwrap();
    assert_eq!(
        (free.len(), free[0].actor.as_str(), free[0].name.as_deref()),
        (1, X, Some("担当1"))
    );
    attach(&mut writer, 902, C, existing(X)).unwrap();
    assert_eq!(
        attach(&mut writer, 903, who, existing(X)),
        Err(ActorRefusal::InUse)
    );
    assert_eq!(reader.free_actors().unwrap(), []);
    assert_eq!(place.one(SEATED), "1=A 3=X");

    // 別の担当を選んだ後に、登録できた
    let who = talk_of(
        writer
            .add_thread_with(&asked(910), &new_thread(2), &choosing(new()))
            .unwrap(),
    );
    place.raw(&format!(
        "INSERT INTO thread_actors VALUES (printf('%026d', 2), '{Y}', 'x', 'y')"
    ));
    attach(&mut writer, 911, who, existing(Y)).unwrap();
    let waiting = reader.registrations().unwrap();
    assert_eq!(waiting[0].name, "担当2", "番号は使い回さない");
    let z = "wmh:actor/0000000000000000000000000Z";
    writer.registered(waiting[0].op, &made(z)).unwrap();
    assert_eq!(reader.thread_actor(who).unwrap().as_deref(), Some(Y));
    assert_eq!(reader.free_actors().unwrap()[0].actor, z);
}

/// 答えを待たずに会話を消しても、後で届いた担当は、忘れない
#[test]
fn an_actor_of_an_erased_talk_is_told_of() {
    let place = seated();
    let mut writer = place.open().unwrap();
    let who = talk_of(make(&mut writer));
    let op = Reader::open(&place.root).unwrap().registrations().unwrap()[0].op;
    assert!(writer.erase_talk(&asked(901), who, None, false).is_err());
    writer.erase_talk(&asked(902), who, None, true).unwrap();
    writer.registered(op, &made(X)).unwrap();
    assert_eq!(place.one(ASKED), "abandoned");
    let told = "SELECT kind || (thread_id IS NULL) FROM notifications WHERE kind = 'actor_free'";
    assert_eq!(place.one(told), "actor_free1");
    assert_eq!(place.one(SEATED), "1=A");
}

/// 7章の表。エージェントが選べるのは、自分が前に起動した会話の、空いた担当だけ。ほかの担当のことは、断る答えから
/// 分からない
#[test]
fn acz_37_an_agent_chooses_only_from_its_own() {
    use ActorRefusal as R;
    let place = seated();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    answering(&mut writer, A);
    // 2は1が起動したものではない。担当Yは、2で使っている
    place.raw(&format!(
        "INSERT INTO thread_actors VALUES (printf('%026d', 2), '{Y}', 'x', NULL)"
    ));
    let whole = || {
        place.one("SELECT (SELECT count(*) FROM threads) || (SELECT count(*) FROM outbox) || (SELECT count(*) FROM requests)")
    };
    let before = whole();
    let none = "wmh:actor/00000000000000000000000009";
    for actor in [Y, none, LEAD, "wmh:actor/x", "acz:thread/1"] {
        assert_eq!(
            begin(&mut writer, 800, existing(actor)),
            Err(R::NotYours),
            "{actor}"
        );
    }
    place.raw("UPDATE thread_actors SET detached_at = 'y' WHERE thread_id = printf('%026d', 2)");
    assert_eq!(
        begin(&mut writer, 800, existing(Y)),
        Err(R::NotYours),
        "空いていても同じ"
    );
    assert_eq!(whole(), before);

    // 書かなければ、新しい担当。登録するのは、起動した側の担当
    let first = begin(&mut writer, 801, None).unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let waiting = reader.registrations().unwrap();
    assert_eq!(
        (waiting[0].name.as_str(), waiting[0].by.as_str()),
        ("担当1", LEAD)
    );
    assert_eq!(writer.startable().unwrap().ready, []);
    writer.registered(waiting[0].op, &made(X)).unwrap();
    assert_eq!(writer.startable().unwrap().ready, [(first, TurnNo(1))]);
    assert_eq!(begin(&mut writer, 802, existing(X)), Err(R::InUse));

    // 片付ければ空く。CLIが残っている間は、まだ使っている
    writer
        .start_session(&NewSession {
            thread: first,
            provider: "claude".into(),
            name: None,
            workspace: Ulid::from_number(1),
            profile: None,
            shared: None,
            local: None,
        })
        .unwrap();
    place.raw("UPDATE sessions SET pid = 1, pid_started = 1");
    run(
        &mut writer,
        Ask::Message(MessageOp::Remove { thread: first }),
        &With::default(),
    )
    .unwrap();
    assert_eq!(begin(&mut writer, 802, existing(X)), Err(R::InUse));
    assert_eq!(attach(&mut writer, 803, C, existing(X)), Err(R::InUse));
    assert!(
        !reader
            .free_actors()
            .unwrap()
            .iter()
            .any(|one| one.actor == X)
    );
    place.raw("UPDATE sessions SET pid = NULL, pid_started = NULL");
    let second = begin(&mut writer, 802, existing(X)).unwrap();
    assert_eq!(count(&place, second), pair("1", "0"));
    assert_eq!(begin(&mut writer, 802, existing(X)), Ok(second), "送り直し");

    // 担当のない会話からは、登録できない。つないでいなければ、担当なしだけ
    place.raw("UPDATE thread_actors SET detached_at = 'z' WHERE thread_id = printf('%026d', 1)");
    assert_eq!(begin(&mut writer, 804, None), Err(R::NoRegistrar));
    assert!(begin(&mut writer, 804, Some(ActorWish::Without)).is_ok());
    let mut off = |wish| {
        let choosing = Choosing {
            revived: Default::default(),
            connected: false,
            wish,
        };
        writer
            .add_thread_with(&asked(805), &new_thread(2), &choosing)
            .map(talk_of)
    };
    // 担当があるかより先に、つないでいないことを答える
    for wish in [new(), existing(X), existing(none)] {
        assert!(matches!(
            off(wish),
            Err(ChangeError::Actor(R::NotConnected))
        ));
    }
    let plain = off(None).unwrap();
    assert_eq!(count(&place, plain), pair("0", "0"));
}

/// 利用者の担当を結んでいなければ、新しい担当は登録できない。一度付けた担当は替えない。知らない担当は付けない
#[test]
fn acz_37_what_a_user_cannot_choose() {
    use ActorRefusal as R;
    let place = seated();
    let mut writer = place.open().unwrap();
    assert_eq!(attach(&mut writer, 901, A, new()), Err(R::AlreadyBound));
    assert_eq!(
        attach(&mut writer, 901, C, Some(ActorWish::Without)),
        Err(R::NotOffered)
    );
    for actor in [Y, "wmh:actor/x", ""] {
        assert_eq!(
            attach(&mut writer, 901, C, existing(actor)),
            Err(R::Unknown),
            "{actor}"
        );
    }
    place.raw("DELETE FROM settings WHERE key = 'user_actor'");
    assert_eq!(attach(&mut writer, 901, C, new()), Err(R::NoUser));
    assert_eq!(place.count("outbox") + place.count("requests"), 0);
    assert_eq!(place.one(SEATED), "1=A");
}

/// 登録を待たずに始めると決められるのは、その会話を起動した、起動の権限のある会話だけ。利用者が選んだ登録は、
/// 利用者が決める
#[test]
fn only_the_one_who_chose_starts_without_an_actor() {
    let place = seated();
    let mut writer = place.open().unwrap();
    for who in [A, B] {
        say(&mut writer, who, "始めて");
        answering(&mut writer, who);
    }
    let first = begin(&mut writer, 801, None).unwrap();
    let mut go = |number, me, to| match writer.start_without_actor(&asked(number), me, to) {
        Ok(done) => Ok(matches!(done, Once::First(_))),
        Err(TurnError::Refused(_, why)) => Err(why),
        Err(other) => panic!("{other:?}"),
    };
    place.raw("UPDATE threads SET profile_id = printf('%026d', 2) WHERE id = printf('%026d', 3)");
    let gone = Err(Refusal::NoSuchThread);
    assert_eq!(
        go(820, C, first),
        gone,
        "何もできない相手は、ない相手と同じ"
    );
    let not = Err(Refusal::NotPermitted(Permit::Start));
    assert_eq!(go(820, B, first), not, "起動していない");
    assert_eq!(go(820, A, ThreadId(99)), Err(Refusal::NoSuchThread));
    assert_eq!(go(821, A, first), Ok(true));
    assert_eq!(go(821, A, first), Ok(false), "送り直し");
    assert_eq!(go(822, A, first), Err(Refusal::NoSuchHold));
    assert_eq!(count(&place, first), pair("0", "0"));

    // 利用者が、起動された会話に、後から新しい担当を付けた
    answer(&mut writer);
    attach(&mut writer, 823, first, new()).unwrap();
    let mut go = |number, me, to| match writer.start_without_actor(&asked(number), me, to) {
        Err(TurnError::Refused(_, why)) => Err(why),
        other => panic!("{other:?}"),
    };
    assert_eq!(go(824, A, first), not);
}
