//! 秘密らしい文字列を伏せる決まり。鍵はすべて架空。

use acz_rules::{VEIL, veil, veil_parts};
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

proptest! {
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
