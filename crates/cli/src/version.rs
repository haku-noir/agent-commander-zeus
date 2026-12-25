//! `acz version`：製品、約束、DBの形の版（製品間の約束の2章「版の違い」）。
//!
//! 相手が、つなぐ前に尋ねる。サーバーが動いていなくても、データがなくても答える。設定も読まない。

use std::process::ExitCode;

use acz_store::Warning;
use serde_json::{Value, json};

use crate::reply::{self, SPACE, contract};
use crate::terminal::Refused;

const USAGE: &str = "使い方: acz version [--space main] [--json]";

/// `acz version` の呼び出しか。指定は、操作の名前の前にも置ける
pub fn is_asked(args: &[String]) -> bool {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--space" {
            args.next();
        } else if !arg.starts_with('-') {
            return arg == "version";
        }
    }
    false
}

pub fn run(args: &[String]) -> ExitCode {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let json = args.iter().any(|arg| arg == "--json");
    let (contract, checked) = (contract(), check(args));
    match &checked {
        Ok(()) if json => println!("{}", answer(&contract)),
        Ok(()) => println!(
            "acz {}（約束 {contract}、DBの形 {}）",
            env!("CARGO_PKG_VERSION"),
            acz_store::data_form()
        ),
        Err(why) if !json => eprintln!("{}: {}", why.0, why.1),
        Err(_) => {}
    }
    checked.map_or_else(
        |why| {
            let exit = why.exit();
            if json {
                println!("{}", refusal(why));
            }
            exit.into()
        },
        |()| ExitCode::SUCCESS,
    )
}

/// 渡された値は、断りの文に出さない
fn check(args: &[String]) -> Result<(), Refused> {
    let usage = || Refused("invalid_input", USAGE.into());
    let (mut words, mut json, mut space) = (0, 0, None);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json += 1,
            "--space" if space.is_none() => {
                let value = args.next().filter(|value| !value.starts_with('-'));
                space = Some(value.ok_or_else(usage)?.as_str());
            }
            "version" => words += 1,
            _ => return Err(usage()),
        }
    }
    if words != 1 || json > 1 {
        return Err(usage());
    }
    if space.is_some_and(|space| space != SPACE) {
        let say = "領域は `main` だけを扱う";
        return Err(Refused("unsupported", say.into()));
    }
    Ok(())
}

fn answer(contract: &str) -> Value {
    let data = json!({
        "product": env!("CARGO_PKG_VERSION"),
        "contract": contract,
        "schema": acz_store::data_form(),
    });
    reply::done(None, &data, &Vec::<Warning>::new(), &reply::no_more())
}

fn refusal(why: Refused) -> Value {
    // 使えない領域を渡されたときは、領域が決まっていない
    let space = (why.0 != "unsupported").then_some(SPACE);
    reply::denied(space, &why.into())
}
