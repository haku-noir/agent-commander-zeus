//! 大きなツールの結果。

use super::*;

pub(super) const THREAD: &str = "0000000000000000000000000A";

/// 16 KBを超える結果。3バイトの文字が、先頭と末尾の切れ目にかかる
pub(super) fn long() -> String {
    format!("x{}y", "写真の日付".repeat(3000))
}

/// 会話が一つあるデータ
pub(super) fn talk() -> Place {
    let place = made();
    let (w, p) = ("0".repeat(25) + "W", "0".repeat(25) + "P");
    place.raw(&format!(
        "INSERT INTO workspaces (id, name, kind, path, path_key, created_at)
             VALUES ('{w}', '写真', 'folder', '<場所>', '<場所>', 'x');
         INSERT INTO profiles (id, name, created_at) VALUES ('{p}', 'リード', 'x');
         INSERT INTO threads (id, workspace_id, profile_id, ai, created_at)
             VALUES ('{THREAD}', '{w}', '{p}', '{{\"all\":\"allow\"}}', 'x');
         INSERT INTO turns (thread_id, number, state, created_at) VALUES ('{THREAD}', 1, 'waiting', 'x')"
    ));
    place
}

pub(super) fn save(writer: &mut Writer, text: &str) -> Result<Ulid, StoreError> {
    let kept = writer.result_store().keep(text)?;
    let thread = THREAD.parse()?;
    writer.change(|tx| tx.add_tool_result(thread, 1, &json!({"tool": "Bash"}), &kept))
}

/// `results/` の中のファイル
pub(super) fn files(place: &Place) -> Vec<std::path::PathBuf> {
    let mut found = vec![];
    let mut folders = vec![place.root.results()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found
}

#[test]
fn only_a_result_over_the_limit_goes_outside() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let limit = "x".repeat(16 * 1024);
    let small = save(&mut writer, &limit).unwrap();
    assert_eq!(files(&place).len(), 0);
    assert_eq!(writer.full_result(small).unwrap(), Some(limit.clone()));

    let over = limit + "x";
    let large = save(&mut writer, &over).unwrap();
    assert_eq!(files(&place).len(), 1);
    assert_eq!(writer.full_result(large).unwrap(), Some(over));
    assert_eq!(writer.full_result(OP.parse().unwrap()).unwrap(), None);
}

#[test]
fn the_ends_the_size_and_the_whole_are_kept() {
    let place = talk();
    let text = long();
    let id = save(&mut place.open().unwrap(), &text).unwrap();
    let (head, tail, size, data): (String, String, usize, String) = place
        .direct()
        .query_row(
            "SELECT result_head, result_tail, result_size, data FROM events",
            [],
            |row| {
                let size: i64 = row.get(2)?;
                Ok((row.get(0)?, row.get(1)?, size as usize, row.get(3)?))
            },
        )
        .unwrap();
    // 文字の途中では切らないので、上限より少し短くなる
    assert!(text.starts_with(&head) && (4094..=4096).contains(&head.len()));
    assert!(text.ends_with(&tail) && (4094..=4096).contains(&tail.len()));
    assert_eq!((size, data.as_str()), (text.len(), "{\"tool\":\"Bash\"}"));

    // 全文は圧縮してあり、鍵を取らない口からも読める
    let file = &files(&place)[0];
    assert!(fs::metadata(file).unwrap().len() < text.len() as u64 / 10);
    let reader = Reader::open(&place.root).unwrap();
    assert_eq!(reader.full_result(id).unwrap(), Some(text));
}

#[test]
fn the_same_result_is_one_file_that_is_not_rewritten() {
    let place = talk();
    let mut writer = place.open().unwrap();
    save(&mut writer, &long()).unwrap();
    let file = files(&place).remove(0);
    let written = || fs::metadata(&file).unwrap().modified().unwrap();
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let opened = fs::File::options().write(true).open(&file).unwrap();
    opened.set_modified(old).unwrap();
    drop(opened);
    save(&mut writer, &long()).unwrap();
    assert_eq!((files(&place).len(), place.count("events")), (1, 2));
    assert_eq!(written(), old);
}

/// ACZ-20：読めない全文を、「なし」や空にしない
#[test]
fn a_lost_or_broken_file_is_reported_and_can_be_placed_again() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let id = save(&mut writer, &long()).unwrap();
    let file = files(&place).remove(0);
    let good = fs::read(&file).unwrap();
    for bad in [&good[..good.len() / 2], b"broken", b""] {
        fs::write(&file, bad).unwrap();
        let error = writer.full_result(id).unwrap_err();
        assert!(matches!(error, StoreError::ResultLost));
    }
    // 別の正しい圧縮ファイルに替わっていても、照合値で分かる
    save(&mut writer, &long().repeat(2)).unwrap();
    let other = files(&place).into_iter().find(|found| *found != file);
    fs::copy(other.unwrap(), &file).unwrap();
    assert_eq!(code(writer.full_result(id)), "internal");

    // 同じ結果をもう一度保存すると、壊れたものも、失われたものも、正しい内容に戻る
    save(&mut writer, &long()).unwrap();
    assert_eq!(writer.full_result(id).unwrap(), Some(long()));
    fs::remove_file(&file).unwrap();
    assert_eq!(code(writer.full_result(id)), "internal");
    save(&mut writer, &long()).unwrap();
    assert_eq!(writer.full_result(id).unwrap(), Some(long()));
}

#[test]
fn a_result_placed_elsewhere_is_not_pointed_at() {
    let (here, there) = (talk(), talk());
    let kept = there.open().unwrap().result_store().keep(&long()).unwrap();
    let thread = THREAD.parse().unwrap();
    let mut writer = here.open().unwrap();
    let added = writer.change(|tx| tx.add_tool_result(thread, 1, &json!({}), &kept));
    assert!(matches!(added, Err(StoreError::ResultLost)));
    assert_eq!(here.count("events"), 0);
}

#[test]
fn a_change_that_is_refused_leaves_nothing() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let kept = writer.result_store().keep("短い").unwrap();
    let thread = THREAD.parse().unwrap();
    let refused = writer.change(|tx| {
        tx.add_tool_result(thread, 1, &json!({}), &kept)?;
        Err::<(), _>(StoreError::Busy)
    });
    assert_eq!(code(refused), "busy");
    assert_eq!(place.count("events"), 0);
}

#[test]
fn a_kill_never_leaves_a_reference_without_its_file() {
    for (point, unfinished, placed) in [
        ("result:written", 1, 0),
        ("result:placed", 0, 1),
        ("change:done", 0, 1),
    ] {
        let place = talk();
        drop(stopped(&place, "result", point));
        assert_eq!(files(&place).len(), unfinished + placed, "{point}");
        assert_eq!(place.count("events"), 0, "{point}");

        // 書きかけは、開くと消える。参照のないファイルは残り、次に使われる
        let mut writer = place.open().unwrap();
        assert_eq!(files(&place).len(), placed, "{point}");
        let id = save(&mut writer, &long()).unwrap();
        assert_eq!(files(&place).len(), 1, "{point}");
        assert_eq!(writer.full_result(id).unwrap(), Some(long()), "{point}");
    }
}

/// 決めていない時点で止めても、参照があれば、全文が読める
#[test]
fn every_saved_reference_has_its_file_after_a_kill_at_any_moment() {
    let place = talk();
    for _ in 0..4 {
        let mut running = Running::start(&place, "results", "");
        for _ in 0..3 {
            running.wait_for(|line| line.parse::<Ulid>().is_ok());
        }
        drop(running);
        let writer = place.open().unwrap();
        let conn = place.direct();
        let mut ids = conn.prepare("SELECT id FROM events").unwrap();
        let ids = ids.query_map([], |row| row.get::<_, String>(0)).unwrap();
        for id in ids {
            let id = id.unwrap().parse().unwrap();
            assert!(writer.full_result(id).unwrap().is_some());
        }
    }
    assert!(place.count("events") >= 12);
}

/// 結果を置く口は、書く口と別に持てるので、置く間も、ほかの会話を保存できる。
/// 口が残っている間は、ほかのプロセスが開けない（ACZ-55）
#[test]
fn a_result_is_placed_while_other_talks_are_saved() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let store = writer.result_store();
    let (go, wait) = std::sync::mpsc::channel();
    let placing = std::thread::spawn(move || {
        wait.recv().unwrap();
        store.keep(&long()).unwrap()
    });
    save(&mut writer, "ほかの会話").unwrap();
    go.send(()).unwrap();
    let kept = placing.join().unwrap();
    let thread = THREAD.parse().unwrap();
    writer
        .change(|tx| tx.add_tool_result(thread, 1, &json!({}), &kept))
        .unwrap();
    assert_eq!(place.count("events"), 2);

    let store = writer.result_store();
    drop(writer);
    assert_eq!(code(place.open()), "busy");
    store.keep(&long().repeat(2)).unwrap();
    drop(store);
    place.open().unwrap();
}

/// 同じ内容を同時に置いても、一つの正しいファイルになり、書きかけは残らない
#[test]
fn the_same_result_can_be_placed_at_once() {
    let place = talk();
    let mut writer = place.open().unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let store = writer.result_store();
            scope.spawn(move || store.keep(&long()).unwrap());
        }
    });
    assert_eq!(files(&place).len(), 1);
    let id = save(&mut writer, &long()).unwrap();
    assert_eq!(writer.full_result(id).unwrap(), Some(long()));
}
