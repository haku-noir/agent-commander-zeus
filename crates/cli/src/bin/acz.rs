//! 利用者が端末で、エージェントが会話の中で使う `acz`。

use std::process::ExitCode;

use acz_cli::{letters, terminal, version};

const USAGE: &str = "使い方:
  acz open [--data <データの根元>] [--print]   画面を開く。--print なら、リンクだけを出す
  acz version [--space main] [--json]          版を答える
会話の中から（くわしい使い方は、操作ごとの --help）:
  acz send --to <会話> --kind request|question|notice …   ほかの会話に送る
  acz reply <メッセージ> --as <返信の種類> …              依頼か質問に返す
  acz withdraw <メッセージ>                               送ったものを取り下げる";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if version::is_asked(&args) {
        return version::run(&args);
    }
    if let Some(done) = letters::run(&args) {
        return done;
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
