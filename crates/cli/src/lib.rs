//! 端末とGitから呼ぶ部品。
//!
//! - `acz`：利用者が端末で使う（`terminal`）。版は、ほかの製品も尋ねる（`version`）。
//!   会話を番号で指して読む操作は、ほかの製品とエージェントも使う（`read`）。
//! - `acz` の `send`、`reply`、`withdraw`：エージェントが、ほかの会話とやり取りする（`letters`）。
//!   ほかの会話の起動、停止、様子は `threads`。サーバーに頼む
//! - `acz workspace create`、`use`：エージェントが、worktreeを作る、移る（`workspaces`）。サーバーに頼む
//! - `acz` の `ask`、`notify`：エージェントが、利用者に尋ねる、知らせる（`asks`）。
//!   共通の部分は `ask`。
//! - `acz setup`：利用者が、初めの設定を端末で行う（`setup`）。動いているサーバーを呼ぶ。
//! - `acz redact`：利用者が、書いてしまった秘密を消す（`redact`）。サーバーの口も、同じ部品で答える。
//! - `acz backup`、`export`：利用者が、控えを作り、戻し、書き出す（`backup`）。控えと書き出しの口も、同じ部品。
//!   引数の読み方は `args`、返す形は `reply` に、一つずつ置く。
//! - `peers`：WMHとKBPの実行ファイルを呼ぶ部品。サーバーも使う。
//! - `everywhere`：3製品から、同じ文字列を消す。サーバーも使う。
//! - `sets`：3製品の控えを、一つの組にする。
//! - `git-remote-acz`：エージェントの `git push` を受けて、サーバーへ渡す（`push`）。

mod args;
pub mod ask;
pub mod asks;
pub mod backup;
pub mod everywhere;
pub mod fault;
pub mod letters;
pub mod note;
pub mod now;
pub mod peers;
pub mod push;
pub mod read;
pub mod redact;
mod reply;
pub mod sets;
pub mod setup;
pub mod terminal;
pub mod threads;
mod value_file;
pub mod version;
pub mod workspaces;

pub use reply::contract;

/// サーバーの、このPCの中の口。
pub const ENV_URL: &str = "ACZ_URL";
/// 会話の鍵。エージェントのプロセスにだけある。
pub const ENV_TOKEN: &str = "ACZ_TOKEN";

/// 接続先が、このPCの中か。鍵を外へ送らないように、送る前に確かめる。
pub fn is_loopback_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => authority
            .rsplit_once(':')
            .map_or(authority, |(host, _)| host),
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_urls_are_accepted() {
        assert!(is_loopback_url("http://127.0.0.1:4420"));
        assert!(is_loopback_url("http://localhost:4420/"));
        assert!(is_loopback_url("http://[::1]:4420"));
        assert!(!is_loopback_url("https://127.0.0.1:4420"));
        assert!(!is_loopback_url("http://example.com"));
        assert!(!is_loopback_url("http://127.0.0.1.example.com"));
        assert!(!is_loopback_url("http://127.0.0.1@example.com"));
        assert!(!is_loopback_url("http://192.168.1.10:4420"));
    }
}
