//! 入力を、指示のブロックの並びにする。

use acz_provider_traits::{ProviderError, TurnInput};
use serde_json::{Value, json};

/// 初期化時に宣言された入力形式だけを埋め込む。
pub(super) fn prompt_of(
    input: &TurnInput,
    accepts_images: bool,
    accepts_audio: bool,
    accepts_embedded: bool,
) -> Result<Vec<Value>, ProviderError> {
    let mut text = input.text.clone();
    let mut blocks = Vec::with_capacity(input.attachments.len() + 1);
    for (file, body) in input.files() {
        file.append_hint(&mut text);
        if (file.is_image() && accepts_images)
            || (file.is_audio() && accepts_audio && file.fits(20 * 1024 * 1024))
        {
            let kind = if file.is_image() { "image" } else { "audio" };
            blocks.push(json!({"type":kind,"mimeType":file.mime,"data":file.read_base64()?}));
            continue;
        }
        let uri = file_uri(&file.path);
        if let Some(body) = body {
            if accepts_embedded {
                blocks.push(json!({"type":"resource","resource":{"uri":uri,"mimeType":file.mime,"text":body}}));
                continue;
            }
            text.push('\n');
            text.push_str(&body);
        }
        blocks.push(
            json!({"type":"resource_link","uri":uri,"name":file.filename,"mimeType":file.mime}),
        );
    }
    blocks.insert(0, json!({"type":"text","text":text}));
    Ok(blocks)
}

/// ファイルの場所を、`file:` の URI にする。
fn file_uri(path: &str) -> String {
    let mut uri = String::from("file://");
    let path = path.replace('\\', "/");
    let path = path.strip_prefix("//?/").unwrap_or(&path);
    let path = path
        .strip_prefix("//")
        .or_else(|| path.strip_prefix("UNC/"))
        .unwrap_or_else(|| {
            if !path.starts_with('/') {
                uri.push('/');
            }
            path
        });
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' | b':' => {
                uri.push(byte as char)
            }
            other => uri.push_str(&format!("%{other:02X}")),
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn images_fall_back_to_a_file_link_when_the_agent_does_not_take_them() {
        let dir = std::env::temp_dir().join(format!("acz-acp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("図 1.png");
        std::fs::write(&path, b"abc").unwrap();
        let input = TurnInput {
            text: "見てください".into(),
            attachments: vec![acz_provider_traits::TurnAttachment {
                id: "a".into(),
                mime: "image/png".into(),
                filename: "図 1.png".into(),
                path: path.to_string_lossy().into_owned(),
            }],
        };

        let with_images = prompt_of(&input, true, false, false).unwrap();
        assert!(
            with_images[0]["text"]
                .as_str()
                .unwrap()
                .starts_with("見てください\n[添付ファイル: 図 1.png")
        );
        assert_eq!(
            with_images[1],
            json!({ "type": "image", "mimeType": "image/png", "data": "YWJj" })
        );

        // 画像を受け取れないエージェントには、中身を送らず、ファイルの場所を渡す。
        let linked = prompt_of(&input, false, false, false).unwrap();
        assert_eq!(linked[1]["type"], "resource_link");
        assert_eq!(linked[1]["mimeType"], "image/png");
        assert_eq!(linked[1]["name"], "図 1.png");
        let uri = linked[1]["uri"].as_str().unwrap();
        assert!(uri.starts_with("file:///"), "{uri}");
        assert!(uri.ends_with("/%E5%9B%B3%201.png"), "{uri}");
        assert!(linked[1].get("data").is_none());
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(file_uri("/tmp/a b.png"), "file:///tmp/a%20b.png");
        assert_eq!(file_uri("C:\\data\\a.png"), "file:///C:/data/a.png");
    }
}
