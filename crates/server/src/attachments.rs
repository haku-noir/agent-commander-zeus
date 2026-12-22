//! 添付の検証、スレッド別の保存、配信。

use std::path::PathBuf;

use acz_core_domain::{ThreadEvent, event_kind};
use acz_provider_traits::TurnAttachment;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::state::AppState;
use crate::threads;

/// ファイル 1 件の大きさの上限。
pub const MAX_BYTES: usize = 25 * 1024 * 1024;
/// 1 件のメッセージに添えられる件数の上限。
pub const MAX_PER_MESSAGE: usize = 8;
/// ファイル名を運ぶヘッダ。値は UTF-8 をパーセント符号化したもの。
pub const HEADER_FILENAME: &str = "x-attachment-filename";
const MAX_FILENAME_BYTES: usize = 200;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/threads/{thread_id}/attachments",
            // 上限を少し超える大きさまでは受け取り、こちらで理由を付けて断る。
            post(upload).layer(DefaultBodyLimit::max(MAX_BYTES + 64 * 1024)),
        )
        .route("/api/attachments/{attachment_id}", get(download))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Image,
    Audio,
    Video,
    Pdf,
    Office,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttachmentKind {
    pub mime: &'static str,
    pub extension: &'static str,
    pub category: Category,
}
use Category::*;
const fn kind(extension: &'static str, mime: &'static str, category: Category) -> AttachmentKind {
    AttachmentKind {
        extension,
        mime,
        category,
    }
}
const PNG: AttachmentKind = kind("png", "image/png", Image);
const JPEG: AttachmentKind = kind("jpg", "image/jpeg", Image);
const WEBP: AttachmentKind = kind("webp", "image/webp", Image);
const GIF: AttachmentKind = kind("gif", "image/gif", Image);
const KINDS: &[AttachmentKind] = &[
    PNG,
    JPEG,
    WEBP,
    GIF,
    kind("pdf", "application/pdf", Pdf),
    kind("mp3", "audio/mpeg", Audio),
    kind("wav", "audio/wav", Audio),
    kind("m4a", "audio/mp4", Audio),
    kind("aac", "audio/aac", Audio),
    kind("ogg", "audio/ogg", Audio),
    kind("opus", "audio/opus", Audio),
    kind("flac", "audio/flac", Audio),
    kind("mp4", "video/mp4", Video),
    kind("webm", "video/webm", Video),
    kind(
        "docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Office,
    ),
    kind(
        "xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Office,
    ),
    kind(
        "pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Office,
    ),
    kind("odt", "application/vnd.oasis.opendocument.text", Office),
    kind(
        "ods",
        "application/vnd.oasis.opendocument.spreadsheet",
        Office,
    ),
    kind(
        "odp",
        "application/vnd.oasis.opendocument.presentation",
        Office,
    ),
    kind("md", "text/markdown", Text),
    kind("txt", "text/plain", Text),
    kind("csv", "text/csv", Text),
    kind("tsv", "text/tab-separated-values", Text),
    kind("json", "application/json", Text),
    kind("toml", "application/toml", Text),
    kind("yaml", "application/yaml", Text),
    kind("xml", "application/xml", Text),
    kind("log", "text/plain", Text),
    kind("rs", "text/plain", Text),
    kind("ts", "text/plain", Text),
    kind("tsx", "text/plain", Text),
    kind("js", "text/plain", Text),
    kind("jsx", "text/plain", Text),
    kind("mjs", "text/plain", Text),
    kind("cjs", "text/plain", Text),
    kind("py", "text/plain", Text),
    kind("sql", "text/plain", Text),
    kind("sh", "text/plain", Text),
    kind("ps1", "text/plain", Text),
    kind("css", "text/plain", Text),
    kind("ini", "text/plain", Text),
    kind("cfg", "text/plain", Text),
];

/// 中身の先頭のバイト列から、画像の種類を見分ける。
pub fn sniff(bytes: &[u8]) -> Option<AttachmentKind> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(PNG)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(JPEG)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(GIF)
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some(WEBP)
    } else {
        None
    }
}

fn by_extension(ext: &str) -> Option<AttachmentKind> {
    let ext = match ext {
        "jpeg" => "jpg",
        "yml" => "yaml",
        _ => ext,
    };
    KINDS.iter().copied().find(|k| k.extension == ext)
}

fn extension(name: &str) -> Option<String> {
    name.rsplit(['/', '\\'])
        .next()?
        .trim()
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
}

// 同じ MIME のコード類も固定表から保存時の拡張子を復元する。
pub(crate) fn recorded(meta: &Value) -> Option<AttachmentKind> {
    let mime = meta["mime"].as_str()?;
    extension(meta["filename"].as_str().unwrap_or_default())
        .and_then(|ext| by_extension(&ext))
        .filter(|k| k.mime == mime)
        .or_else(|| KINDS.iter().copied().find(|k| k.mime == mime))
}

fn matches_content(k: AttachmentKind, b: &[u8]) -> bool {
    let ftyp = b.get(4..8) == Some(b"ftyp");
    match k.category {
        Image => sniff(b) == Some(k),
        Pdf => b.starts_with(b"%PDF-"),
        Office => b.starts_with(b"PK\x03\x04"),
        Text => !b.contains(&0) && std::str::from_utf8(b).is_ok(),
        Audio | Video => match k.extension {
            "mp3" => b.starts_with(b"ID3") || matches!(b, [0xff, 0xe0..=0xff, ..]),
            "wav" => b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WAVE"),
            "ogg" | "opus" => b.starts_with(b"OggS"),
            "flac" => b.starts_with(b"fLaC"),
            "m4a" | "mp4" => ftyp,
            "aac" => ftyp || matches!(b, [0xff, 0xf0..=0xff, ..]),
            "webm" => b.starts_with(b"\x1a\x45\xdf\xa3"),
            _ => false,
        },
    }
}

fn classify(name: &str, declared: &str, bytes: &[u8]) -> Option<AttachmentKind> {
    let ext = extension(name);
    let k = match ext.as_deref() {
        Some(e) => by_extension(e)?,
        None => sniff(bytes)?,
    };
    let compatible = matches!(declared, "" | "application/octet-stream")
        || declared == k.mime
        || (k.category == Text && declared == "text/plain")
        || matches!(
            (k.extension, declared),
            (
                "ts",
                "video/mp2t" | "application/typescript" | "text/typescript"
            ) | (
                "js" | "mjs" | "cjs" | "jsx",
                "text/javascript" | "application/javascript"
            ) | ("css", "text/css")
                | ("py", "text/x-python")
                | ("sh", "application/x-sh" | "text/x-shellscript")
                | ("sql", "application/sql")
                | ("xml", "text/xml")
                | ("csv", "application/vnd.ms-excel")
                | ("yaml", "text/yaml" | "application/x-yaml" | "text/x-yaml")
                | ("md", "text/x-markdown")
                | ("wav", "audio/x-wav" | "audio/wave")
                | ("m4a", "audio/x-m4a")
                | ("opus", "audio/ogg")
                | ("flac", "audio/x-flac")
                | ("aac", "audio/x-aac")
        );
    (compatible && matches_content(k, bytes)).then_some(k)
}

/// 添付の ID として正しい形か（16 進の 32 文字）。パスの一部に使うので、形を確かめる。
fn is_attachment_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = (bytes[index] == b'%')
            .then(|| text.get(index + 1..index + 3))
            .flatten()
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                index += 3;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// ファイル名を、表示に使える形にする。フォルダの部分と制御文字を落とし、長さを切り詰める。
pub fn clean_filename(raw: &str, kind: AttachmentKind) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut name: String = base.chars().filter(|c| !c.is_control()).collect();
    if name.len() > MAX_FILENAME_BYTES {
        let suffix = format!(".{}", kind.extension);
        while name.len() + suffix.len() > MAX_FILENAME_BYTES {
            name.pop();
        }
        name.push_str(&suffix);
    }

    let name = name.trim().trim_end_matches('.').to_string();
    if name.is_empty() {
        format!(
            "{}.{}",
            if kind.category == Image {
                "image"
            } else {
                "file"
            },
            kind.extension
        )
    } else {
        name
    }
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "attachments_unavailable",
        "添付の置き場所が設定されていません",
    )
}

fn unsupported(message: &str) -> ApiError {
    ApiError::new(
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_media_type",
        message,
    )
}

fn file_path(root: &std::path::Path, thread_id: &str, id: &str, kind: AttachmentKind) -> PathBuf {
    root.join(thread_id)
        .join(format!("{id}.{}", kind.extension))
}

/// ファイルを保存して、その記録を返す。
async fn upload(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, axum::extract::rejection::BytesRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let thread = crate::threads::writable(&state, &thread_id)?;
    let root = state
        .attachments_dir
        .as_ref()
        .clone()
        .ok_or_else(unavailable)?;

    if headers.get_all(CONTENT_TYPE).iter().count() > 1 {
        return Err(unsupported("種類が重複しています"));
    }
    let declared = headers
        .get(CONTENT_TYPE)
        .map(|value| value.to_str())
        .transpose()
        .map_err(|_| unsupported("種類が不正です"))?
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    let too_large = || {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "attachment_too_large",
            "ファイルは 1 件 25 MiB までです",
        )
    };
    let body = body.map_err(|e| {
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            too_large()
        } else {
            ApiError::bad_request("本文を読めません")
        }
    })?;
    if body.is_empty() {
        return Err(ApiError::bad_request("中身が空です"));
    }
    if body.len() > MAX_BYTES {
        return Err(too_large());
    }
    let raw = headers
        .get(HEADER_FILENAME)
        .map(|v| v.to_str().map(percent_decode))
        .transpose()
        .map_err(|_| ApiError::bad_request("ファイル名が不正です"))?
        .unwrap_or_default();
    let kind = classify(&raw, &declared, &body)
        .ok_or_else(|| unsupported("拡張子、種類または中身が不正です"))?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let filename = clean_filename(&raw, kind);
    let path = file_path(&root, &thread.thread_id, &id, kind);
    let bytes = body.len();
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &body)
    })
    .await
    .map_err(|_| ApiError::internal("保存が中断されました"))?
    .map_err(|_| ApiError::internal("ファイルを保存できませんでした"))?;

    let meta = json!({ "id": id, "mime": kind.mime, "filename": filename, "bytes": bytes });
    threads::append_event(
        &state,
        &thread.thread_id,
        event_kind::ATTACHMENT_UPLOADED,
        meta.clone(),
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "attachment": meta }))))
}

/// 保存した記録から、添付の種類とファイルの場所を引く。
fn locate(state: &AppState, record: &ThreadEvent) -> Option<(AttachmentKind, PathBuf)> {
    let root = state.attachments_dir.as_ref().clone()?;
    let id = record.payload_json["id"].as_str()?;
    let kind = recorded(&record.payload_json)?;
    is_attachment_id(id).then(|| (kind, file_path(&root, &record.thread_id, id, kind)))
}

fn find(state: &AppState, attachment_id: &str) -> Result<ThreadEvent, ApiError> {
    let missing = || ApiError::not_found("添付がありません");
    if !is_attachment_id(attachment_id) {
        return Err(missing());
    }
    state
        .store()
        .find_attachment(attachment_id)?
        .ok_or_else(missing)
}

/// ファイルを返す。ブラウザに中身から種類を推測させず、保存したときの種類だけを名乗る。
async fn download(
    State(state): State<AppState>,
    Path(attachment_id): Path<String>,
) -> Result<Response, ApiError> {
    let record = find(&state, &attachment_id)?;
    let (kind, path) = locate(&state, &record).ok_or_else(unavailable)?;
    let bytes = tokio::task::spawn_blocking(move || std::fs::read(path))
        .await
        .map_err(|_| ApiError::internal("読み込みが中断されました"))?
        .map_err(|_| ApiError::not_found("添付のファイルがありません"))?;
    let headers = [
        (CONTENT_TYPE, HeaderValue::from_static(kind.mime)),
        (
            CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=31536000, immutable"),
        ),
    ];
    let mut response = (headers, bytes).into_response();
    if !matches!(kind.category, Image | Audio) {
        let name = record.payload_json["filename"].as_str().unwrap_or_default();
        response.headers_mut().insert(
            axum::http::header::CONTENT_DISPOSITION,
            disposition(name, kind),
        );
    }
    Ok(response)
}

fn disposition(name: &str, k: AttachmentKind) -> HeaderValue {
    let name = clean_filename(name, k);
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && !matches!(c, '"' | '\\' | '%') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut value = format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''");
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            value.push(b as char)
        } else {
            value.push_str(&format!("%{b:02X}"))
        }
    }
    HeaderValue::from_str(&value).unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

// 認証や ID の検査で断った応答にも適用する。
pub(crate) async fn protect_download(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let download = req.uri().path().starts_with("/api/attachments/");
    let mut response = next.run(req).await;
    if download {
        let h = response.headers_mut();
        h.insert(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        );
        h.insert(
            CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'; sandbox"),
        );
    }
    response
}

/// メッセージに添える添付の指定を確かめて、記録に残す形（ID、種類、ファイル名、大きさ）にする。
pub fn resolve(state: &AppState, thread_id: &str, ids: &[String]) -> Result<Vec<Value>, ApiError> {
    if ids.len() > MAX_PER_MESSAGE {
        return Err(ApiError::bad_request(
            "1 件のメッセージに添えられるファイルは 8 件までです",
        ));
    }
    let mut found = Vec::with_capacity(ids.len());
    for (index, id) in ids.iter().enumerate() {
        if ids[..index].contains(id) {
            return Err(ApiError::bad_request("同じ添付が 2 回指定されています"));
        }
        let record = find(state, id)?;
        // ほかのスレッドの添付は、無いものとして扱う。
        if record.thread_id != thread_id {
            return Err(ApiError::not_found("添付がありません"));
        }
        found.push(record.payload_json);
    }
    Ok(found)
}

/// 入力のイベントに添えられたファイルを、プロバイダへ渡す形にする。
pub fn of_event(state: &AppState, event: &ThreadEvent) -> Vec<TurnAttachment> {
    let Some(root) = state.attachments_dir.as_ref().clone() else {
        return Vec::new();
    };
    event.payload_json["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|meta| {
            let id = meta["id"].as_str().filter(|id| is_attachment_id(id))?;
            let kind = recorded(meta)?;
            let path = file_path(&root, &event.thread_id, id, kind);
            path.is_file().then(|| TurnAttachment {
                id: id.to_string(),
                mime: kind.mime.to_string(),
                filename: meta["filename"].as_str().unwrap_or_default().to_string(),
                path: path.to_string_lossy().into_owned(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_told_apart_by_their_first_bytes() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\nrest"), Some(PNG));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(JPEG));
        assert_eq!(sniff(b"GIF89a..."), Some(GIF));
        assert_eq!(sniff(b"RIFF\x10\0\0\0WEBPVP8 "), Some(WEBP));
        // 似ているだけのもの、短すぎるもの、画像でないものは受け付けない。
        assert_eq!(sniff(b"RIFF\x10\0\0\0WAVEfmt "), None);
        assert_eq!(sniff(b"\x89PN"), None);
        assert_eq!(sniff(b"<svg xmlns='http://www.w3.org/2000/svg'/>"), None);
        assert_eq!(sniff(b"<html><script>alert(1)</script>"), None);
        assert_eq!(sniff(b""), None);
    }

    #[test]
    fn filenames_lose_their_folders_and_control_characters() {
        assert_eq!(clean_filename("図.png", PNG), "図.png");
        assert_eq!(clean_filename("../../etc/passwd", PNG), "passwd");
        assert_eq!(clean_filename("D:\\photos\\shot.jpg", JPEG), "shot.jpg");
        assert_eq!(clean_filename("a\r\nb.gif", GIF), "ab.gif");
        assert_eq!(clean_filename("", WEBP), "image.webp");
        assert_eq!(clean_filename("..", PNG), "image.png");
        assert!(clean_filename(&"あ".repeat(500), PNG).len() <= MAX_FILENAME_BYTES);
        assert_eq!(percent_decode("%E5%9B%B3%20a.png"), "図 a.png");
        assert_eq!(percent_decode("100%.png"), "100%.png");
    }

    #[test]
    fn only_well_formed_ids_are_looked_up() {
        assert!(is_attachment_id("0123456789abcdef0123456789abcdef"));
        assert!(!is_attachment_id("../0123456789abcdef0123456789abcd"));
        assert!(!is_attachment_id("0123"));
        assert!(!is_attachment_id("0123456789abcdef0123456789abcdeg"));
    }

    #[test]
    fn formats_require_a_matching_signature() {
        assert_eq!(MAX_BYTES, 25 * 1024 * 1024);
        assert_eq!(MAX_PER_MESSAGE, 8);
        for k in KINDS {
            let good: &[u8] = match k.extension {
                "png" => b"\x89PNG\r\n\x1a\n",
                "jpg" => b"\xff\xd8\xff",
                "webp" => b"RIFF1234WEBP",
                "gif" => b"GIF87a",
                "pdf" => b"%PDF-",
                "mp3" => b"ID3",
                "wav" => b"RIFF1234WAVE",
                "ogg" | "opus" => b"OggS",
                "flac" => b"fLaC",
                "m4a" | "mp4" => b"1234ftyp",
                "aac" => b"\xff\xf0",
                "webm" => b"\x1a\x45\xdf\xa3",
                _ if k.category == Office => b"PK\x03\x04",
                _ if k.category == Text => "内容".as_bytes(),
                _ => panic!(),
            };
            let name = format!("test.{}", k.extension);
            for declared in ["", "application/octet-stream", k.mime] {
                assert_eq!(classify(&name, declared, good), Some(*k));
            }
            assert_eq!(classify(&name, "", b"\0"), None);
            assert_eq!(classify(&name, "text/html", good), None);
        }
        for ext in [
            "exe", "dll", "bat", "cmd", "com", "msi", "scr", "html", "htm", "svg", "zip", "unknown",
        ] {
            assert!(classify(&format!("a.{ext}"), "", b"GIF89a").is_none());
        }
        assert!(classify("a.txt", "", b"\xff").is_none());
        assert!(classify("a.pdf", "image/png", b"%PDF-").is_none());
        assert!(classify("a.MD", "text/plain", b"x").is_some());
        assert!(classify("a.ts", "video/mp2t", b"x").is_some());
        assert!(classify("a.mp3", "", b"\xff\xe0").is_some());
        assert!(classify("a.aac", "", b"1234ftyp").is_some());
        assert_eq!(classify("paste", "", b"GIF89a"), Some(GIF));
    }
}
