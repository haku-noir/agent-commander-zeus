//! 送ってよいかの値の試験（ACZ-22、23、24）。
//!
//! `contracts/kbp-io/visibility-cases.json` は、3製品が同じ答えになることを確かめる共通の試験データ。
//! そのうち `parse`（文字列の読み取り）は、読み取る側の `acz-store` で確かめる。

use std::collections::{BTreeMap, BTreeSet};

use acz_rules::*;
use proptest::prelude::*;
use serde_json::Value;

// ── 共通の試験データ ──

fn access(v: &Value) -> Access {
    match v.as_str() {
        Some("allow") => Access::Allow,
        Some("deny") => Access::Deny,
        other => panic!("{other:?}"),
    }
}

fn value(v: &Value) -> Visibility {
    let except = v["except"].as_object().into_iter().flatten();
    let except = except.map(|(name, v)| (Provider::from(&**name), access(v)));
    Visibility::new(access(&v["all"]), except)
}

fn list(v: &Value) -> &[Value] {
    v.as_array().expect("一覧")
}

fn cases() -> Value {
    serde_json::from_str(include_str!(
        "../../../contracts/kbp-io/visibility-cases.json"
    ))
    .unwrap()
}

#[test]
fn acz_22_shared_cases_combine_readable_and_tighten() {
    let cases = cases();
    for case in list(&cases["combine"]) {
        let values: Vec<_> = list(&case["in"]).iter().map(value).collect();
        assert_eq!(combine(&values), value(&case["out"]), "{case}");
    }
    for case in list(&cases["readable"]) {
        let reader = match case["for"].as_str().unwrap() {
            "human" => Reader::Human,
            "index" => Reader::Index,
            "ai" => Reader::AnyAi,
            name => Reader::Ai(name.strip_prefix("ai:").unwrap().into()),
        };
        let readable = value(&case["value"]).readable(&reader);
        assert_eq!(Some(readable), case["out"].as_bool(), "{case}");
    }
    for case in list(&cases["tighten"]) {
        let [now, before, after] = ["value", "before", "after"].map(|k| value(&case[k]));
        assert_eq!(now.tighten(&before, &after), value(&case["out"]), "{case}");
    }
    let count = |key: &str| list(&cases[key]).len();
    let counts = [
        "combine",
        "readable",
        "tighten",
        "propagate",
        "session",
        "resync",
    ]
    .map(count);
    assert!(counts.iter().all(|n| *n > 0), "{counts:?}");
}

#[test]
fn shared_cases_propagate() {
    for case in list(&cases()["propagate"]) {
        let table = |v: &Value| -> BTreeMap<String, Visibility> {
            let table = v.as_object().unwrap().iter();
            table.map(|(k, v)| (k.clone(), value(v))).collect()
        };
        let basis = case["from"].as_object().unwrap();
        let mut values = table(&case["start"]);
        for (step, after) in list(&case["steps"]).iter().zip(list(&case["after"])) {
            let (root, new) = (step["of"].as_str().unwrap(), value(&step["value"]));
            let old = values.insert(root.into(), new.clone()).unwrap();
            if step["op"] == "source" {
                // 直接か間接に元にしたすべてに、元の変化を当てる
                let mut reached: BTreeSet<&str> = BTreeSet::from([root]);
                while let Some((name, _)) = basis.iter().find(|(name, from)| {
                    let mut from = list(from).iter();
                    !reached.contains(name.as_str())
                        && from.any(|f| reached.contains(f.as_str().unwrap()))
                }) {
                    reached.insert(name);
                    let next = values[name].tighten(&old, &new);
                    values.insert(name.clone(), next);
                }
            }
            assert_eq!(values, table(after), "{}: {step}", case["name"]);
        }
    }
}

#[test]
fn shared_cases_session_and_resync() {
    let cases = cases();
    for case in list(&cases["session"]) {
        let lines = list(&case["lines"]).iter().map(|line| value(&line["ai"]));
        let from = list(&case["from"]).iter().map(value);
        let values: Vec<_> = lines.chain(from).chain([value(&case["own"])]).collect();
        assert_eq!(combine(&values), value(&case["out"]), "{}", case["name"]);
    }
    for case in list(&cases["resync"]) {
        let known = value(&case["known"]);
        let now = value(&case["now"]);
        let kept = Kept::new(Some(known.clone()), Some(known.clone()));
        let kept = kept.reread(Reread::Value(now.clone())).kept;
        assert_eq!(kept.usable(), value(&case["keep"]), "{}", case["name"]);
        assert_eq!(kept.source(), Some(&now));
        let derived = value(&case["derived_before"]).tighten(&known, &now);
        assert_eq!(derived, value(&case["derived_after"]), "{}", case["name"]);
    }
}

// ── 値を作る ──

const NAMES: [&str; 4] = ["claude", "codex", "agy", "newcomer"];

fn p(name: &str) -> Provider {
    name.into()
}

fn no(name: &str) -> Visibility {
    Visibility::new(Access::Allow, [(p(name), Access::Deny)])
}

fn any_access() -> impl Strategy<Value = Access> {
    prop_oneof![Just(Access::Allow), Just(Access::Deny)]
}

/// `newcomer` は、値に名前が出てこない、後から増えたプロバイダ。
fn any_value() -> impl Strategy<Value = Visibility> {
    let one = || proptest::option::of(any_access());
    (any_access(), [one(), one(), one()]).prop_map(|(all, table)| {
        let except = NAMES.iter().zip(table);
        Visibility::new(all, except.filter_map(|(n, v)| Some((p(n), v?))))
    })
}

fn mostly_open() -> impl Strategy<Value = Visibility> {
    prop_oneof![4 => Just(Visibility::open()), 1 => any_value()]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 1500,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// ACZ-22。合成した値は、どのプロバイダについても、元のどれよりも緩くならず、余計に厳しくもならない。
    #[test]
    fn acz_22_combined_is_exactly_the_strictest(values in prop::collection::vec(any_value(), 0..6)) {
        let sum = combine(&values);
        for name in NAMES {
            let all = values.iter().all(|v| v.allows(&p(name)));
            prop_assert_eq!(sum.allows(&p(name)), all, "{}", name);
        }
        let mut back = values.clone();
        back.reverse();
        prop_assert_eq!(&combine(&back), &sum, "順番で変わった");
        prop_assert_eq!(&sum.and(&sum), &sum);
    }

    /// 値が違えば、どこかのプロバイダで答えが違う。同じ意味の値は `==` になる。
    #[test]
    fn same_meaning_is_equal(a in any_value(), b in any_value()) {
        let same = NAMES.iter().all(|n| a.get(&p(n)) == b.get(&p(n)));
        prop_assert_eq!(a == b, same);
    }

    /// 元をどう読み直しても、一度送れなくなったものは、利用者が決めるまで送れない（ACZ-24）。
    /// 相手の側で変わっていないプロバイダは動かさないので、利用者が緩めた分は残る。
    #[test]
    fn acz_24_rereading_only_tightens(
        first in any_value(),
        steps in prop::collection::vec((0..4u8, any_value()), 1..12),
    ) {
        let mut kept = Kept::default();
        prop_assert_eq!(kept.usable(), Visibility::closed(), "ACZ-23 確かめたことのない値で送った");
        kept = kept.reread(Reread::Value(first)).kept;
        for (kind, value) in steps {
            let before = kept.clone();
            match kind {
                0 => {
                    kept = kept.decided_by_user(value.clone());
                    prop_assert_eq!(kept.usable(), value);
                    continue;
                }
                1 => {
                    let same = kept.reread(Reread::Unavailable);
                    prop_assert_eq!(&same.kept, &kept, "届かないだけで変わった");
                    continue;
                }
                _ => {}
            }
            let after = kept.reread(Reread::Value(value.clone()));
            let source = before.source().unwrap();
            let mut waiting_for_user = false;
            for name in NAMES {
                let name = p(name);
                let denied = source.allows(&name) && !value.allows(&name);
                let was = before.usable().allows(&name);
                prop_assert_eq!(after.kept.usable().allows(&name), was && !denied);
                waiting_for_user |= !was && value.allows(&name) && !source.allows(&name);
            }
            prop_assert!(!waiting_for_user || after.loosened, "緩んだことを示していない");
            prop_assert_eq!(after.tightened, after.kept.usable() != before.usable());
            kept = after.kept;
        }
    }
}

#[test]
fn acz_24_partner_restored_from_backup_does_not_open_a_denied_value() {
    let kept = Kept::default().reread(Reread::Value(no("codex"))).kept;
    // 相手が控えから戻り、厳しくした値が失われた
    let back = kept.reread(Reread::Value(Visibility::open()));
    assert_eq!(back.kept.usable(), no("codex"));
    assert!(back.loosened && !back.tightened);
    // 相手がもう一度厳しくしても、ほかのプロバイダが変わっても、保ったまま
    let again = back.kept.reread(Reread::Value(no("agy")));
    assert!(again.tightened);
    assert!(!again.kept.usable().allows(&p("codex")));
    assert!(!again.kept.usable().allows(&p("agy")));
    // 値を読めないまま厳しくしたものは、後で読めても、両方の制限を残す
    let unread = Kept::new(None, Some(no("codex")));
    let read = unread.reread(Reread::Value(no("agy"))).kept.usable();
    assert_eq!(read, no("codex").and(&no("agy")));
}

/// 保存された形がおかしくても、送れない方に倒れる。
#[test]
fn acz_23_doubtful_values_are_closed() {
    use Access::{Allow, Deny};
    for table in [[Allow, Deny], [Deny, Allow]] {
        for all in [Allow, Deny] {
            let v = Visibility::new(all, table.map(|value| (p("codex"), value)));
            assert!(!v.allows(&p("codex")));
        }
    }
    // 使う値だけがない
    let kept = Kept::new(Some(Visibility::closed()), None);
    assert_eq!(kept.usable(), Visibility::closed());
    let read = kept.reread(Reread::Value(Visibility::open()));
    assert_eq!(read.kept.usable(), Visibility::closed());
    assert!(read.loosened);
}

// ── 値の計算と、切替の確認 ──

const A: ThreadId = ThreadId(1);
const B: ThreadId = ThreadId(2);

fn source(v: Visibility) -> Item {
    Item::Source(Kept::new(Some(v.clone()), Some(v)))
}

fn wrote(thread: ThreadId, turn: u64, reads: usize) -> Written {
    let turn = TurnNo(turn);
    Written {
        thread,
        turn,
        reads,
    }
}

fn from(at: Written) -> Item {
    let last = None;
    Item::Written { from: at, last }
}

/// 応答した順は番号と同じで、先のTurnがすべて会話に入っている。
fn turn(n: u64, items: Vec<Item>) -> TurnFlow {
    let context = None;
    TurnFlow {
        no: TurnNo(n),
        sending: Sending { order: n, context },
        items,
        names: Vec::new(),
        undone: false,
    }
}

fn set(turns: &[u64]) -> TurnSet {
    turns.iter().map(|n| TurnNo(*n)).collect()
}

fn range(first: u64, last: u64) -> TurnSet {
    TurnSet::from_ranges([(TurnNo(first), TurnNo(last))])
}

fn thread(id: ThreadId, turns: Vec<TurnFlow>) -> ThreadFlow {
    let value = Visibility::open();
    ThreadFlow { id, value, turns }
}

fn plain(range: std::ops::RangeInclusive<u64>) -> Vec<TurnFlow> {
    range
        .map(|n| turn(n, vec![source(Visibility::open())]))
        .collect()
}

fn values(threads: &[ThreadFlow]) -> Values {
    compute(threads, &[]).unwrap()
}

/// Turn 12で、Codexに送れないものを渡した会話。Turn 15まである。
fn restricted() -> ThreadFlow {
    let mut turns = plain(1..=15);
    turns[11].items.push(source(no("codex")));
    thread(A, turns)
}

fn clear(thread: ThreadId, turns: TurnSet) -> Clearance {
    let provider = p("codex");
    Clearance {
        thread,
        provider,
        turns,
        seen: None,
    }
}

fn check(threads: &[ThreadFlow], cleared: &[Clearance], left_out: &TurnSet) -> SwitchCheck {
    let values = compute(threads, cleared).unwrap();
    values.check_switch(A, &p("codex"), left_out).unwrap()
}

fn blocked(threads: &[ThreadFlow], cleared: &[Clearance]) -> Vec<u64> {
    let check = check(threads, cleared, &TurnSet::default());
    check.blocked().iter().map(|n| n.0).collect()
}

#[test]
fn acz_24_switch_stops_from_the_first_restricted_turn() {
    let c = check(&[restricted()], &[], &TurnSet::default());
    assert_eq!(c.first_blocked(), Some(TurnNo(12)));
    assert_eq!(c.sendable_until(), Some(TurnNo(11)));
    assert_eq!(c.leave_out(), &range(12, 15));
    assert_eq!(blocked(&[restricted()], &[]), [12, 13, 14, 15]);
    assert_eq!(c.answer(SwitchBy::User), SwitchAnswer::Ask);
    assert_eq!(c.answer(SwitchBy::UsageLimit), SwitchAnswer::Stay);
    let values = values(&[restricted()]);
    let none = TurnSet::default();
    let free = values.check_switch(A, &p("agy"), &none).unwrap();
    assert_eq!(free.answer(SwitchBy::UsageLimit), SwitchAnswer::Go);
    assert_eq!((free.first_blocked(), free.sendable_until()), (None, None));
    assert!(free.leave_out().is_empty());
    // 記録のないThreadは、確かめられない
    assert_eq!(values.check_switch(B, &p("agy"), &none), None);
    // Threadの値が送れない設定なら、Turnがなくても替えられない
    let mut empty = thread(A, vec![]);
    empty.value = no("codex");
    let c = check(&[empty], &[], &none);
    assert!(c.thread_denied());
    assert_eq!(c.answer(SwitchBy::User), SwitchAnswer::Ask);
}

/// 番号は1、2、3だが、応答した順は1、3、2。Turn 3で送れないものを読んだ。
#[test]
fn acz_24_values_follow_the_answering_order_not_the_numbers() {
    let mut turns = plain(1..=3);
    turns[2].items.push(source(no("codex")));
    turns[2].sending.order = 2;
    turns[1].sending.order = 3;
    let a = thread(A, turns.clone());
    let b = thread(B, vec![turn(1, vec![from(wrote(A, 2, 0))])]);
    let v = values(&[a.clone(), b]);
    assert_eq!(v.turn(A, TurnNo(2)), Some(no("codex")));
    assert_eq!(v.turn(B, TurnNo(1)), Some(no("codex")), "依頼にも伝わる");
    assert_eq!(v.can_give(wrote(A, 2, 0), B, &p("codex")), CanGive::No);
    let c = check(&[a], &[], &TurnSet::default());
    assert_eq!(c.blocked(), [TurnNo(3), TurnNo(2)]);
    assert_eq!(c.sendable_until(), Some(TurnNo(1)));
    // Turn 2の会話にTurn 3が入っていないと分かっていれば、伝わらない
    turns[1].sending.context = Some(set(&[1]));
    let v = values(&[thread(A, turns)]);
    assert_eq!(v.turn(A, TurnNo(2)), Some(Visibility::open()));
}

#[test]
fn acz_24_rewinding_does_not_change_what_was_already_written() {
    // Turn 1を取り消してからTurn 2を送り、その後でTurn 2も取り消した
    let mut one = turn(1, vec![source(no("codex"))]);
    one.undone = true;
    let mut two = turn(2, vec![]);
    two.sending.context = Some(set(&[]));
    for undone in [false, true] {
        two.undone = undone;
        let v = values(&[thread(A, vec![one.clone(), two.clone()])]);
        assert_eq!(v.can_give(wrote(A, 2, 0), B, &p("codex")), CanGive::Yes);
    }
    // 取り消す前に送っていれば、取り消した後も、中身は残っている
    two.sending.context = None;
    let v = values(&[thread(A, vec![one, two])]);
    assert_eq!(v.can_give(wrote(A, 2, 0), B, &p("codex")), CanGive::No);
}

#[test]
fn acz_24_note_written_before_reading_the_restricted_item_can_be_given() {
    use CanGive::{No, Unverified, Yes};
    let give = |turn, reads, receiver, cleared: &[Clearance]| {
        let values = compute(&[restricted()], cleared).unwrap();
        values.can_give(wrote(A, turn, reads), receiver, &p("codex"))
    };
    let seen = [clear(A, range(12, 15))];
    // 受け取る側で、同じ番号の範囲を許した
    let other = [clear(B, range(12, 15))];
    let table = [
        // 読む前に書いた現在地
        (12, 1, A, &[][..], Yes),
        (12, 2, A, &[], No),
        // 前のTurnから引き継ぐ
        (13, 0, A, &[], No),
        // 許しは、その会話の中だけに効く
        (13, 0, A, &seen, Yes),
        (13, 0, B, &seen, No),
        (13, 0, B, &other, No),
        (12, 1, B, &[], Yes),
        // 記録より多く読んだことになっているものは、確かめられない
        (12, 3, A, &seen, Unverified),
        (1, 9, B, &[], Unverified),
        (99, 0, A, &[], Unverified),
    ];
    for (turn, reads, receiver, cleared, expected) in table {
        let got = give(turn, reads, receiver, cleared);
        assert_eq!(got, expected, "{turn} {reads} {receiver:?} {cleared:?}");
    }
}

/// 記録が足りない所と、その内容が届いた先は「確かめられない」。許しがあっても渡さない。
#[test]
fn acz_24_unverified_content_is_never_cleared_anywhere() {
    // Aは一つしか読んでいないのに、二つ読んで書いたことになっている依頼が、BからCへ、さらに流れる
    let c = ThreadId(3);
    let overrun = from(wrote(A, 1, 2));
    let flows = [
        thread(A, vec![turn(1, vec![source(Visibility::open())])]),
        thread(B, vec![turn(1, vec![overrun]), turn(2, vec![])]),
        thread(c, vec![turn(1, vec![from(wrote(B, 2, 0))])]),
    ];
    let cleared = [clear(B, range(1, 2)), clear(c, set(&[1]))];
    let v = compute(&flows, &cleared).unwrap();
    let none = TurnSet::default();
    for (id, turns) in [(B, vec![TurnNo(1), TurnNo(2)]), (c, vec![TurnNo(1)])] {
        let check = v.check_switch(id, &p("codex"), &none).unwrap();
        assert_eq!(
            (check.blocked(), check.unverified()),
            (&turns[..], &turns[..])
        );
        let last = wrote(id, turns.len() as u64, 0);
        let give = v.can_give(last, id, &p("codex"));
        // Cの依頼は、届いた内容を読む前なら渡せる
        assert_eq!(give == CanGive::Unverified, id == B);
    }
    // 抜いたTurnの、その前の記録がなくても同じ
    let mut two = turn(2, vec![]);
    two.sending.context = Some(set(&[1]));
    let mut three = turn(3, vec![]);
    three.sending.context = Some(set(&[2]));
    let flows = [thread(A, vec![two, three])];
    let c = check(&flows, &[clear(A, set(&[3]))], &set(&[2]));
    assert_eq!(c.unverified(), [TurnNo(3)]);
    // 値を覚えていないだけのものは「送れない」で、利用者が見て許せる
    for item in [
        Item::Source(Kept::default()),
        from(wrote(ThreadId(9), 1, 1)),
    ] {
        let flows = [thread(A, vec![turn(1, vec![item])])];
        let c = check(&flows, &[], &none);
        assert_eq!((c.blocked().len(), c.unverified().len()), (1, 0));
        assert!(blocked(&flows, &[clear(A, set(&[1]))]).is_empty());
    }
}

#[test]
fn acz_24_fork_copies_the_restrictions_but_not_the_clearance() {
    let mut old = restricted();
    old.value = no("agy");
    old.turns[14].undone = true;
    old.turns.extend(plain(16..=16));
    old.turns[15].sending.context = Some(range(1, 11));
    let new = old.fork(B);
    let mut numbers: Vec<_> = (1..=14).collect();
    numbers.push(16);
    assert_eq!(
        new.turns.iter().map(|t| t.no.0).collect::<Vec<_>>(),
        numbers
    );
    let v = compute(&[old, new], &[clear(A, range(12, 14))]).unwrap();
    let none = TurnSet::default();
    let blocked = |id| {
        let check = v.check_switch(id, &p("codex"), &none).unwrap();
        check.blocked().iter().map(|n| n.0).collect::<Vec<_>>()
    };
    assert!(blocked(A).is_empty());
    assert_eq!(blocked(B), [12, 13, 14]);
    // 会話に入っていたTurnの記録と、Threadの値も写っている
    assert_eq!(v.turn(B, TurnNo(16)), Some(no("agy")));
    assert!(v.check_switch(B, &p("agy"), &none).unwrap().thread_denied());
    // 記録がなく、取り消したTurnが入っていたかもしれなければ、確かめられない
    let mut old = thread(A, plain(1..=2));
    old.turns[0].undone = true;
    let v = compute(&[old.fork(B)], &[]).unwrap();
    let check = v.check_switch(B, &p("codex"), &none).unwrap();
    assert_eq!(check.unverified(), [TurnNo(2)]);
}

#[test]
fn acz_24_clearance_opens_only_what_was_seen() {
    let mut flow = restricted();
    flow.turns.extend(plain(16..=17));
    let flows = [flow.clone()];
    assert!(blocked(&flows, &[clear(A, range(12, 15))]).is_empty());
    assert_eq!(blocked(&flows, &[clear(A, range(13, 15))]), [12, 16, 17]);
    let mut other = clear(A, range(12, 15));
    other.provider = p("agy");
    assert_eq!(blocked(&flows, &[other]).len(), 6);
    // 許した後に読んだものは、見ていない
    flow.turns[16].items.push(source(no("codex")));
    assert_eq!(blocked(&[flow], &[clear(A, range(12, 15))]), [17]);
}

/// 計算し直して、効かなくなった許しの数を返す。
fn expired(before: &[ThreadFlow], after: &[ThreadFlow], cleared: Clearance) -> usize {
    let mut old = values(before);
    old.allow(cleared.clone());
    let now = old.recompute(after).unwrap();
    assert_eq!(now.expired.len() + now.values.cleared().len(), 1);
    let kept = now.values.cleared().iter().chain(&now.expired);
    assert!(kept.map(|c| &c.turns).eq([&cleared.turns]));
    now.expired.len()
}

#[test]
fn acz_24_clearance_expires_when_something_in_it_is_newly_denied() {
    let before = [restricted()];
    let mut flow = restricted();
    flow.turns[13].items[0] = source(no("codex"));
    assert_eq!(expired(&before, &before, clear(A, range(12, 15))), 0);
    assert_eq!(
        expired(&before, &[flow.clone()], clear(A, range(12, 15))),
        1
    );
    // 範囲の前のTurnにしか関わらなければ、終わらない
    assert_eq!(expired(&before, &[flow], clear(A, range(12, 12))), 0);
    // Threadの値を利用者が厳しくしたら、どの許しも効かない
    let mut flow = restricted();
    flow.value = no("codex");
    assert_eq!(expired(&before, &[flow], clear(A, range(1, 2))), 1);
}

#[test]
fn acz_24_clearance_expires_behind_a_value_that_was_already_denied() {
    // Aが、前から送れないものと一緒に読んだ資料が、新しく送れなくなった。Bは、Aの依頼を許している
    let flows = |second: Visibility| {
        let items = vec![source(no("codex")), source(second)];
        let b = turn(1, vec![from(wrote(A, 1, 2))]);
        [thread(A, vec![turn(1, items)]), thread(B, vec![b])]
    };
    let before = flows(Visibility::open());
    let seen = clear(B, set(&[1]));
    assert_eq!(expired(&before, &flows(no("codex")), seen.clone()), 1);
    assert_eq!(expired(&before, &flows(no("agy")), seen.clone()), 0);
    // 依頼を書いた後に読んだものなら、届かない
    let early = |second| {
        let mut flows = flows(second);
        flows[1].turns[0].items = vec![from(wrote(A, 1, 1))];
        flows
    };
    assert_eq!(
        expired(&early(Visibility::open()), &early(no("codex")), seen),
        0
    );
}

/// 許したときの「送れないわけ」を持たせた許し。
fn allowed(threads: &[ThreadFlow], mut cleared: Clearance) -> Clearance {
    let now = values(threads);
    let seen = now.reasons(cleared.thread, &cleared.turns, &cleared.provider);
    cleared.seen = Some(seen);
    cleared
}

#[test]
fn acz_24_a_clearance_holds_only_while_the_denials_were_seen() {
    let name = |row| Name {
        kind: 1,
        row,
        part: 0,
    };
    let mut flow = restricted();
    flow.turns[11].names = vec![name(1), name(2)];
    let seen = allowed(&[flow.clone()], clear(A, range(12, 15)));
    let held = |flow: &ThreadFlow| {
        let v = compute(std::slice::from_ref(flow), std::slice::from_ref(&seen)).unwrap();
        !v.cleared().is_empty()
    };
    assert!(held(&flow));
    // 先に読んだものが増えて、何番目かがずれても、名前が同じなら同じもの
    let mut shifted = flow.clone();
    shifted.turns[11]
        .items
        .insert(0, source(Visibility::open()));
    shifted.turns[11].names.insert(0, name(3));
    assert!(held(&shifted));
    // 前から送れないTurnでも、別の送れないものが増えたら、効かない
    let mut more = flow.clone();
    more.turns[11].items.push(source(no("codex")));
    more.turns[11].names.push(name(4));
    assert!(!held(&more));
    // 会話の値で止まっている間は効かない。緩め直して、見たときのわけに戻れば、また効く
    let mut denied = flow.clone();
    denied.value = no("codex");
    assert!(!held(&denied));
    denied.value = Visibility::open();
    assert!(held(&denied));
}

#[test]
fn acz_24_values_reach_other_threads_and_back() {
    // AのTurn 1で読んだものが、依頼としてBへ、返信としてAのTurn 3へ渡る
    let flows = |v: Visibility| {
        let a = thread(
            A,
            vec![
                turn(1, vec![source(v)]),
                turn(2, vec![]),
                turn(3, vec![from(wrote(B, 1, 1))]),
            ],
        );
        let b = thread(
            B,
            vec![turn(1, vec![from(wrote(A, 1, 1))]), turn(2, vec![])],
        );
        [a, b]
    };
    let before = values(&flows(Visibility::open()));
    let after = before.recompute(&flows(no("codex"))).unwrap();
    assert_eq!(after.values.turn(B, TurnNo(2)), Some(no("codex")));
    assert_eq!(after.changed, [(A, TurnNo(1)), (B, TurnNo(1))]);
    let same = after.values.recompute(&flows(no("codex"))).unwrap();
    assert_eq!(same.changed, []);
    // 読む前に送った依頼には、伝わらない
    let mut flows = flows(no("codex"));
    flows[1].turns[0].items = vec![from(wrote(A, 1, 0))];
    assert_eq!(values(&flows).turn(B, TurnNo(2)), Some(Visibility::open()));
}

#[test]
fn acz_23_unknown_sources_are_closed_unless_a_value_was_kept() {
    let gone = wrote(ThreadId(9), 1, 0);
    let last = Some(no("agy"));
    let table = [
        (Item::Source(Kept::default()), Visibility::closed()),
        (from(gone), Visibility::closed()),
        (Item::Written { from: gone, last }, no("agy")),
    ];
    for (item, expected) in table {
        let v = values(&[thread(A, vec![turn(1, vec![item]), turn(2, vec![])])]);
        assert_eq!(v.turn(A, TurnNo(2)), Some(expected));
    }
    // 会話に入っていたTurnの記録がない。許しがあっても渡さない
    let mut two = turn(2, vec![]);
    two.sending.context = Some(set(&[1]));
    let flows = [thread(A, vec![two])];
    assert_eq!(
        values(&flows).turn(A, TurnNo(2)),
        Some(Visibility::closed())
    );
    assert_eq!(blocked(&flows, &[clear(A, set(&[2]))]), [2]);
}

#[test]
fn acz_24_left_out_turns_do_not_reach_the_new_conversation() {
    // Turn 11までで、Codexに替えた（16）。Claudeに戻り（17）、もう一度Codexで続けた（18）
    let mut flow = restricted();
    flow.turns.extend(plain(16..=18));
    flow.turns[15].sending.context = Some(range(1, 11));
    flow.turns[17].sending.context = Some(range(1, 11).and(&set(&[16])));
    let v = values(&[flow.clone()]);
    let open = Some(Visibility::open());
    assert_eq!(v.turn(A, TurnNo(16)), open);
    assert_eq!(
        v.turn(A, TurnNo(17)),
        Some(no("codex")),
        "Claudeの会話には残っている"
    );
    assert_eq!(v.turn(A, TurnNo(18)), open);
    assert_eq!(blocked(&[flow.clone()], &[]), [12, 13, 14, 15, 17]);
    // 抜いてあるTurnを渡せば、Codexのままで続けられる
    let left_out = range(12, 15).and(&set(&[17]));
    let c = check(&[flow.clone()], &[], &left_out);
    assert_eq!(c.answer(SwitchBy::User), SwitchAnswer::Go);
    assert_eq!(c.leave_out(), &left_out);
    // 取り消したTurnは、もともと渡さない
    flow.turns[11..15].iter_mut().for_each(|t| t.undone = true);
    assert_eq!(blocked(&[flow], &[]), [17]);
}

#[test]
fn broken_flows_are_refused() {
    let two = |f: &dyn Fn(&mut Vec<TurnFlow>)| {
        let mut turns = plain(1..=2);
        f(&mut turns);
        compute(&[thread(A, turns)], &[]).err()
    };
    let no = TurnNo(2);
    assert_eq!(two(&|_| ()), None);
    let twice = two(&|t| t[1].no = TurnNo(1));
    assert_eq!(twice, Some(BrokenFlow::DuplicateTurn(A, TurnNo(1))));
    assert_eq!(
        two(&|t| t[1].sending.order = 1),
        Some(BrokenFlow::SameOrder(A, no))
    );
    for later in [1, 2] {
        let context = Some(set(&[later]));
        let broken = two(&|t| {
            t[0].sending.order = 5;
            t[1].sending.context = context.clone();
        });
        assert_eq!(broken, Some(BrokenFlow::ContextFromLater(A, no)));
    }
    let threads = [thread(A, plain(1..=1)), thread(A, vec![])];
    let twice = compute(&threads, &[]).err();
    assert_eq!(twice, Some(BrokenFlow::DuplicateThread(A)));
}

#[test]
fn turn_sets_are_exact() {
    let all: Vec<TurnSet> = (0..64u64)
        .map(|bits| {
            (1..=6)
                .filter(|n| bits >> (n - 1) & 1 == 1)
                .map(TurnNo)
                .collect()
        })
        .collect();
    for (a, x) in all.iter().enumerate() {
        assert_eq!(*x, TurnSet::from_ranges(x.ranges().iter().copied()));
        assert_eq!(x.iter().count() as u32, (a as u64).count_ones());
        for (b, y) in all.iter().enumerate() {
            assert_eq!(x.and(y), all[a | b]);
            assert_eq!(x.minus(y), all[a & !b]);
        }
        assert!((1..=6).all(|n| x.contains(TurnNo(n)) == (a >> (n - 1) & 1 == 1)));
    }
    assert_eq!(range(1, 1_000_000).ranges().len(), 1);
    let last = set(&[u64::MAX]);
    assert!(last.minus(&last).is_empty());
    assert_eq!(last.minus(&set(&[1])), last);
}

// ── つながりを自動で作る ──

/// Threadごとの、Turnの中身。応答した順は番号と違うことがあり、会話に入っていたTurnの記録は
/// ないことがある。`Written` の行き先は、番号の表から選ぶ。輪にもなる。
fn flows() -> impl Strategy<Value = Vec<ThreadFlow>> {
    let item = prop_oneof![
        2 => mostly_open().prop_map(source),
        1 => Just(Item::Source(Kept::default())),
        3 => (1..4u128, 1..7u64, 0..4usize, proptest::option::of(mostly_open())).prop_map(
            |(t, n, reads, last)| Item::Written { from: wrote(ThreadId(t), n, reads), last }
        ),
    ];
    let items = prop::collection::vec(item, 0..4);
    let context = proptest::option::weighted(0.6, any::<u8>());
    let undone = prop::bool::weighted(0.15);
    let turns = prop::collection::vec((items, undone, context, any::<u16>()), 1..7);
    let one = (mostly_open(), turns).prop_map(|(value, turns)| {
        // 乱数の小さい順に応答したことにする
        let mut order: Vec<usize> = (0..turns.len()).collect();
        order.sort_by_key(|i| (turns[*i].3, *i));
        let turns = turns
            .into_iter()
            .enumerate()
            .map(|(i, (items, undone, context, _))| {
                let at = order.iter().position(|o| *o == i).unwrap();
                let before = order[..at].iter().enumerate();
                let context = context.map(|bits| {
                    let kept = before.filter(|(k, _)| bits >> (k % 8) & 1 == 1);
                    kept.map(|(_, o)| TurnNo(*o as u64 + 1)).collect()
                });
                TurnFlow {
                    no: TurnNo(i as u64 + 1),
                    sending: Sending {
                        order: at as u64 + 1,
                        context,
                    },
                    items,
                    names: Vec::new(),
                    undone,
                }
            });
        (value, turns.collect::<Vec<_>>())
    });
    prop::collection::vec(one, 1..4).prop_map(|threads| {
        let threads = threads.into_iter().zip(1..);
        let flow = |((value, turns), id)| ThreadFlow {
            id: ThreadId(id),
            value,
            turns,
        };
        threads.map(flow).collect()
    })
}

/// 会話に入っていた、前のTurn。
fn before<'a>(flow: &'a ThreadFlow, turn: &'a TurnFlow) -> impl Iterator<Item = &'a TurnFlow> {
    flow.turns.iter().filter(|b| match &turn.sending.context {
        Some(context) => context.contains(b.no),
        None => b.sending.order < turn.sending.order,
    })
}

/// 別の考え方の計算。`at` の時点までに、送れないものへたどり着けるかを、プロバイダごとに探す。
fn tainted(flows: &[ThreadFlow], at: Written, to: &Provider) -> bool {
    let mut seen = BTreeSet::new();
    let mut next = vec![at];
    while let Some(at) = next.pop() {
        if !seen.insert(at) {
            continue;
        }
        let Some(flow) = flows.iter().find(|f| f.id == at.thread) else {
            return true;
        };
        let Some(turn) = flow.turns.iter().find(|t| t.no == at.turn) else {
            return true;
        };
        if !flow.value.allows(to) || at.reads > turn.items.len() {
            return true;
        }
        next.extend(before(flow, turn).map(|b| wrote(flow.id, b.no.0, b.items.len())));
        for item in &turn.items[..at.reads] {
            match item {
                Item::Source(kept) if !kept.usable().allows(to) => return true,
                Item::Source(_) => {}
                Item::Written { from, last } => {
                    let flow = flows.iter().find(|f| f.id == from.thread);
                    let known = flow.is_some_and(|f| f.turns.iter().any(|t| t.no == from.turn));
                    match last {
                        _ if known => next.push(*from),
                        Some(last) if last.allows(to) => {}
                        _ => return true,
                    }
                }
                // 写しは、この表では作らない。`flow_carried.rs` で見る
                Item::Carried { .. } => unreachable!(),
            }
        }
    }
    false
}

/// `at` の時点までに、読んだものの記録が足りない所へたどり着くか。
fn reaches_a_gap(flows: &[ThreadFlow], at: Written) -> bool {
    let mut seen = BTreeSet::new();
    let mut next = vec![at];
    while let Some(at) = next.pop() {
        let flow = flows.iter().find(|f| f.id == at.thread);
        let turn = flow.and_then(|f| f.turns.iter().find(|t| t.no == at.turn));
        let (Some(flow), Some(turn)) = (flow, turn) else {
            continue;
        };
        if at.reads > turn.items.len() {
            return true;
        }
        if seen.insert(at) {
            next.extend(before(flow, turn).map(|b| wrote(flow.id, b.no.0, b.items.len())));
            next.extend(turn.items[..at.reads].iter().filter_map(|i| match i {
                Item::Written { from, .. } => Some(*from),
                Item::Source(_) | Item::Carried { .. } => None,
            }));
        }
    }
    false
}

/// 届いて待っている入力の元を、一つ読み直す。
fn reread_one(flows: &mut [ThreadFlow], pick: usize, new: &Visibility) -> bool {
    let turns = flows.iter_mut().flat_map(|f| &mut f.turns);
    let items = turns.flat_map(|t| &mut t.items);
    let mut items: Vec<&mut Kept> = items
        .filter_map(|i| match i {
            Item::Source(kept) if kept.source().is_some() => Some(kept),
            _ => None,
        })
        .collect();
    if items.is_empty() {
        return false;
    }
    let pick = pick % items.len();
    *items[pick] = items[pick].reread(Reread::Value(new.clone())).kept;
    true
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 1500,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// ACZ-24。つながりをどう作っても（輪でも）、送れないものにたどり着く所は、すべて送れない。
    /// たどり着かない所は、余計に止めない。
    #[test]
    fn acz_24_values_follow_every_link(flows in flows()) {
        let values = values(&flows);
        for flow in &flows {
            for turn in &flow.turns {
                for name in NAMES {
                    let to = p(name);
                    for reads in 0..=turn.items.len() {
                        let at = wrote(flow.id, turn.no.0, reads);
                        let sendable = values.written(at).unwrap().allows(&to);
                        prop_assert_eq!(sendable, !tainted(&flows, at, &to), "{:?} {}", at, name);
                        // 許しがなければ、渡せるかの答えも同じ
                        let give = values.can_give(at, flow.id, &to);
                        prop_assert_eq!(give == CanGive::Yes, sendable);
                        // 「確かめられない」のは、記録の足りない所へたどり着くときだけ
                        let unsure = give == CanGive::Unverified;
                        prop_assert_eq!(unsure, reaches_a_gap(&flows, at), "{:?}", at);
                    }
                }
            }
        }
    }

    /// 切替で渡せるとしたTurnは、許しのないTurnから、送れないものを引き継いでいない。
    #[test]
    fn acz_24_switch_never_lets_a_restricted_turn_through(
        flows in flows(),
        seen in any::<u8>(),
        left in any::<u8>(),
    ) {
        let bits = |bits: u8| -> TurnSet {
            (1..7).filter(|n| bits >> n & 1 == 1).map(TurnNo).collect()
        };
        let (seen, left_out) = (bits(seen), bits(left));
        let seen_again = seen.clone();
        let to = p("codex");
        let flow = &flows[0];
        let mut order: Vec<&TurnFlow> = flow.turns.iter().collect();
        order.sort_by_key(|t| t.sending.order);
        // 送れないTurnを、応答した順に、定義どおりに求める
        let mut bad = BTreeSet::new();
        // 先に応答したTurnごとの、(会話の値と前のTurnが渡せる, 先頭から何個まで渡せる)
        let mut open: BTreeMap<TurnNo, (bool, usize)> = BTreeMap::new();
        let alone = |item: &Item| {
            let one = thread(ThreadId(99), vec![turn_with(item)]);
            let all = [flows.clone(), vec![one]].concat();
            !tainted(&all, wrote(ThreadId(99), 1, 1), &to)
        };
        for turn in &order {
            let ok = |n: usize, item: &Item| {
                let Item::Written { from, .. } = item else {
                    return alone(item);
                };
                if from.thread != flow.id {
                    return alone(item);
                }
                // 同じ会話で書いたものは、書いた所までを渡せるかで決まる
                match open.get(&from.turn) {
                    Some((base, until)) => {
                        let given = seen.contains(from.turn) || *base && from.reads <= *until;
                        given && !reaches_a_gap(&flows, *from)
                    }
                    None if from.turn == turn.no && from.reads <= n => {
                        !reaches_a_gap(&flows, *from)
                    }
                    None => alone(item),
                }
            };
            let until = turn.items.iter().enumerate().position(|(n, i)| !ok(n, i));
            let until = until.unwrap_or(turn.items.len());
            let inherits = before(flow, turn).any(|b| bad.contains(&b.no));
            let base = flow.value.allows(&to) && !inherits;
            let all = wrote(flow.id, turn.no.0, turn.items.len());
            let gap = reaches_a_gap(&flows, all);
            if gap || (!seen.contains(turn.no) && (!base || until < turn.items.len())) {
                bad.insert(turn.no);
            }
            open.insert(turn.no, (base, until));
        }
        let live = order.iter().filter(|t| !t.undone && !left_out.contains(t.no));
        let live: Vec<_> = live.map(|t| t.no).collect();
        let expected: Vec<_> = live.iter().copied().filter(|n| bad.contains(n)).collect();
        let c = check(&flows, &[clear(A, seen)], &left_out);
        prop_assert_eq!(c.blocked(), &expected[..]);
        let first = live.iter().position(|n| bad.contains(n));
        let until = first.and_then(|i| i.checked_sub(1)).map(|i| live[i]);
        prop_assert_eq!(c.sendable_until(), until);
        let rest: TurnSet = live[first.unwrap_or(live.len())..].iter().copied().collect();
        prop_assert_eq!(c.leave_out(), &rest.and(&left_out));
        // 勧めたとおりに抜けば、替えられる
        let after = check(&flows, &[clear(A, seen_again)], c.leave_out());
        prop_assert!(after.blocked().is_empty());
    }

    /// 元が一つ厳しくなったら、変わったTurnの最も小さい番号を答え、値はどこも緩まない。
    #[test]
    fn acz_24_tightening_a_source_moves_values_one_way(
        flows in flows(), pick in any::<usize>(), new in any_value(),
    ) {
        let before = values(&flows);
        let mut after = flows.clone();
        prop_assume!(reread_one(&mut after, pick, &new));
        let now = before.recompute(&after).unwrap();
        let mut expected = vec![];
        for flow in &flows {
            let mut first = None;
            for turn in &flow.turns {
                let old = before.turn(flow.id, turn.no).unwrap();
                let new = now.values.turn(flow.id, turn.no).unwrap();
                prop_assert_eq!(&old.and(&new), &new, "緩んだ");
                if old != new && first.is_none() {
                    first = Some((flow.id, turn.no));
                }
            }
            expected.extend(first);
        }
        prop_assert_eq!(now.changed, expected);
    }

    /// 許した後に、範囲の内容の元が一つ新しく送れなくなったら、許しは残らない。関わらなければ残る。
    #[test]
    fn acz_24_clearance_survives_only_unrelated_changes(
        flows in flows(), pick in any::<usize>(), new in any_value(), n in 1..7u64,
    ) {
        let to = p("codex");
        let flows = without_overrun(flows);
        let n = 1 + n % flows[0].turns.len() as u64;
        let mut after = flows.clone();
        prop_assume!(reread_one(&mut after, pick, &new));
        let reads = flows[0].turns[n as usize - 1].items.len();
        // ほかの元をすべて送れるものにして、変えた一つだけが届くかを見る
        let only = |of: &[ThreadFlow]| {
            let mut only = of.to_vec();
            for (flow, old) in only.iter_mut().zip(&flows) {
                flow.value = Visibility::open();
                for (turn, old) in flow.turns.iter_mut().zip(&old.turns) {
                    for (item, old) in turn.items.iter_mut().zip(&old.items) {
                        match item {
                            Item::Written { last, .. } => *last = Some(Visibility::open()),
                            item if item == old => *item = source(Visibility::open()),
                            _ => {}
                        }
                    }
                }
            }
            only
        };
        // 変えた元だけを、変える前の値と後の値で比べる
        let changed_only = only(&after);
        let reached = |flows: &[ThreadFlow]| tainted(flows, wrote(A, n, reads), &to);
        let mut was = changed_only.clone();
        for ((flow, old), now) in was.iter_mut().zip(&flows).zip(&after) {
            for ((turn, old), now) in flow.turns.iter_mut().zip(&old.turns).zip(&now.turns) {
                for ((item, old), now) in turn.items.iter_mut().zip(&old.items).zip(&now.items) {
                    if old != now {
                        *item = old.clone();
                    }
                }
            }
        }
        let newly = reached(&changed_only) && !reached(&was);
        let gone = expired(&flows, &after, clear(A, set(&[n])));
        prop_assert_eq!(gone == 1, newly);
    }
}

/// 記録より多く読んだことになっている所を、記録どおりに直す。ほかの元と関わりなく送れないので、比べない。
fn without_overrun(flows: Vec<ThreadFlow>) -> Vec<ThreadFlow> {
    let mut fixed = flows.clone();
    let items = fixed.iter_mut().flat_map(|f| &mut f.turns);
    for item in items.flat_map(|t| &mut t.items) {
        if let Item::Written { from, .. } = item {
            let flow = flows.iter().find(|f| f.id == from.thread);
            let turn = flow.and_then(|f| f.turns.iter().find(|t| t.no == from.turn));
            from.reads = turn.map_or(from.reads, |t| from.reads.min(t.items.len()));
        }
    }
    fixed
}

fn turn_with(item: &Item) -> TurnFlow {
    turn(1, vec![item.clone()])
}
