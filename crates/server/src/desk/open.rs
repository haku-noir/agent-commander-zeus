//! 画面を開く人の確かめ方（11章）。端末の鍵 → 一度だけ使えるリンク → ブラウザの鍵。
//!
//! リンクの中の符号は `#` より後ろに置く。ブラウザは、そこをサーバーにも `Referer` にも送らない。

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use acz_cli::terminal::{LINKS_PATH, OpenLink};
use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::post;
use serde::{Deserialize, Serialize};

use super::http::{Body, Hub, Json, Refused, Terminal, bearer, blocking, waiting};
use super::keys::{digest, new_key};

/// リンクを使える時間。
const OPEN_FOR: Duration = Duration::from_secs(60);
/// 札を使える時間。受け取って、すぐつなぐ。
const TICKET_FOR: Duration = Duration::from_secs(20);
/// ブラウザの名前の長さ（文字）。
const LONGEST_NAME: usize = 100;

/// 一度だけ使える符号。照合値と、切れる時刻だけを、メモリに持つ。実行係を始め直すと、すべて使えなくなる。
pub struct Codes {
    all: Mutex<HashMap<[u8; 32], Instant>>,
    lasts: Duration,
}

impl Codes {
    /// 画面を開くリンク。
    pub fn links() -> Self {
        Self::lasting(OPEN_FOR)
    }

    /// 変化の知らせにつなぐ札。
    pub fn tickets() -> Self {
        Self::lasting(TICKET_FOR)
    }

    fn lasting(lasts: Duration) -> Self {
        let all = Mutex::default();
        Self { all, lasts }
    }

    pub fn seconds(&self) -> u64 {
        self.lasts.as_secs()
    }

    pub fn give(&self, now: Instant) -> Result<String, getrandom::Error> {
        let code = new_key()?;
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, until| now < *until);
        all.insert(digest(&code), now + self.lasts);
        Ok(code)
    }

    /// 使えれば真。同じものは、二度使えない。
    pub fn take(&self, code: &str, now: Instant) -> bool {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.remove(&digest(code)).is_some_and(|until| now < until)
    }
}

/// 端末からの口。Tailscaleの口には出さない。
pub fn terminal() -> Router<Hub> {
    Router::new().route(LINKS_PATH, post(link))
}

pub fn router() -> Router<Hub> {
    Router::new().route("/api/v1/browsers", post(remember))
}

async fn link(terminal: Terminal) -> Result<Json<OpenLink>, Refused> {
    let code = terminal.0.links.give(Instant::now());
    let code = code.map_err(|_| Refused::internal())?;
    Ok(Json(OpenLink {
        link: format!("{}/#open={code}", terminal.0.here.url),
        seconds: terminal.0.links.seconds(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Remember {
    pub code: String,
    /// 設定の画面の一覧に出す。
    name: String,
}

impl Remember {
    /// 一覧に出す名前。
    pub fn name(&self) -> Result<String, Refused> {
        let name: String = self.name.trim().chars().take(LONGEST_NAME).collect();
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(Refused::invalid("ブラウザの名前が正しくない"));
        }
        Ok(name)
    }
}

#[derive(Serialize)]
pub(super) struct Remembered {
    /// 準備の状態では、まだ決まらないので、空。
    pub id: String,
    /// この返事でだけ渡す。サーバーには、照合値しか残らない。
    pub key: String,
}

/// リンクの符号を、ブラウザの鍵に替える。鍵なしで呼べる、ただ一つの変更の口。
async fn remember(
    State(hub): State<Hub>,
    headers: HeaderMap,
    Body(ask): Body<Remember>,
) -> Result<Json<Remembered>, Refused> {
    let desk = hub.desk(waiting()).await?;
    if bearer(&headers).is_some_and(|key| desk.keys.who(key).is_some()) {
        return Err(Refused::needs_person());
    }
    let name = ask.name()?;
    if !desk.links.take(&ask.code, Instant::now()) {
        return Err(Refused::used_link());
    }
    let key = new_key().map_err(|_| Refused::internal())?;
    let digest = digest(&key);
    let save = move || {
        let save = |runner: &acz_runner::Runner| runner.save(|w| w.add_browser(&name, &digest));
        desk.talks.ask(save)
    };
    let id = super::talks::settled(blocking(save).await?)?.to_string();
    Ok(Json(Remembered { id, key }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ACZ-54
    #[test]
    fn acz_54_a_link_is_used_once_and_only_for_a_minute() {
        let (links, now) = (Codes::links(), Instant::now());
        let (a, b) = (links.give(now).unwrap(), links.give(now).unwrap());
        assert!(links.take(&a, now + Duration::from_secs(59)));
        assert!(!links.take(&a, now), "二度目");
        assert!(!links.take(&b, now + OPEN_FOR), "切れた後");
        assert!(!links.take(&b, now), "切れた後に一度試したもの");
        assert!(!links.take("", now));
        // 切れたものは、次に作るときに忘れる
        links.give(now).unwrap();
        links.give(now + OPEN_FOR).unwrap();
        assert_eq!(links.all.lock().unwrap().len(), 1);
        let tickets = Codes::tickets();
        let ticket = tickets.give(now).unwrap();
        assert!(!tickets.take(&ticket, now + TICKET_FOR));
    }
}
