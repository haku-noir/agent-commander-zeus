//! `acz workspace create`、`use`（docs/DETAIL.md 10章「作業場所を作る」「作業場所を移る」）。

use std::process::ExitCode;

use serde::{Deserialize, Serialize};

use crate::args::Args;
use crate::ask::{Done, LONG, Told, change, change_within, check, number, show};
use crate::reply::Denied;
use crate::terminal::Refused;

pub const CREATE_PATH: &str = "/agent/v1/workspace/create";
pub const USE_PATH: &str = "/agent/v1/workspace/use";

const USAGE: &str = "使い方:
  acz workspace create <名前>
  acz workspace use <作業場所>
create：今の作業場所のリポジトリから、worktreeを作る。名前は、フォルダと、新しいブランチの名前になる。英数字と - _ . だけ。
最後のコミットから始まる。保存していない変更は入らない。大きなリポジトリでは、数分かかる。返事が届かなければ、
同じ内容に --op <操作ID> を付けて送り直すと、できたかが分かる。
use：この会話の作業場所を替える。次の応答から替わり、今の応答は前の場所のまま。移ったら、応答を終える。移れるのは、
この会話が作った作業場所か、前にいた作業場所。前の場所で使っているブランチは、移った先ではチェックアウトできない
（Gitの決まり）。前の場所の変更は、コミットしてから、移った先で git merge か git cherry-pick で取り込む。
どれにも付けられる指定: [--op <操作ID>] [--for ai:<プロバイダ>|ai] [--space main] [--json]";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Use {
    /// 作業場所の番号。
    pub workspace: String,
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
    Some(match args.words.get(1) {
        Some(&"use") => show(&args, act(&args), |told| {
            words("次の応答から移る。今の応答は、前の場所のまま", told)
        }),
        _ => show(&args, act(&args), |told| {
            let made = told.items.first().map(|item| item.reference.as_str());
            words(&format!("作った：{}", made.unwrap_or_default()), told)
        }),
    })
}

fn words(what: &str, told: &Told) -> String {
    let mut words = what.to_string();
    if let Some(place) = &told.place {
        words += &format!("\n場所：{}", place.path);
        if let Some(branch) = &place.branch {
            words += &format!("\nブランチ：{branch}");
        }
    }
    if told.again {
        words += "\n（前に受けた操作の送り直し。もう一度は行っていない）";
    }
    words
}

fn act(args: &Args<'_>) -> Result<Done, Denied> {
    check(args, &["--as"], USAGE)?;
    let actor = args.value("--as");
    match args.words[..] {
        ["workspace", "create", name] => {
            let ask = Create { name: name.into() };
            change_within(LONG, CREATE_PATH, args, actor, ask)
        }
        ["workspace", "use", place] => {
            let workspace = number(place, "workspace");
            change(USE_PATH, args, actor, Use { workspace })
        }
        _ => {
            let say =
                format!("`create` と付ける名前か、`use` と作業場所の番号を、一つ書く\n{USAGE}");
            Err(Refused("invalid_input", say).into())
        }
    }
}
