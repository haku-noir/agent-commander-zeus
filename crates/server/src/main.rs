//! 実行係と `acz-store` で動くサーバー。

fn main() -> std::process::ExitCode {
    // 異常の文には、会話の中身が混じり得る
    acz_cli::fault::quiet_panics();
    acz_server::desk::run::main(std::env::args_os().skip(1))
}
