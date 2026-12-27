//! 文章の中から見つける。値を持つのは、この型だけ。

use std::collections::HashSet;

use regex::{Regex, RegexBuilder, RegexSet, RegexSetBuilder};
use repo_guard::{Config, Rules};

use crate::decode;
use crate::report::{Kind, Name};

/// 探す語の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordKind {
    Personal,
    Video,
}

/// 探す語として使えない。何番目かだけを示し、語は出さない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadWord {
    pub at: usize,
}

impl std::fmt::Display for BadWord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "探す語の{}番目は、短すぎるか、文字を含まない",
            self.at + 1
        )
    }
}

impl std::error::Error for BadWord {}

/// 探すものの全部。
pub struct Finder {
    /// 絶対パスと鍵の形。`repo-guard` と同じものを使う。
    shapes: Rules,
    /// どれかの語が当たるかを、一度に見る。
    any: RegexSet,
    words: Vec<(Kind, Regex)>,
    /// 作者欄で許したアドレス。小文字。
    allowed: HashSet<String>,
}

impl std::fmt::Debug for Finder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Finder")
            .field("words", &self.words.len())
            .field("allowed", &self.allowed.len())
            .finish()
    }
}

impl Finder {
    pub fn new(
        words: impl IntoIterator<Item = (WordKind, String)>,
        allowed_addresses: impl IntoIterator<Item = String>,
    ) -> Result<Self, BadWord> {
        let (mut patterns, mut kinds) = (Vec::new(), Vec::new());
        for (at, (kind, word)) in words.into_iter().enumerate() {
            patterns.push(pattern(&word).ok_or(BadWord { at })?);
            kinds.push(match kind {
                WordKind::Personal => Kind::Personal,
                WordKind::Video => Kind::Video,
            });
        }
        // 語が多くても作れるよう、上限を広げる。
        const SIZE: usize = 256 << 20;
        let words = patterns.iter().zip(kinds).enumerate();
        let words = words.map(|(at, (pattern, kind))| {
            let built = RegexBuilder::new(pattern).size_limit(SIZE).build();
            Ok((kind, built.map_err(|_| BadWord { at })?))
        });
        let words = words.collect::<Result<_, BadWord>>()?;
        let any = RegexSetBuilder::new(&patterns)
            .size_limit(SIZE)
            .dfa_size_limit(SIZE)
            .build()
            .map_err(|_| BadWord { at: 0 })?;
        let config = Config {
            max_bytes: usize::MAX,
            extensions: Vec::new(),
            files: Vec::new(),
            authors: Vec::new(),
            automation_emails: Vec::new(),
            exceptions: Vec::new(),
        };
        Ok(Self {
            shapes: Rules::new(config, &[]),
            any,
            words,
            allowed: allowed_addresses
                .into_iter()
                .map(|address| address.trim().to_lowercase())
                .collect(),
        })
    }

    pub(crate) fn allows(&self, address: &str) -> bool {
        self.allowed.contains(&address.to_lowercase())
    }

    /// 行ごとに調べる。返すのは、種類と、0から数えた行。同じ行の同じ種類は、一度だけ。
    pub(crate) fn lines(&self, text: &str) -> Vec<(Kind, usize)> {
        let mut hits: Vec<(Kind, usize)> = self
            .shapes
            .text(text)
            .into_iter()
            .filter_map(|(kind, line)| match kind {
                "絶対パス" => Some((Kind::AbsolutePath, line - 1)),
                "鍵" => Some((Kind::Key, line - 1)),
                // メールアドレスは、探す語に入れたものだけを数える。
                _ => None,
            })
            .collect();
        self.words_in(text, |line| line, &mut hits);
        // JSONやURLの書き方に隠れた語。
        let (mut hidden, mut from) = (String::new(), Vec::new());
        if !self.words.is_empty() && (text.contains("\\u") || text.contains('%')) {
            for (at, line) in text.lines().enumerate() {
                if let Some(plain) = decode::unescaped(line) {
                    hidden.push_str(&plain.replace(['\n', '\r'], " "));
                    hidden.push('\n');
                    from.push(at);
                }
            }
            self.words_in(&hidden, |line| from[line], &mut hits);
        }
        hits.sort_by_key(|(kind, line)| (*line, *kind));
        hits.dedup();
        hits
    }

    fn words_in(&self, text: &str, place: impl Fn(usize) -> usize, hits: &mut Vec<(Kind, usize)>) {
        if self.words.is_empty() || text.is_empty() {
            return;
        }
        let folded = fold(text);
        for at in self.any.matches(&folded) {
            let (kind, word) = &self.words[at];
            let (mut from, mut line, mut counted) = (0, 0, 0);
            while let Some(found) = word.find_at(&folded, from) {
                let (before, rest) = folded.split_at(found.start());
                let (inside, after) = rest.split_at(found.len());
                if stands_alone(before, inside, after) {
                    line += before[counted..].matches('\n').count();
                    counted = found.start();
                    hits.push((*kind, place(line)));
                }
                // 外れたら、次の文字から探し直す。
                from = found.start() + inside.chars().next().map_or(1, char::len_utf8);
            }
        }
    }

    /// 名前や題のような、一行の文。
    pub(crate) fn line(&self, text: &str) -> Vec<Kind> {
        let hits = self.lines(&text.replace(['\n', '\r'], " "));
        let mut kinds: Vec<Kind> = hits.into_iter().map(|(kind, _)| kind).collect();
        kinds.dedup();
        kinds
    }

    /// 鍵か、鍵らしい長い文字列が入っているか。見つける決まりより、広く当てる。`%XX` の書き方も戻して見る。
    ///
    /// 送り先のURLの、名前の所に書いた鍵を見つけるために使う。
    pub fn holds_key(&self, text: &str) -> bool {
        let plain = decode::unescaped(text);
        [Some(text), plain.as_deref()]
            .into_iter()
            .flatten()
            .any(|text| self.shapes.hides(text))
    }

    /// 形のはっきりした鍵が入っているか。いつもの見つける決まりで見る。`%XX` の書き方も戻して見る。
    pub fn finds_key(&self, text: &str) -> bool {
        let plain = decode::unescaped(text);
        [Some(text), plain.as_deref()]
            .into_iter()
            .flatten()
            .any(|text| self.line(text).contains(&Kind::Key))
    }

    /// 出してよい名前にする。見つける決まりより、広く伏せる。
    pub(crate) fn shown(&self, name: &str) -> Name {
        if !self.line(name).is_empty() || self.shapes.hides(name) {
            return Name::Hidden;
        }
        Name::Shown(name.replace(char::is_control, "?"))
    }

    pub(crate) fn is_conversation(&self, text: &str) -> bool {
        // 全部の決まりに当てる前に、項目の名前で絞る。
        [
            "\"sessionId\"",
            "\"thread_events\"",
            "\"thread_id\"",
            "\"session_id\"",
        ]
        .iter()
        .any(|key| text.contains(key))
            && self
                .shapes
                .file("", text.as_bytes())
                .iter()
                .any(|(kind, _)| *kind == "会話の記録")
    }

    /// 差分を画面に出すとき、見つけたもののある行を伏せる。
    ///
    /// 鍵の本体のように続く行は、終わりの行まで伏せる。
    pub fn veil(&self, text: &str) -> String {
        const SIGN: &str = "［伏せた行］";
        let lines = text.split_inclusive('\n').zip(self.hidden_lines(text));
        let shown = lines.map(|(line, hidden)| match hidden {
            true if line.ends_with('\n') => [SIGN, "\n"].concat(),
            true => SIGN.into(),
            false => line.into(),
        });
        shown.collect()
    }

    /// `split_inclusive('\n')` で分けた行ごとに、伏せるか。検査で見つけるもののほかに、会話の記録で伏せる
    /// 秘密らしいものも伏せる。
    pub(crate) fn hidden_lines(&self, text: &str) -> Vec<bool> {
        let hits: HashSet<usize> = self.lines(text).into_iter().map(|(_, line)| line).collect();
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let secret = acz_rules::veil_parts(&lines);
        let mut within = false;
        let each = lines.iter().zip(secret).enumerate();
        each.map(|(at, (line, veiled))| {
            let found = hits.contains(&at) || veiled != *line;
            within |= line.contains("-----BEGIN ") && found;
            let hidden = within || found;
            within &= !line.contains("-----END ");
            hidden
        })
        .collect()
    }
}

/// 語を、書き方の違いを許す式にする。使えない語は `None`。
fn pattern(word: &str) -> Option<String> {
    let folded = fold(word.trim());
    let letters = folded.chars().filter(|c| c.is_alphanumeric()).count();
    let ascii = folded.is_ascii();
    if letters == 0 || (ascii && letters < 2) || folded.contains(char::is_control) {
        return None;
    }
    // 名前の間の空白は、`-` や `_` に替わるか、なくなることがある。
    let parts: Vec<String> = folded.split_whitespace().map(regex::escape).collect();
    Some(format!("(?i){}", parts.join(r"[\s_.・\-]{0,2}")))
}

/// 前後の文字から、別の語の一部ではないと言えるか。
///
/// 英字は、続きの英字があれば別の語とみなす。ただし、`makeName` のような大文字の変わり目では切る。
/// 片仮名は片仮名の続き、ハングルは前の続き、漢字の一字だけの語は漢字の続きがあれば、別の語とみなす。
/// 平仮名と二字からの漢字は、助詞や敬称が続くので、前後を問わない。
fn stands_alone(before: &str, word: &str, after: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let last = word.chars().next_back().unwrap_or(first);
    let (previous, next) = (before.chars().next_back(), after.chars().next());
    let single = word.chars().count() == 1;
    let left = previous.is_none_or(|p| {
        if first.is_ascii_alphabetic() && p.is_ascii_alphabetic() {
            let second = word.chars().nth(1).or(next);
            let head = first.is_ascii_uppercase() && second.is_some_and(|c| c.is_ascii_lowercase());
            head || first.is_ascii_uppercase() && p.is_ascii_lowercase()
        } else {
            !(first.is_ascii_digit() && p.is_ascii_digit()
                || katakana(first) && katakana(p)
                || hangul(first) && hangul(p)
                || single && kanji(first) && kanji(p))
        }
    });
    let right = next.is_none_or(|n| {
        if last.is_ascii_alphabetic() && n.is_ascii_alphabetic() {
            last.is_ascii_lowercase() && n.is_ascii_uppercase()
        } else {
            !(last.is_ascii_digit() && n.is_ascii_digit()
                || katakana(last) && katakana(n)
                || single && kanji(last) && kanji(n))
        }
    });
    left && right
}

fn katakana(c: char) -> bool {
    matches!(c, 'ァ'..='ヺ' | 'ー')
}

fn hangul(c: char) -> bool {
    matches!(c, '가'..='힣')
}

fn kanji(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9FFF}' | '々')
}

/// 半角カナ U+FF61..U+FF9F に対応する、全角の文字。
const KANA: &str = "。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン\u{3099}\u{309A}";

/// 全角と半角、分かれた濁点をそろえる。大文字と小文字は残し、行の数は変えない。
fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_string();
    }
    let kana: Vec<char> = KANA.chars().collect();
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let c = match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{FF61}'..='\u{FF9F}' => kana.get(c as usize - 0xFF61).copied().unwrap_or(c),
            '\u{3000}' | '\u{A0}' => ' ',
            // 見えない文字を挟んで、語を分けたもの。
            '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{AD}' => continue,
            _ => c,
        };
        let joined = match c {
            '\u{3099}' | '\u{309A}' => out.chars().next_back().and_then(|base| voiced(base, c)),
            _ => None,
        };
        if joined.is_some() {
            out.pop();
        }
        out.push(joined.unwrap_or(c));
    }
    out
}

/// 濁点か半濁点を、前のかなと合わせる。
fn voiced(base: char, mark: char) -> Option<char> {
    const HA: &str = "はひふへほハヒフヘホ";
    const KA_TO_HO: &str =
        "かきくけこさしすせそたちつてとはひふへほカキクケコサシスセソタチツテトハヒフヘホ";
    let step = match (base, mark) {
        ('ウ', '\u{3099}') => return Some('ヴ'),
        (_, '\u{309A}') if HA.contains(base) => 2,
        (_, '\u{3099}') if KA_TO_HO.contains(base) => 1,
        _ => return None,
    };
    char::from_u32(base as u32 + step)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finder(words: &[&str]) -> Finder {
        let words = words.iter().map(|w| (WordKind::Personal, w.to_string()));
        Finder::new(words, ["me@example.test".to_string()]).unwrap()
    }

    #[test]
    fn a_word_is_found_in_every_width_case_and_joint() {
        let finder = finder(&[
            "Zorb Quill",
            "架空 太郎",
            "ガンマ",
            "가나",
            "zorb@example.test",
        ]);
        for text in [
            "zorb quill",
            "ZORB-QUILL",
            "src/zorb_quill/a",
            "zorbquill",
            "ＺＯＲＢ　Ｑｕｉｌｌ",
            "getZorbQuillName",
            "zorb.quill2",
            "架空太郎さん",
            "私は架空　太郎です",
            "ｶﾞﾝﾏ",
            "カ\u{3099}ンマ線",
            "가나는",
            "zorb@example.test",
            "架\u{200b}空太郎",
            r#"{"name": "\u67b6\u7a7a\u592a\u90ce"}"#,
            "https://example.test/?q=%E6%9E%B6%E7%A9%BA%E5%A4%AA%E9%83%8E",
        ] {
            assert_eq!(finder.line(text), [Kind::Personal], "{text}");
        }
        for text in [
            "azorb quill",
            "zorb quilling",
            "zorb",
            "架空",
            "ガンマン",
            "シガンマ",
            "다가나",
            "myzorb@example.test",
        ] {
            assert!(finder.line(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn a_short_word_does_not_hit_inside_another() {
        let finder = finder(&["ren", "林", "7a", "ハク"]);
        for text in [
            "children",
            "render",
            "Renault",
            "森林",
            "林道",
            "17a",
            "ハクサイ",
        ] {
            assert!(finder.line(text).is_empty(), "{text}");
        }
        for text in [
            "ren",
            "by ren.",
            "ren01",
            "isRen",
            "林です",
            "「林」",
            "ハクは",
        ] {
            assert_eq!(finder.line(text), [Kind::Personal], "{text}");
        }
    }

    #[test]
    fn lines_are_counted_and_nothing_but_the_kind_comes_back() {
        let finder = finder(&["Zorb"]);
        let key = ["ghp_", &"a1".repeat(18)].concat();
        let home = ["C:/Us", "ers/quill/x"].concat();
        let text = format!("a\nzorb zorb\n\n{key} Zorb\n{home}\n");
        assert_eq!(
            finder.lines(&text),
            [
                (Kind::Personal, 1),
                (Kind::Key, 3),
                (Kind::Personal, 3),
                (Kind::AbsolutePath, 4)
            ]
        );
        // 探す語にないアドレスは、数えない。
        assert!(finder.lines("someone@corp.example").is_empty());
    }

    #[test]
    fn unusable_words_are_refused_by_position() {
        for word in ["", "  ", "--", "a", "a\nb"] {
            let words = [
                (WordKind::Video, "ok name".into()),
                (WordKind::Video, word.into()),
            ];
            let refused = Finder::new(words, []).unwrap_err();
            assert_eq!(refused.at, 1);
        }
        assert!(!format!("{:?}", finder(&["Zorb"])).contains("Zorb"));
    }

    #[test]
    fn found_lines_are_veiled_with_the_whole_key() {
        let finder = finder(&["Zorb"]);
        let begin = ["-----BEGIN RSA PRIVATE", " KEY-----"].concat();
        let text = format!("+a\n+Zorb\n{begin}\nAAAA\n-----END X-----\n b");
        let veiled = finder.veil(&text);
        let sign = "［伏せた行］\n";
        assert_eq!(veiled, format!("+a\n{sign}{sign}{sign}{sign} b"));
    }

    #[test]
    fn a_key_in_the_place_of_a_name_is_noticed() {
        let finder = finder(&[]);
        let key = ["ghp_", &"a1".repeat(18)].concat();
        for text in [key.as_str(), &key.replace('_', "%5F"), &"q7".repeat(13)] {
            assert!(finder.holds_key(text));
        }
        for text in ["git", "quill", "my-organization", "zorb01"] {
            assert!(!finder.holds_key(text), "{text}");
        }
    }

    #[test]
    fn names_are_shown_only_when_they_hold_nothing() {
        let finder = finder(&["Zorb"]);
        assert_eq!(finder.shown("src/a.rs"), Name::Shown("src/a.rs".into()));
        assert_eq!(finder.shown("a\u{7}\n.rs"), Name::Shown("a??.rs".into()));
        assert_eq!(finder.shown("notes/zorb.md"), Name::Hidden);
        assert_eq!(finder.shown(&"a1b2c3d4e5".repeat(3)), Name::Hidden);
    }
}
