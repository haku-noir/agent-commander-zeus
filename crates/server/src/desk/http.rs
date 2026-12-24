//! 受け付けの入口。誰が呼んだかを確かめ、動いている実行係へつなぐ。

use std::sync::Arc;
use std::time::Duration;

use acz_rules::ThreadId;
use acz_store::{StoreError, TurnError, Ulid};
use axum::body::to_bytes;
use axum::extract::{FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{StatusCode, header::AUTHORIZATION};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, middleware};
use serde_json::json;
use tokio::sync::watch;
use tokio::time::{Instant, timeout_at};

use super::{Desk, keys, pushes, talks};
use crate::guard;

/// 始める途中と、始め直す間に、呼び出しを待たせる上限。`git-remote-acz` が、送り先の今の番号を待つ90秒から、
/// 送り先に尋ねる上限の60秒を引いた残りより、短くする。
const WAIT: Duration = Duration::from_secs(25);
/// 受け取る本文の大きさ。
const MOST: usize = 2 << 20;

/// 今動いているもの。始める前と、始め直す間は、ない。
#[derive(Clone)]
pub struct Hub(Arc<watch::Sender<Option<Arc<Desk>>>>);

impl Default for Hub {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(None)))
    }
}

impl Hub {
    pub fn show(&self, desk: Option<Arc<Desk>>) {
        self.0.send_replace(desk);
    }

    async fn desk(&self, until: Instant) -> Result<Arc<Desk>, Refused> {
        let mut now = self.0.subscribe();
        let found = timeout_at(until, now.wait_for(Option::is_some)).await;
        let desk = found
            .ok()
            .and_then(Result::ok)
            .and_then(|desk| desk.clone());
        desk.ok_or_else(Refused::unavailable)
    }
}

/// このPCの中の口。
pub fn local(hub: Hub) -> Router {
    Router::new()
        .merge(pushes::router())
        .merge(talks::router())
        .layer(middleware::from_fn(guard::local_guard))
        .layer(middleware::from_fn(whole))
        .with_state(hub)
}

/// 本文を受け取り終えてから、中へ渡す。読まずに断って接続を閉じると、まだ送っている相手には、断った答えが届かず、
/// つながらなかったように見える。
async fn whole(request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    match to_bytes(body, MOST).await {
        Ok(body) => next.run(Request::from_parts(parts, body.into())).await,
        Err(_) => Refused::too_large().into_response(),
    }
}

/// DBとプロセスを待つ仕事。
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Refused> {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|_| Refused::internal())
}

fn bearer(parts: &Parts) -> Option<&str> {
    let mut all = parts.headers.get_all(AUTHORIZATION).iter();
    let value = all.next()?.to_str().ok()?;
    // 二つあれば、どちらとも決めない
    all.next()
        .is_none()
        .then(|| value.strip_prefix("Bearer "))?
}

/// 会話の鍵を付けた呼び出し。引数で名乗ったものは見ない（11章）。
pub struct Agent {
    pub desk: Arc<Desk>,
    pub who: ThreadId,
    /// 答えを待たせてよい時刻。
    pub until: Instant,
}

impl FromRequestParts<Hub> for Agent {
    type Rejection = Refused;

    async fn from_request_parts(parts: &mut Parts, hub: &Hub) -> Result<Self, Refused> {
        let until = Instant::now() + WAIT;
        let key = bearer(parts).ok_or_else(Refused::unknown_caller)?;
        let desk = hub.desk(until).await?;
        let who = desk.keys.who(key).ok_or_else(Refused::unknown_caller)?;
        Ok(Self { desk, who, until })
    }
}

/// 覚えたブラウザからの呼び出し。
pub struct Screen {
    pub desk: Arc<Desk>,
    pub browser: Ulid,
}

impl Screen {
    /// 操作の記録に残す、呼んだ人。
    pub fn caller(&self) -> String {
        format!("acz:browser/{}", self.browser)
    }
}

impl FromRequestParts<Hub> for Screen {
    type Rejection = Refused;

    async fn from_request_parts(parts: &mut Parts, hub: &Hub) -> Result<Self, Refused> {
        let digest = keys::digest(bearer(parts).ok_or_else(Refused::unknown_caller)?);
        let desk = hub.desk(Instant::now() + WAIT).await?;
        let mine = desk.clone();
        let found = blocking(move || mine.read(|reader| reader.browser(&digest))).await??;
        let (browser, _) = found.ok_or_else(Refused::unknown_caller)?;
        Ok(Self { desk, browser })
    }
}

/// 断った答え。本文は `{"error": <記号>, "message": <わけ>}`。
#[derive(Debug)]
pub struct Refused {
    status: StatusCode,
    code: &'static str,
    say: String,
}

impl Refused {
    fn new(status: StatusCode, code: &'static str, say: impl Into<String>) -> Self {
        let say = say.into();
        Self { status, code, say }
    }

    pub fn invalid(say: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_input", say)
    }

    fn too_large() -> Self {
        let say = "本文が大きすぎるか、途中で切れた";
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, "invalid_input", say)
    }

    fn unknown_caller() -> Self {
        let say = "鍵がないか、使えない";
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", say)
    }

    /// 行われたか分からないこともある。同じ操作IDで、もう一度頼める。
    pub fn unavailable() -> Self {
        let say = "サーバーを始めているか、止めている途中";
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", say)
    }

    fn internal() -> Self {
        let say = "サーバーの中で誤りが起きた";
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", say)
    }
}

impl From<TurnError> for Refused {
    fn from(error: TurnError) -> Self {
        let conflict = |code| Self::new(StatusCode::CONFLICT, code, error.to_string());
        match &error {
            TurnError::Refused(..) | TurnError::Unsettled(_) => conflict("blocked"),
            TurnError::Store(StoreError::OpMismatch) => conflict("op_mismatch"),
            // DBの誤りの中身は、口の外に出さない
            TurnError::Mismatch(_) | TurnError::Store(_) => Self::internal(),
        }
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let body = json!({ "error": self.code, "message": self.say });
        (self.status, Json(body)).into_response()
    }
}
