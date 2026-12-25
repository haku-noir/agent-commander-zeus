//! 利用者が端末で使う `acz`。

use std::process::ExitCode;

use acz_cli::{terminal, version};

const USAGE: &str = "使い方:
  acz open [--data <データの根元>] [--print]   画面を開く。--print なら、リンクだけを出す
  acz version [--space main] [--json]          版を答える";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if version::is_asked(&args) {
        return version::run(&args);
    }
    let first = args.split_first();
    match first.map(|(command, rest)| (command.as_str(), rest)) {
        Some(("open", rest)) => terminal::open(rest),
        Some(("help" | "--help" | "-h", _)) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("invalid_input: {USAGE}");
            ExitCode::from(2)
        }
    }
}
