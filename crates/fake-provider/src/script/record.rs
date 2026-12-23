//! 受け取ったものの記録。起動ごとに `launch-<番号>/` を作り、1 件を 1 ファイルに書く。
//! 名前を変えて置くので、`.json` のファイルは、いつ読んでも書き終わっている。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::Provider;

/// 値まで残す環境変数。ほかは名前だけを残す。
const VALUE_PREFIXES: [&str; 3] = ["ACZ_", "WMH_", "KBP_"];
/// 名前にこれを含む環境変数の値は伏せる。
const SECRET_NAMES: [&str; 5] = ["TOKEN", "KEY", "SECRET", "PASSWORD", "CREDENTIAL"];
pub const HIDDEN: &str = "<hidden>";

fn secret_name(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    SECRET_NAMES.iter().any(|part| name.contains(part))
}

/// `dir/<prefix><番号>` を、ほかの起動と重ならない番号で作る。
pub fn claim(dir: &Path, prefix: &str) -> std::io::Result<(u32, PathBuf)> {
    std::fs::create_dir_all(dir)?;
    for number in 1.. {
        let path = dir.join(format!("{prefix}{number:03}"));
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok((number, path)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

/// 書き終えてから、名前を変えて置く。
pub fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    let partial = path.with_extension("tmp");
    std::fs::write(&partial, text)?;
    std::fs::rename(partial, path)
}

pub struct Record {
    launch: PathBuf,
    next: u32,
    secrets: Vec<String>,
}

impl Record {
    pub fn start(dir: &Path, provider: Provider) -> std::io::Result<Self> {
        let (_, launch) = claim(dir, "launch-")?;
        let mut names = Vec::new();
        let mut values = serde_json::Map::new();
        let mut secrets = Vec::new();
        for (name, value) in std::env::vars_os() {
            let name = name.to_string_lossy().into_owned();
            let value = value.to_string_lossy().into_owned();
            let upper = name.to_ascii_uppercase();
            if secret_name(&name) && value.len() >= 6 {
                secrets.push(value.clone());
            }
            if upper == "PATH" || VALUE_PREFIXES.iter().any(|p| upper.starts_with(p)) {
                let value = match secret_name(&name) {
                    true => format!("{HIDDEN}:{}", value.len()),
                    false => value,
                };
                values.insert(name.clone(), json!(value));
            }
            names.push(name);
        }
        names.sort();
        let mut record = Self {
            launch,
            next: 0,
            secrets,
        };
        record.add(
            "start",
            json!({
                "provider": format!("{provider:?}").to_ascii_lowercase(),
                "pid": std::process::id(),
                "args": std::env::args().skip(1).collect::<Vec<_>>(),
                "cwd": std::env::current_dir().ok(),
                "env_names": names,
                "env": values,
            }),
        );
        Ok(record)
    }

    /// 文字列の中の鍵を伏せる。
    fn redact(&self, value: &mut Value) {
        match value {
            Value::String(text) => {
                for secret in &self.secrets {
                    if text.contains(secret.as_str()) {
                        *text = text.replace(secret.as_str(), HIDDEN);
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| self.redact(item)),
            Value::Object(fields) => fields.values_mut().for_each(|item| self.redact(item)),
            _ => {}
        }
    }

    pub fn add(&mut self, kind: &str, mut body: Value) {
        self.redact(&mut body);
        self.next += 1;
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        body["kind"] = json!(kind);
        body["t"] = json!(at);
        let path = self.launch.join(format!("{:06}.json", self.next));
        // 記録できないまま進むと、試験が取り違える。
        if let Err(error) = write_whole(&path, &body.to_string()) {
            eprintln!("記録を書けません: {error}");
            std::process::exit(3);
        }
    }
}
