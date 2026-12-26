//! 添付を上げる口と、読む口。上げる本文は、ファイルの中身そのもの。

use acz_store::{MOST_ATTACHMENT, TurnError, Writer, stage_attachment};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use super::number;
use super::threads::talk;
use crate::desk::http::{Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::talks::settled;

/// この中身のまま、ブラウザに開かせる形。ほかは、保存だけにする
const SHOWN: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

pub(super) fn router() -> Router<Hub> {
    let put = post(put).layer(DefaultBodyLimit::max(MOST_ATTACHMENT));
    Router::new()
        .route("/api/v1/threads/{thread}/attachments", put)
        .route("/api/v1/attachments/{attachment}", get(read))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    name: String,
}

#[derive(Serialize)]
struct Put {
    id: String,
    name: String,
    media_type: &'static str,
    bytes: usize,
    /// 前に受けた操作の送り直し。何も足していない
    again: bool,
}

async fn put(
    screen: Screen,
    Path(thread): Path<String>,
    Params(ask): Params<Ask>,
    body: Bytes,
) -> Result<Json<Put>, Refused> {
    let (who, id) = (talk(&thread)?, number(&ask.operation, "操作")?);
    let caller = screen.caller();
    let work = move || {
        if body.is_empty() {
            return Err(Refused::invalid("空のファイルは添付できない"));
        }
        let data = &screen.desk.here.data;
        let staged = stage_attachment(data, &body).map_err(TurnError::from)?;
        let staged = staged.ok_or_else(|| {
            Refused::invalid(
                "この形のファイルは添付できない。画像、PDF、音声、動画、Office、UTF-8の文章にする",
            )
        })?;
        let save =
            |writer: &mut Writer| writer.add_attachment(id, &caller, who, &ask.name, &staged);
        let done = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        Ok(Json(Put {
            id: done.id.to_string(),
            name: done.name,
            media_type: done.media_type,
            bytes: done.bytes,
            again: done.again,
        }))
    };
    blocking(work).await?
}

async fn read(screen: Screen, Path(attachment): Path<String>) -> Result<Response, Refused> {
    let id = number(&attachment, "添付")?;
    let work = move || {
        let data = &screen.desk.here.data;
        let gone = || Refused::not_found("その添付はない");
        let found = screen
            .desk
            .read_apart(|reader| Ok::<_, TurnError>(reader.attachment(data, id)?))?;
        let found = found.ok_or_else(gone)?;
        let body = std::fs::read(&found.path).map_err(|_| gone())?;
        Ok(answer(&found.name, &found.media_type, body))
    };
    blocking(work).await?
}

/// 中身の答え。ページとしては、どれも動かさない
fn answer(name: &str, media_type: &str, body: Vec<u8>) -> Response {
    let shown = SHOWN.iter().find(|one| **one == media_type);
    let headers = [
        (
            header::CONTENT_TYPE,
            (*shown.unwrap_or(&"application/octet-stream")).to_owned(),
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; sandbox".to_owned(),
        ),
    ];
    let mut answer = (headers, body).into_response();
    if shown.is_none()
        && let Ok(value) = disposition(name).parse()
    {
        answer
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    answer
}

/// 保存するときの名前（RFC 6266）。日本語の名前は `filename*` で渡し、読めないブラウザには置き換えた名前を渡す
fn disposition(name: &str) -> String {
    let plain: String = name
        .chars()
        .map(|one| match one {
            '"' | '\\' | '%' => '_',
            one if one.is_ascii_graphic() || one == ' ' => one,
            _ => '_',
        })
        .collect();
    let coded: String = name
        .bytes()
        .map(|one| match one {
            one if one.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&one) => {
                char::from(one).to_string()
            }
            one => format!("%{one:02X}"),
        })
        .collect();
    format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{coded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_break_out_of_the_header() {
        assert_eq!(
            disposition("a.txt"),
            "attachment; filename=\"a.txt\"; filename*=UTF-8''a.txt"
        );
        assert_eq!(
            disposition("図 1\";x=\\%0d.txt"),
            "attachment; filename=\"_ 1_;x=__0d.txt\"; \
             filename*=UTF-8''%E5%9B%B3%201%22%3Bx%3D%5C%250d.txt"
        );
        // 名前は改行を除いて保存するが、残っていても、行は増えない
        assert!(!disposition("a\r\nb: c").contains(['\r', '\n']));
    }
}
