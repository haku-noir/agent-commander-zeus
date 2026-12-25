//! `acz now`。今の仕事（Task、現在地、当てはまる知識）を取り直す（docs/DETAIL.md 8章）。

use std::process::ExitCode;

use acz_rules::Reader as For;
use acz_store::AiValue;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::args::Args;
use crate::ask;
use crate::reply::{self, Denied};
use crate::terminal::Refused;
use crate::value_file::ValueFile;

pub const NOW_PATH: &str = "/agent/v1/now";

const USAGE: &str = "使い方:
  acz now
今の仕事を取り直す：Task、現在地、当てはまる知識。圧縮で忘れたときや、変わったか確かめたいときに使う。
付けられる指定: [--for ai:<プロバイダ>|ai] [--space main] [--json]";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Now {
    /// 読んだことを、会話の値のファイルに残せない。
    pub untold: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Shown {
    /// `text` が渡す文、`note` が現在地の版。
    pub data: Value,
    /// 返したものと、その値。`acz` が、出す前に、会話の値のファイルへ書く。
    pub shown: Vec<(String, String)>,
}

pub fn run(args: &[String]) -> Option<ExitCode> {
    let args = Args::split(args);
    if args.words.first() != Some(&"now") {
        return None;
    }
    if args.has("--help") || args.has("-h") {
        println!("{USAGE}");
        return Some(ExitCode::SUCCESS);
    }
    let answer = now(&args);
    if let (Ok(found), false) = (&answer, args.has("--json")) {
        // 読むための文なので、JSONの書き方にしない
        println!("{}", found.data["text"].as_str().unwrap_or_default());
        for warning in &found.warnings {
            eprintln!("{}: {}", warning.code, warning.message);
        }
        return Some(ExitCode::SUCCESS);
    }
    Some(reply::show(&args, answer))
}

fn now(args: &Args<'_>) -> Result<reply::Answer, Denied> {
    ask::check_look(args, &[], USAGE)?;
    if args.words.len() != 1 {
        return Err(Refused("invalid_input", USAGE.into()).into());
    }
    let mut ask = Now { untold: false };
    let mut found: Shown = ask::look(NOW_PATH, args, &ask)?;
    let mut warnings = vec![];
    if let Some(file) = ValueFile::given(&For::AnyAi)
        && !file.tell(&values(&found)?)
    {
        // 残せないなら、どこにも送れるものだけを、読み直して返す
        ask.untold = true;
        found = ask::look(NOW_PATH, args, &ask)?;
        warnings.push(ValueFile::failed().into());
    }
    Ok(reply::Answer {
        data: found.data,
        warnings,
        more: reply::no_more(),
    })
}

fn values(found: &Shown) -> Result<Vec<(String, AiValue)>, Refused> {
    let read = |(one, value): &(String, String)| Some((one.clone(), value.parse().ok()?));
    let all: Option<Vec<_>> = found.shown.iter().map(read).collect();
    all.ok_or_else(|| Refused("internal", "サーバーの返事を読めない".into()))
}
