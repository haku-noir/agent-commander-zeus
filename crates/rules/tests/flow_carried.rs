//! 写した値（`Item::Carried`）と、利用者の許し（9章「プロバイダを替えるとき」）。
//!
//! 保存するTurnの値と、渡したものに写した値は、元を別にたどれる。利用者がその元のTurnを許したら、
//! 写しの「送れない」は数えない。ここでは、保存層と同じ並べ方の表を乱数で作り、写しを見ない別の歩き方と
//! 比べる。

use std::collections::BTreeSet;

use acz_rules::*;
use proptest::prelude::*;

const NAMES: [&str; 2] = ["codex", "agy"];
const A: ThreadId = ThreadId(1);
const B: ThreadId = ThreadId(2);

fn p(name: &str) -> Provider {
    Provider(name.into())
}

fn no(name: &str) -> Visibility {
    Visibility::new(Access::Allow, [(p(name), Access::Deny)])
}

fn wrote(thread: ThreadId, turn: u64, reads: usize) -> Written {
    let turn = TurnNo(turn);
    Written {
        thread,
        turn,
        reads,
    }
}

fn set(turns: &[u64]) -> TurnSet {
    turns.iter().map(|n| TurnNo(*n)).collect()
}

fn clear(thread: ThreadId, provider: &str, turns: &[u64]) -> Clearance {
    Clearance {
        thread,
        provider: p(provider),
        turns: set(turns),
        seen: None,
    }
}

/// 応答した順は番号と同じで、先のTurnがすべて会話に入っている。
fn thread(id: ThreadId, turns: Vec<Vec<Item>>) -> ThreadFlow {
    let turns = turns.into_iter().zip(1..).map(|(items, n)| TurnFlow {
        no: TurnNo(n),
        sending: Sending {
            order: n,
            context: None,
        },
        items,
        names: Vec::new(),
        undone: false,
    });
    ThreadFlow {
        id,
        value: Visibility::open(),
        turns: turns.collect(),
    }
}

fn source(value: Visibility) -> Item {
    Item::Source(Kept::new(None, Some(value)))
}

fn stored(value: Visibility) -> Item {
    let of = CarriedOf::Stored;
    Item::Carried { value, of }
}

fn copied(value: Visibility, turns: &[u64]) -> Item {
    let of = CarriedOf::Turns(set(turns));
    Item::Carried { value, of }
}

fn read(thread: ThreadId, turn: u64, reads: usize) -> Item {
    let last = None;
    let from = wrote(thread, turn, reads);
    Item::Written { from, last }
}

fn blocked(flows: &[ThreadFlow], cleared: &[Clearance], to: &str) -> Vec<u64> {
    let values = compute(flows, cleared).unwrap();
    let check = values.check_switch(A, &p(to), &TurnSet::default());
    check.unwrap().blocked().iter().map(|n| n.0).collect()
}

/// Turn 1でCodexに送れないものを読み、Turn 2は、その続き。
fn continued() -> Vec<ThreadFlow> {
    let first = vec![source(no("codex")), stored(no("codex"))];
    let second = vec![stored(no("codex")), stored(no("codex"))];
    vec![thread(A, vec![first, second])]
}

#[test]
fn acz_24_stored_values_follow_the_clearance_of_their_origin() {
    let flows = continued();
    assert_eq!(blocked(&flows, &[], "codex"), [1, 2]);
    let seen = [clear(A, "codex", &[1])];
    assert!(blocked(&flows, &seen, "codex").is_empty());
    // ほかのプロバイダと、ほかの会話の許しは効かない
    for other in [clear(A, "agy", &[1]), clear(B, "codex", &[1])] {
        assert_eq!(blocked(&flows, &[other], "codex"), [1, 2]);
    }
    // 値そのものは、許しで変わらない
    let values = compute(&flows, &seen).unwrap();
    assert_eq!(values.turn(A, TurnNo(2)), Some(no("codex")));
    assert_eq!(
        values.can_give(wrote(A, 2, 2), B, &p("codex")),
        CanGive::No,
        "ほかの会話への依頼には、許しは効かない"
    );
    assert_eq!(
        values.can_give(wrote(A, 2, 2), A, &p("codex")),
        CanGive::Yes
    );
}

/// もともと送れるTurnを許しても、写しの「送れない」を数えない理由にはならない。
#[test]
fn acz_24_clearing_a_sendable_turn_excuses_nothing() {
    let first = vec![source(Visibility::open())];
    let second = vec![stored(no("codex"))];
    let flows = [thread(A, vec![first, second])];
    assert_eq!(blocked(&flows, &[clear(A, "codex", &[1])], "codex"), [2]);
}

#[test]
fn acz_24_a_copy_of_a_range_needs_the_whole_range() {
    let denied = || vec![source(no("codex")), stored(no("codex"))];
    // Turn 3の会話には、前のTurnが入っていない。1から2までを読んだ
    let third = vec![
        copied(no("codex"), &[1, 2]),
        read(A, 1, 2),
        read(A, 2, 2),
        stored(no("codex")),
    ];
    let mut flow = thread(A, vec![denied(), denied(), third]);
    flow.turns[2].sending.context = Some(set(&[]));
    let flows = [flow];
    let both = [clear(A, "codex", &[1, 2])];
    assert!(blocked(&flows, &both, "codex").is_empty());
    for one in [1, 2] {
        let got = blocked(&flows, &[clear(A, "codex", &[one])], "codex");
        assert_eq!(got, [3 - one, 3]);
    }
}

/// 範囲の写しだけでも、指すTurnの全部が渡せて、その中に許したから渡せるものがあるときだけ、数えない。
/// 保存層は指すTurnも並べて積むが、写しの条件は、それがなくても守る。
#[test]
fn acz_24_a_copy_alone_is_excused_only_by_the_turns_it_points_to() {
    let denied = vec![source(no("codex"))];
    let open = vec![source(Visibility::open())];
    let turns = |of: &[u64]| {
        let third = vec![copied(no("codex"), of)];
        let mut flow = thread(A, vec![denied.clone(), denied.clone(), open.clone(), third]);
        // どのTurnの会話にも、前のTurnが入っていない
        for turn in &mut flow.turns {
            turn.sending.context = Some(set(&[]));
        }
        [flow]
    };
    let one = [clear(A, "codex", &[1])];
    assert_eq!(blocked(&turns(&[1]), &one, "codex"), [2]);
    // 指す中の一つが渡せない
    assert_eq!(blocked(&turns(&[1, 2]), &one, "codex"), [2, 4]);
    // 指す中に、許したから渡せるものがない
    assert_eq!(blocked(&turns(&[3]), &one, "codex"), [2, 4]);
}

// ── 乱数の表 ──

/// 読んだもの一つ。保存層の `given_items` の一行にあたる。
#[derive(Clone, Debug)]
enum Row {
    Source(Visibility),
    /// 同じ会話の、前のTurnの、いくつかの行を読んだ所で書いたもの
    Note(usize, usize),
    /// このTurnの、ここまでの行を読んだ所で書いたもの
    Here(usize),
    /// 同じ会話の前のTurnを指す参照。写した値と、指すTurnの両方が付く
    Turns(u8),
    /// ほかの会話で書かれたもの
    Letter(usize, usize),
}

#[derive(Clone, Debug)]
struct Plan {
    value: Visibility,
    turns: Vec<(Vec<Row>, Option<u8>)>,
}

/// 行を開いた形。`rows` がなければ、そのTurnのすべて。
#[derive(Clone)]
enum Part {
    Source(Visibility),
    Written(usize, usize, Option<usize>),
    Copy(Vec<usize>),
}

fn parts(plans: &[Plan], at: usize, turn: usize, row: usize, one: &Row) -> Vec<Part> {
    match one {
        Row::Source(value) => vec![Part::Source(value.clone())],
        Row::Note(pick, rows) if turn > 0 => {
            let origin = pick % turn;
            let rows = rows % (plans[at].turns[origin].0.len() + 1);
            vec![Part::Written(at, origin, Some(rows))]
        }
        Row::Here(rows) => vec![Part::Written(at, turn, Some(rows % (row + 1)))],
        Row::Turns(bits) => {
            let of: Vec<usize> = (0..turn).filter(|t| bits >> t & 1 == 1).collect();
            let each = of.iter().map(|t| Part::Written(at, *t, None));
            [Part::Copy(of.clone())].into_iter().chain(each).collect()
        }
        Row::Letter(pick, rows) => {
            let other = 1 - at;
            let origin = pick % plans[other].turns.len();
            // まれに、記録より多く読んだことになる
            let rows = rows % (plans[other].turns[origin].0.len() + 2);
            vec![Part::Written(other, origin, Some(rows))]
        }
        Row::Note(..) => vec![],
    }
}

/// 保存層と同じ並べ方の表と、読み位置になれる所（行の区切りと、すべて）。
#[derive(Debug)]
struct Table {
    flows: Vec<ThreadFlow>,
    /// 会話ごと、Turnごと
    marks: Vec<Vec<Vec<usize>>>,
}

/// 保存層と同じ並べ方の表。始めと終わりに、保存したTurnの値の写しが付く。
fn build(plans: &[Plan; 2]) -> Table {
    let opened: Vec<Vec<Vec<Vec<Part>>>> = (0..2)
        .map(|at| {
            let turns = plans[at].turns.iter().enumerate();
            turns
                .map(|(turn, (rows, _))| {
                    let rows = rows.iter().enumerate();
                    rows.map(|(row, one)| parts(plans, at, turn, row, one))
                        .collect()
                })
                .collect()
        })
        .collect();
    // `rows` 行を読んだ所までの、中身の数
    let upto = |at: usize, turn: usize, rows: usize| -> Option<usize> {
        let found = opened[at][turn].get(..rows)?;
        Some(found.iter().map(Vec::len).sum())
    };
    let reads = |at: usize, turn: usize, rows: Option<usize>| match rows {
        None => upto(at, turn, opened[at][turn].len()).map(|n| n + 2),
        Some(rows) => upto(at, turn, rows).map(|n| n + 1),
    };
    let ids = [A, B];
    let place = || source(Visibility::open());
    let mut flows: Vec<ThreadFlow> = (0..2)
        .map(|at| {
            let turns = opened[at].iter().map(|rows| {
                let inside = rows.iter().flatten().map(|part| match part {
                    Part::Source(value) => source(value.clone()),
                    Part::Written(of, origin, rows) => {
                        let reads = reads(*of, *origin, *rows).unwrap_or(usize::MAX);
                        read(ids[*of], *origin as u64 + 1, reads)
                    }
                    Part::Copy(_) => place(),
                });
                [place()]
                    .into_iter()
                    .chain(inside)
                    .chain([place()])
                    .collect()
            });
            let mut flow = thread(ids[at], turns.collect());
            flow.value = plans[at].value.clone();
            for (n, (turn, (_, context))) in flow.turns.iter_mut().zip(&plans[at].turns).enumerate()
            {
                turn.sending.context = context.map(|bits| {
                    let kept = (0..n).filter(|t| bits >> t & 1 == 1);
                    kept.map(|t| TurnNo(t as u64 + 1)).collect()
                });
            }
            flow
        })
        .collect();
    // 写しは、計算した値を入れる。入れても、計算する値は変わらない
    let values = compute(&flows, &[]).unwrap();
    for (at, flow) in flows.iter_mut().enumerate() {
        for (turn, rows) in flow.turns.iter_mut().zip(&opened[at]) {
            let id = ids[at];
            let start = values.written(wrote(id, turn.no.0, 0)).unwrap();
            let end = values.turn(id, turn.no).unwrap();
            let last = turn.items.len() - 1;
            turn.items[0] = stored(start);
            turn.items[last] = stored(end);
            let inside = rows.iter().flatten().enumerate();
            for (n, part) in inside {
                let Part::Copy(of) = part else {
                    continue;
                };
                let of: Vec<u64> = of.iter().map(|t| *t as u64 + 1).collect();
                let all: Vec<_> = of
                    .iter()
                    .map(|t| values.turn(id, TurnNo(*t)).unwrap())
                    .collect();
                turn.items[n + 1] = copied(combine(&all), &of);
            }
        }
    }
    let marks = opened.iter().enumerate().map(|(at, turns)| {
        let turns = turns.iter().enumerate().map(|(turn, rows)| {
            // 何も読む前と、行の区切りと、終わりの写しまで
            let rows = (0..=rows.len()).filter_map(|rows| upto(at, turn, rows));
            let all = flows[at].turns[turn].items.len();
            [0].into_iter()
                .chain(rows.map(|n| n + 1))
                .chain([all])
                .collect()
        });
        turns.collect()
    });
    let marks = marks.collect();
    Table { flows, marks }
}

fn visibility() -> impl Strategy<Value = Visibility> {
    prop_oneof![
        5 => Just(Visibility::open()),
        2 => Just(no("codex")),
        1 => Just(no("agy")),
        1 => Just(Visibility::closed()),
    ]
}

fn plan() -> impl Strategy<Value = Plan> {
    let row = prop_oneof![
        4 => visibility().prop_map(Row::Source),
        3 => (any::<usize>(), 0..6usize).prop_map(|(t, r)| Row::Note(t, r)),
        1 => (0..4usize).prop_map(Row::Here),
        2 => any::<u8>().prop_map(Row::Turns),
        1 => (any::<usize>(), 0..6usize).prop_map(|(t, r)| Row::Letter(t, r)),
    ];
    let rows = prop::collection::vec(row, 0..3);
    let context = proptest::option::weighted(0.5, any::<u8>());
    let turns = prop::collection::vec((rows, context), 1..6);
    let value = prop_oneof![9 => Just(Visibility::open()), 1 => visibility()];
    (value, turns).prop_map(|(value, turns)| Plan { value, turns })
}

fn flows() -> impl Strategy<Value = Vec<ThreadFlow>> {
    tables().prop_map(|table| table.flows)
}

fn tables() -> impl Strategy<Value = Table> {
    [plan(), plan()].prop_map(|plans| build(&plans))
}

fn find(flows: &[ThreadFlow], at: Written) -> Option<(&ThreadFlow, &TurnFlow)> {
    let flow = flows.iter().find(|f| f.id == at.thread)?;
    Some((flow, flow.turns.iter().find(|t| t.no == at.turn)?))
}

fn before<'a>(flow: &'a ThreadFlow, turn: &'a TurnFlow) -> impl Iterator<Item = Written> {
    let id = flow.id;
    let included = flow.turns.iter().filter(|b| match &turn.sending.context {
        Some(context) => context.contains(b.no),
        None => b.sending.order < turn.sending.order,
    });
    included.map(move |b| wrote(id, b.no.0, b.items.len()))
}

/// 別の考え方の計算。`at` から元へさかのぼって、許したTurnを通らずに、送れないものか、記録の足りない所へ
/// たどり着くかを探す。写した値は見ない。`cleared` は、`at` の会話の中の道だけに効く。
fn reaches(flows: &[ThreadFlow], at: Written, to: &Provider, cleared: &TurnSet) -> bool {
    let home = at.thread;
    let mut seen = BTreeSet::new();
    // 二つめは、ほかの会話を通ったか。通った先では、許しは効かない
    let mut next = vec![(at, false)];
    while let Some((at, away)) = next.pop() {
        if !seen.insert((at, away)) {
            continue;
        }
        let Some((flow, turn)) = find(flows, at) else {
            return true;
        };
        if at.reads > turn.items.len() {
            return true;
        }
        let passed = !away && cleared.contains(turn.no);
        if !passed && !flow.value.allows(to) {
            return true;
        }
        // 許したTurnより先は、記録の足りない所だけを探す
        let links =
            before(flow, turn).chain(turn.items[..at.reads].iter().filter_map(|i| match i {
                Item::Written { from, .. } => Some(*from),
                _ => None,
            }));
        for from in links {
            let away = away || from.thread != home;
            if passed {
                if reaches_a_gap(flows, from) {
                    return true;
                }
            } else {
                next.push((from, away));
            }
        }
        let denied = turn.items[..at.reads]
            .iter()
            .any(|i| matches!(i, Item::Source(kept) if !kept.usable().allows(to)));
        if !passed && denied {
            return true;
        }
    }
    false
}

fn reaches_a_gap(flows: &[ThreadFlow], at: Written) -> bool {
    let mut seen = BTreeSet::new();
    let mut next = vec![at];
    while let Some(at) = next.pop() {
        let Some((flow, turn)) = find(flows, at) else {
            continue;
        };
        if at.reads > turn.items.len() {
            return true;
        }
        if seen.insert(at) {
            next.extend(before(flow, turn));
            next.extend(turn.items[..at.reads].iter().filter_map(|i| match i {
                Item::Written { from, .. } => Some(*from),
                _ => None,
            }));
        }
    }
    false
}

/// 写しを、元をたどれない値（`Item::Source`）に置き換える。
fn flattened(flows: &[ThreadFlow]) -> Vec<ThreadFlow> {
    let mut flat = flows.to_vec();
    let turns = flat.iter_mut().flat_map(|f| &mut f.turns);
    for item in turns.flat_map(|t| &mut t.items) {
        if let Item::Carried { value, .. } = item {
            *item = source(value.clone());
        }
    }
    flat
}

fn bits(bits: u8) -> Vec<u64> {
    (0..6)
        .filter(|n| bits >> n & 1 == 1)
        .map(|n| n + 1)
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 1000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// 許しが一つもなければ、写しは、元をたどれない値と同じに扱う。
    #[test]
    fn acz_24_without_clearance_a_copy_is_a_plain_value(flows in flows()) {
        let carried = compute(&flows, &[]).unwrap();
        let flat = compute(&flattened(&flows), &[]).unwrap();
        let none = TurnSet::default();
        for flow in &flows {
            for name in NAMES {
                let to = p(name);
                prop_assert_eq!(
                    carried.check_switch(flow.id, &to, &none),
                    flat.check_switch(flow.id, &to, &none)
                );
                for turn in &flow.turns {
                    prop_assert_eq!(carried.turn(flow.id, turn.no), flat.turn(flow.id, turn.no));
                    for reads in 0..=turn.items.len() {
                        let at = wrote(flow.id, turn.no.0, reads);
                        prop_assert_eq!(carried.written(at), flat.written(at));
                        for receiver in [A, B] {
                            prop_assert_eq!(
                                carried.can_give(at, receiver, &to),
                                flat.can_give(at, receiver, &to)
                            );
                        }
                    }
                }
            }
        }
    }

    /// 渡せるのは、送れない元への道が、すべて許したTurnを通るときだけ。
    #[test]
    fn acz_24_a_cleared_turn_opens_only_the_paths_through_it(
        table in tables(), first in any::<u8>(), second in any::<u8>(),
    ) {
        let Table { flows, marks } = table;
        let cleared = [clear(A, "codex", &bits(first)), clear(B, "codex", &bits(second))];
        let values = compute(&flows, &cleared).unwrap();
        for ((flow, cleared), marks) in flows.iter().zip(&cleared).zip(&marks) {
            for name in NAMES {
                let to = p(name);
                let none = TurnSet::default();
                let seen = if name == "codex" { &cleared.turns } else { &none };
                let expected: Vec<TurnNo> = flow
                    .turns
                    .iter()
                    .filter(|t| reaches(&flows, wrote(flow.id, t.no.0, t.items.len()), &to, seen))
                    .map(|t| t.no)
                    .collect();
                let check = values.check_switch(flow.id, &to, &none).unwrap();
                prop_assert_eq!(check.blocked(), &expected[..], "{:?} {}", flow.id, name);
                for (turn, marks) in flow.turns.iter().zip(marks) {
                    for &reads in marks {
                        let at = wrote(flow.id, turn.no.0, reads);
                        let give = values.can_give(at, flow.id, &to) == CanGive::Yes;
                        prop_assert_eq!(give, !reaches(&flows, at, &to, seen), "{:?} {}", at, name);
                    }
                }
            }
        }
    }

    /// 許しを一つずつ外すと、渡せないTurnは増えるだけで、写しが送れないTurnは、必ず渡せなくなる。
    #[test]
    fn acz_24_removing_clearances_brings_every_copy_back(
        flows in flows(), first in any::<u8>(), order in any::<u64>(),
    ) {
        let to = p("codex");
        let mut left = bits(first);
        let mut last: Vec<u64> = vec![];
        let mut pick = order;
        loop {
            let got = blocked(&flows, &[clear(A, "codex", &left)], "codex");
            prop_assert!(last.iter().all(|n| got.contains(n)), "{:?} {:?}", last, got);
            last = got;
            if left.is_empty() {
                break;
            }
            left.remove((pick % left.len() as u64) as usize);
            pick /= 7;
        }
        for turn in &flows[0].turns {
            let denied = turn
                .items
                .iter()
                .any(|i| matches!(i, Item::Carried { value, .. } if !value.allows(&to)));
            if denied {
                prop_assert!(last.contains(&turn.no.0), "{}", turn.no.0);
            }
        }
    }
}
