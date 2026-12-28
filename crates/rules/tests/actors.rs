//! 担当の結び付け（ACZ-37）、権限（ACZ-15、16）、代理の記録の発端（ACZ-45）の試験。

use acz_rules::*;
use proptest::prelude::*;

const A: ThreadId = ThreadId(1);
const B: ThreadId = ThreadId(2);
const C: ThreadId = ThreadId(3);

fn seat(thread: ThreadId, actor: Option<u128>, started_by: Option<ThreadId>) -> Attachment {
    Attachment {
        thread,
        actor: actor.map(ActorId),
        current: true,
        gone: false,
        started_by,
        continued_by: None,
    }
}

const USER: Chooser = Chooser::User;
const BY_A: Chooser = Chooser::Agent(A);

fn existing(actor: u128) -> ActorChoice {
    ActorChoice::Existing(ActorId(actor))
}

/// A（担当11）がB（担当12）を起動した。Cは担当なし。担当13は、Aが起動した前のThreadで外した。
fn seats() -> Vec<Attachment> {
    let old = Attachment {
        current: false,
        ..seat(ThreadId(4), Some(13), Some(A))
    };
    vec![
        seat(A, Some(11), None),
        seat(B, Some(12), Some(A)),
        seat(C, None, None),
        old,
    ]
}

fn allowed(detach: Option<ThreadId>, register: Option<Chooser>) -> Result<Bind, BindRefusal> {
    let continues = detach;
    Ok(Bind {
        detach,
        continues,
        register,
    })
}

#[test]
fn acz_37_table_of_scenes() {
    use ActorChoice::{New, Without};
    use BindRefusal as R;
    use BindScene as S;
    let from_b = S::Continue { from: B };
    let replace_b = S::Replace { from: B };
    let later = |thread| S::AttachLater { thread };
    let by_b = Chooser::Agent(B);
    let by_c = Chooser::Agent(C);
    let table = [
        // 利用者がThreadを作る
        (S::UserCreates, USER, New, allowed(None, Some(USER))),
        (S::UserCreates, USER, Without, allowed(None, None)),
        (S::UserCreates, USER, existing(13), allowed(None, None)),
        (S::UserCreates, USER, existing(77), allowed(None, None)),
        (S::UserCreates, USER, existing(12), Err(R::InUse(B))),
        (S::UserCreates, BY_A, New, Err(R::WrongChooser)),
        // エージェントが起動する
        (S::AgentStarts, BY_A, New, allowed(None, Some(BY_A))),
        (S::AgentStarts, BY_A, existing(13), allowed(None, None)),
        (S::AgentStarts, BY_A, existing(11), Err(R::InUse(A))),
        (S::AgentStarts, BY_A, existing(77), Err(R::NotStartedByYou)),
        (S::AgentStarts, by_b, existing(13), Err(R::NotStartedByYou)),
        (S::AgentStarts, by_c, New, Err(R::NoRegistrar)),
        (S::AgentStarts, by_c, Without, allowed(None, None)),
        (S::AgentStarts, USER, New, Err(R::WrongChooser)),
        // 分岐する
        (S::Fork, USER, New, allowed(None, Some(USER))),
        (S::Fork, USER, Without, allowed(None, None)),
        (S::Fork, USER, existing(13), Err(R::NotOffered)),
        (S::Fork, BY_A, New, Err(R::WrongChooser)),
        // 続ける。前のThreadから外す
        (from_b, USER, existing(12), allowed(Some(B), None)),
        (from_b, BY_A, existing(12), allowed(Some(B), None)),
        (from_b, by_c, existing(12), Err(R::WrongChooser)),
        (from_b, USER, existing(13), Err(R::NotOffered)),
        (from_b, USER, New, Err(R::NotOffered)),
        (S::Continue { from: C }, USER, Without, Err(R::NotOffered)),
        // 替える
        (replace_b, USER, New, allowed(Some(B), Some(USER))),
        (replace_b, BY_A, existing(13), allowed(Some(B), None)),
        (replace_b, USER, existing(12), Err(R::InUse(B))),
        (replace_b, USER, Without, Err(R::NotOffered)),
        // 後から付ける
        (later(C), USER, New, allowed(None, Some(USER))),
        (later(C), USER, existing(13), allowed(None, None)),
        (later(C), USER, Without, Err(R::NotOffered)),
        (later(B), USER, New, Err(R::AlreadyBound)),
        (later(ThreadId(4)), USER, New, Err(R::AlreadyBound)),
        (later(ThreadId(9)), USER, New, Err(R::NoSuchThread)),
    ];
    for (scene, by, choice, expected) in table {
        let got = bind_actor(scene, by, choice, &seats(), true);
        assert_eq!(got, expected, "{scene:?} {by:?} {choice:?}");
    }
    // もう続きがあるThreadは、二度続けられない
    let mut continued = seats();
    continued[1].continued_by = Some(C);
    for (scene, choice) in [(from_b, existing(12)), (replace_b, New)] {
        let got = bind_actor(scene, USER, choice, &continued, true);
        assert_eq!(got, Err(R::AlreadyContinued(C)));
    }
    // 片付けたThreadは、担当を登録する側になれない
    let mut gone = seats();
    gone[0].gone = true;
    let got = bind_actor(S::AgentStarts, BY_A, New, &gone, true);
    assert_eq!(got, Err(R::NoRegistrar));
    let off = |choice| bind_actor(S::UserCreates, USER, choice, &seats(), false);
    assert_eq!(off(New), Err(R::NotConnected));
    assert_eq!(off(Without), allowed(None, None));
    assert_eq!(default_choice(from_b, Some(ActorId(12))), existing(12));
    assert_eq!(default_choice(S::Fork, Some(ActorId(12))), New);
}

fn scene(kind: u8, thread: ThreadId) -> BindScene {
    match kind % 6 {
        0 => BindScene::UserCreates,
        1 => BindScene::AgentStarts,
        2 => BindScene::Fork,
        3 => BindScene::Continue { from: thread },
        4 => BindScene::Replace { from: thread },
        _ => BindScene::AttachLater { thread },
    }
}

// ── 権限 ──

use Permit::{Contact, Instruct, Merge, Start, Stop};
use Range::{DerivedWorktree, SameProject, SameWorkspace, Started, Starter};

/// 初めのProfileの「ディレクター、リード」。
fn lead() -> Permissions {
    [
        (Start, SameWorkspace),
        (Start, DerivedWorktree),
        (Instruct, Started),
        (Instruct, SameWorkspace),
        (Instruct, SameProject),
        (Stop, Started),
        (Contact, Starter),
        (Contact, Started),
        (Contact, SameWorkspace),
        (Contact, SameProject),
    ]
    .into_iter()
    .collect()
}

/// 「実装担当、確認担当」。
fn worker() -> Permissions {
    [(Contact, Starter)].into_iter().collect()
}

#[test]
fn acz_15_initial_profiles() {
    let table = [
        (Start, vec![SameWorkspace], true, false),
        (Start, vec![DerivedWorktree], true, false),
        (Start, vec![], false, false),
        (Instruct, vec![Started], true, false),
        (Instruct, vec![SameProject], true, false),
        (Instruct, vec![Starter], false, false),
        (Stop, vec![Started, SameWorkspace], true, false),
        (Stop, vec![SameWorkspace, SameProject], false, false),
        (Contact, vec![Starter], true, true),
        (Contact, vec![SameProject], true, false),
        (Contact, vec![], false, false),
        (
            Merge,
            vec![Started, SameWorkspace, SameProject],
            false,
            false,
        ),
    ];
    for (act, relations, by_lead, by_worker) in table {
        for (who, expected) in [(lead(), by_lead), (worker(), by_worker)] {
            let expected = if expected {
                Ok(())
            } else {
                Err(Denied::NotAllowed(act))
            };
            assert_eq!(
                who.check(act, &relations),
                expected,
                "{act:?} {relations:?}"
            );
        }
    }
    let confirm = false;
    assert_eq!(needed_to_send(MessageKind::Request { confirm }), Instruct);
    assert_eq!(needed_to_send(MessageKind::Question), Contact);
    assert_eq!(needed_to_send(MessageKind::Notice), Contact);
}

#[test]
fn acz_16_only_weaker_or_equal_profiles_are_started() {
    for place in [StartPlace::SameWorkspace, StartPlace::DerivedWorktree] {
        assert_eq!(lead().check_start(place, &lead()), Ok(()));
        assert_eq!(lead().check_start(place, &worker()), Ok(()));
        let denied = Err(Denied::NotAllowed(Start));
        assert_eq!(worker().check_start(place, &worker()), denied);
    }
    let stronger: Permissions = worker().iter().chain([(Merge, SameProject)]).collect();
    let exceeds = Err(Denied::Exceeds(Merge, SameProject));
    assert_eq!(
        lead().check_start(StartPlace::SameWorkspace, &stronger),
        exceeds
    );
    // 自分の作業場所の中だけに指示できるThreadは、別のworktreeの中へ指示できる相手を起動できない
    let local: Permissions = [
        (Start, SameWorkspace),
        (Start, DerivedWorktree),
        (Instruct, SameWorkspace),
    ]
    .into_iter()
    .collect();
    assert_eq!(local.check_start(StartPlace::SameWorkspace, &local), Ok(()));
    let exceeds = Err(Denied::Exceeds(Instruct, SameWorkspace));
    assert_eq!(
        local.check_start(StartPlace::DerivedWorktree, &local),
        exceeds
    );
}

/// 起動してよい場所は、頼まれた場所ごとに確かめる。片方の許しで、もう片方には起動できない
#[test]
fn acz_15_starting_is_allowed_only_for_the_place_asked() {
    let nothing: Permissions = std::iter::empty().collect();
    let denied = Err(Denied::NotAllowed(Start));
    for (range, allowed, other) in [
        (
            SameWorkspace,
            StartPlace::SameWorkspace,
            StartPlace::DerivedWorktree,
        ),
        (
            DerivedWorktree,
            StartPlace::DerivedWorktree,
            StartPlace::SameWorkspace,
        ),
    ] {
        let one: Permissions = [(Start, range)].into_iter().collect();
        assert_eq!(one.check_start(allowed, &nothing), Ok(()), "{range:?}");
        assert_eq!(one.check_start(other, &nothing), denied, "{range:?}");
    }
}

/// 権限が収まっていても、起動する側に渡していない環境変数か、使えない検索を、相手が使えるなら起動できない
#[test]
fn acz_16_a_started_role_gets_no_key_that_the_starter_lacks() {
    let of = |env: &[&str], search| Reach::new(lead(), env.iter().copied(), search);
    let start = |by: &Reach, who: &Reach| by.check_start(StartPlace::SameWorkspace, who);
    let me = of(&["MY_KEY", "OTHER"], false);
    for (who, can) in [
        (of(&[], false), Ok(())),
        (of(&["my_key"], false), Ok(())),
        (of(&["MY_KEY", "THIRD"], false), Err(Denied::Wider)),
        (of(&[], true), Err(Denied::Wider)),
    ] {
        assert_eq!(start(&me, &who), can, "{who:?}");
    }
    assert_eq!(start(&of(&[], true), &of(&[], true)), Ok(()));
    let weak = Reach::new(worker(), ["MY_KEY"], true);
    assert_eq!(start(&weak, &weak), Err(Denied::NotAllowed(Start)));
}

fn any_permissions() -> impl Strategy<Value = Permissions> {
    let acts = prop::sample::select(vec![Start, Instruct, Stop, Contact, Merge]);
    let ranges = vec![
        Starter,
        Started,
        SameWorkspace,
        DerivedWorktree,
        SameProject,
    ];
    let pair = (acts, prop::sample::select(ranges));
    // 起動できる組を多めにする
    let start = Just([(Start, SameWorkspace), (Start, DerivedWorktree)]);
    (
        prop::collection::vec(pair, 0..14),
        proptest::option::weighted(0.8, start),
    )
        .prop_map(|(pairs, start)| {
            pairs
                .into_iter()
                .chain(start.into_iter().flatten())
                .collect()
        })
}

/// 起動の木の1つ。`place` は作業場所、`project` はそのProject。
struct Node {
    by: Option<usize>,
    place: usize,
    permissions: Permissions,
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 2000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// ACZ-37。どの順で結び付けても、一人の担当は同時に一つのThreadだけで、付けた担当は替わらない。
    #[test]
    fn acz_37_one_thread_per_actor_in_any_order(
        steps in prop::collection::vec((any::<u8>(), any::<u8>(), any::<u8>(), any::<u8>()), 1..60),
    ) {
        let mut seats = vec![seat(A, Some(1), None)];
        let mut actors = 1;
        for (kind, target, by, pick) in steps {
            let thread = seats[usize::from(target) % seats.len()].thread;
            let agent = seats[usize::from(by / 2) % seats.len()].thread;
            let by = if by % 2 == 0 { USER } else { Chooser::Agent(agent) };
            let choice = match pick % 4 {
                0 => ActorChoice::New,
                1 => ActorChoice::Without,
                _ => existing(1 + u128::from(pick / 4) % actors),
            };
            let scene = scene(kind, thread);
            let Ok(bind) = bind_actor(scene, by, choice, &seats, true) else {
                continue;
            };
            let before = seats.clone();
            let new = ThreadId(1 + seats.len() as u128);
            for s in seats.iter_mut() {
                s.current &= Some(s.thread) != bind.detach;
                if Some(s.thread) == bind.continues {
                    prop_assert_eq!(s.continued_by, None, "続きが二つできた");
                    s.continued_by = Some(new);
                }
            }
            let actor = match choice {
                ActorChoice::New => {
                    prop_assert_eq!(bind.register, Some(by));
                    actors += 1;
                    Some(actors)
                }
                ActorChoice::Existing(a) => Some(a.0),
                ActorChoice::Without => None,
            };
            if let BindScene::AttachLater { thread } = scene {
                let s = seats.iter_mut().find(|s| s.thread == thread).unwrap();
                s.actor = actor.map(ActorId);
            } else {
                let starter = match by {
                    Chooser::Agent(who) => Some(who),
                    Chooser::User => None,
                };
                seats.push(seat(new, actor, starter));
            }
            for a in 1..=actors {
                let used = seats.iter().filter(|s| s.actor == Some(ActorId(a)) && s.current);
                prop_assert!(used.count() <= 1, "二つのThreadで使った");
            }
            for (old, new) in before.iter().zip(&seats) {
                prop_assert!(old.actor.is_none() || old.actor == new.actor, "担当が替わった");
            }
        }
    }

    /// ACZ-16。起動を何段重ねても、最初の起動元の権限を超えない。範囲の名前だけでなく、
    /// 実際に届く相手でも確かめる。
    #[test]
    fn acz_16_no_chain_exceeds_the_first_starter(
        root in any_permissions(),
        starts in prop::collection::vec((any::<usize>(), any::<bool>(), any_permissions()), 1..12),
    ) {
        // 0番は起動の木とは関係なく、同じProjectの、初めの作業場所にいる
        let stranger = Permissions::default();
        let mut nodes = vec![
            Node { by: None, place: 0, permissions: stranger },
            Node { by: None, place: 0, permissions: root.clone() },
        ];
        let mut places = 1;
        for (pick, derived, wanted) in starts {
            let by = 1 + pick % (nodes.len() - 1);
            let starter = &nodes[by];
            let range = if derived { StartPlace::DerivedWorktree } else { StartPlace::SameWorkspace };
            // 断られたら、起動する側と同じ権限から、収まるものだけにする
            let fits: Permissions = wanted
                .iter()
                .filter(|(act, r)| starter.permissions.has(*act, *r))
                .collect();
            for permissions in [wanted, fits] {
                if starter.permissions.check_start(range, &permissions).is_ok() {
                    let place = if derived { places } else { starter.place };
                    places += usize::from(derived);
                    nodes.push(Node { by: Some(by), place, permissions });
                    break;
                }
            }
        }
        // 新しくできた作業場所にも、関係のないThreadがいるとする
        for place in 1..places {
            let permissions = Permissions::default();
            nodes.push(Node { by: None, place, permissions });
        }
        let first = &nodes[1];
        for node in nodes[2..].iter().filter(|n| n.by.is_some()) {
            for (act, range) in node.permissions.iter() {
                prop_assert!(first.permissions.has(act, range), "{:?} {:?}", act, range);
            }
            for target in nodes.iter().filter(|n| n.by.is_none()) {
                for act in [Instruct, Stop, Contact, Merge] {
                    // すべての作業場所は、同じProjectの中にある
                    let relations = |from: &Node| {
                        let mut all = vec![SameProject];
                        all.extend((from.place == target.place).then_some(SameWorkspace));
                        all
                    };
                    if node.permissions.check(act, &relations(node)).is_ok() {
                        let reach = first.permissions.check(act, &relations(first));
                        prop_assert_eq!(reach, Ok(()), "起動元が届かない相手に届いた");
                    }
                }
            }
        }
    }
}

// ── 代理の記録の発端 ──

fn input(source: Source) -> Input {
    Input::new(InputId(1), source)
}

fn body(inputs: &[Source], steers: &[(Source, SteerFate)]) -> Body {
    let steers = steers.iter().map(|(source, fate)| Steer {
        input: input(*source),
        token: Token(2),
        fate: *fate,
    });
    Body {
        inputs: inputs.iter().map(|s| input(*s)).collect(),
        steers: steers.collect(),
    }
}

fn origin(state: TurnState) -> Result<(), OriginRefusal> {
    let no = TurnNo(1);
    let (sending, undone) = (None, false);
    let turn = Turn {
        no,
        state,
        sending,
        undone,
    };
    proxy_origin(Some(&turn))
}

#[test]
fn acz_45_only_turns_with_user_words_are_origins() {
    let told = Source::Thread(B, Mail::Reply(MessageId(1)));
    let completed = |inputs: &[Source]| origin(TurnState::Completed(body(inputs, &[])));
    let none = Err(OriginRefusal::NoUserWords);
    assert_eq!(completed(&[Source::Wmh, Source::User]), Ok(()));
    for source in [told, Source::Wmh, Source::Kbp, Source::Acz(Own::Resume)] {
        assert_eq!(completed(&[source]), none, "{source:?}");
    }
    assert_eq!(completed(&[]), none, "自分から始まった応答");
    let why = Why::Failed;
    let body_of_user = body(&[Source::User], &[]);
    let body = body_of_user.clone();
    assert_eq!(origin(TurnState::Interrupted { body, why }), Ok(()));
    let mut turn = Turn {
        no: TurnNo(1),
        state: TurnState::Completed(body_of_user),
        sending: None,
        undone: false,
    };
    turn.undone = true;
    assert_eq!(proxy_origin(Some(&turn)), Err(OriginRefusal::Undone));
    assert_eq!(proxy_origin(None), Err(OriginRefusal::NoSuchTurn));
}

#[test]
fn acz_45_unsent_unknown_and_unread_words_do_not_count() {
    let inputs = Inputs::one(input(Source::User));
    let prep = None;
    let returned = false;
    let waiting = TurnState::Waiting {
        inputs: inputs.clone(),
        prep,
        returned,
    };
    let unknown = TurnState::Unknown {
        inputs: inputs.clone(),
    };
    for state in [waiting, unknown, TurnState::Withdrawn] {
        assert_eq!(origin(state), Err(OriginRefusal::NotDelivered));
    }
    // 今のTurn。受領の知らせより先に、道具が呼ばれることがある
    let tokens = Tokens::one(Token(1));
    let sent = Sent::Unreceived {
        inputs,
        tokens,
        returned,
        carried: false,
    };
    assert_eq!(origin(TurnState::Sent(sent)), Ok(()));
    let none = Err(OriginRefusal::NoUserWords);
    let fates = [
        (SteerFate::Read, Ok(())),
        (SteerFate::Unknown, none),
        (SteerFate::Resent, none),
    ];
    for (fate, expected) in fates {
        let body = body(&[Source::Wmh], &[(Source::User, fate)]);
        assert_eq!(origin(TurnState::Completed(body)), expected, "{fate:?}");
    }
}
