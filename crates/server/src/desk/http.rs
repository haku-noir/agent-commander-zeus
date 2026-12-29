//! 受け付けの入口。誰が呼んだかを確かめ、動いている実行係へつなぐ。

use std::future::poll_fn;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use acz_rules::{Refusal, Rule};
use acz_runner::NotClosed;
use acz_store::{
    ActorRefusal, ChangeError, MOST_ATTACHMENT, OpenError, Remote, StoreError, TurnError, Ulid,
};
use axum::body::{Body as Sent, HttpBody, to_bytes};
use axum::extract::{FromRequest, FromRequestParts, Query, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Router, middleware};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::{Instant, timeout_at};

pub use axum::Json;

use super::peers::Failed;
use super::web::Web;
use super::{
    Desk, asks, changes, data, keys, letters, now, open, others, places, pushes, redact, screens,
};
use crate::guard;

/// 始める途中と、始め直す間に、呼び出しを待たせる上限。`git-remote-acz` が、送り先の今の番号を待つ90秒から、
/// 送り先に尋ねる上限の60秒を引いた残りより、短くする。
const WAIT: Duration = Duration::from_secs(25);
/// 受け取る本文の大きさ。
const MOST: usize = 2 << 20;

/// 内部の誤りを、サーバーの記録に残す
pub fn record_internal(sort: &str) {
    eprintln!("内部の誤り: {sort}");
}

pub fn waiting() -> Instant {
    Instant::now() + WAIT
}

/// 今動いているもの。始める前と、始め直す間は、ない。
#[derive(Clone)]
pub struct Hub {
    now: Arc<watch::Sender<Option<Arc<Desk>>>>,
    /// `sky/local.key` の照合値。始め直しても替わらない。
    local: Arc<OnceLock<[u8; 32]>>,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            now: Arc::new(watch::Sender::new(None)),
            local: Arc::default(),
        }
    }
}

impl Hub {
    pub fn show(&self, desk: Option<Arc<Desk>>) {
        self.now.send_replace(desk);
    }

    /// 端末からの呼び出しを、この鍵で見分ける。
    pub fn trust(&self, local_key: &str) {
        let _ = self.local.set(keys::digest(local_key));
    }

    pub async fn desk(&self, until: Instant) -> Result<Arc<Desk>, Refused> {
        let mut now = self.now.subscribe();
        let found = timeout_at(until, now.wait_for(Option::is_some)).await;
        let desk = found
            .ok()
            .and_then(Result::ok)
            .and_then(|desk| desk.clone());
        desk.ok_or_else(Refused::unavailable)
    }
}

/// このPCの中の口。画面のファイルと口、端末の口、エージェントの口を出す。
pub fn local(hub: Hub, web: Arc<Web>) -> Router {
    let more = pushes::router()
        .merge(letters::router())
        .merge(asks::router().merge(super::notes::router()))
        .merge(others::router().merge(places::router()))
        .merge(now::router());
    let more = more.merge(open::terminal()).merge(redact::router());
    let more = more.merge(data::router());
    let more = more.merge(screens::terminal(hub.clone()));
    let guard = middleware::from_fn(guard::local_guard);
    screen_router(&hub, web, more)
        .layer(guard)
        .layer(middleware::from_fn_with_state(hub.clone(), uploads))
        .layer(middleware::from_fn(whole))
        .with_state(hub)
}

/// Tailscaleの口。画面のファイルと口だけを出す。許したログイン名が要り、口には、覚えたブラウザの鍵も要る。
pub fn remote(hub: Hub, web: Arc<Web>, remote: &Remote) -> Router {
    let remote = Arc::new(remote.clone());
    let guard = middleware::from_fn_with_state(remote, guard::remote_guard);
    let router = screen_router(&hub, web, Router::new());
    router
        .layer(guard)
        .layer(middleware::from_fn_with_state(hub.clone(), uploads))
        .layer(middleware::from_fn(whole))
        .with_state(hub)
}

fn screen_router(hub: &Hub, web: Arc<Web>, more: Router<Hub>) -> Router<Hub> {
    let other = async move |method: Method, at: Uri| match web.answer(&method, at.path()) {
        Some(file) => file,
        None => Refused::not_found("その口も、画面のファイルもない").into_response(),
    };
    more.merge(open::router())
        .merge(changes::router())
        .merge(screens::router(hub.clone()))
        .fallback(other)
        .layer(middleware::from_fn(unkept))
}

/// 会話の中身と鍵を、ブラウザの控えに残させない。画面のファイルだけは、自分で決める。
pub(super) async fn unkept(request: Request, next: Next) -> Response {
    let mut answer = next.run(request).await;
    let no = HeaderValue::from_static("no-store");
    let headers = answer.headers_mut();
    headers.entry(header::CACHE_CONTROL).or_insert(no);
    answer
}

/// 添付を上げる口か。
fn is_upload(method: &Method, path: &str) -> bool {
    let talk = path.strip_prefix("/api/v1/threads/");
    let talk = talk.and_then(|rest| rest.strip_suffix("/attachments"));
    method == Method::POST && talk.is_some_and(|talk| !talk.contains('/'))
}

/// 本文を受け取り終えてから、中へ渡す。読まずに断って接続を閉じると、まだ送っている相手には、断った答えが届かず、
/// つながらなかったように見える。
pub async fn whole(request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    // 添付を上げる口は、[`uploads`] が受け取る
    if is_upload(&parts.method, parts.uri.path()) {
        return next.run(Request::from_parts(parts, body)).await;
    }
    received(parts, body, MOST, next).await
}

/// 添付を上げる口は、本文が大きいので、先に鍵を確かめる。正しければ添付の上限まで受け取り、違えば、ためずに
/// 読み捨ててから断る。
async fn uploads(State(hub): State<Hub>, request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    if !is_upload(&parts.method, parts.uri.path()) {
        return next.run(Request::from_parts(parts, body)).await;
    }
    if let Err(refused) = screen_of(&hub, &parts.headers).await {
        drain(body).await;
        return refused.into_response();
    }
    received(parts, body, MOST_ATTACHMENT, next).await
}

async fn received(parts: Parts, body: Sent, most: usize, next: Next) -> Response {
    match to_bytes(body, most).await {
        Ok(body) => next.run(Request::from_parts(parts, body.into())).await,
        Err(_) => Refused::too_large().into_response(),
    }
}

/// 本文を読み捨てる。添付の上限を超えて送る相手は、待たない
async fn drain(mut body: Sent) {
    let mut left = MOST_ATTACHMENT;
    while let Some(Ok(part)) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        let size = part.data_ref().map_or(0, |data| data.len());
        let Some(rest) = left.checked_sub(size) else {
            return;
        };
        left = rest;
    }
}

/// DBとプロセスを待つ仕事。
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Refused> {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|_| Refused::internal())
}

pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    let mut all = headers.get_all(header::AUTHORIZATION).iter();
    let value = all.next()?.to_str().ok()?;
    // 二つあれば、どちらとも決めない
    all.next()
        .is_none()
        .then(|| value.strip_prefix("Bearer "))?
}

/// `sky/local.key` を読める、端末からの呼び出し。
pub struct Terminal(pub Arc<Desk>);

impl FromRequestParts<Hub> for Terminal {
    type Rejection = Refused;

    async fn from_request_parts(parts: &mut Parts, hub: &Hub) -> Result<Self, Refused> {
        let key = bearer(&parts.headers).ok_or_else(Refused::unknown_caller)?;
        let desk = hub.desk(waiting()).await?;
        if desk.keys.who(key).is_some() {
            return Err(Refused::needs_person());
        }
        match hub.local.get() {
            Some(known) if *known == keys::digest(key) => Ok(Self(desk)),
            _ => Err(Refused::unknown_caller()),
        }
    }
}

/// 端末から呼んだ画面の処理の、ブラウザの番号の代わり
const TERMINAL: Ulid = Ulid::from_number(0);

/// 端末の鍵で呼ぶ、画面と同じ処理。
pub async fn known_terminal(terminal: Terminal, mut request: Request, next: Next) -> Response {
    let (desk, browser) = (terminal.0, TERMINAL);
    request.extensions_mut().insert(Screen { desk, browser });
    next.run(request).await
}

/// 覚えたブラウザからの呼び出し。[`known_screen`] か [`known_terminal`] を通ったものだけが取り出せる。
#[derive(Clone)]
pub struct Screen {
    pub desk: Arc<Desk>,
    pub browser: Ulid,
}

impl Screen {
    /// 操作の記録に残す、呼んだ人。
    pub fn caller(&self) -> String {
        match self.browser == TERMINAL {
            true => "acz:terminal".into(),
            false => format!("acz:browser/{}", self.browser),
        }
    }
}

impl FromRequestParts<Hub> for Screen {
    type Rejection = Refused;

    async fn from_request_parts(parts: &mut Parts, _: &Hub) -> Result<Self, Refused> {
        let screen = parts.extensions.get::<Self>().cloned();
        screen.ok_or_else(Refused::unknown_caller)
    }
}

/// 覚えたブラウザの鍵なら、そのブラウザ。
async fn screen_of(hub: &Hub, headers: &HeaderMap) -> Result<(Arc<Desk>, Ulid), Refused> {
    let key = bearer(headers).ok_or_else(Refused::unknown_caller)?;
    let digest = keys::digest(key);
    let desk = hub.desk(waiting()).await?;
    if desk.keys.who(key).is_some() {
        return Err(Refused::needs_person());
    }
    let mine = desk.clone();
    let found = blocking(move || mine.read(|reader| reader.browser(&digest))).await??;
    let (browser, _) = found.ok_or_else(Refused::unknown_caller)?;
    Ok((desk, browser))
}

/// 画面の口の全部に掛ける、鍵の確かめ。
pub async fn known_screen(
    State(hub): State<Hub>,
    mut request: Request,
    next: Next,
) -> Result<Response, Refused> {
    let (desk, browser) = screen_of(&hub, request.headers()).await?;
    desk.used(browser);
    request.extensions_mut().insert(Screen { desk, browser });
    Ok(next.run(request).await)
}

/// JSONの本文。読めなければ、ほかの断り方と同じ形で返す。
pub struct Body<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for Body<T> {
    type Rejection = Refused;

    async fn from_request(request: Request, state: &S) -> Result<Self, Refused> {
        let read = Json::from_request(request, state).await;
        read.map(|Json(body)| Self(body))
            .map_err(|why| Refused::invalid(format!("本文を読めない: {}", why.body_text())))
    }
}

/// 探す語のように、出してはいけないものが入る本文。[`Body`] のわけには、書いた値が入ることがあるので、出さない。
pub struct Quiet<T>(pub T);

impl<T: DeserializeOwned> FromRequest<Hub> for Quiet<T> {
    type Rejection = Refused;

    async fn from_request(request: Request, hub: &Hub) -> Result<Self, Refused> {
        let read = Json::from_request(request, hub).await;
        read.map(|Json(body)| Self(body))
            .map_err(|_| Refused::invalid("本文を読めない。項目の名前と、値の形を確かめる"))
    }
}

/// URLの `?` より後ろ。
pub struct Params<T>(pub T);

impl<T: DeserializeOwned> FromRequestParts<Hub> for Params<T> {
    type Rejection = Refused;

    async fn from_request_parts(parts: &mut Parts, hub: &Hub) -> Result<Self, Refused> {
        let read = Query::from_request_parts(parts, hub).await;
        read.map(|Query(params)| Self(params))
            .map_err(|why| Refused::invalid(format!("指定を読めない: {}", why.body_text())))
    }
}

/// 断った答え。本文は `{"error": <記号>, "message": <わけ>, "rule": <決まりの番号>, "needs": [<先に要るもの>], "detail": {<直す所など>}}`。記号は、製品間の約束の
/// 2章に合わせる。鍵のないものだけは `unauthorized`。DBの誤りの中身と、ほかの会話のことは入れない。
#[derive(Debug)]
pub struct Refused {
    status: StatusCode,
    code: &'static str,
    say: String,
    rule: Option<Rule>,
    /// 先に要るもの。
    needs: Vec<&'static str>,
    /// 直す所など、画面が使うもの。書かれた文は入れない。
    detail: Option<Value>,
}

impl Refused {
    fn new(status: StatusCode, code: &'static str, say: impl Into<String>) -> Self {
        Self {
            status,
            code,
            say: say.into(),
            rule: None,
            needs: vec![],
            detail: None,
        }
    }

    pub fn with(self, detail: Value) -> Self {
        let detail = Some(detail);
        Self { detail, ..self }
    }

    pub(super) fn is_not_found(&self) -> bool {
        self.code == "not_found"
    }

    /// わけだけを、「権限がない」に替える。決まりの番号は残す。
    pub(super) fn without_permission(self) -> Self {
        Self {
            rule: self.rule,
            ..Self::not_permitted(NO_PERMISSION)
        }
    }

    /// データがまだないので、初めの設定の口のほかは、まだ使えない。
    pub fn setup_needed() -> Self {
        let say = "初めの設定の途中。データの場所を決めると、使える";
        Self::new(StatusCode::CONFLICT, "setup_needed", say)
    }

    pub fn invalid(say: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_input", say)
    }

    pub fn not_found(say: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", say)
    }

    /// 今の状態では、できない。
    pub fn blocked(say: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "blocked", say)
    }

    /// 先に、利用者がすることがある。`needs` は、画面が次に開くものを決めるための名前。
    pub fn needs(needs: &[&'static str], say: impl Into<String>) -> Self {
        Self {
            needs: needs.to_vec(),
            ..Self::blocked(say)
        }
    }

    /// 権限がない。会話からの操作だけが当たる。
    pub(super) fn not_permitted(say: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "not_permitted", say)
    }

    /// 見た後に、ほかの操作で変わった。
    pub(super) fn conflict(say: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", say)
    }

    fn too_large() -> Self {
        let say = "本文が大きすぎるか、途中で切れた";
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, "invalid_input", say)
    }

    pub(super) fn unknown_caller() -> Self {
        let say = "鍵がないか、使えない。端末で `acz open` を実行すると、画面を開ける";
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", say)
    }

    pub fn used_link() -> Self {
        let say = "リンクが切れているか、もう使われている。端末で `acz open` を、もう一度実行する";
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", say)
    }

    /// 番号が違っても、切れていても、使われていても、同じ文にする。
    pub fn used_number() -> Self {
        let say = "番号が違うか、もう使えない。番号を出した画面で、出し直す";
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", say)
    }

    pub fn used_ticket() -> Self {
        let say = "札が切れているか、もう使われている。もう一度受け取る";
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", say)
    }

    /// エージェントのプロセスからの、人だけの操作。
    pub fn needs_person() -> Self {
        let say = "利用者だけが、画面か端末で行える";
        Self::new(StatusCode::FORBIDDEN, "needs_person", say)
    }

    /// 行われたか分からないこともある。同じ操作IDで、もう一度頼める。
    pub fn unavailable() -> Self {
        Self::unavailable_because("サーバーを始めているか、止めている途中")
    }

    pub fn unavailable_because(why: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", why)
    }

    /// 今のつなぎ方では、できない。
    pub(super) fn unsupported(say: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_IMPLEMENTED, "unsupported", say)
    }

    /// ほかの製品を、呼べなかったか、断られた。
    pub(super) fn by_peer(failed: &Failed) -> Self {
        match failed {
            Failed::OtherVersion(why) => Self::new(StatusCode::NOT_IMPLEMENTED, "unsupported", why),
            failed if failed.is_for_now() => Self::unavailable_because(failed.why()),
            Failed::Refused { code, message } => {
                Self::blocked(message).with(serde_json::json!({ "code": code }))
            }
            failed => Self::unavailable_because(failed.why()),
        }
    }

    pub fn internal() -> Self {
        let say = "サーバーの中で誤りが起きた";
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", say)
    }

    /// DBの食い違いと、保存の失敗。相手には同じ文を返し、サーバーの記録にだけ、わけの種類を残す。
    /// `sort` に、中身、値、場所を入れない
    pub fn broken(sort: &str) -> Self {
        record_internal(sort);
        Self::internal()
    }
}

impl From<TurnError> for Refused {
    fn from(error: TurnError) -> Self {
        match error {
            TurnError::Refused(rule, why) => Self {
                rule: Some(rule),
                ..refusal(&why)
            },
            TurnError::Unsettled(_) => Self::blocked("ほかの製品へ送る途中の操作がある"),
            TurnError::Store(StoreError::OpMismatch) => {
                let say = "同じ操作IDで、内容が違う";
                Self::new(StatusCode::CONFLICT, "op_mismatch", say)
            }
            error @ (TurnError::Mismatch(_) | TurnError::Store(_)) => Self::broken(&error.sort()),
        }
    }
}

impl From<ChangeError> for Refused {
    fn from(error: ChangeError) -> Self {
        match error {
            ChangeError::NotThere(what) => Self::not_found(format!("その{what}はない")),
            ChangeError::Closed
            | ChangeError::ProviderFixed
            | ChangeError::Busy
            | ChangeError::Unsendable
            | ChangeError::Denied
            | ChangeError::Frozen
            | ChangeError::NotInEffect
            | ChangeError::OtherKind { .. }
            | ChangeError::TooManyWords { .. }
            | ChangeError::LocalOnly
            | ChangeError::NoProvider
            | ChangeError::NotAnswering
            | ChangeError::Blocked(_)
            | ChangeError::Taken => Self::blocked(error.to_string()),
            ChangeError::NotPermitted | ChangeError::Wider => {
                Self::not_permitted(error.to_string())
            }
            ChangeError::Stale => Self::conflict(error.to_string()),
            ChangeError::Note(why) => super::screens::note_refusal(&why),
            ChangeError::Actor(why) => why.into(),
            ChangeError::Store(error) => error.into(),
        }
    }
}

impl From<ActorRefusal> for Refused {
    fn from(why: ActorRefusal) -> Self {
        let say = why.to_string();
        match why {
            ActorRefusal::NotConnected => {
                Self::new(StatusCode::NOT_IMPLEMENTED, "unsupported", say)
            }
            ActorRefusal::NoUser => Self::needs(&["user_actor"], say),
            ActorRefusal::Unknown => Self::not_found(say),
            ActorRefusal::NotYours => Self::not_permitted(say),
            ActorRefusal::NoRegistrar
            | ActorRefusal::InUse
            | ActorRefusal::Retired
            | ActorRefusal::AlreadyBound
            | ActorRefusal::Unsettled
            | ActorRefusal::NoActor
            | ActorRefusal::Continued
            | ActorRefusal::NotOffered => Self::blocked(say),
        }
    }
}

impl From<OpenError> for Refused {
    fn from(error: OpenError) -> Self {
        match error {
            OpenError::Invalid(_) => Self::invalid(error.to_string()),
            // 送れない会話は、ない会話と同じ
            OpenError::NotFound | OpenError::Withheld(_) => Self::not_found("その会話はない"),
            OpenError::Untold | OpenError::Pending | OpenError::Unread => {
                Self::unavailable_because(error.to_string())
            }
            OpenError::Store(error) => Self::broken(&error.sort()),
            OpenError::UnknownKind(_) => Self::broken("Open.UnknownKind"),
            OpenError::Resync => Self::broken("Open.Resync"),
        }
    }
}

impl From<NotClosed> for Refused {
    fn from(error: NotClosed) -> Self {
        match error {
            NotClosed::Busy => Self::blocked(error.to_string()),
            NotClosed::Store(error) => error.into(),
        }
    }
}

const NO_PERMISSION: &str = "この相手に、その操作をする権限がない";

/// 規則が断ったわけを、画面とエージェントに出す文にする。
fn refusal(why: &Refusal) -> Refused {
    Refused::blocked(match why {
        Refusal::NoSuchThread => return Refused::not_found("その会話はない"),
        Refusal::NoSuchTurn => return Refused::not_found("その応答はない"),
        Refusal::NoSuchInput => return Refused::not_found("その入力はない"),
        Refusal::ThreadGone => "片付けた会話なので、変えられない",
        Refusal::NoSuchMessage => return Refused::not_found("そのメッセージはない"),
        Refusal::NotPermitted(_) => {
            return Refused::not_permitted(NO_PERMISSION);
        }
        Refusal::ToSelf => "自分には送れない",
        Refusal::NotYourTurn => "答える番ではない",
        Refusal::NoSuchHold => "その理由では、もう止めていない",
        Refusal::CannotRelease => {
            "この理由は、利用者の操作では外れない。もとのわけがなくなると外れる"
        }
        Refusal::AlreadySent => "もう送ったので、取り下げられない",
        Refusal::NotUnknown => "届いたか分からないものではないか、もう決まっている",
        Refusal::WithdrawMessage => "依頼と質問は、送った側から取り下げる",
        Refusal::NotAnswering => "応答していない会話からは、送れない",
        Refusal::NotSender => "取り下げられるのは、送った側だけ",
        Refusal::NotReceived => "まだ読んでいない。入力として届いてから返す",
        Refusal::WrongAnswer => {
            "その種類の返信は、今は返せない。質問には `answer` か `decline` で返す"
        }
        Refusal::AlreadyAccepted => "もう引き受けている",
        Refusal::AlreadyDone => "もう終わっている",
        Refusal::NeedsUnderstanding => "先に理解の確認が要る。`question` で返し、相手の答えを待つ",
        Refusal::TaskIncomplete => "Taskに足りない項目がある。`question` で相談する",
        Refusal::NoActor => {
            "相手の会話に担当がないので、Taskの依頼は受けられない。Taskを付けずに頼むか、担当のある会話に頼む"
        }
        Refusal::StillAnswering => "応答している。先に止める",
        _ => "今の状態では、できない",
    })
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let mut body = json!({ "error": self.code, "message": self.say });
        if let Some(rule) = self.rule {
            body["rule"] = json!(format!("{rule:?}"));
        }
        if !self.needs.is_empty() {
            body["needs"] = json!(self.needs);
        }
        if let Some(detail) = self.detail {
            body["detail"] = detail;
        }
        (self.status, Json(body)).into_response()
    }
}
