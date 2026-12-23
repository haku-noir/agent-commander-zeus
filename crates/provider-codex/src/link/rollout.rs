//! 会話の記録から、応答の終わり方だけを読む。
//!
//! 安全の仕組みで打ち切られても、app-server の知らせは普通の完了に見えることがある。わけは、
//! 会話の記録の `task_complete` にだけ残る。
//!
//! 読むのは、app-server が返した、ACZ の始めた会話のファイルの、その応答の間に書き足された分だけ。
//! `task_complete` のほかの中身は、どこにも残さない。

use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

/// 記録に残っていた終わり方。
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Seen {
    Clean,
    /// わけの付いた終わり。中身は `message` と `codex_error_info`。
    Stopped(Value),
    /// 確かめられなかった。
    Unseen(String),
}

/// 今の長さ。まだなければ 0。
pub(super) fn length(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |meta| meta.len())
}

/// `from` より後で、`turn` の終わりを探す。書かれるのを `limit` まで待つ。
pub(super) fn look(path: &Path, thread: &str, from: u64, turn: &str, limit: Duration) -> Seen {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if thread.is_empty() || !name.contains(thread) {
        return Seen::Unseen("会話の記録の場所が、この会話のものではありません".into());
    }
    let end = Instant::now() + limit;
    let mut at = from;
    loop {
        let why = match scan(path, &mut at, turn) {
            Ok(Some(seen)) => return seen,
            Ok(None) => "会話の記録に、応答の終わりがありません".to_string(),
            Err(error) => format!("会話の記録を読めません: {error}"),
        };
        if Instant::now() >= end {
            return Seen::Unseen(why);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn scan(path: &Path, at: &mut u64, turn: &str) -> std::io::Result<Option<Seen>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(*at))?;
    let mut file = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = file.read_until(b'\n', &mut line)?;
        // 書いている途中の行は、次に読み直す。
        if read == 0 || !line.ends_with(b"\n") {
            return Ok(None);
        }
        *at += read as u64;
        const MARK: &[u8] = b"\"task_complete\"";
        if !line.windows(MARK.len()).any(|part| part == MARK) {
            continue;
        }
        let Ok(record) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let end = &record["payload"];
        if record["type"] == "event_msg" && end["type"] == "task_complete" && end["turn_id"] == turn
        {
            return Ok(Some(match &end["error"] {
                Value::Null => Seen::Clean,
                error => Seen::Stopped(error.clone()),
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use serde_json::json;

    use super::*;

    const SOON: Duration = Duration::from_millis(60);

    fn end(turn: &str, error: Value) -> String {
        let payload = json!({ "type": "task_complete", "turn_id": turn, "error": error });
        json!({ "type": "event_msg", "payload": payload }).to_string() + "\n"
    }

    #[test]
    fn only_the_end_of_this_turn_in_this_talk_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout-x-T1.jsonl");
        let look = |from, turn| look(&path, "T1", from, turn, SOON);
        assert_eq!(length(&path), 0);
        assert!(matches!(look(0, "a"), Seen::Unseen(_)));

        let flagged = json!({ "message": "flagged", "codex_error_info": "cyber_policy" });
        let said = json!({ "type": "response_item", "payload": { "text": "\"task_complete\"" } });
        std::fs::write(&path, end("old", flagged.clone())).unwrap();
        let from = length(&path);
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write!(file, "{said}\n{}", end("a", Value::Null)).unwrap();
        write!(file, "{}", end("b", flagged.clone())).unwrap();
        assert_eq!(look(from, "a"), Seen::Clean);
        assert_eq!(look(from, "b"), Seen::Stopped(flagged));
        // 前の応答の分は、読む範囲に入らない。
        assert!(matches!(look(from, "old"), Seen::Unseen(_)));

        // 書いている途中の行は、書き終わるのを待つ。
        let whole = end("c", Value::Null);
        write!(file, "{}", &whole[..20]).unwrap();
        file.flush().unwrap();
        assert!(matches!(look(from, "c"), Seen::Unseen(_)));
        write!(file, "{}", &whole[20..]).unwrap();
        file.flush().unwrap();
        assert_eq!(look(from, "c"), Seen::Clean);
    }

    #[test]
    fn another_talks_file_is_never_opened() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout-x-T2.jsonl");
        std::fs::write(&path, end("a", Value::Null)).unwrap();
        for thread in ["T1", ""] {
            let seen = look(&path, thread, 0, "a", SOON);
            assert!(matches!(seen, Seen::Unseen(why) if why.contains("この会話")));
        }
    }
}
