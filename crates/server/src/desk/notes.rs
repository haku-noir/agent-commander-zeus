//! 現在地に書いてはいけない文字列の見分け（6章、ACZ-21）。保存する口は、どれもこれを
//! [`Writer::change_note`](acz_store::Writer::change_note) に渡す。

use std::sync::OnceLock;

use acz_guard::Finder;
use acz_provider_traits::link::EnvVars;

/// 秘密らしい文字列のある行。1から。
///
/// pushの検査で鍵とするものと、会話の記録で伏せるものの、どちらかに当たれば秘密とみなす。
pub fn key_lines(text: &str) -> Vec<usize> {
    static FINDER: OnceLock<Option<Finder>> = OnceLock::new();
    let finder = FINDER.get_or_init(|| Finder::new([], []).ok());
    // 検査を作れなければ、書かせない側に倒す
    let is_key = |row: &str| finder.as_ref().is_none_or(|finder| finder.finds_key(row));
    let is_veiled = |row: &str| EnvVars::default().redact(row) != row;
    let rows = text.split('\n').enumerate();
    rows.filter(|(_, row)| is_key(row) || is_veiled(row))
        .map(|(at, _)| at + 1)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_that_look_like_secrets_are_found() {
        let key = format!("ghp_{}", "a1B2".repeat(9));
        for (text, lines) in [
            (format!("一行目\n鍵は {key}\n三行目"), vec![2]),
            (format!("%67hp_{}", "a1B2".repeat(9)), vec![1]),
            (
                "password=架空の値\n\nAuthorization: Bearer abc.def".into(),
                vec![1, 3],
            ),
            (
                format!("-----BEGIN RSA {} KEY-----\nMIIB", "PRIVATE"),
                vec![1],
            ),
        ] {
            assert_eq!(key_lines(&text), lines, "{text}");
        }
        for text in [
            "トークンの上限は 48000。password は書かない",
            "コミット 6fd1299b8c0d4e5f60718293a4b5c6d7e8f90123 で直した",
            "wmh:decision/01ARZ3NDEKTSV4RRFFQ69G5FAV、docs/DETAIL.md の6章",
            "token: 使用量を見る",
        ] {
            assert!(key_lines(text).is_empty(), "{text}");
        }
    }
}
