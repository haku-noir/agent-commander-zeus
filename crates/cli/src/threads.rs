//! `acz thread start`、`start-without-actor`、`stop`、`status`（docs/DETAIL.md 5章「エージェントが使う操作」）。
//!
//! `acz thread read` は、サーバーが止まっていても読めるように、別に置く（`read`）。

use std::process::ExitCode;

use acz_rules::Reader as For;
use acz_store::AiValue;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::args::Args;
use crate::ask::{self, Done, Told, body, change, number, show};
use crate::reply::{self, Denied};
use crate::terminal::Refused;
use crate::value_file::ValueFile;

pub const START_PATH: &str = "/agent/v1/thread/start";
pub const WITHOUT_PATH: &str = "/agent/v1/thread/start-without-actor";
pub const STOP_PATH: &str = "/agent/v1/thread/stop";
pub const STATUS_PATH: &str = "/agent/v1/thread/status";

const USAGE: &str = "使い方:
  acz thread start --profile <名前> --body <最初の依頼> [--workspace <作業場所>] [--provider <プロバイダ>]
                   [--title <題>] [--actor new|none|<担当>] [--actor-name <名前>] [--confirm]
  acz thread start --continue <会話> --body <次の依頼> …      その会話を止め、同じ担当で、新しい会話が続ける
  acz thread start --replace <会話> --body <次の依頼> …       その会話を止め、別の担当で、新しい会話が続ける
  acz thread start-without-actor <会話>
  acz thread stop <会話>
  acz thread status [<会話>] [--limit <件数>] [--after <続き>]
  acz thread read …（使い方は acz thread read --help）
作業場所を省くと、今の作業場所。プロバイダを省くと、Profileの値、なければ、今の会話と同じもの。
担当を省くと、WMHにつないでいるときは、新しい担当を登録する。<担当> は、自分が前に起動した会話の、空いている担当
（wmh:actor/<ID>）。登録の結果が分かるまで、起動した会話は始まらない。待たずに担当なしで始めるなら
start-without-actor。
--continue と --replace で指せるのは、自分が起動した会話。--profile、--workspace、--provider を省くと、その会話と同じ。
終わっていない依頼と質問は、新しい会話へ移る。失われるものか残るものがあれば、初めは断って示すので、よければ --accept
を付ける。
長い依頼は、--body の代わりに、--input <ファイル> か --input -（標準入力）で渡す。
どれにも付けられる指定: [--for ai:<プロバイダ>|ai] [--space main] [--json]。変える操作には [--op <操作ID>] も";
/// `--limit` を省いたときの件数
const USUAL: u64 = 50;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    /// Profileの名前。続けるか替えるときだけ、省ける。
    pub profile: Option<String>,
    /// 作業場所の番号。書かなければ、起動する会話と同じ。
    pub workspace: Option<String>,
    pub provider: Option<String>,
    /// 書かなければ、依頼の初めの行から付ける。
    pub title: Option<String>,
    /// `new`、`none`、`wmh:actor/<ID>`。書かなければ、WMHにつないでいるときは `new`、いないときは `none`。
    pub actor: Option<String>,
    /// 新しい担当の名前。書かなければ、Profileの名前に番号を付ける。
    pub actor_name: Option<String>,
    pub confirm: bool,
    /// 同じ担当で続ける、前の会話。
    pub continues: Option<String>,
    /// 担当を替えて続ける、前の会話。
    pub replaces: Option<String>,
    /// 失われるものと残るものを、承知した。
    pub accept: bool,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Without {
    pub thread: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stop {
    pub thread: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    /// 書けば、その会話だけ。
    pub thread: Option<String>,
    pub limit: u64,
    pub after: Option<String>,
    /// 読んだことを、会話の値のファイルに残せない。
    pub untold: bool,
}

/// 様子の答え。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Shown {
    pub data: Value,
    pub withheld: Option<u64>,
    pub limited: u64,
    pub next: Option<String>,
    /// 題を返した会話と、その値。`acz` が、出す前に、会話の値のファイルへ書く。
    pub shown: Vec<(String, String)>,
}

/// ここの操作の呼び出しなら、行う。
pub fn run(args: &[String]) -> Option<ExitCode> {
    let args = Args::split(args);
    let ["thread", what, ..] = args.words[..] else {
        return None;
    };
    if !["start", "start-without-actor", "stop", "status"].contains(&what) {
        return None;
    }
    if args.has("--help") || args.has("-h") {
        println!("{USAGE}");
        return Some(ExitCode::SUCCESS);
    }
    Some(match what {
        "start" => show(&args, start(&args), |told| words("起動した", told)),
        "start-without-actor" => show(&args, without(&args), |told| {
            words("担当なしで始める", told)
        }),
        "stop" => show(&args, stop(&args), |told| words("止めた", told)),
        _ => reply::show(&args, status(&args)),
    })
}

fn words(what: &str, told: &Told) -> String {
    let first = told.items.first();
    let first = first.map_or("", |item| item.reference.as_str());
    let again = match told.again {
        true => "（前に受けた操作の送り直し。もう一度は行っていない）",
        false => "",
    };
    format!("{what}：{first}{again}")
}

fn usage(say: &str) -> Refused {
    Refused("invalid_input", format!("{say}\n{USAGE}"))
}

fn start(args: &Args<'_>) -> Result<Done, Denied> {
    let more = [
        "--as",
        "--profile",
        "--workspace",
        "--provider",
        "--title",
        "--actor",
        "--actor-name",
        "--confirm",
        "--continue",
        "--replace",
        "--accept",
        "--body",
        "--input",
    ];
    ask::check(args, &more, USAGE)?;
    if args.words.len() != 2 {
        return Err(usage("依頼は、`--body` か `--input` で渡す").into());
    }
    let profile = args.value("--profile");
    let of = |name| args.value(name).map(|one| number(one, "thread"));
    let (continues, replaces) = (of("--continue"), of("--replace"));
    let succeeds = continues.is_some() || replaces.is_some();
    if profile.is_none() && !succeeds {
        return Err(usage("`--profile` で、役割の名前を示す").into());
    }
    if continues.is_some() && replaces.is_some() {
        return Err(usage("`--continue` と `--replace` は、どちらか一つ").into());
    }
    if args.has("--accept") && !succeeds {
        return Err(usage("`--accept` は、`--continue` か `--replace` と使う").into());
    }
    let ask = Start {
        profile: profile.map(Into::into),
        workspace: args
            .value("--workspace")
            .map(|one| number(one, "workspace")),
        provider: args.value("--provider").map(Into::into),
        title: args.value("--title").map(Into::into),
        actor: args.value("--actor").map(Into::into),
        actor_name: args.value("--actor-name").map(Into::into),
        confirm: args.has("--confirm"),
        continues,
        replaces,
        accept: args.has("--accept"),
        body: body(args, USAGE)?.ok_or_else(|| usage("依頼がない"))?,
    };
    change(START_PATH, args, args.value("--as"), ask)
}

/// 語の三つ目の、会話の番号。
fn thread(args: &Args<'_>) -> Result<Option<String>, Refused> {
    match args.words[..] {
        [_, _] => Ok(None),
        [_, _, thread] => Ok(Some(number(thread, "thread"))),
        _ => Err(usage("会話の番号は、一つだけ書く")),
    }
}

fn without(args: &Args<'_>) -> Result<Done, Denied> {
    ask::check(args, &["--as"], USAGE)?;
    let say = "担当なしで始める会話の番号を書く";
    let thread = thread(args)?.ok_or_else(|| usage(say))?;
    let ask = Without { thread };
    change(WITHOUT_PATH, args, args.value("--as"), ask)
}

fn stop(args: &Args<'_>) -> Result<Done, Denied> {
    ask::check(args, &["--as"], USAGE)?;
    let thread = thread(args)?.ok_or_else(|| usage("止める会話の番号を書く"))?;
    change(STOP_PATH, args, args.value("--as"), Stop { thread })
}

fn status(args: &Args<'_>) -> Result<reply::Answer, Denied> {
    ask::check_look(args, &["--limit", "--after"], USAGE)?;
    let limit = args.value("--limit").map(str::parse).transpose();
    let mut ask = Status {
        thread: thread(args)?,
        limit: limit
            .map_err(|_| usage("`--limit` は、1からの数で書く"))?
            .unwrap_or(USUAL),
        after: args.value("--after").map(|one| number(one, "thread")),
        untold: false,
    };
    if ask.thread.is_some() && (args.has("--limit") || args.has("--after")) {
        return Err(usage("一つの会話には、`--limit` と `--after` を付けられない").into());
    }
    let mut shown: Shown = ask::look(STATUS_PATH, args, &ask)?;
    let mut warnings = vec![];
    // 読む相手は、鍵の会話のプロバイダか、それより狭い `ai`。どちらもAI
    if let Some(file) = ValueFile::given(&For::AnyAi)
        && !file.tell(&values(&shown)?)
    {
        // 残せないなら、どこにも送れるものだけを、読み直して返す
        ask.untold = true;
        shown = ask::look(STATUS_PATH, args, &ask)?;
        warnings.push(ValueFile::failed().into());
    }
    let more = acz_store::More {
        limited: shown.limited,
        withheld: shown.withheld,
        next: shown.next,
    };
    Ok(reply::Answer {
        data: shown.data,
        warnings,
        more,
    })
}

fn values(shown: &Shown) -> Result<Vec<(String, AiValue)>, Refused> {
    let read = |(one, value): &(String, String)| Some((one.clone(), value.parse().ok()?));
    let all: Option<Vec<_>> = shown.shown.iter().map(read).collect();
    all.ok_or_else(|| Refused("internal", "サーバーの返事を読めない".into()))
}
