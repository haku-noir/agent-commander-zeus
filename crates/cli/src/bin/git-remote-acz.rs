//! pushを受けてACZへ渡す、Gitの部品。使い方は `acz_cli::push` を参照。

use std::io::{stdin, stdout};
use std::process::ExitCode;
use std::time::Duration;

use acz_cli::push::{
    Ask, LIST_PATH, OFFER_PATH, PushAnswer, PushList, PushListed, PushOffer, Where, helper, hook,
};
use acz_cli::{ENV_THREAD_ID, ENV_TOKEN, ENV_URL, HEADER_THREAD_ID, is_loopback_url};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// 送り先への問い合わせの上限（60秒まで）より、長く待つ。
const LIST_LIMIT: Duration = Duration::from_secs(90);
/// 問い合わせと検査（60秒ずつまで）と、まとめての許しで送る時間より、長く待つ。
const OFFER_LIMIT: Duration = Duration::from_secs(240);

fn env(name: &str) -> Result<String, String> {
    let value = std::env::var(name).ok().filter(|v| !v.is_empty());
    value.ok_or_else(|| format!("環境変数 {name} がない。ACZが起動したエージェントの中で実行する"))
}

struct Server {
    base: String,
    token: String,
    thread: Option<String>,
}

impl Server {
    fn new() -> Result<Self, String> {
        let base = env(ENV_URL)?;
        if !is_loopback_url(&base) {
            return Err(format!("{ENV_URL} が、このPCの中を指していない"));
        }
        Ok(Self {
            base: base.trim_end_matches('/').into(),
            token: env(ENV_TOKEN)?,
            thread: env(ENV_THREAD_ID).ok(),
        })
    }

    fn call<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
        limit: Duration,
    ) -> Result<T, String> {
        // 鍵を、別の所へ回させない。
        let agent = ureq::AgentBuilder::new().redirects(0).build();
        let mut request = agent
            .post(&format!("{}{path}", self.base))
            .timeout(limit)
            .set("Authorization", &format!("Bearer {}", self.token));
        if let Some(thread) = &self.thread {
            request = request.set(HEADER_THREAD_ID, thread);
        }
        // 誤りの文に、相手の返した文や、送り先を入れない。
        let answer = request.send_json(body).map_err(|error| match error {
            ureq::Error::Status(code, _) => format!("ACZが断った（HTTP {code}）"),
            ureq::Error::Transport(_) => "ACZにつながらないか、返事がない".to_string(),
        })?;
        match answer.status() {
            200 => answer.into_json().map_err(|_| "ACZの返事を読めない".into()),
            code => Err(format!("ACZの返事が違う（HTTP {code}）")),
        }
    }
}

impl Ask for Server {
    fn list(&self, ask: &PushList) -> Result<PushListed, String> {
        self.call(LIST_PATH, ask, LIST_LIMIT)
    }

    fn offer(&self, ask: &PushOffer) -> Result<PushAnswer, String> {
        self.call(OFFER_PATH, ask, OFFER_LIMIT)
    }
}

fn text(path: std::path::PathBuf) -> Result<String, String> {
    let text = path.into_os_string().into_string();
    text.map_err(|_| "場所を、文字として読めない".into())
}

fn say(text: &str) {
    for line in text.lines().filter(|line| !line.is_empty()) {
        eprintln!("ACZ: {line}");
    }
}

/// 真なら、Gitにそのまま続けさせる。
fn run() -> Result<bool, String> {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| "引数を読めない"))
        .collect::<Result<_, _>>()?;
    let (by_hook, url) = match &args[..] {
        [flag, _, url] if flag == "--hook" => (true, url),
        [_, url] => (false, url),
        _ => return Err("Gitが、pushのときに呼ぶ".into()),
    };
    let base = std::env::current_dir().map_err(|_| "今の場所が分からない")?;
    // 相対の場所で渡ることがある。フックには渡らないので、Gitと同じに、今の場所から見つけてもらう。
    let place = std::env::var_os("GIT_DIR").map(|place| base.join(place));
    let at = Where {
        place: text(place.unwrap_or_else(|| base.clone()))?,
        base: text(base)?,
        url: url.clone(),
    };
    if by_hook {
        // 読み替えで受けたpushでは、ACZに尋ねない。
        if url.starts_with("acz::") {
            return Ok(true);
        }
        return hook(&at, stdin().lock(), say, &Server::new()?);
    }
    helper(&at, stdin().lock(), stdout().lock(), say, &Server::new()?).map(|()| true)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(why) => {
            say(&format!("{why}。送っていない"));
            ExitCode::FAILURE
        }
    }
}
