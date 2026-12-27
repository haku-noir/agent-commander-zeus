//! 利用者が端末で、エージェントが会話の中で使う `acz`。

use std::process::ExitCode;

use acz_cli::{
    asks, backup, fault, letters, note, now, read, redact, setup, terminal, threads, version,
    workspaces,
};

const USAGE: &str = "使い方:
  acz open [--data <データの根元>] [--print]   画面を開く。--print なら、リンクだけを出す
  acz setup [--data <データの根元>] …          初めの設定を、端末で行う
  acz version [--space main] [--json]          版を答える
  acz resolve <参照>...                        参照を開く
  acz thread read <会話の参照>                 発言を読む
  acz changes [--after <位置>]                 公開範囲、消去、削除の変化を読む
  acz redact --match - --as <担当> …           書いてしまった鍵などを消す。文字列は標準入力で渡す
  acz backup create・list・verify・restore …    控えを作り、確かめ、戻す
  acz export --to <フォルダ> --as <担当>          全部の会話を書き出す
会話の中から:
  acz send --to <会話> --kind request|question|notice …   ほかの会話に送る
  acz reply <メッセージ> --as <返信の種類> …              依頼か質問に返す
  acz withdraw <メッセージ>                               送ったものを取り下げる
  acz thread start --profile <名前> …                     別の会話を起動して、依頼する
  acz thread stop <会話>                                  ほかの会話を止める
  acz thread status [<会話>]                              ほかの会話の様子を見る
  acz workspace create <名前>                             今のリポジトリから、worktreeを作る
  acz workspace use <作業場所>                            この会話の作業場所を替える
  acz ask --body <文> [--choice <答え>]…                  利用者に尋ねる
  acz notify --body <文>                                  利用者に知らせる
  acz note show・add・change・done・set …               この会話の現在地を読み、直す
  acz now                                                 今の仕事（Task、現在地、知識）を取り直す
くわしい使い方は、操作ごとの --help";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    fault::guarded(&args, || run(&args))
}

fn run(args: &[String]) -> ExitCode {
    if version::is_asked(args) {
        return version::run(args);
    }
    if let Some(done) = read::run(args)
        .or_else(|| letters::run(args))
        .or_else(|| asks::run(args))
        .or_else(|| note::run(args))
        .or_else(|| threads::run(args))
        .or_else(|| workspaces::run(args))
        .or_else(|| redact::run(args))
        .or_else(|| backup::run(args))
        .or_else(|| now::run(args))
    {
        return done;
    }
    let first = args.split_first();
    match first.map(|(command, rest)| (command.as_str(), rest)) {
        Some(("open", rest)) => terminal::open(rest),
        Some(("setup", rest)) => setup::run(rest),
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
