//! プロバイダのCLIが入っているか、版、ログインを確かめる（docs/DETAIL.md 12章「初めの設定」）。AIは呼ばない。
//!
//! ログインは、そのコマンドがあると分かっている版でだけ見る。古いCLIは、知らない語を入力の文として扱い、
//! AIを呼んだり、ログインを始めたりし得る。CLIの出力は、版のほかは読まずに捨てる（アカウントの情報が入り得る）。

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use acz_os_platform::spawn_helper;
use acz_store::Programs;
use axum::Router;
use axum::routing::get;
use serde::Serialize;

use crate::desk::env::pick;
use crate::desk::http::{Hub, Json, Refused, Screen, blocking};

/// 一つのコマンドを待つ上限。
const LIMIT: Duration = Duration::from_secs(10);
/// 版の行を探す出力の大きさ（バイト）。
const MOST: u64 = 4096;

struct Cli {
    name: &'static str,
    /// ログインを確かめるコマンドが、あると分かっている版
    floor: &'static str,
    login: &'static [&'static str],
}

const CLAUDE: Cli = Cli {
    name: "claude",
    floor: "2.1.354",
    login: &["auth", "status"],
};
const CODEX: Cli = Cli {
    name: "codex",
    floor: "0.167.0-alpha.3.2",
    login: &["login", "status"],
};
const AGY: Cli = Cli {
    name: "agy",
    floor: "1.6.4",
    login: &["login", "--status"],
};

/// 会話を開くときと同じ、実行ファイルの指定と `PATH`。
pub(crate) struct Tools {
    pub programs: Programs,
    pub path: String,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Login {
    Done,
    Missing,
    Unknown,
}

#[derive(Serialize)]
struct Found {
    name: &'static str,
    found: bool,
    version: Option<String>,
    login: Login,
    /// 分からないわけ
    why: Option<String>,
}

#[derive(Serialize)]
struct All {
    providers: Vec<Found>,
}

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/providers", get(show))
}

/// `acz setup` が呼ぶ、同じ処理の口
pub(super) fn terminal() -> Router<Hub> {
    Router::new().route("/terminal/v1/setup/providers", get(show))
}

async fn show(screen: Screen) -> Result<Json<All>, Refused> {
    let desk = screen.desk.clone();
    let work = move || {
        let names = desk.read(|reader| reader.pass_names())?;
        let mut env = pick(std::env::vars_os(), &names).vars;
        env.retain(|(name, _)| !name.eq_ignore_ascii_case("PATH"));
        env.push(("PATH".into(), desk.tools.path.clone()));
        let programs = &desk.tools.programs;
        let written = |program: &Option<std::path::PathBuf>, name: &str| {
            let program = program.as_ref();
            Some(program.map_or(name.into(), |one| one.to_string_lossy().into_owned()))
        };
        let codex = programs.codex.as_ref().map(|one| one.to_string_lossy());
        let asked = [
            (CLAUDE, written(&programs.claude, "claude")),
            // 書いていなければ、`PATH` の次に、アプリの中も探す
            (
                CODEX,
                acz_provider_codex::link::program_at(codex.as_deref()).ok(),
            ),
            (AGY, written(&programs.agy, "agy")),
        ];
        let at = desk.here.data.path();
        let providers = std::thread::scope(|scope| {
            let asked = asked.map(|(cli, program)| {
                let env = &env;
                scope.spawn(move || look(&cli, program.as_deref(), env, at))
            });
            asked.map(|one| one.join()).into_iter().collect()
        });
        let providers: Result<_, _> = providers;
        let providers = providers.map_err(|_| Refused::internal())?;
        Ok(Json(All { providers }))
    };
    blocking(work).await?
}

/// 答えがなかったわけ。
enum Trouble {
    NotFound,
    NotStarted,
    Late,
}

fn look(cli: &Cli, program: Option<&str>, env: &[(String, String)], at: &Path) -> Found {
    let unknown = |found, version, why: &str| Found {
        name: cli.name,
        found,
        version,
        login: Login::Unknown,
        why: Some(why.into()),
    };
    let Some(program) = program else {
        return unknown(false, None, "見つからない");
    };
    let said = match run(program, &["--version"], env, at, true) {
        Ok((Some(0), said)) => said,
        Ok(_) => return unknown(true, None, "版を尋ねたが、失敗で返った"),
        Err(Trouble::NotFound) => return unknown(false, None, "見つからない"),
        Err(Trouble::NotStarted) => return unknown(true, None, "起動できない"),
        Err(Trouble::Late) => return unknown(true, None, "版を尋ねたが、時間内に返事がない"),
    };
    let said = String::from_utf8_lossy(&said);
    let found = said
        .split_whitespace()
        .find_map(|word| Some((word, Version::of(word)?)));
    let Some((written, version)) = found else {
        return unknown(true, None, "版が読めない");
    };
    let written = Some(written.to_owned());
    if Version::of(cli.floor).is_none_or(|floor| version < floor) {
        let why = format!(
            "版が古いので、ログインは確かめない（{} 以上で確かめる）",
            cli.floor
        );
        return unknown(true, written, &why);
    }
    let login = match run(program, cli.login, env, at, false) {
        Ok((Some(0), _)) => Login::Done,
        Ok((Some(1), _)) => Login::Missing,
        Ok(_) => return unknown(true, written, "ログインを尋ねたが、知らない形で返った"),
        Err(_) => return unknown(true, written, "ログインを尋ねたが、時間内に返事がない"),
    };
    Found {
        name: cli.name,
        found: true,
        version: written,
        login,
        why: None,
    }
}

/// 起動して、終わるのを [`LIMIT`] まで待つ。終了コードと、`keep` なら出力の初めの分。
fn run(
    program: &str,
    args: &[&str],
    env: &[(String, String)],
    at: &Path,
    keep: bool,
) -> Result<(Option<i32>, Vec<u8>), Trouble> {
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(name, value)| (name, value)))
        // 作業フォルダにある設定やプログラムに、影響されないようにする
        .current_dir(at)
        .stdin(Stdio::null())
        .stdout(match keep {
            true => Stdio::piped(),
            false => Stdio::null(),
        })
        .stderr(Stdio::null());
    let until = Instant::now() + LIMIT;
    let (mut child, group) = spawn_helper(&mut command).map_err(|error| match error {
        acz_os_platform::PlatformError::Io(error)
            if error.kind() == std::io::ErrorKind::NotFound =>
        {
            Trouble::NotFound
        }
        _ => Trouble::NotStarted,
    })?;
    let (tell, told) = channel();
    if let Some(mut out) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut kept = vec![];
            let _ = (&mut out).take(MOST).read_to_end(&mut kept);
            // 残りも読み切る。読まないと、相手が書けずに終わらない
            let _ = std::io::copy(&mut out, &mut std::io::sink());
            let _ = tell.send(kept);
        });
    } else {
        let _ = tell.send(vec![]);
    }
    let mut exit = None;
    while exit.is_none() && Instant::now() < until {
        exit = child.try_wait().ok().flatten();
        if exit.is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    if let Some(group) = group {
        let _ = group.stop();
    }
    let Some(exit) = exit else {
        std::thread::spawn(move || child.wait());
        return Err(Trouble::Late);
    };
    let said = told.recv_timeout(Duration::from_secs(1));
    Ok((exit.code(), said.unwrap_or_default()))
}

/// 版。並びは、`0.2.0-alpha.3` < `0.2.0-alpha.3.2` < `0.2.0`。
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    numbers: [u64; 3],
    /// `-` の付かない版は、付く版より新しい
    released: bool,
    before: Vec<Part>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Word(String),
}

impl Version {
    fn of(written: &str) -> Option<Self> {
        let written = written.split('+').next()?;
        let (main, before) = match written.split_once('-') {
            Some((main, before)) => (main, Some(before)),
            None => (written, None),
        };
        let mut main = main.split('.').map(|one| one.parse().ok());
        let numbers = [main.next()??, main.next()??, main.next()??];
        if main.next().is_some() {
            return None;
        }
        let part = |one: &str| match one.parse() {
            Ok(number) => Part::Number(number),
            Err(_) => Part::Word(one.into()),
        };
        Some(Self {
            numbers,
            released: before.is_none(),
            before: before.map_or(vec![], |all| all.split('.').map(part).collect()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Version;

    #[test]
    fn versions_are_ordered_as_released() {
        let ordered = [
            "0.9.9",
            "0.167.0-alpha.3",
            "0.167.0-alpha.3.2",
            "0.167.0-alpha.10",
            "0.167.0-beta",
            "0.167.0",
            "0.167.1-alpha",
            "1.0.0+build.7",
            "10.0.0",
        ];
        let read: Vec<Version> = ordered.map(|one| Version::of(one).unwrap()).into();
        assert!(read.is_sorted_by(|a, b| a < b), "{read:?}");
        for odd in ["1.2", "1.2.3.4", "v1.2.3", "codex-cli", "(Claude", ""] {
            assert_eq!(Version::of(odd), None, "{odd}");
        }
    }
}
