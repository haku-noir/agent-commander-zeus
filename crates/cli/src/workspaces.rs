//! `acz workspace create`（docs/DETAIL.md 10章「作業場所を作る」）。

use std::process::ExitCode;

use serde::{Deserialize, Serialize};

use crate::args::Args;
use crate::ask::{Done, Told, change, check, show};
use crate::reply::Denied;
use crate::terminal::Refused;

pub const CREATE_PATH: &str = "/agent/v1/workspace/create";

const USAGE: &str = "使い方:
  acz workspace create <名前>
今の作業場所のリポジトリから、worktreeを作る。名前は、フォルダと、新しいブランチの名前になる。英数字と - _ . だけ。
最後のコミットから始まる。保存していない変更は入らない。大きなリポジトリでは、数分かかる。返事が届かなければ、
同じ内容に --op <操作ID> を付けて送り直すと、できたかが分かる。
どれにも付けられる指定: [--op <操作ID>] [--for ai:<プロバイダ>|ai] [--space main] [--json]";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    pub name: String,
}

/// ここの操作の呼び出しなら、行う。
pub fn run(args: &[String]) -> Option<ExitCode> {
    let args = Args::split(args);
    if args.words.first() != Some(&"workspace") {
        return None;
    }
    if args.has("--help") || args.has("-h") {
        println!("{USAGE}");
        return Some(ExitCode::SUCCESS);
    }
    Some(show(&args, create(&args), words))
}

fn words(told: &Told) -> String {
    let first = told.items.first();
    let mut words = format!(
        "作った：{}",
        first.map_or("", |item| item.reference.as_str())
    );
    if let Some(place) = &told.place {
        words += &format!("\n場所：{}\nブランチ：{}", place.path, place.branch);
    }
    if told.again {
        words += "\n（前に受けた操作の送り直し。もう一度は行っていない）";
    }
    words
}

fn create(args: &Args<'_>) -> Result<Done, Denied> {
    check(args, &["--as"], USAGE)?;
    let ["workspace", "create", name] = args.words[..] else {
        let say = format!("`create` と、付ける名前を一つ書く\n{USAGE}");
        return Err(Refused("invalid_input", say).into());
    };
    let ask = Create { name: name.into() };
    change(CREATE_PATH, args, args.value("--as"), ask)
}
