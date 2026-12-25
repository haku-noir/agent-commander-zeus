//! `acz resolve`、`acz thread read`、`acz changes`（`contracts/ACZ-IO.md`）。
//!
//! DBを読むだけで開くので、サーバーが止まっていても答える。中身を選ぶのは `acz-store` で、ここでは、引数、読む相手、
//! 会話の値のファイルを受け持つ。

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use acz_rules::Reader as For;
use acz_store::{ChangeKind, OpenError, Opened, Reader, Reading, Since};

use crate::ENV_TOKEN;
use crate::args::Args;
use crate::reply::{Denied, SPACE, denied, done};
use crate::terminal::{Refused, places};
use crate::value_file::ValueFile;

const USAGE: &str = "使い方:
  acz resolve <参照>...（50件まで）
  acz thread read <会話の参照>[#turn=12-15] [--limit <Turnの数>] [--after <続き>]
  acz changes [--after <位置>] [--type visibility|redacted|lost] [--wait <秒>] [--limit <件数>]
どれにも付けられる指定: [--for ai:<プロバイダ>|ai|index|human] [--space main] [--data <データの根元>] [--json]";
/// `--limit` を省いたときの、`changes` の件数
const CHANGES: u64 = 200;
const LONGEST_WAIT: u64 = 3600;
/// 待つ間に、DBを見る間隔
const LOOK: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Resolve,
    Read,
    Changes,
}

fn asked<'a, 'b>(words: &'b [&'a str]) -> Option<(Asked, &'b [&'a str])> {
    match words {
        ["resolve", rest @ ..] => Some((Asked::Resolve, rest)),
        ["thread", "read", rest @ ..] => Some((Asked::Read, rest)),
        ["changes", rest @ ..] => Some((Asked::Changes, rest)),
        _ => None,
    }
}

fn number(args: &Args<'_>, name: &str) -> Result<Option<u64>, Refused> {
    let value = args.value(name).map(str::parse);
    value.transpose().map_err(|_| usage())
}

fn usage() -> Refused {
    Refused("invalid_input", USAGE.into())
}

/// ここの操作の呼び出しなら、行う
pub fn run(args: &[String]) -> Option<ExitCode> {
    let call = Args::split(args);
    let (asked, words) = asked(&call.words)?;
    if call.has("--help") || call.has("-h") {
        println!("{USAGE}");
        return Some(ExitCode::SUCCESS);
    }
    let json = call.has("--json");
    let space = call.value("--space").is_none_or(|space| space == SPACE);
    let answer = if space {
        answer(&call, asked, words)
    } else {
        let say = "領域は `main` だけを扱う";
        Err(Refused("unsupported", say.into()).into())
    };
    Some(match answer {
        Ok(found) if json => {
            println!("{}", done(None, &found.data, &found.warnings, &found.more));
            ExitCode::SUCCESS
        }
        Ok(found) => {
            println!("{:#}", found.data);
            for warning in &found.warnings {
                eprintln!("{}: {}", warning.code, warning.message);
            }
            ExitCode::SUCCESS
        }
        Err(why) => {
            if json {
                println!("{}", denied(space.then_some(SPACE), &why));
            } else {
                eprintln!("{}: {}", why.why.0, why.why.1);
            }
            why.why.exit().into()
        }
    })
}

fn answer(call: &Args<'_>, asked: Asked, words: &[&str]) -> Result<Opened, Denied> {
    let more: &[&str] = match asked {
        Asked::Resolve => &[],
        Asked::Read => &["--limit", "--after"],
        Asked::Changes => &["--after", "--type", "--wait", "--limit"],
    };
    let shared = ["--json", "--for", "--space", "--data"];
    call.check(&[&shared, more].concat(), USAGE)?;
    let given = variable("ACZ_FOR")?;
    let agent = std::env::var_os(ENV_TOKEN).is_some();
    // 会話の鍵から、ほかの会話を読める範囲を絞るときは、ここに足す（5章の権限）
    let reader = reader(given.as_deref(), call.value("--for"), agent)?;
    let data = call.value("--data").map(PathBuf::from);
    let root = places(data).map_err(Refused::from)?.data.at;
    let open = || Reader::open(&root).map_err(OpenError::from);

    let (limit, after) = (number(call, "--limit")?, call.value("--after"));
    match asked {
        Asked::Resolve => {
            let refs: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
            told(reader, |reading| open()?.resolve(&refs, reading))
        }
        Asked::Read => {
            let [reference] = words else {
                return Err(usage().into());
            };
            told(reader, |reading| {
                open()?.read_thread(reference, limit, after, reading)
            })
        }
        Asked::Changes => {
            let kind = call.value("--type").map(ChangeKind::named);
            let since = Since {
                after,
                kind: kind.map(|kind| kind.ok_or_else(usage)).transpose()?,
                limit: limit.unwrap_or(CHANGES),
            };
            let wait = number(call, "--wait")?.unwrap_or(0);
            if !words.is_empty() || wait > LONGEST_WAIT {
                return Err(usage().into());
            }
            let until = Instant::now() + Duration::from_secs(wait);
            let reading = Reading::by(reader);
            loop {
                // 戻す操作を妨げないように、待つ間は、開いたままにしない
                let found = open()?.changes_after(&since, &reading)?;
                let left = until.saturating_duration_since(Instant::now());
                let empty = found.data["items"].as_array().is_none_or(Vec::is_empty);
                if after.is_none() || !empty || left.is_zero() {
                    return Ok(found);
                }
                std::thread::sleep(left.min(LOOK));
            }
        }
    }
}

/// 読んだものを、返す前に、会話の値のファイルに残す。残せなければ、制限のないものだけを読み直して返す
fn told(
    reader: For,
    read: impl Fn(&Reading) -> Result<Opened, OpenError>,
) -> Result<Opened, Denied> {
    let file = ValueFile::given(&reader);
    let mut reading = Reading::by(reader);
    let found = read(&reading)?;
    if file.is_none_or(|file| file.tell(&found.shown)) {
        return Ok(found);
    }
    reading.untold = true;
    let mut found = read(&reading)?;
    found.warnings.push(ValueFile::failed());
    Ok(found)
}

fn variable(name: &str) -> Result<Option<String>, Refused> {
    let value = std::env::var_os(name).map(std::ffi::OsString::into_string);
    let say = || Refused("invalid_input", format!("環境変数 {name} を読めない"));
    value.transpose().map_err(|_| say())
}

/// 読む相手。渡された相手は、`ai` に狭めるほかは、替えられない（ACZ-28）
fn reader(given: Option<&str>, asked: Option<&str>, agent: bool) -> Result<For, Denied> {
    let named = |text: Option<&str>, place: &str| {
        let read = text.map(|text| For::named(text).ok_or(()));
        let say = format!(
            "{place} は、ai:<プロバイダ>、ai、index、human のどれかで書く。プロバイダの名前は、英小文字、数字、-、_ の32文字まで"
        );
        read.transpose().map_err(|()| Refused("invalid_input", say))
    };
    let (given, asked) = (named(given, "ACZ_FOR")?, named(asked, "--for")?);
    // エージェントのプロセスなのに相手が渡されていなければ、誰に送ってよいか分からない
    let given = given.or(agent.then_some(For::AnyAi));
    let refuse = |say: String| Denied {
        why: Refused("not_permitted", say),
        rule: Some("ACZ-28".into()),
        op: None,
        next: &[],
    };
    let reader = match (given, asked) {
        (Some(given), Some(asked)) if asked != given && asked != For::AnyAi => {
            return Err(refuse(format!(
                "読む相手は {} として渡されている。引数では、ほかの相手に替えられない",
                given.name()
            )));
        }
        (given, asked) => asked.or(given).unwrap_or(For::AnyAi),
    };
    if agent && !reader.is_ai() {
        return Err(refuse(
            "human と index は、エージェントのプロセスからは使えない".into(),
        ));
    }
    Ok(reader)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ACZ-28。渡された相手は、`ai` に狭めるほかは替えられない
    #[test]
    fn acz_28_the_given_reader_is_only_narrowed() {
        let read = |given, asked, agent| match reader(given, asked, agent) {
            Ok(reader) => reader.name(),
            Err(why) => why.why.0.to_owned(),
        };
        let no = "not_permitted";
        for (given, asked, agent, expected) in [
            (None, None, false, "ai"),
            (None, Some("human"), false, "human"),
            (Some("index"), None, false, "index"),
            (Some("ai:codex"), Some("ai:codex"), false, "ai:codex"),
            (Some("ai:codex"), Some("ai"), false, "ai"),
            (Some("human"), Some("ai"), false, "ai"),
            (Some("ai:codex"), Some("ai:claude"), false, no),
            (Some("ai:codex"), Some("human"), false, no),
            (Some("ai"), Some("ai:codex"), false, no),
            (Some("human"), Some("index"), false, no),
            (None, None, true, "ai"),
            (None, Some("ai:codex"), true, no),
            (None, Some("human"), true, no),
            (Some("human"), None, true, no),
            (Some("index"), None, true, no),
            (Some(""), None, false, "invalid_input"),
            (Some("ai:CODEX"), Some("ai"), false, "invalid_input"),
            (None, Some("codex"), false, "invalid_input"),
        ] {
            let got = read(given, asked, agent);
            assert_eq!(got, expected, "{given:?} {asked:?} {agent}");
        }
    }
}
