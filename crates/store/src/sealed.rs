//! DBの外に置く、小さなJSONのファイル。壊れたことが分かるように、中身の照合値を一緒に書く。

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::StoreError;
use crate::digest;

/// 書きかけのファイルの印。鍵を取って開くときに消す
pub(crate) const UNFINISHED: &str = "part";

/// 照合値を付けた1行
pub(crate) fn seal(body: &impl Serialize) -> Result<String, StoreError> {
    let body = serde_json::to_value(body)?;
    let sum = digest::hex(&digest::of(body.to_string().as_bytes()));
    Ok(json!({"body": body, "sum": sum}).to_string())
}

/// 照合値が合い、形も正しければ、その中身
pub(crate) fn unseal<T: DeserializeOwned>(line: &str) -> Option<T> {
    let mut line: Value = serde_json::from_str(line).ok()?;
    let body = line.get_mut("body")?.take();
    let sum = digest::hex(&digest::of(body.to_string().as_bytes()));
    (line.get("sum")?.as_str()? == sum)
        .then(|| serde_json::from_value(body).ok())
        .flatten()
}

/// ファイルにあったもの
pub(crate) enum Found<T> {
    Good(T),
    Broken,
    Missing,
}

pub(crate) fn read<T: DeserializeOwned>(path: &Path) -> Result<Found<T>, StoreError> {
    match fs::read(path) {
        Ok(bytes) => Ok(std::str::from_utf8(&bytes)
            .ok()
            .and_then(unseal)
            .map_or(Found::Broken, Found::Good)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Found::Missing),
        Err(error) => Err(StoreError::CannotRead(error)),
    }
}

/// `path` の、書きかけの名前
pub(crate) fn unfinished(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(UNFINISHED);
    name.into()
}

/// 書きかけの名前で書き終え、ディスクまで届ける。名前は、まだ変えない
pub(crate) fn prepare(path: &Path, body: &impl Serialize) -> Result<PathBuf, StoreError> {
    let unfinished = unfinished(path);
    let mut file = File::create(&unfinished)?;
    file.write_all(seal(body)?.as_bytes())?;
    file.sync_all()?;
    Ok(unfinished)
}

/// 丸ごと置き換える。途中で止まっても、前のものか新しいもののどちらかが残る
pub(crate) fn write(path: &Path, body: &impl Serialize) -> Result<(), StoreError> {
    fs::rename(prepare(path, body)?, path)?;
    let folder = path.parent().expect("sky/ の中");
    Ok(acz_os_platform::sync_dir(folder)?)
}
