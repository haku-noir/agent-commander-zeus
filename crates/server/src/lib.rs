//! ACZのサーバー。中身は `desk`、入口の検査は `guard`。
//!
//! 待ち受けは `127.0.0.1` だけ。Tailscaleの口も、Tailscale Serveから転送されたものだけを、このPCの中で受ける。

pub mod desk;
mod guard;
