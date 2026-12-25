//! `acz send`、`acz reply`、`acz withdraw`（docs/DETAIL.md 5章「エージェントが使う操作」）。
//!
//! 権限、番、段階は、サーバーが確かめる。ここでは、引数と本文を読むだけ。

use std::io::Read;
use std::process::ExitCode;

use serde::{Deserialize, Serialize};

use crate::args::Args;
use crate::ask::{Done, Told, change, check, show};
use crate::reply::Denied;
use crate::terminal::Refused;

pub const SEND_PATH: &str = "/agent/v1/send";
pub const REPLY_PATH: &str = "/agent/v1/reply";
pub const WITHDRAW_PATH: &str = "/agent/v1/withdraw";

const USAGE: &str = "使い方:
  acz send --to <会話> --kind request|question|notice [--confirm] --body <本文>
  acz reply <メッセージ> --as accept|question|answer|decline|result --body <本文>
  acz withdraw <メッセージ>
長い本文は、--body の代わりに、--input <ファイル> か --input -（標準入力）で渡す。引き受け（accept）では省ける。
--confirm を付けた依頼では、相手は、着手の前に、理解したことを質問として返す。
どれにも付けられる指定: [--op <操作ID>] [--for ai:<プロバイダ>|ai] [--space main] [--json]";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Request,
    Question,
    Notice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum As {
    Accept,
    Question,
    Answer,
    Decline,
    Result,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Send {
    /// 会話の番号。
    pub to: String,
    pub kind: Kind,
    /// 着手の前に、理解を返してもらう。依頼だけ。
    pub confirm: bool,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    /// 依頼か質問の番号。
    pub message: String,
    #[serde(rename = "as")]
    pub how: As,
    /// 引き受けだけは、空でよい。
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Withdraw {
    pub message: String,
}

/// ここの操作の呼び出しなら、行う。
pub fn run(args: &[String]) -> Option<ExitCode> {
    let args = Args::split(args);
    let act = match *args.words.first()? {
        "send" => send,
        "reply" => reply,
        "withdraw" => withdraw,
        _ => return None,
    };
    if args.has("--help") || args.has("-h") {
        println!("{USAGE}");
        return Some(ExitCode::SUCCESS);
    }
    Some(show(&args, act(&args), words))
}

fn words(told: &Told) -> String {
    // 初めの一つが、送ったか、返した先のメッセージ。返信の行は、エージェントが使うことがない
    let first = told.items.first();
    let first = first.map_or("", |item| item.reference.as_str());
    let again = match told.again {
        true => "（前に受けた操作の送り直し。もう一度は行っていない）",
        false => "",
    };
    format!("受け付けた：{first}{again}")
}

fn usage(say: &str) -> Refused {
    Refused("invalid_input", format!("{say}\n{USAGE}"))
}

/// `acz:<種類>/<番号>` か、番号だけ。
fn number(text: &str, kind: &str) -> String {
    let own = text
        .strip_prefix("acz:")
        .and_then(|rest| rest.strip_prefix(kind));
    let own = own.and_then(|rest| rest.strip_prefix('/'));
    own.unwrap_or(text).into()
}

/// 名前を、口に渡す値にする。
fn named<T: serde::de::DeserializeOwned>(text: Option<&str>, say: &str) -> Result<T, Refused> {
    let found = text.and_then(|text| serde_json::from_value(text.into()).ok());
    found.ok_or_else(|| usage(say))
}

/// 本文。渡していなければ `None`。
fn body(args: &Args<'_>) -> Result<Option<String>, Refused> {
    let bytes = match (args.value("--body"), args.value("--input")) {
        (None, None) => return Ok(None),
        (Some(_), Some(_)) => return Err(usage("本文の渡し方は、どちらか一つ")),
        (Some(text), None) => text.as_bytes().to_vec(),
        (None, Some("-")) => {
            let mut all = vec![];
            let read = std::io::stdin().lock().read_to_end(&mut all);
            read.map_err(|_| usage("標準入力を読めない"))?;
            all
        }
        (None, Some(file)) => std::fs::read(file).map_err(|_| usage("本文のファイルを読めない"))?,
    };
    let wrong = |_| usage("本文が、UTF-8の文字ではない");
    let text = String::from_utf8(bytes).map_err(wrong)?;
    let text = text.trim_start_matches('\u{feff}');
    match text.trim().is_empty() {
        true => Err(usage("本文が空")),
        false => Ok(Some(text.into())),
    }
}

fn send(args: &Args<'_>) -> Result<Done, Denied> {
    if args.has("--task") {
        let say = "WMHにつないでいないので、Taskの参照は付けられない";
        return Err(Refused("unsupported", say.into()).into());
    }
    let more = ["--as", "--to", "--kind", "--confirm", "--body", "--input"];
    check(args, &more, USAGE)?;
    if args.words.len() != 1 {
        return Err(usage("本文は、`--body` か `--input` で渡す").into());
    }
    let kind = named(
        args.value("--kind"),
        "`--kind` は、request、question、notice のどれか",
    )?;
    let confirm = args.has("--confirm");
    if confirm && kind != Kind::Request {
        return Err(usage("`--confirm` を付けられるのは、依頼だけ").into());
    }
    let to = args
        .value("--to")
        .ok_or_else(|| usage("`--to` で、相手の会話を示す"))?;
    let ask = Send {
        to: number(to, "thread"),
        kind,
        confirm,
        body: body(args)?.ok_or_else(|| usage("本文がない"))?,
    };
    change(SEND_PATH, args, args.value("--as"), ask)
}

/// 語の二つ目の、メッセージの番号。
fn message(args: &Args<'_>) -> Result<String, Refused> {
    match args.words[..] {
        [_, message] => Ok(number(message, "message")),
        _ => Err(usage("メッセージの番号を、一つ書く")),
    }
}

/// ここの `--as` は、返信の種類。名乗りには使わない。
fn reply(args: &Args<'_>) -> Result<Done, Denied> {
    check(args, &["--as", "--body", "--input"], USAGE)?;
    let say = "`--as` は、accept、question、answer、decline、result のどれか";
    let how = named(args.value("--as"), say)?;
    let message = message(args)?;
    let body = body(args)?;
    if body.is_none() && how != As::Accept {
        return Err(usage("本文がない").into());
    }
    let ask = Reply {
        message,
        how,
        body: body.unwrap_or_default(),
    };
    change(REPLY_PATH, args, None, ask)
}

fn withdraw(args: &Args<'_>) -> Result<Done, Denied> {
    check(args, &["--as"], USAGE)?;
    let message = message(args)?;
    change(
        WITHDRAW_PATH,
        args,
        args.value("--as"),
        Withdraw { message },
    )
}
