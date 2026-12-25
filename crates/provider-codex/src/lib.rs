//! Codex との接続（[`link`]）。
//!
//! `codex app-server --stdio` を子プロセスとして起動し、標準入出力の上で改行区切りの
//! JSON-RPC をやり取りする。このサーバーのメッセージには `jsonrpc` の欄が無い。

pub mod link;
