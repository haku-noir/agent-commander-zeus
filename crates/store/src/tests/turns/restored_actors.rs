//! 控えの後に、担当を登録し、続け、替えてから、控えから戻す（11章「ACZを戻すとき」、ACZ-37）。一人の担当は、いつも一つの
//! 会話だけにあり、登録した担当は忘れない。

use super::actors::{LEAD, X, asked, choosing};
use super::succeed::{ask, go, half_done, ids, open_messages, seated_at, waiting};
use super::*;
use crate::tests::backup::take;
use crate::tests::restore::{back, break_db};
use crate::{ActorWish, Applied, NewThread, Reapplied, Registered, Restored};

const C: ThreadId = ThreadId(3);
const Y: &str = "wmh:actor/0000000000000000000000000Y";

fn create(writer: &mut Writer, number: u128) -> ThreadId {
    let new = NewThread {
        title: None,
        workspace: Ulid::from_number(1),
        profile: None,
        provider: Some("claude".into()),
        model: None,
        effort: None,
    };
    let wish = Some(ActorWish::New { name: None });
    let done = writer.add_thread_with(&asked(number), &new, &choosing(wish));
    let Applied::First(items) = done.unwrap() else {
        panic!("初めてのはず")
    };
    let id = items[0].reference.rsplit('/').next().unwrap();
    ThreadId(self::number(id.parse().unwrap()))
}

fn answer(writer: &mut Writer, actor: &str) -> Ulid {
    let reader = Reader::open(writer.results.root()).unwrap();
    let op = reader.registrations().unwrap()[0].op;
    let made = Registered::Made(actor.into());
    writer.registered(op, &made).unwrap();
    op
}

/// 控えを取り、`later` を行ってから戻す。`broken` なら、戻す前のDBを読めなくする
fn after<T>(broken: bool, later: impl FnOnce(&mut Writer) -> T) -> (Place, Restored, T) {
    let place = half_done();
    let mut writer = place.open().unwrap();
    let info = take(&mut writer);
    let made = later(&mut writer);
    drop(writer);
    if broken {
        break_db(&place);
    }
    let done = back(&place, &info).unwrap();
    (place, done, made)
}

fn moved(actor: &str, thread: Option<ThreadId>, was: Option<ThreadId>) -> Reapplied {
    Reapplied::Actor {
        actor: actor.into(),
        thread: thread.map(ids),
        was: was.map(ids),
    }
}

/// 戻した後に、いつも成り立つこと。結び付きは控えの時点のまま、やり取りの両端は、今ある、続きのない会話だけを指す
#[track_caller]
fn as_before(place: &Place, done: &Restored, broken: bool) {
    assert_eq!(seated_at(place, LEAD), ids(A));
    let two = "SELECT count(*) FROM (SELECT actor FROM thread_actors WHERE detached_at IS NULL
                   GROUP BY actor HAVING count(*) > 1)";
    assert_eq!(place.one(two), "0");
    let lost = "SELECT count(*) FROM messages AS m, json_each(json_array(m.to_thread, m.reply_thread)) AS e
                WHERE m.stage <> 'closed' AND NOT EXISTS (
                    SELECT 1 FROM threads WHERE id = e.value AND continued_by IS NULL)";
    assert_eq!(place.one(lost), "0");
    // 読めなければ、変わっていたことだけが分かる
    let told = done.changed.iter().any(|table| table == "thread_actors");
    assert_eq!(told, broken, "{:?}", done.changed);
    // 利用者が確かめるまで、どの会話も動かない
    let mut writer = place.open().unwrap();
    writer.restart(RestartKind::Restored).unwrap();
    assert_eq!(writer.startable().unwrap().ready, []);
}

fn listed(done: &Restored) -> Vec<Reapplied> {
    let all = done.reapplied.iter();
    let all = all.filter(|one| matches!(one, Reapplied::Actor { .. }));
    all.cloned().collect()
}

/// 控え → 登録 → 戻す。登録した担当は、空いた担当として残る。答えを待っていた登録は、同じ操作IDのまま続き、二人には
/// ならない
#[test]
fn acz_37_an_actor_registered_after_the_backup_is_not_forgotten() {
    for broken in [false, true] {
        let (place, done, (new, waiting)) = after(broken, |writer| {
            let new = create(writer, 900);
            answer(writer, X);
            create(writer, 901);
            let reader = Reader::open(writer.results.root()).unwrap();
            (new, reader.registrations().unwrap())
        });
        as_before(&place, &done, broken);
        let reader = Reader::open(&place.root).unwrap();
        let free = || {
            let all = reader.free_actors().unwrap().into_iter();
            all.map(|one| (one.actor, one.name, one.thread))
                .collect::<Vec<_>>()
        };
        if broken {
            assert_eq!((listed(&done), free()), (vec![], vec![]));
            continue;
        }
        assert_eq!(listed(&done), [moved(X, None, Some(new))]);
        let name = |name: &str| Some(name.to_string());
        assert_eq!(free(), [(X.into(), name("リード1"), None)]);
        assert_eq!(reader.registrations().unwrap(), waiting);
        let mut writer = place.open().unwrap();
        assert_eq!(answer(&mut writer, Y), waiting[0].op);
        assert_eq!(free().len(), 2);
        assert_eq!(place.count("outbox"), 2);
        assert_eq!(
            place.one("SELECT count(*) FROM notifications WHERE kind = 'actor_free'"),
            "1"
        );
        // 空いた担当は、選んで使える。次の名前も、使ったものと重ならない
        let wish = Some(ActorWish::Existing(X.into()));
        writer
            .attach_actor(&asked(902), C, &choosing(wish))
            .unwrap();
        assert_eq!(seated_at(&place, X), ids(C));
        assert_eq!(reader.next_actor_name(None).unwrap(), name("リード3"));
    }
}

/// 控え → 続ける → 戻す。前の会話が、担当と、終わっていないものを持つ形に戻る。部下の返事は、なくなった会話ではなく、
/// 前の会話に届く
#[test]
fn acz_37_a_continued_talk_goes_back_with_its_replies() {
    for broken in [false, true] {
        let was = half_done();
        let (inputs, open) = (waiting(&was, A), open_messages(&was));
        let (place, done, new) = after(broken, |writer| {
            let new = go(writer, 900, &ask(true, None)).unwrap();
            // 続きの会話が、部下の3へ、新しい依頼を送った
            let token = answering(writer, new);
            let id = MessageId(new_id(writer));
            let kind = MessageKind::Request { confirm: false };
            let send = MessageOp::Send {
                id,
                kind,
                from: new,
                to: C,
            };
            run(writer, Ask::Message(send), &letter(1, "続きから")).unwrap();
            complete(writer, new, token);
            new
        });
        as_before(&place, &done, broken);
        assert_eq!(
            (waiting(&place, A), open_messages(&place)),
            (
                inputs
                    .replace("request", "request#")
                    .replace("reply", "reply#")
                    .replace("user", "user#")
                    .replace("wmh", "wmh#"),
                open
            )
        );
        assert_eq!(
            place.one(&format!(
                "SELECT count(*) FROM threads WHERE id = '{}'",
                ids(new)
            )),
            "0"
        );
        let want = if broken {
            vec![]
        } else {
            vec![moved(LEAD, Some(A), Some(new))]
        };
        assert_eq!(listed(&done), want);

        // 部下が、前の会話からの質問に答える
        let mut writer = place.open().unwrap();
        let hold = Hold::Recovery;
        op(
            &mut writer,
            C,
            Op::Release {
                hold,
                by: ReleasedBy::User,
            },
        );
        say(&mut writer, C, "続けて");
        answering(&mut writer, C);
        let turn = writer.thread(C).unwrap().unwrap().sent().unwrap().0;
        let question =
            place.one("SELECT id FROM messages WHERE kind = 'question' AND stage = 'open'");
        let reply = MessageOp::Reply {
            id: MessageId(number(question.parse().unwrap())),
            by: C,
            answer: ReplyAs::Answer,
            lacking: false,
        };
        run(&mut writer, Ask::Message(reply), &letter(turn.0, "答え")).unwrap();
        let at =
            "SELECT i.thread_id FROM turn_inputs AS i JOIN messages AS m ON m.id = i.message_id
                  WHERE m.reply_to = '";
        assert_eq!(place.one(&format!("{at}{question}'")), ids(A));
        // 戻した後も、もう一度続けられる
        let kept = go(&mut writer, 910, &ask(true, None)).unwrap();
        assert_eq!(seated_at(&place, LEAD), ids(kept));
    }
}

/// 控え → 替える → 戻す。前の担当が、前の会話に戻る。新しく登録した担当は、空いた担当として残る
#[test]
fn acz_37_a_replaced_actor_comes_back_and_the_new_one_is_free() {
    for broken in [false, true] {
        let (place, done, new) = after(broken, |writer| {
            let new = go(writer, 900, &ask(false, None)).unwrap();
            answer(writer, X);
            new
        });
        as_before(&place, &done, broken);
        let reader = Reader::open(&place.root).unwrap();
        let free: Vec<String> = reader
            .free_actors()
            .unwrap()
            .into_iter()
            .map(|one| one.actor)
            .collect();
        if broken {
            assert_eq!((listed(&done), free), (vec![], vec![]));
        } else {
            assert_eq!(
                listed(&done),
                [moved(LEAD, Some(A), None), moved(X, None, Some(new))]
            );
            assert_eq!(free, [X]);
        }
    }
}

/// 登録しただけで、どの会話にも付けていない担当も、読めないときは「変わっていた」と分かる。何も変えていなければ、
/// 言わない
#[test]
fn a_registration_alone_is_told_as_a_change() {
    for (register, told) in [(true, true), (false, false)] {
        let (_, done, ()) = after(true, |writer| {
            if register {
                let new = create(writer, 900);
                let (hold, by) = (Hold::ActorPending, ReleasedBy::User);
                op(writer, new, Op::Release { hold, by });
            }
        });
        let changed = done.changed.iter().any(|table| table == "thread_actors");
        assert_eq!(changed, told, "{:?}", done.changed);
    }
}
