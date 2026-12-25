//! ACP（Agent Client Protocol）のクライアント（[`link`]）。
//!
//! ACP で話すエージェント（`agy acp --stdio`）を子プロセスとして起動し、標準入出力の上で
//! 改行区切りの JSON-RPC 2.0 をやり取りする。

pub mod link;
