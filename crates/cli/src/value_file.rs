//! 会話の値のファイル（`ACZ_AI`。docs/DETAIL.md 9章「会話の値のファイル」の2）。作って読むのは、サーバー。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

use acz_rules::Reader as For;
use acz_store::{AiValue, Warning};
use serde_json::json;

pub(crate) struct ValueFile {
    /// 指定の形が違えば `None`
    path: Option<PathBuf>,
}

impl ValueFile {
    /// 渡されていて、読む相手がAIのとき。`index` と `human` では、エージェントの会話の値を変えない
    pub(crate) fn given(reader: &For) -> Option<Self> {
        let given = std::env::var_os("ACZ_AI").filter(|_| reader.is_ai())?;
        let path = given.to_str().and_then(|given| given.strip_prefix('@'));
        Some(Self {
            path: path.map(PathBuf::from),
        })
    }

    pub(crate) fn failed() -> Warning {
        Warning {
            code: "value_file_failed",
            message: "会話の値のファイルに書き足せない。制限のあるものは返さない".into(),
            reference: None,
        }
    }

    /// 返すものの参照と値を書き足す。偽なら、残せていない
    pub(crate) fn tell(&self, shown: &[(String, AiValue)]) -> bool {
        let Some(path) = &self.path else {
            return false;
        };
        if shown.is_empty() {
            return true;
        }
        let lines = shown
            .iter()
            .map(|(own, ai)| json!({ "ref": own, "ai": ai }));
        let lines: String = lines.map(|line| format!("{line}\n")).collect();
        let write = || -> std::io::Result<()> {
            // なければ作らない。サーバーが読む場所と、違うかもしれない
            let mut file = File::options().read(true).append(true).open(path)?;
            let mut last = *b"\n";
            if file.metadata()?.len() > 0 {
                file.seek(SeekFrom::End(-1))?;
                file.read_exact(&mut last)?;
            }
            // 切れた行に続けて書くと、足した値まで読めなくなる
            let start = if &last == b"\n" { "" } else { "\n" };
            let text = format!("{start}{lines}");
            // 一度の書き込みにする。分けると、同時に書いたほかの行と混ざる
            match file.write(text.as_bytes())? {
                size if size == text.len() => Ok(()),
                _ => Err(std::io::ErrorKind::WriteZero.into()),
            }
        };
        write().is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 別々に開いて同時に足しても、行が欠けず、混ざらない。プロセスを起こす試験では、書く時がなかなか重ならない
    #[test]
    fn crowded_appends_lose_no_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai.jsonl");
        std::fs::write(&path, "").unwrap();
        let ai: AiValue = r#"{"all":"allow","except":{"codex":"deny"}}"#.parse().unwrap();
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let (path, ai) = (Some(path.clone()), &ai);
                scope.spawn(move || {
                    let file = ValueFile { path };
                    for at in 0..25 {
                        let name = format!("acz:{thread}-{at}");
                        assert!(file.tell(&[(name.clone(), ai.clone()), (name, ai.clone())]));
                    }
                });
            }
        });
        let text = std::fs::read_to_string(&path).unwrap();
        let read = |line: &str| -> serde_json::Value { serde_json::from_str(line).unwrap() };
        let mut names: Vec<_> = text
            .lines()
            .map(|line| read(line)["ref"].to_string())
            .collect();
        // 一度に書いた二つは、離れない
        assert!(names.chunks(2).all(|two| two[0] == two[1]));
        names.sort();
        names.dedup();
        assert_eq!((text.lines().count(), names.len()), (400, 200));
    }
}
