//! 2 つの口の入口での検査。
//!
//! - ローカル口: この PC の中からの要求だけを受ける。`Tailscale-*` ヘッダが付いた要求は、
//!   Tailscale Serve の転送先を誤ってこの口に向けたものとして拒否する。
//! - Tailscale 口: Tailscale Serve から転送された、許可したログインの要求だけを受ける。
//!
//! どちらの口も CORS の応答ヘッダを返さない。

use std::sync::Arc;

use axum::Json;
use axum::extract::{Request, State};
use axum::http::header::{HOST, ORIGIN, UPGRADE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::json;

use crate::config::RemoteConfig;

const TAILSCALE_PREFIX: &str = "tailscale-";
const TAILSCALE_LOGIN: &str = "tailscale-user-login";
const SEC_FETCH_SITE: &str = "sec-fetch-site";
const SEC_FETCH_MODE: &str = "sec-fetch-mode";
const SEC_FETCH_DEST: &str = "sec-fetch-dest";

/// 要求を出した相手。検査を通った要求に付く。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "via", rename_all = "snake_case")]
pub enum Caller {
    Local,
    Tailscale { login: String },
}

impl Caller {
    /// 承認の確定者などに記録する名前。
    pub fn actor(&self) -> String {
        match self {
            Caller::Local => "human:local".into(),
            Caller::Tailscale { login } => format!("human:{login}"),
        }
    }
}

/// 拒否した理由。応答の `error` に入る。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    TailscaleHeaderOnLocalPort,
    HostMismatch,
    LoginMissing,
    LoginAmbiguous,
    LoginNotAllowed,
    OriginMismatch,
    FetchMetadataMismatch,
    CorsDisabled,
}

impl Rejection {
    pub fn code(self) -> &'static str {
        match self {
            Rejection::TailscaleHeaderOnLocalPort => "tailscale_header_on_local_port",
            Rejection::HostMismatch => "host_mismatch",
            Rejection::LoginMissing => "login_missing",
            Rejection::LoginAmbiguous => "login_ambiguous",
            Rejection::LoginNotAllowed => "login_not_allowed",
            Rejection::OriginMismatch => "origin_mismatch",
            Rejection::FetchMetadataMismatch => "fetch_metadata_mismatch",
            Rejection::CorsDisabled => "cors_disabled",
        }
    }
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        (StatusCode::FORBIDDEN, Json(json!({ "error": self.code() }))).into_response()
    }
}

/// ヘッダがちょうど 1 つあるときだけ、その値を返す。
fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?;
    if values.next().is_some() {
        return None;
    }
    first.to_str().ok()
}

fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
    headers
        .get(UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

fn is_read(method: &Method) -> bool {
    method == Method::GET || method == Method::HEAD
}

/// ほかのアプリやタブからリンクを踏んで画面（HTML）を開く通常のトップレベル遷移か。
/// API・制御口・WebSocket や、iframe / 画像 / fetch などの埋め込み読み取りは対象外にする。
fn is_top_level_ui_navigation(method: &Method, path: &str, headers: &HeaderMap) -> bool {
    method == Method::GET
        && !path.starts_with("/api/")
        && path != "/api"
        && !path.starts_with("/agent/")
        && path != "/agent"
        && path != "/ws"
        && headers.get(SEC_FETCH_MODE).map(HeaderValue::as_bytes) == Some(b"navigate")
        && headers.get(SEC_FETCH_DEST).map(HeaderValue::as_bytes) == Some(b"document")
}

/// `127.0.0.1:4420` のような値から、ホスト名の部分を取り出す。
fn host_name(authority: &str) -> &str {
    match authority.strip_prefix('[') {
        Some(_) => authority.split_inclusive(']').next().unwrap_or(authority),
        None => authority
            .rsplit_once(':')
            .map_or(authority, |(host, _)| host),
    }
}

fn is_loopback_host(authority: &str) -> bool {
    matches!(host_name(authority), "127.0.0.1" | "localhost" | "[::1]")
}

fn is_loopback_origin(origin: &str) -> bool {
    origin
        .strip_prefix("http://")
        .is_some_and(|rest| !rest.contains(['/', '@']) && is_loopback_host(rest))
}

pub fn check_local(method: &Method, headers: &HeaderMap) -> Result<Caller, Rejection> {
    if headers
        .keys()
        .any(|name| name.as_str().starts_with(TAILSCALE_PREFIX))
    {
        return Err(Rejection::TailscaleHeaderOnLocalPort);
    }
    // 外のサイトが名前解決を差し替えてこの口を叩くのを防ぐ。
    if !single(headers, HOST.as_str()).is_some_and(is_loopback_host) {
        return Err(Rejection::HostMismatch);
    }
    if method == Method::OPTIONS {
        return Err(Rejection::CorsDisabled);
    }
    if !is_read(method) || is_websocket_upgrade(headers) {
        // ブラウザからの書き込みは、この PC の中のページからだけ受ける。
        // 制御 CLI のようにブラウザでない呼び出しは `Origin` を付けない。
        if headers.contains_key(ORIGIN)
            && !single(headers, ORIGIN.as_str()).is_some_and(is_loopback_origin)
        {
            return Err(Rejection::OriginMismatch);
        }
        if let Some(site) = headers.get(SEC_FETCH_SITE)
            && !matches!(site.as_bytes(), b"same-origin" | b"none")
        {
            return Err(Rejection::FetchMetadataMismatch);
        }
    }
    Ok(Caller::Local)
}

pub fn check_remote(
    config: &RemoteConfig,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
) -> Result<Caller, Rejection> {
    let authority = config.authority();
    let host_matches = single(headers, HOST.as_str()).is_some_and(|host| {
        host.eq_ignore_ascii_case(authority)
            // 既定のポートは、付いていても付いていなくても同じ。
            || (!authority.contains(':') && host.eq_ignore_ascii_case(&format!("{authority}:443")))
    });
    if !host_matches {
        return Err(Rejection::HostMismatch);
    }

    let mut logins = headers.get_all(TAILSCALE_LOGIN).iter();
    let Some(first) = logins.next() else {
        return Err(Rejection::LoginMissing);
    };
    if logins.next().is_some() {
        return Err(Rejection::LoginAmbiguous);
    }
    let login = first.to_str().map_err(|_| Rejection::LoginNotAllowed)?;
    let matches = config
        .allowed_logins
        .iter()
        .filter(|allowed| allowed.eq_ignore_ascii_case(login))
        .count();
    if login.is_empty() || matches != 1 {
        return Err(Rejection::LoginNotAllowed);
    }

    if method == Method::OPTIONS {
        return Err(Rejection::CorsDisabled);
    }
    let websocket = is_websocket_upgrade(headers);
    let site = headers.get(SEC_FETCH_SITE).map(HeaderValue::as_bytes);
    if !is_read(method) || websocket {
        if single(headers, ORIGIN.as_str()) != Some(config.origin.as_str()) {
            return Err(Rejection::OriginMismatch);
        }
        match site {
            Some(b"same-origin") => {}
            // WebSocket の開始に Fetch Metadata を付けないブラウザがあるので、
            // そのときは `Origin` の一致だけで受ける。
            None if websocket => {}
            _ => return Err(Rejection::FetchMetadataMismatch),
        }
    } else if matches!(site, Some(value) if !matches!(value, b"same-origin" | b"none"))
        && !is_top_level_ui_navigation(method, path, headers)
    {
        // ほかのサイトのページに埋め込まれた読み取りや、外部からの API 直接遷移は受けない。
        return Err(Rejection::FetchMetadataMismatch);
    }

    Ok(Caller::Tailscale {
        login: login.to_string(),
    })
}

/// どちらの口でも付ける応答ヘッダ。UI が外部の資源を読み込めないようにする。
fn harden(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; \
             connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ),
    );
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    response
}

pub async fn local_guard(mut request: Request, next: Next) -> Response {
    match check_local(request.method(), request.headers()) {
        Ok(caller) => {
            request.extensions_mut().insert(caller);
            harden(next.run(request).await)
        }
        Err(rejection) => harden(rejection.into_response()),
    }
}

pub async fn remote_guard(
    State(config): State<Arc<RemoteConfig>>,
    mut request: Request,
    next: Next,
) -> Response {
    match check_remote(
        &config,
        request.method(),
        request.uri().path(),
        request.headers(),
    ) {
        Ok(caller) => {
            request.extensions_mut().insert(caller);
            harden(next.run(request).await)
        }
        Err(rejection) => harden(rejection.into_response()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_names() {
        assert!(is_loopback_host("127.0.0.1:4420"));
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("[::1]:4420"));
        assert!(!is_loopback_host("127.0.0.1.example.com:4420"));
        assert!(!is_loopback_host("example.com"));
        assert!(is_loopback_origin("http://localhost:5173"));
        assert!(!is_loopback_origin("https://localhost:5173"));
        assert!(!is_loopback_origin("http://localhost@example.com"));
    }
}
