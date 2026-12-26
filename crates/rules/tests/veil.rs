//! 秘密らしい文字列を伏せる決まり。鍵はすべて架空。

use acz_rules::{VEIL, trail, undecided, veil, veil_after, veil_parts};
use proptest::prelude::*;

/// 試験の中にも、鍵の形をそのまま書かない
fn key() -> String {
    ["ghp_", &"a1".repeat(12)].concat()
}

#[test]
fn keys_and_named_values_are_hidden() {
    let key = key();
    let begin = ["-----BEGIN RSA PRIVATE", " KEY-----"].concat();
    let end = ["-----END RSA PRIVATE", " KEY-----"].concat();
    for (text, shown) in [
        (
            "鍵は token=made-up です。".into(),
            "鍵は token=[伏せた値] です。",
        ),
        (format!("鍵は{key}です"), "鍵は[伏せた値]です"),
        (format!("a\t{key}\tb"), "a\t[伏せた値]\tb"),
        (
            format!("https://example.test/?k={key}&n=1"),
            "https://example.test/?k=[伏せた値]&n=1",
        ),
        (
            r#""token": "made up""#.into(),
            r#""token": "[伏せた値] up""#,
        ),
        ("password = hunter2222".into(), "password = [伏せた値]"),
        ("secret: made0up0value,".into(), "secret: [伏せた値],"),
        (
            format!("前\n{begin}\nAAAA\nBB=\n{end}\n後"),
            "前\n[伏せた値]\n後",
        ),
        (
            "見出しはBearer abc.def です".into(),
            "見出しはBearer [伏せた値] です",
        ),
        (format!("{begin}\nAAAA\nBBBB"), "[伏せた値]"),
        (format!("{begin}\\nAAAA\\n{end} 後"), "[伏せた値] 後"),
    ] {
        assert_eq!(veil(&text), shown, "{text}");
    }
}

#[test]
fn ordinary_words_are_left() {
    for text in [
        "token: 使い方を調べる",
        "the token = see the guide",
        "task-1 と risk-management-plan",
        "  二つの  空白\r\n",
        "",
    ] {
        assert_eq!(veil(text), text);
    }
}

/// 文章を少しずつ受け取り、そのたびに、保存できる所までを書き出す。二つ目は、残した回数
fn pour(pieces: &[&str]) -> (String, usize) {
    let (mut out, mut before, mut tail) = (String::new(), String::new(), String::new());
    let mut held = 0;
    for piece in pieces {
        tail.push_str(piece);
        let end = undecided(&before, &tail);
        held += usize::from(end < tail.len());
        out += &veil_after(&before, &tail[..end]);
        before = trail(&[&before, &tail[..end]].concat());
        tail.drain(..end);
    }
    (out + &veil_after(&before, &tail), held)
}

/// 伏せるもの11通りと、伏せるもののない文二つ
fn texts() -> [String; 13] {
    // 伏せるものは、どれも大文字のX、Z、Qで作る。ほかの文には使わない
    let body = "XZQ7".repeat(6);
    let long = "QZX8".repeat(30);
    [
        format!("鍵は ghp_{body} です。"),
        format!("(sk-{body}), 次"),
        format!("password={body}\n"),
        format!("api_key = {body} の後"),
        format!("\"token\": \"{body}\", 続き"),
        format!("authorization: bearer {body} を使う "),
        format!(
            "{}\n{long}\n{long}\n{}\n",
            ["-----BEGIN", " PRIVATE KEY-----"].concat(),
            ["-----END", " PRIVATE KEY-----"].concat()
        ),
        // 長い値。持っておく長さを超える
        format!("token={} の後\n", long.repeat(9)),
        format!("secret : {} の後\n", long.repeat(9)),
        format!(
            "{}password={}。\n",
            "空白のない文".repeat(60),
            long.repeat(3)
        ),
        format!("Bearer {} ", long.repeat(9)),
        "ふつうの文 task-1 と risk。".to_string(),
        "the token is here\n".to_string(),
    ]
}

/// 鍵の途中に見えるときだけ残し、ふつうの語の途中は、待たずに出す
#[test]
fn only_what_may_become_a_key_is_kept_back() {
    let kept = |before: &str, tail: &str| tail.len() - undecided(before, tail);
    let begin = ["-----BEGIN RSA PRIVATE", " KEY-----"].concat();
    for (before, tail, left) in [
        ("鍵は ", "hidden-word-77", 0),
        ("", "鍵はghp_a1", 6),
        ("see ", "(sk-", 3),
        ("", "task-1", 0),
        ("password = ", "hunt", 4),
        ("password =", "", 0),
        // 続きだけを伏せれば足りる
        ("", "password=hunt", 0),
        ("Bearer ", "abc", 0),
        ("", &format!("{begin}\nAAAA"), 0),
        ("", "", 0),
    ] {
        assert_eq!(kept(before, tail), left, "{before}|{tail}");
    }
}

/// 一文字ずつ届いても、どの一か所で切れても、かけらが残らない
#[test]
fn nothing_leaks_at_any_single_cut() {
    for text in texts() {
        let each = text
            .char_indices()
            .map(|(at, c)| &text[at..at + c.len_utf8()]);
        let each: Vec<&str> = each.collect();
        let mut all = vec![pour(&each).0];
        // 長い値の中ほどは、どこで切っても同じ
        let cuts = text.char_indices().map(|(at, _)| at);
        let cuts = cuts.filter(|at| *at < 300 || *at > text.len() - 100);
        all.extend(cuts.map(|at| pour(&[&text[..at], &text[at..]]).0));
        for out in all {
            assert!(!out.contains(['X', 'Z', 'Q']), "{out}");
        }
    }
}

proptest! {
    /// どこで切っても、そのたびに書き出しても、伏せるはずのもののかけらが残らない。ほかの文は、そのまま残る
    #[test]
    fn nothing_leaks_wherever_it_is_cut(
        parts in prop::collection::vec(0usize..13, 1..6),
        cuts in prop::collection::vec(0usize..4000, 0..40),
    ) {
        let texts = texts();
        let text: String = parts.iter().map(|at| texts[*at].as_str()).collect();
        let mut cuts: Vec<usize> = cuts.into_iter()
            .map(|at| text.floor_char_boundary(at.min(text.len())))
            .chain([0, text.len()])
            .collect();
        cuts.sort_unstable();
        let pieces: Vec<&str> = cuts.windows(2).map(|w| &text[w[0]..w[1]]).collect();
        let (out, _) = pour(&pieces);
        prop_assert!(!out.contains(['X', 'Z', 'Q']), "{}\n{}", text, out);
        if parts.iter().all(|at| *at >= 11) {
            prop_assert_eq!(out, text);
        }
    }

    /// どこで切れて保存されても、つないだときと同じ所を伏せ、鍵のかけらを残さない
    #[test]
    fn a_key_cut_anywhere_is_hidden(cuts in prop::collection::vec(0usize..200, 0..5)) {
        let text = format!("鍵は {} で、password=架空の語 と書いた。\n終わり", key());
        let mut cuts: Vec<usize> = cuts.into_iter()
            .map(|at| (0..=at.min(text.len())).rev().find(|at| text.is_char_boundary(*at)).unwrap())
            .chain([0, text.len()])
            .collect();
        cuts.sort_unstable();
        let parts: Vec<&str> = cuts.windows(2).map(|w| &text[w[0]..w[1]]).collect();
        let shown = veil_parts(&parts);
        prop_assert_eq!(shown.len(), parts.len());
        let joined = shown.concat();
        prop_assert_eq!(&joined, &veil(&text));
        prop_assert_eq!(joined.matches(VEIL).count(), 2);
    }

    /// 一度伏せたものは、もう一度伏せても変わらない
    #[test]
    fn hiding_twice_is_the_same(text in "[a-z=: \"\n]{0,12}(token|password|bearer)?[=: \"]{0,3}[a-z0-9]{0,12}") {
        let once = veil(&text);
        prop_assert_eq!(veil(&once), once);
    }
}
