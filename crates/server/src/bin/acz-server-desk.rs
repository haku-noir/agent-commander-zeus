//! 実行係と `acz-store` で動くサーバー。

fn main() -> std::process::ExitCode {
    acz_server::desk::run::main(std::env::args_os().skip(1))
}
