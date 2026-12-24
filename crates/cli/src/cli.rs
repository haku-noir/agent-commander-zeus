use std::io;

use serde_json::{Map, Value};

use crate::AgentCommand;

#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error("{0}")]
    Usage(String),
    #[error("ファイルを読めません（{path}）: {source}")]
    File { path: String, source: io::Error },
    #[error("JSON として読めません（{path}）: {source}")]
    Json {
        path: String,
        source: serde_json::Error,
    },
}

/// 解釈したコマンド 1 回ぶん。
#[derive(Debug, Clone, PartialEq)]
pub struct Invocation {
    pub command: AgentCommand,
    /// サーバーへ送る JSON。
    pub body: Value,
}

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Integer,
    /// ファイルの中身を文字列として送る。
    TextFile,
    /// ファイルの中身を JSON として送る。
    JsonFile,
}

struct Flag {
    flag: &'static str,
    key: &'static str,
    kind: Kind,
    required: bool,
}

const fn flag(flag: &'static str, key: &'static str, kind: Kind, required: bool) -> Flag {
    Flag {
        flag,
        key,
        kind,
        required,
    }
}

fn flags_of(command: AgentCommand) -> Vec<Flag> {
    use Kind::*;
    match command {
        AgentCommand::Notify => vec![
            flag("--title", "title", Text, true),
            flag("--body-file", "body", TextFile, true),
            flag("--level", "level", Text, false),
        ],
        AgentCommand::Ask => vec![
            flag("--title", "title", Text, true),
            flag("--summary", "summary", Text, false),
            flag("--questions-file", "questions", JsonFile, true),
            flag("--adoption-file", "adoption", JsonFile, false),
        ],
        AgentCommand::Read => vec![
            flag("--from-seq", "from_seq", Integer, true),
            flag("--to-seq", "to_seq", Integer, true),
        ],
        AgentCommand::Spawn => vec![
            flag("--provider", "provider", Text, false),
            flag("--model", "model", Text, false),
            flag("--profile", "profile", Text, false),
            flag("--prompt-file", "prompt", TextFile, true),
        ],
        AgentCommand::Send => vec![
            flag("--thread", "thread", Text, true),
            flag("--message-file", "message", TextFile, true),
        ],
        AgentCommand::Status => vec![flag("--thread", "thread", Text, false)],
        AgentCommand::Wait => vec![
            flag("--thread", "thread", Text, true),
            flag("--timeout", "timeout_seconds", Integer, false),
        ],
        AgentCommand::Stop => vec![flag("--thread", "thread", Text, true)],
        AgentCommand::Peers => Vec::new(),
        AgentCommand::Message => vec![
            flag("--thread", "thread", Text, true),
            flag("--message-file", "message", TextFile, true),
        ],
    }
}

pub fn usage_text() -> String {
    let mut text = String::from("使い方: acz <command> [options]\n\n");
    for command in AgentCommand::ALL {
        text.push_str(&format!("  {}", command.as_str()));
        for f in &flags_of(*command) {
            let value: String = match f.kind {
                Kind::Integer => " <n>".into(),
                Kind::TextFile | Kind::JsonFile => " <file>".into(),
                Kind::Text => " <value>".into(),
            };
            let item = format!("{}{value}", f.flag);
            text.push_str(&if f.required {
                format!(" {item}")
            } else {
                format!(" [{item}]")
            });
        }
        text.push('\n');
    }
    text.push_str("\n利用者が端末で使うもの：\n  open [--data <データの根元>] [--print]\n  version [--space main] [--json]\n");
    text.push_str(
        "\n接続先とトークンは環境変数 ACZ_URL、ACZ_TOKEN、ACZ_THREAD_ID から読みます。\n",
    );
    text
}

/// コマンド名より後ろの引数を解釈する。`read_file` はファイルの中身を返す関数。
pub fn parse_args(
    args: &[String],
    read_file: &dyn Fn(&str) -> io::Result<String>,
) -> Result<Invocation, CliError> {
    let Some((name, rest)) = args.split_first() else {
        return Err(CliError::Usage(usage_text()));
    };
    let command = AgentCommand::parse(name).ok_or_else(|| {
        CliError::Usage(format!("知らないコマンドです: {name}\n\n{}", usage_text()))
    })?;
    let specs = flags_of(command);

    let mut body = Map::new();
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        let spec = specs
            .iter()
            .find(|f| f.flag == arg)
            .ok_or_else(|| CliError::Usage(format!("{name} には使えない引数です: {arg}")))?;
        let value = iter
            .next()
            .ok_or_else(|| CliError::Usage(format!("{arg} には値が要ります")))?;
        let read = |path: &str| {
            read_file(path).map_err(|source| CliError::File {
                path: path.to_string(),
                source,
            })
        };
        let parsed = match spec.kind {
            Kind::Text => Value::String(value.clone()),
            Kind::Integer => Value::from(value.parse::<i64>().map_err(|_| {
                CliError::Usage(format!("{arg} には整数を指定してください: {value}"))
            })?),
            Kind::TextFile => Value::String(read(value)?),
            Kind::JsonFile => {
                serde_json::from_str(&read(value)?).map_err(|source| CliError::Json {
                    path: value.clone(),
                    source,
                })?
            }
        };
        if body.insert(spec.key.into(), parsed).is_some() {
            return Err(CliError::Usage(format!("{arg} が 2 回指定されています")));
        }
    }

    for spec in specs.iter().filter(|f| f.required) {
        if !body.contains_key(spec.key) {
            return Err(CliError::Usage(format!(
                "{name} には {} が要ります",
                spec.flag
            )));
        }
    }
    if command == AgentCommand::Notify {
        let level = body.entry("level").or_insert(Value::from("info"));
        if !matches!(level.as_str(), Some("info" | "warn" | "action")) {
            return Err(CliError::Usage(
                "level は info, warn, action のいずれかです".into(),
            ));
        }
    }
    Ok(Invocation {
        command,
        body: Value::Object(body),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::SpawnRequest;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn files(path: &str) -> io::Result<String> {
        match path {
            "q.json" => Ok(r#"[{"question":"A か B か","options":["A","B"]}]"#.into()),
            "prompt.md" => Ok("調べてください".into()),
            "broken.json" => Ok("{".into()),
            _ => Err(io::Error::new(io::ErrorKind::NotFound, "no such file")),
        }
    }

    #[test]
    fn notify_reads_text_and_validates_level() {
        let mut a = args(&["notify", "--title", "題", "--body-file", "prompt.md"]);
        let n = parse_args(&a, &files).unwrap();
        assert_eq!(n.command, AgentCommand::Notify);
        assert_eq!(
            n.body,
            json!({"title":"題","body":"調べてください","level":"info"})
        );
        a.extend(args(&["--level", "action"]));
        assert_eq!(
            parse_args(&a, &files).unwrap().body,
            json!({"title":"題","body":"調べてください","level":"action"})
        );
        *a.last_mut().unwrap() = "bad".into();
        assert!(parse_args(&a, &files).is_err());
        assert!(parse_args(&args(&["notify", "--title", "題"]), &files).is_err());
    }

    #[test]
    fn files_are_read_on_the_client_side() {
        let ask = parse_args(
            &args(&["ask", "--title", "t", "--questions-file", "q.json"]),
            &files,
        )
        .unwrap();
        assert_eq!(ask.body["questions"][0]["options"], json!(["A", "B"]));

        let spawn = parse_args(
            &args(&["spawn", "--provider", "codex", "--prompt-file", "prompt.md"]),
            &files,
        )
        .unwrap();
        let request: SpawnRequest = serde_json::from_value(spawn.body).unwrap();
        assert_eq!(request.prompt, "調べてください");
        assert_eq!(request.provider.as_deref(), Some("codex"));
    }

    #[test]
    fn integers_are_parsed() {
        let read = parse_args(
            &args(&["read", "--from-seq", "1", "--to-seq", "42"]),
            &files,
        )
        .unwrap();
        assert_eq!(read.body, json!({ "from_seq": 1, "to_seq": 42 }));
    }

    #[test]
    fn mistakes_are_usage_errors() {
        let usage =
            |list: &[&str]| matches!(parse_args(&args(list), &files), Err(CliError::Usage(_)));
        assert!(usage(&[]));
        assert!(usage(&["explode"]));
        assert!(usage(&["notify", "--title", "t"]));
        assert!(usage(&["read", "--from-seq", "x", "--to-seq", "2"]));
        assert!(usage(&["wait"]));
        assert!(usage(&["status", "--force"]));
        assert!(usage(&["send", "--thread"]));
        assert!(usage(&["wait", "--thread", "a", "--thread", "b"]));
        assert!(matches!(
            parse_args(
                &args(&["ask", "--title", "t", "--questions-file", "none.json"]),
                &files
            ),
            Err(CliError::File { .. })
        ));
        assert!(matches!(
            parse_args(
                &args(&["ask", "--title", "t", "--questions-file", "broken.json"]),
                &files
            ),
            Err(CliError::Json { .. })
        ));
    }

    #[test]
    fn peers_takes_no_arguments_and_message_reads_a_file() {
        let peers = parse_args(&args(&["peers"]), &files).unwrap();
        assert_eq!(peers.command, AgentCommand::Peers);
        assert_eq!(peers.body, json!({}));
        assert!(matches!(
            parse_args(&args(&["peers", "--thread", "t"]), &files),
            Err(CliError::Usage(_))
        ));

        let message = parse_args(
            &args(&["message", "--thread", "t-2", "--message-file", "prompt.md"]),
            &files,
        )
        .unwrap();
        let request: crate::MessageRequest = serde_json::from_value(message.body).unwrap();
        assert_eq!(request.thread, "t-2");
        assert_eq!(request.message, "調べてください");
        assert!(matches!(
            parse_args(&args(&["message", "--thread", "t-2"]), &files),
            Err(CliError::Usage(_))
        ));
    }

    #[test]
    fn status_without_a_thread_is_allowed() {
        let parsed = parse_args(&args(&["status"]), &files).unwrap();
        assert_eq!(parsed.body, json!({}));
    }
}
