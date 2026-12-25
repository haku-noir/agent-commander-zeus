//! 鍵らしい文字列を伏せる。

fn is_secret_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "api-key",
        "authorization",
    ]
    .iter()
    .any(|word| key.contains(word))
}

fn looks_like_secret(word: &str) -> bool {
    const PREFIXES: &[&str] = &[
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
    let trimmed = word.trim_matches(|c: char| "\"'`,;()[]{}".contains(c));
    PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix) && trimmed.len() >= prefix.len() + 8)
        || trimmed.starts_with("-----BEGIN")
}

/// 秘密らしい文字列を伏せる。鍵の形をした語と、`password=...` のような値を対象にする。
pub(super) fn redact_secrets(text: &str) -> String {
    const MASK: &str = "[伏せた値]";
    let mut out = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let mut after_bearer = false;
        for (position, word) in line.split(' ').enumerate() {
            if position > 0 {
                out.push(' ');
            }
            let is_token = std::mem::take(&mut after_bearer) && !word.is_empty();
            let masked = if is_token || looks_like_secret(word) {
                MASK.to_string()
            } else if let Some((key, value)) = word.split_once(['=', ':'])
                && !value.is_empty()
                && is_secret_key(key)
            {
                format!("{key}{}{MASK}", &word[key.len()..key.len() + 1])
            } else {
                word.to_string()
            };
            after_bearer = word.eq_ignore_ascii_case("bearer");
            out.push_str(&masked);
        }
    }
    out
}
