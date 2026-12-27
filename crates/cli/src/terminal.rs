//! 利用者が端末で行う操作（docs/DETAIL.md 11章「画面を開く人の確かめ方」）。
//!
//! エージェントの環境（`ACZ_TOKEN` があるか、`ACZ_FOR` が `human` のほかの値）からは、どれも `needs_person` で断る。

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use acz_store::{ConfigError, Given, OsPlaces, Places, locate, settings};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::ENV_TOKEN;

/// 開くリンクを作る口。`sky/local.key` の鍵で呼ぶ。
pub const LINKS_PATH: &str = "/terminal/v1/links";
/// サーバーが、始める途中の呼び出しを待たせる時間より、長く待つ。
const LIMIT: Duration = Duration::from_secs(40);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenLink {
    pub link: String,
    /// 使える秒数。
    pub seconds: u64,
}

/// 断ったわけ。記号と終了コードは、製品間の約束の2章に合わせる。
pub(crate) struct Refused(pub(crate) &'static str, pub(crate) String);

impl Refused {
    pub(crate) fn exit(&self) -> u8 {
        match self.0 {
            "invalid_input" | "unsupported" => 2,
            "busy" | "unavailable" => 3,
            "internal" => 4,
            _ => 1,
        }
    }
}

impl From<ConfigError> for Refused {
    fn from(error: ConfigError) -> Self {
        Self(error.code(), error.to_string())
    }
}

/// データの根元と、設定のフォルダを決める。`data` は、引数で渡されたもの。
pub fn places(data: Option<PathBuf>) -> Result<Places, ConfigError> {
    let place = |name| {
        let value = std::env::var_os(name).filter(|value| !value.is_empty());
        value.map(PathBuf::from)
    };
    let (os_data, os_config) = acz_os_platform::cosmos_places();
    locate(&Given {
        data_argument: data,
        data_environment: place("ACZ_DATA"),
        config_environment: place("ACZ_CONFIG"),
        os: OsPlaces {
            data: os_data,
            config: os_config,
        },
    })
}

/// 画面を開く。`--print` なら、開かずにリンクを出す。
pub fn open(args: &[String]) -> ExitCode {
    let made = link(args).and_then(|(link, print)| {
        if print {
            println!("{link}");
            return Ok(());
        }
        let opened = acz_os_platform::open_in_browser(&link);
        opened.map_err(|error| {
            let say = format!("{error}。`acz open --print` で、リンクを出せる");
            Refused("unavailable", say)
        })
    });
    match made {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{}: {}", why.0, why.1);
            why.exit().into()
        }
    }
}

/// 利用者だけの操作。会話の鍵があるか、読む相手が人でない環境からは断る。引数の `--for` は見ない。狭める指定で、できることを
/// 増やさないため
pub(crate) fn person_only(say: &str) -> Result<(), Refused> {
    let reader = std::env::var_os("ACZ_FOR").filter(|value| !value.is_empty());
    match std::env::var_os(ENV_TOKEN).is_some() || reader.is_some_and(|reader| reader != "human") {
        true => Err(Refused("needs_person", say.into())),
        false => Ok(()),
    }
}

fn link(args: &[String]) -> Result<(String, bool), Refused> {
    person_only("画面を開けるのは、利用者だけ。利用者が、自分の端末で `acz open` を実行する")?;
    let (mut data, mut print) = (None, false);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match (arg.as_str(), &data) {
            ("--print", _) => print = true,
            ("--data", None) => data = args.next().map(PathBuf::from),
            _ => return Err(usage()),
        }
        if arg == "--data" && data.is_none() {
            return Err(usage());
        }
    }
    let places = places(data)?;
    let made: Result<OpenLink, _> = post(&places, LINKS_PATH, None::<&()>, LIMIT);
    let made = made.map_err(|why| match why {
        Unanswered::Said(why) => why,
        Unanswered::NotRunning | Unanswered::Silent => {
            let say = "サーバーが動いていない。先に `acz-server` を起動する";
            Refused("unavailable", say.into())
        }
    })?;
    Ok((made.link, print))
}

/// サーバーに頼んで、答えをもらえなかったわけ。
pub(crate) enum Unanswered {
    /// 渡していないと言い切れる。
    NotRunning,
    /// 行われたか分からない。
    Silent,
    Said(Refused),
}

impl<T: Into<Refused>> From<T> for Unanswered {
    fn from(why: T) -> Self {
        Self::Said(why.into())
    }
}

/// 動いているサーバーの、端末の口に頼む。`sky/local.key` を読めることが、利用者であることの印。
pub(crate) fn post<T: DeserializeOwned>(
    places: &Places,
    path: &str,
    body: Option<&impl Serialize>,
    limit: Duration,
) -> Result<T, Unanswered> {
    let port = settings(&places.config.at)?.port;
    // データがまだない間は、サーバーは、設定のフォルダに鍵を置く（12章「初めの設定」）。ふつうに始めると消すので、
    // あれば、そちらが今の鍵
    let key = std::fs::read_to_string(places.config.at.join("setup.key"))
        .or_else(|_| std::fs::read_to_string(places.data.at.sky().join("local.key")));
    let key = key.map_err(|_| Unanswered::NotRunning)?;
    // 鍵を、別の所へ回させない
    let agent = ureq::AgentBuilder::new().redirects(0).build();
    let request = agent
        .post(&format!("http://127.0.0.1:{port}{path}"))
        .timeout(limit)
        .set("Authorization", &format!("Bearer {}", key.trim()));
    let unread = |_| Refused("internal", "サーバーの返事を読めない".into());
    let answer = match body {
        None => request.call(),
        Some(body) => {
            // 出してはいけない文章が入ることがある
            let mut bytes = serde_json::to_vec(body).map_err(unread)?;
            let request = request.set("Content-Type", "application/json");
            let answer = request.send_bytes(&bytes);
            bytes.fill(0);
            std::hint::black_box(bytes.as_slice());
            answer
        }
    };
    let answer = answer.map_err(|error| match error {
        ureq::Error::Status(code, _) => {
            let say = format!("サーバーが断った（HTTP {code}）。`--data` と `ACZ_CONFIG` が、動いているサーバーと同じかを確かめる");
            Unanswered::Said(Refused("unavailable", say))
        }
        ureq::Error::Transport(error) => match error.kind() {
            ureq::ErrorKind::ConnectionFailed => Unanswered::NotRunning,
            _ => Unanswered::Silent,
        },
    })?;
    answer.into_json().map_err(|_| Unanswered::Silent)
}

fn usage() -> Refused {
    let say = "使い方: acz open [--data <データの根元>] [--print]";
    Refused("invalid_input", say.into())
}
