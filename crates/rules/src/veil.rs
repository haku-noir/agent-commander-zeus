//! 秘密らしい文字列を伏せる（9章、製品間の約束6章）。保存する前と、ほかの製品に返す前の、どちらもここを通す。
//!
//! 鍵の形をした語、`password=…` のような値、`Bearer` の次の語、PEMの鍵の本体を対象にする。

use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

/// 伏せた所に置く文字列。
pub const VEIL: &str = "[伏せた値]";

const NAMES: [&str; 8] = [
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "api-key",
    "authorization",
];
const HEADS: [&str; 10] = [
    "sk-",
    "ghp_",
    "gho_",
    "ghs_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "AKIA",
    "AIza",
];
const QUOTES: &str = "\"'`,;()[]{}";

fn names_a_secret(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    NAMES.iter().any(|word| key.contains(word))
}

fn in_a_key(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// 語の中の、鍵の形をした所。空白を挟まない文章（「鍵はghp_…です」）の中でも見つける。
fn key_in(word: &str) -> Option<Range<usize>> {
    let trimmed = word.trim_matches(|c| QUOTES.contains(c));
    if trimmed.starts_with("-----BEGIN") {
        return Some(0..word.len());
    }
    HEADS.iter().find_map(|head| {
        word.match_indices(head).find_map(|(at, _)| {
            let rest = &word[at..];
            let end = at + rest.find(|c| !in_a_key(c)).unwrap_or(rest.len());
            let begins = !word[..at].ends_with(in_a_key);
            if !begins || end - at < head.len() + 8 {
                return None;
            }
            // 語が鍵だけなら、囲みごと伏せる
            Some(if trimmed.starts_with(head) {
                0..word.len()
            } else {
                at..end
            })
        })
    })
}

/// `password = …` や `"token": "…"` のように、名前と空白で離れた値か。文章と見分けるため、引用符があるか、
/// 数字の入った長い英数字だけを当てる。
fn looks_like_a_value(word: &str) -> bool {
    let plain = word.trim_matches(|c| QUOTES.contains(c));
    // もう伏せてある
    if word.contains(VEIL) {
        return false;
    }
    let quoted = word.starts_with(['"', '\'']) && !plain.is_empty();
    quoted || plain.len() >= 8 && plain.is_ascii() && plain.contains(|c: char| c.is_ascii_digit())
}

/// 空白で区切った語と、始まりの位置。
fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let all = text.split(char::is_whitespace);
    all.map(|word| (word.as_ptr() as usize - text.as_ptr() as usize, word))
        .filter(|(_, word)| !word.is_empty())
}

/// PEMの鍵の、始まりから終わりの行まで。終わりがなければ、文章の終わりまで。
fn pem(text: &str) -> Vec<Range<usize>> {
    const END: &str = "-----END ";
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find("-----BEGIN ").map(|at| from + at) {
        let line = text[at..].lines().next().unwrap_or_default();
        // 名前だけを話している文は、鍵の本体ではない
        if !line.contains("PRIVATE KEY-----") {
            from = at + 5;
            continue;
        }
        let end = text[at..].find(END).map(|end| {
            let after = at + end + END.len();
            let close = text[after..].find("-----");
            close.map_or(text.len(), |close| after + close + 5)
        });
        let end = end.unwrap_or(text.len());
        found.push(at..end);
        from = end;
    }
    found
}

/// 伏せる所。始まりの順に並び、重ならない。
fn spans(text: &str) -> Vec<Range<usize>> {
    let mut found = pem(text);
    for (start, line) in text.split('\n').scan(0, |next, line| {
        let start = *next;
        *next += line.len() + 1;
        Some((start, line))
    }) {
        let (mut bearer, mut named) = (false, false);
        for (at, word) in words(line) {
            let at = start + at;
            let pair = word.split_once(['=', ':']);
            let whole = 0..word.len();
            let hidden = if core::mem::take(&mut bearer) {
                Some(whole)
            } else if named && looks_like_a_value(word) {
                let inside = word.trim_matches(|c| QUOTES.contains(c));
                let from = inside.as_ptr() as usize - word.as_ptr() as usize;
                Some(from..from + inside.len())
            } else if let Some(key) = key_in(word) {
                Some(key)
            } else {
                pair.filter(|(key, value)| !value.is_empty() && names_a_secret(key))
                    .map(|(key, _)| key.len() + 1..word.len())
            };
            bearer = word.eq_ignore_ascii_case("bearer");
            // `token:` と `token =` の次の語。`=` だけの語は、前の名前を引き継ぐ
            named = match word {
                "=" | ":" => named,
                _ => names_a_secret(word) && pair.is_none_or(|(_, value)| value.is_empty()),
            };
            found.extend(hidden.map(|own| at + own.start..at + own.end));
        }
    }
    found.sort_by_key(|own| own.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for own in found {
        match merged.last_mut() {
            Some(last) if own.start < last.end => last.end = last.end.max(own.end),
            _ => merged.push(own),
        }
    }
    merged
}

/// 秘密らしい文字列を [`VEIL`] に替える。
pub fn veil(text: &str) -> String {
    veil_parts(&[text]).concat()
}

/// 切れ切れに保存した一つの文章を、つないで見て伏せる。切れ目にかかる鍵は、始まりのある部分に置き、続きは消す。
pub fn veil_parts(parts: &[&str]) -> Vec<String> {
    let whole = parts.concat();
    let spans = spans(&whole);
    let mut start = 0;
    let each = parts.iter().map(|part| {
        let (from, to) = (start, start + part.len());
        start = to;
        let mut shown = String::with_capacity(part.len());
        let mut at = from;
        for own in spans.iter().filter(|own| own.start < to && own.end > from) {
            if own.start >= from {
                shown.push_str(&whole[at..own.start]);
                shown.push_str(VEIL);
            }
            at = own.end.min(to);
        }
        shown.push_str(&whole[at..to]);
        shown
    });
    each.collect()
}
