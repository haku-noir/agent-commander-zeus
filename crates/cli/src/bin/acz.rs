//! エージェントがシェルから呼ぶ、アプリの制御 CLI。

use std::process::ExitCode;

use acz_cli::{
    CliError, ENV_THREAD_ID, ENV_TOKEN, ENV_URL, HEADER_THREAD_ID, is_loopback_url, parse_args,
    usage_text,
};
use serde_json::Value;

fn env(name: &str) -> Result<String, String> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            format!(
                "環境変数 {name} がありません。アプリが起動したエージェントの中で実行してください。"
            )
        })
}

fn run(args: &[String]) -> Result<(), String> {
    if matches!(
        args.first().map(String::as_str),
        Some("help" | "--help" | "-h")
    ) {
        print!("{}", usage_text());
        return Ok(());
    }
    let invocation =
        parse_args(args, &|path| std::fs::read_to_string(path)).map_err(|e| match e {
            CliError::Usage(text) => text,
            other => other.to_string(),
        })?;

    let base = env(ENV_URL)?;
    if !is_loopback_url(&base) {
        return Err(format!(
            "{ENV_URL} はこの PC の中の http の URL でなければなりません"
        ));
    }
    let token = env(ENV_TOKEN)?;
    let thread_id = env(ENV_THREAD_ID)?;
    let url = format!(
        "{}{}",
        base.trim_end_matches('/'),
        invocation.command.path()
    );

    let request = match invocation.command.is_read_only() {
        true => ureq::get(&url),
        false => ureq::post(&url),
    }
    .set("Authorization", &format!("Bearer {token}"))
    .set(HEADER_THREAD_ID, &thread_id);
    let response = match invocation.command.is_read_only() {
        true => request.call(),
        false => request.send_json(&invocation.body),
    };
    let (ok, body) = match response {
        Ok(response) => (true, response.into_string().map_err(|e| e.to_string())?),
        Err(ureq::Error::Status(code, response)) => {
            let body = response.into_string().unwrap_or_default();
            (
                false,
                format!("サーバーが拒否しました（HTTP {code}）: {body}"),
            )
        }
        Err(err) => return Err(format!("サーバーに接続できません: {err}")),
    };
    if !ok {
        return Err(body);
    }

    // 読みやすい形にそろえる。JSON でなければそのまま出す。
    let text = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or(body);
    println!("{text}");
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if acz_cli::version::is_asked(&args) {
        return acz_cli::version::run(&args);
    }
    if let Some((command, rest)) = args.split_first()
        && command == "open"
    {
        return acz_cli::terminal::open(rest);
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
