//! 画面のファイル（`apps/web` を組み立てたもの）を返す。鍵なしで返す、ただ一つの読む口。
//!
//! 始めるときに全部を読み、メモリから返す。動いている間に書き換えられても、開いている画面には届かない。名前が
//! ちょうど合うものだけを返すので、フォルダの外を指す書き方は通らない。

use std::collections::HashMap;
use std::io;
use std::path::Path;

use axum::body::Bytes;
use axum::http::{Method, header};
use axum::response::{IntoResponse, Response};

struct File {
    kind: &'static str,
    body: Bytes,
}

/// 名前は `/` から始まる。
#[derive(Default)]
pub struct Web(HashMap<String, File>);

/// 名前に中身の印が付くので、ブラウザに控えさせてよいもの。
const MARKED: &str = "/assets/";

fn kind(name: &str) -> Option<&'static str> {
    Some(match name.rsplit_once('.')?.1 {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "webmanifest" => "application/manifest+json",
        _ => return None,
    })
}

impl Web {
    /// 知らない種類のファイルと、リンクは入れない。
    pub fn read(at: &Path) -> io::Result<Self> {
        let mut web = Self::default();
        web.add(at, "/")?;
        match web.0.contains_key("/index.html") {
            true => Ok(web),
            false => Err(io::Error::new(io::ErrorKind::NotFound, "index.html がない")),
        }
    }

    fn add(&mut self, at: &Path, above: &str) -> io::Result<()> {
        for one in std::fs::read_dir(at)? {
            let one = one?;
            let name = format!("{above}{}", one.file_name().to_string_lossy());
            let what = one.file_type()?;
            if what.is_dir() {
                self.add(&one.path(), &format!("{name}/"))?;
            } else if let Some(kind) = kind(&name).filter(|_| what.is_file()) {
                let body = std::fs::read(one.path())?.into();
                self.0.insert(name, File { kind, body });
            }
        }
        Ok(())
    }

    pub fn answer(&self, method: &Method, path: &str) -> Option<Response> {
        let name = if path == "/" { "/index.html" } else { path };
        let read = [Method::GET, Method::HEAD].contains(method);
        let file = self.0.get(name).filter(|_| read)?;
        let keep = match name.starts_with(MARKED) {
            true => "public, max-age=31536000, immutable",
            false => "no-store",
        };
        let headers = [
            (header::CONTENT_TYPE, file.kind),
            (header::CACHE_CONTROL, keep),
        ];
        Some((headers, file.body.clone()).into_response())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_files_read_at_the_start_are_given() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        assert!(Web::read(&at("none")).is_err());
        std::fs::create_dir(at("assets")).unwrap();
        std::fs::write(at("assets/a-1.js"), "a").unwrap();
        assert!(Web::read(dir.path()).is_err(), "index.html がない");
        std::fs::write(at("index.html"), "<p>").unwrap();
        std::fs::write(at("secret.toml"), "x").unwrap();
        let web = Web::read(dir.path()).unwrap();
        std::fs::write(at("assets/late.js"), "x").unwrap();
        let keep = |path: &str| {
            let answer = web.answer(&Method::GET, path)?;
            let keep = answer.headers()[header::CACHE_CONTROL].to_str().unwrap();
            Some(keep.to_string())
        };
        assert_eq!(keep("/").as_deref(), Some("no-store"));
        assert!(keep("/assets/a-1.js").unwrap().contains("immutable"));
        for no in [
            "",
            "/assets",
            "/assets/",
            "/assets/late.js",
            "/secret.toml",
            "/../index.html",
            "/assets/..%2findex.html",
            "/INDEX.HTML",
            "//index.html",
        ] {
            assert_eq!(keep(no), None, "{no}");
        }
        assert!(web.answer(&Method::POST, "/").is_none());
    }
}
