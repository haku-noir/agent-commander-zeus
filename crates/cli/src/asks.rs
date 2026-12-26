//! `acz ask`、`acz notify`（docs/DETAIL.md 5章「利用者に尋ねる、知らせる」）。
//!
//! どちらも、呼んだらすぐ返る。問いの答えは、次の入力で届く。

use std::process::ExitCode;

use serde::{Deserialize, Serialize};

use crate::args::Args;
use crate::ask::{Done, Told, body, change, check, show};
use crate::reply::Denied;
use crate::terminal::Refused;

pub const ASK_PATH: &str = "/agent/v1/ask";
pub const NOTIFY_PATH: &str = "/agent/v1/notify";

const USAGE: &str = "使い方:
  acz ask --body <尋ねる文> [--choice <選べる答え>]…
  acz notify --body <知らせる文>
ask は、すぐに返る。応答を終えて待つと、利用者の答えが、次の入力で届く。
長い文は、--body の代わりに、--input <ファイル> か --input -（標準入力）で渡す。
どれにも付けられる指定: [--op <操作ID>] [--for ai:<プロバイダ>|ai] [--space main] [--json]";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub body: String,
    /// 選べる答え。なくてもよい。利用者は、ほかの答えも書ける
    pub choices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Notify {
    pub body: String,
}

/// ここの操作の呼び出しなら、行う。
pub fn run(args: &[String]) -> Option<ExitCode> {
    let args = Args::split(args);
    let what = *args.words.first()?;
    if !["ask", "notify"].contains(&what) {
        return None;
    }
    if args.has("--help") || args.has("-h") {
        println!("{USAGE}");
        return Some(ExitCode::SUCCESS);
    }
    Some(match what {
        "ask" => show(&args, ask(&args), |told| {
            words("尋ねた。答えは、次の入力で届く。応答を終えて待つ", told)
        }),
        _ => show(&args, notify(&args), |told| words("知らせた", told)),
    })
}

fn words(what: &str, told: &Told) -> String {
    match told.again {
        true => format!("{what}（前に受けた操作の送り直し。もう一度は行っていない）"),
        false => what.into(),
    }
}

fn usage(say: &str) -> Refused {
    Refused("invalid_input", format!("{say}\n{USAGE}"))
}

/// 共通の確かめと、本文
fn text(args: &Args<'_>, more: &[&str]) -> Result<String, Refused> {
    let more = [&["--as", "--body", "--input"], more].concat();
    check(args, &more, USAGE)?;
    if args.words.len() != 1 {
        return Err(usage("文は、`--body` か `--input` で渡す"));
    }
    body(args, USAGE)?.ok_or_else(|| usage("文がない"))
}

fn ask(args: &Args<'_>) -> Result<Done, Denied> {
    let body = text(args, &["--choice"])?;
    let choices = args.values("--choice").into_iter().map(Into::into);
    let ask = Question {
        body,
        choices: choices.collect(),
    };
    change(ASK_PATH, args, args.value("--as"), ask)
}

fn notify(args: &Args<'_>) -> Result<Done, Denied> {
    let body = text(args, &[])?;
    change(NOTIFY_PATH, args, args.value("--as"), Notify { body })
}
