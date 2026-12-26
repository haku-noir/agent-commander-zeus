//! 続きに入れる会話の選び方（8章「続き」）。

use acz_rules::*;
use proptest::prelude::*;

const NAME: &str = "架空のエージェント";

fn user(text: impl Into<String>) -> Utterance {
    Utterance {
        by: Speaker::User,
        text: text.into(),
        seq: None,
    }
}

fn agent(text: impl Into<String>, seq: i64) -> Utterance {
    Utterance {
        by: Speaker::Agent(NAME.into()),
        text: text.into(),
        seq: Some(seq),
    }
}

/// 記録の位置は、Turnの番号の10倍から始まる。
fn turn(no: u32, said: Vec<Utterance>) -> TalkTurn {
    TalkTurn {
        no: TurnNo(no.into()),
        began: Some(i64::from(no) * 10),
        said,
        tools: 0,
        cut: None,
    }
}

/// 入力と返答が1つずつのTurn。返答の位置は、番号の10倍に5を足したもの。
fn pair(no: u32, asked: impl Into<String>, said: impl Into<String>) -> TalkTurn {
    turn(no, vec![user(asked), agent(said, i64::from(no) * 10 + 5)])
}

fn talk(turns: Vec<TalkTurn>, reflected: i64) -> Talk {
    Talk {
        turns,
        reflected,
        withheld: TurnSet::default(),
    }
}

fn set(ranges: &[(u32, u32)]) -> TurnSet {
    TurnSet::from_ranges(
        ranges
            .iter()
            .map(|(a, b)| (TurnNo((*a).into()), TurnNo((*b).into()))),
    )
}

#[test]
fn a_talk_that_fits_is_told_as_it_was() {
    let mut turns = vec![pair(1, "依頼A", "返答A"), pair(2, "依頼B", "返答B")];
    turns[1].tools = 3;
    turns[1].cut = Some("利用上限".into());
    let carried = carry(&talk(turns, 0), 24 * 1024);
    let expected = "\
[Turn 1 利用者]
依頼A
[Turn 1 架空のエージェント]
返答A
[Turn 2 利用者]
依頼B
[Turn 2 架空のエージェント]
返答B
（Turn 2 は、道具を3回使った。中身は省いた）
（Turn 2 は、途中で終わった：利用上限）
";
    assert_eq!(carried.words, expected);
    assert_eq!((carried.count, carried.shortened), (4, 0));
    assert_eq!(carried.given, set(&[(1, 2)]));
    assert!(carried.omitted.is_empty());
}

/// 位置が応答の途中なら、そのTurnの残りの返答も渡す（6章「反映した記録の位置」）。
#[test]
fn a_note_written_mid_turn_does_not_lose_the_last_answer() {
    let said = vec![
        user("調べて"),
        agent("調べ始めた", 13),
        agent("どちらにするか", 18),
    ];
    let talk = talk(vec![turn(1, said)], 15);
    assert_eq!(talk.unreflected(), "調べて".len() + "どちらにするか".len());
    let words = carry(&talk, 24 * 1024).words;
    assert!(words.contains("調べて") && words.contains("どちらにするか"));
}

/// 上限に余りがあれば、反映した位置より前も、8 KBまで新しい方から入れる。
#[test]
fn earlier_talk_fills_what_is_left_up_to_its_own_limit() {
    let turns = |size: usize| {
        let long = |no: u32| {
            pair(
                no,
                format!("依頼{no}"),
                format!("返答{no}{}", "あ".repeat(size)),
            )
        };
        (1..=20).map(long).collect::<Vec<_>>()
    };
    // Turn 20の返答だけが、反映していない
    let carried = carry(&talk(turns(300), 204), 24 * 1024);
    let least = carry(&talk(turns(300).split_off(19), 204), 24 * 1024);
    let earlier = carried.words.len() - least.words.len();
    assert!(earlier <= EARLIER_LIMIT, "{earlier}");
    assert!(earlier > EARLIER_LIMIT - 1200, "{earlier}");
    assert!(carried.words.contains("返答19") && !carried.words.contains("返答1あ"));

    // 反映していない分が収まらなければ、前の会話は入れない
    let carried = carry(&talk(turns(300), 54), 4 * 1024);
    assert!(!carried.words.contains("返答4あ"));
    assert!(carried.words.contains("返答20あ"));
}

/// どんな上限でも、反映していない返答を省いて、反映した返答を入れることはない。
#[test]
fn earlier_talk_never_takes_the_place_of_later_talk() {
    let long = "お".repeat(300);
    let turns = vec![
        pair(1, "依頼1", "返答1"),
        pair(2, "依頼2", format!("返答2{long}")),
        pair(3, "依頼3", format!("返答3{long}")),
        pair(4, "依頼4", format!("返答4{long}")),
    ];
    let talk = talk(turns, 19);
    let mut seen = [false; 2];
    for limit in 1000..4000 {
        let words = carry(&talk, limit).words;
        let all = (2..=4).all(|n| words.contains(&format!("返答{n}{long}")));
        assert!(all || !words.contains("返答1"), "{limit}");
        seen[usize::from(all)] = true;
    }
    assert_eq!(seen, [true; 2]);
}

/// 長い返答が続いても、利用者の言ったことは残る。
#[test]
fn what_the_user_asked_survives_long_answers() {
    let long = |no: u32| pair(no, format!("依頼{no}。"), "い".repeat(4000));
    let carried = carry(&talk((1..=9).map(long).collect(), 0), 24 * 1024);
    for no in 1..=9 {
        assert!(carried.words.contains(&format!("依頼{no}。")), "{no}");
    }
    assert!(carried.words.contains("を省いた）"));
    assert!(carried.words.len() <= 24 * 1024);
}

/// 最後の返答だけで上限を超えても、初めと終わりを残して渡す。
#[test]
fn a_last_answer_over_the_limit_keeps_both_ends() {
    let long = format!("初めの結論。{}最後の問い。", "う".repeat(20_000));
    let carried = carry(&talk(vec![pair(1, "調べて", long)], 0), 24 * 1024);
    assert!(carried.words.contains("調べて"));
    assert!(carried.words.contains("初めの結論。") && carried.words.contains("最後の問い。"));
    assert!(carried.words.contains("（ここで"));
    assert_eq!((carried.count, carried.shortened), (2, 1));
    assert!(carried.omitted_bytes > 30_000);
    assert!((23 * 1024..=24 * 1024).contains(&carried.words.len()));
}

/// 省いたところには、そこのTurnだけを書く。応答した順が、番号の順と違っても同じ
#[test]
fn a_gap_names_only_the_turns_in_it() {
    let turns = |order: [u32; 6]| {
        let one = |no: u32| match no {
            2..=4 => pair(no, "", "か".repeat(1000)),
            _ => pair(no, format!("依頼{no}"), format!("返答{no}")),
        };
        order.map(one).to_vec()
    };
    // どれも反映してある。前の会話は、初めて収まらない所で止まるので、4より前を省く
    let carried = carry(&talk(turns([1, 2, 3, 4, 5, 6]), 65), 2 * 1024);
    let gap = "（Turn 1〜4 の発言8件、9014バイトを省いた）\n[Turn 5 利用者]";
    assert!(carried.words.starts_with(gap), "{}", carried.words);

    // Turn 6が、2より先に応答した
    let carried = carry(&talk(turns([1, 6, 2, 3, 4, 5]), 55), 2 * 1024);
    let gap = "（Turn 1〜4、6 の発言10件、";
    assert!(carried.words.starts_with(gap), "{}", carried.words);
}

/// 応答せずに終わったTurnの後でも、その前の最後の返答を渡す。
#[test]
fn the_last_answer_may_be_in_an_earlier_turn() {
    let turns = vec![
        pair(1, "依頼A", "返答A"),
        turn(2, vec![user("え".repeat(3000))]),
    ];
    let carried = carry(&talk(turns, 15), 2 * 1024);
    assert!(carried.words.contains("返答A"));
    assert_eq!(carried.given, set(&[(1, 2)]));
}

#[test]
fn turns_are_named_shortly() {
    assert_eq!(turn_words(&set(&[(2, 5), (8, 8)])), "Turn 2〜5、8");
    let many: Vec<_> = (1..=9).map(|n| (n * 3, n * 3 + 1)).collect();
    assert_eq!(turn_words(&set(&many)), "Turn 3〜28 のうち18回");
}

#[test]
fn cutting_keeps_characters_whole() {
    // 濁点を後から付けた文字と、つないで一つに見える絵文字
    let texts = [
        "か\u{3099}".repeat(400),
        "\u{1F469}\u{200D}\u{1F4BB}".repeat(300),
    ];
    for text in texts {
        let unit: String = text
            .chars()
            .take(if text.starts_with('か') { 2 } else { 3 })
            .collect();
        for limit in 60..200 {
            let short = shorten(&text, limit);
            assert!(short.len() <= limit);
            let (head, tail) = match short.split_once("\n（ここで") {
                Some((head, rest)) => (head, rest.split_once("）\n").unwrap().1),
                None => (short.as_str(), ""),
            };
            for part in [head, tail] {
                assert_eq!(part.replace(&unit, ""), "", "{limit}");
            }
        }
    }
    assert_eq!(shorten("短い", 6), "短い");
    assert_eq!(shorten("短い文", 6), "短い");
}

/// 長い会話でも、選ぶのに時間がかからない。
#[test]
fn a_very_long_talk_is_chosen_quickly() {
    let turns = (1..=20_000).map(|no| pair(no, "はい", "済んだ")).collect();
    let talk = talk(turns, 0);
    let began = std::time::Instant::now();
    let carried = carry(&talk, 24 * 1024);
    let took = began.elapsed();
    assert!(carried.words.contains("[Turn 20000 "));
    assert!(took.as_secs() < 5, "{took:?}");
}

/// 発言ごとに違う印を付けた会話。
fn any_talk() -> impl Strategy<Value = Talk> {
    let said = (0..4_u8, prop_oneof![4 => 0..200_usize, 1 => 0..9000_usize]);
    let one = (prop::collection::vec(said, 1..5), 0..3_usize, any::<bool>());
    let turns = prop::collection::vec(one, 0..12);
    (turns, 0..140_i64, prop::collection::vec(1..13_u64, 0..4)).prop_map(
        |(turns, reflected, withheld)| {
            let mut n = 0;
            let turns = turns.into_iter().zip(1..).map(|((said, tools, cut), no)| {
                let at = i64::from(no) * 10;
                let said = said.into_iter().zip(at + 1..).map(|((by, size), seq)| {
                    n += 1;
                    let text = format!("<{n}>{}", "字".repeat(size / 3));
                    match by {
                        0 => user(text),
                        1 => Utterance {
                            by: Speaker::Other("ほかの会話".into()),
                            text,
                            seq: None,
                        },
                        _ => agent(text, seq),
                    }
                });
                TalkTurn {
                    tools,
                    cut: cut.then(|| "止めた".into()),
                    ..turn(no, said.collect())
                }
            });
            Talk {
                turns: turns.collect(),
                reflected,
                withheld: withheld.into_iter().map(TurnNo).collect(),
            }
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1000, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn whatever_is_said_is_either_carried_or_counted(talk in any_talk(), limit in 768..30_000_usize) {
        let carried = carry(&talk, limit);
        prop_assert!(carried.words.len() <= limit, "{} > {limit}", carried.words.len());
        prop_assert_eq!(&carried, &carry(&talk, limit));

        let open = |turn: &&TalkTurn| !talk.withheld.contains(turn.no);
        let mut count = 0;
        let mut last = None;
        for turn in &talk.turns {
            for (said, sign) in turn.said.iter().map(|s| (s, s.text.split('>').next().unwrap())) {
                let told = carried.words.contains(&format!("{sign}>"));
                if talk.withheld.contains(turn.no) {
                    prop_assert!(!told, "渡さないはずの発言 {sign}");
                    continue;
                }
                count += 1;
                let of = if told { &carried.given } else { &carried.omitted };
                prop_assert!(of.contains(turn.no));
                if matches!(said.by, Speaker::Agent(_)) {
                    last = Some(told);
                }
            }
        }
        prop_assert_eq!(count, carried.count + carried.omitted_count);
        prop_assert!(last != Some(false), "最後の返答がない");
        // 省いたものがなければ、すべてそのまま入っている
        let bytes: usize = talk.turns.iter().filter(open).flat_map(|t| &t.said).map(|s| s.text.len()).sum();
        prop_assert!(carried.omitted_bytes <= bytes);
        if carried.omitted_bytes == 0 && carried.omitted_count == 0 {
            for said in talk.turns.iter().filter(open).flat_map(|t| &t.said) {
                prop_assert!(carried.words.contains(&said.text));
            }
        } else {
            prop_assert!(carried.words.contains("を省いた）"));
        }
    }
}
