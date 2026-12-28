//! 試験から使う道具。台本を組み立て、記録を読み、台本がそこまで進むのを記録で待つ。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::{RECORD_ENV, SCRIPT_ENV};

/// 待つ時間の上限。固まったときに落とすためだけに使う。PCが混むと、プロセスの起動だけで20秒を超えることが
/// あるので、長くする。短いと、遅いだけなのか、固まったのかを、見分けられない。
pub const LIMIT: Duration = Duration::from_secs(120);

/// 捨てると消える、一時フォルダ。
///
/// 止めたCLIと、閉じかけているDBがフォルダをつかんでいる間は、Windowsでは消せない。離れるまで待って消す。
/// フォルダの中を開いているものより、後に捨てられる所に置く。消せないまま終われば、試験を落とす。
/// 通った試験の出力は表示されないので、知らせるだけでは、残ったことに気付けない。
#[derive(Debug)]
pub struct Folder(PathBuf);

impl Folder {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let made = tempfile::tempdir().expect("一時フォルダを作る");
        Self(made.keep())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let end = Instant::now() + Duration::from_secs(20);
        while let Err(error) = std::fs::remove_dir_all(&self.0) {
            if error.kind() == std::io::ErrorKind::NotFound {
                return;
            }
            if Instant::now() >= end {
                let say = format!("一時フォルダが残った: {}: {error}", self.0.display());
                // ほかのわけで落ちている途中なら、そのわけを残す
                if std::thread::panicking() {
                    eprintln!("{say}");
                    return;
                }
                panic!("{say}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// 台本。行の番号は 1 から。
#[derive(Debug, Clone, Default)]
pub struct Script(Vec<Value>);

impl From<&[Value]> for Script {
    fn from(lines: &[Value]) -> Self {
        Self(lines.to_vec())
    }
}

impl Script {
    pub fn new() -> Self {
        Self::default()
    }

    /// 欄のない動きを足す。
    pub fn then(self, name: &str) -> Self {
        self.with(json!({ "do": name }))
    }

    /// 欄のある動きを足す。
    pub fn with(mut self, action: Value) -> Self {
        self.0.push(action);
        self
    }

    /// 最後に足した行の番号。
    pub fn line(&self) -> usize {
        self.0.len()
    }

    /// `dir` に台本を置く。返すのは、偽の CLI に渡す環境変数と、その記録。
    pub fn write(&self, dir: &Path) -> (Vec<(String, String)>, Records) {
        let script = dir.join("script.jsonl");
        std::fs::write(&script, self.to_string()).expect("台本を置く");
        let records = dir.join("records");
        let text = |path: &Path| path.to_str().expect("UTF-8 のパス").to_string();
        let env = vec![
            (SCRIPT_ENV.to_string(), text(&script)),
            (RECORD_ENV.to_string(), text(&records)),
        ];
        (env, Records::new(records))
    }
}

/// ファイルに書く形。
impl std::fmt::Display for Script {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.iter().try_for_each(|line| writeln!(f, "{line}"))
    }
}

/// 記録のフォルダ。
#[derive(Debug, Clone)]
pub struct Records {
    dir: PathBuf,
    only: Option<u32>,
    limit: Duration,
}

/// 待っていた記録と、それを書いた偽の CLI。
#[derive(Debug, Clone)]
pub struct Found {
    pub launch: u32,
    pub pid: u32,
    pub record: Value,
}

impl Found {
    /// その偽の CLI を、子孫ごと外から強制終了する。Unix では、起動した側が
    /// プロセスグループを分けている必要がある（ACZ のサーバーは分ける）。
    pub fn kill(&self) {
        acz_os_platform::kill_process_tree(self.pid).expect("偽の CLI を強制終了する");
    }
}

impl Records {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            only: None,
            limit: LIMIT,
        }
    }

    /// `n` 回目の起動の記録だけを見る。
    pub fn launch(&self, n: u32) -> Self {
        Self {
            only: Some(n),
            ..self.clone()
        }
    }

    /// 待つ時間の上限を替える。
    pub fn within(&self, limit: Duration) -> Self {
        Self {
            limit,
            ..self.clone()
        }
    }

    /// 起動の番号と記録を、起動ごとに書いた順で返す。まだ無ければ空。
    pub fn read(&self) -> Vec<(u32, Value)> {
        let entries = |dir: &Path| {
            let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .filter_map(|entry| entry.ok().map(|e| e.path()))
                .collect();
            paths.sort();
            paths
        };
        let mut found = Vec::new();
        for launch in entries(&self.dir) {
            let name = launch.file_name().and_then(|n| n.to_str());
            let number = name.and_then(|n| n.strip_prefix("launch-")?.parse().ok());
            let Some(number) = number.filter(|n| self.only.is_none_or(|only| only == *n)) else {
                continue;
            };
            // 書いている途中のファイルは、まだ `.json` になっていない。
            for path in entries(&launch) {
                if path.extension().is_some_and(|e| e == "json")
                    && let Some(record) = std::fs::read_to_string(&path)
                        .ok()
                        .and_then(|text| serde_json::from_str(&text).ok())
                {
                    found.push((number, record));
                }
            }
        }
        found
    }

    /// ある種類の記録（`start`、`stdin`、`permission`、`hook`、`command` など）。
    pub fn of(&self, kind: &str) -> Vec<Value> {
        let all = self.read().into_iter().map(|(_, record)| record);
        all.filter(|record| record["kind"] == kind).collect()
    }

    /// `wanted` の記録が現れるまで待つ。上限を超えるか、台本の誤りが記録されたら、
    /// そこまでの記録を見せて落ちる。
    pub fn wait(&self, what: &str, wanted: impl Fn(&Value) -> bool) -> Found {
        let end = Instant::now() + self.limit;
        loop {
            let all = self.read();
            if let Some((launch, record)) = all.iter().find(|(_, record)| wanted(record)) {
                let pid = all
                    .iter()
                    .find(|(n, r)| n == launch && r["kind"] == "start")
                    .and_then(|(_, r)| r["pid"].as_u64())
                    .expect("起動の記録");
                return Found {
                    launch: *launch,
                    pid: pid as u32,
                    record: record.clone(),
                };
            }
            let broken = all.iter().any(|(_, record)| record["kind"] == "error");
            if broken || Instant::now() >= end {
                let seen: Vec<String> = all
                    .iter()
                    .map(|(launch, record)| {
                        let mut record = record.clone();
                        if let Some(fields) = record.as_object_mut() {
                            // 環境変数は長いので、落ちたときの表示から外す。
                            fields.remove("env");
                            fields.remove("env_names");
                        }
                        let line: String = record.to_string().chars().take(300).collect();
                        format!("launch-{launch:03} {line}")
                    })
                    .collect();
                panic!(
                    "{what}を待ちましたが、現れません。ここまでの記録（{} 件）：\n{}",
                    seen.len(),
                    seen.join("\n")
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// その行に来るまで待つ（`hold` や `await_input` のように、終わらない行にも使える）。
    pub fn wait_line(&self, line: usize) -> Found {
        self.wait(&format!("{line} 行目に来るの"), |r| {
            r["kind"] == "reach" && r["line"] == line
        })
    }

    /// その行を終えるまで待つ。
    pub fn wait_done(&self, line: usize) -> Found {
        self.wait(&format!("{line} 行目が終わるの"), |r| {
            r["kind"] == "step" && r["line"] == line
        })
    }

    /// その名前の動きに、最初に来るまで待つ。
    pub fn wait_do(&self, name: &str) -> Found {
        self.wait(&format!("`{name}` に来るの"), |r| {
            r["kind"] == "reach" && r["action"]["do"] == name
        })
    }
}
