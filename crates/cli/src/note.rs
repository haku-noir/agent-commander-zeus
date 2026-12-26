//! `acz note`：自分の会話の現在地を読み、直す（docs/DETAIL.md 6章）。

use std::process::ExitCode;

use acz_store::AiValue;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::args::Args;
use crate::ask;
use crate::reply::{self, Denied};
use crate::terminal::Refused;
use crate::value_file::ValueFile;

pub const SHOW_PATH: &str = "/agent/v1/note/show";
pub const ADD_PATH: &str = "/agent/v1/note/add";
pub const CHANGE_PATH: &str = "/agent/v1/note/change";
pub const DONE_PATH: &str = "/agent/v1/note/done";
pub const SET_PATH: &str = "/agent/v1/note/set";

const USAGE: &str = "使い方：
  acz note show
  acz note add --kind <goal|decided|open|next|avoid|see> --body <文> [--about <添えるもの>] --expect <seen>
  acz note change <番号> [--body <文>] [--about <添えるもの>] --expect <seen>
  acz note done <番号> --expect <seen>
  acz note set --input <ファイル|-> --expect <seen>
seen は `acz note show` か、前に直した返事にある。`--about \"\"` は、添えたものを外す。
set の入力は、[{\"id\":1,\"kind\":\"goal\",\"text\":\"…\",\"about\":\"…\"}, …]（新しい項目は id なし）";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Show {
    /// 読んだことを、会話の値のファイルに残せない。どこにも送れるものだけを返す
    #[serde(default)]
    pub untold: bool,
}

/// 読んだ答え。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Noted {
    pub data: Value,
    /// 参照と値。出す前に、会話の値のファイルへ書く
    pub shown: Vec<(String, AiValue)>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Add {
    pub expect: String,
    pub kind: String,
    pub body: String,
    pub about: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub expect: String,
    pub item: u32,
    pub body: Option<String>,
    /// 空なら、添えたものを外す
    pub about: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Done {
    pub expect: String,
    pub item: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    #[serde(default)]
    pub id: Option<u32>,
    pub kind: String,
    pub text: String,
    #[serde(default)]
    pub about: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Replace {
    pub expect: String,
    pub items: Vec<Line>,
}

fn usage(say: &str) -> Refused {
    Refused("invalid_input", format!("{say}\n{USAGE}"))
}

pub fn run(args: &[String]) -> Option<ExitCode> {
    let args = Args::split(args);
    if *args.words.first()? != "note" {
        return None;
    }
    if args.has("--help") || args.has("-h") {
        println!("{USAGE}");
        return Some(ExitCode::SUCCESS);
    }
    Some(word(&args))
}

fn word(args: &Args<'_>) -> ExitCode {
    match args.words.get(1).copied() {
        Some("show") => reply::show(args, show(args)),
        Some(word @ ("add" | "change" | "done" | "set")) => {
            ask::show(args, write(args, word), |told| {
                let seen = told.seen.as_deref().unwrap_or("（`acz note show` で読む）");
                match told.items.iter().any(|item| item.created) {
                    true => format!("現在地を直した。続けて直すなら `--expect {seen}`"),
                    false => format!("現在地は変わらなかった。`--expect {seen}`"),
                }
            })
        }
        _ => ask::show(
            args,
            Err(usage("`acz note` の後が違う").into()),
            |_| String::new(),
        ),
    }
}

fn show(args: &Args<'_>) -> Result<reply::Answer, Denied> {
    ask::check_look(args, &[], USAGE)?;
    if args.words.len() != 2 {
        return Err(usage("`show` には、何も続けない").into());
    }
    let mut ask = Show { untold: false };
    let mut noted: Noted = ask::look(SHOW_PATH, args, &ask)?;
    let mut warnings = vec![];
    if let Some(file) = ValueFile::given(&acz_rules::Reader::AnyAi)
        && !file.tell(&noted.shown)
    {
        ask.untold = true;
        noted = ask::look(SHOW_PATH, args, &ask)?;
        warnings.push(ValueFile::failed().into());
    }
    Ok(reply::Answer {
        data: noted.data,
        warnings,
        more: reply::no_more(),
    })
}

/// 本文。行の終わりの改行は、標準入力とファイルに付くので落とす
fn text(args: &Args<'_>) -> Result<Option<String>, Refused> {
    let body = ask::body(args, USAGE)?;
    Ok(body.map(|body| body.trim_end().to_owned()))
}

fn write(args: &Args<'_>, word: &str) -> Result<ask::Done, Denied> {
    let allowed: &[&str] = match word {
        "add" => &["--kind", "--body", "--input", "--about", "--expect", "--as"],
        "change" => &["--body", "--input", "--about", "--expect", "--as"],
        "done" => &["--expect", "--as"],
        _ => &["--body", "--input", "--expect", "--as"],
    };
    ask::check(args, allowed, USAGE)?;
    let numbered = matches!(word, "change" | "done");
    if args.words.len() != if numbered { 3 } else { 2 } {
        return Err(usage("語の数が違う").into());
    }
    let expect = args.value("--expect").map(str::to_owned);
    let expect = expect.ok_or_else(|| usage("`--expect <seen>` が要る"))?;
    let item = match numbered {
        true => {
            let wrong = |_| usage("項目は、番号で指す");
            args.words[2].parse::<u32>().map_err(wrong)?
        }
        false => 0,
    };
    let about = args.value("--about").map(str::to_owned);
    let actor = args.value("--as");
    match word {
        "add" => {
            let kind = args.value("--kind").map(str::to_owned);
            let ask = Add {
                expect,
                kind: kind.ok_or_else(|| usage("`--kind` が要る"))?,
                body: text(args)?.ok_or_else(|| usage("文が要る"))?,
                about: about.filter(|about| !about.is_empty()),
            };
            ask::change(ADD_PATH, args, actor, ask)
        }
        "change" => {
            let body = text(args)?;
            if body.is_none() && about.is_none() {
                return Err(usage("`--body` か `--about` が要る").into());
            }
            let ask = Change {
                expect,
                item,
                body,
                about,
            };
            ask::change(CHANGE_PATH, args, actor, ask)
        }
        "done" => ask::change(DONE_PATH, args, actor, Done { expect, item }),
        _ => {
            let body = text(args)?.ok_or_else(|| usage("`--input` が要る"))?;
            // 誤りに、書いた文を出さない
            let items = serde_json::from_str(&body);
            let items = items.map_err(|_| usage("入力のJSONの形が違う"))?;
            ask::change(SET_PATH, args, actor, Replace { expect, items })
        }
    }
}
