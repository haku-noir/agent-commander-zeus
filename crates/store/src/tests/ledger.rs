//! 使ってよい番号の上限と、印の並び（ACZ-42、ACZ-44）。

use super::results::{THREAD, talk};
use super::*;

const DENY: &str = r#"{"all":"deny"}"#;

/// `backup/` か `sky/` の、照合値の付いたファイルの中身
fn body(path: &std::path::Path) -> Value {
    let text = fs::read_to_string(path).unwrap();
    serde_json::from_str::<Value>(&text).unwrap()["body"].take()
}

fn numbers(place: &Place) -> Value {
    body(&place.root.backup().join("numbers.json"))
}

fn place_mark(place: &Place) -> Value {
    place_file(place)["place"].take()
}

fn place_file(place: &Place) -> Value {
    body(&place.root.sky().join("place.json"))
}

fn marks_file(place: &Place) -> std::path::PathBuf {
    place.root.backup().join("marks.jsonl")
}

/// 印の行。書いた順
fn lines(place: &Place) -> Vec<Value> {
    let text = fs::read_to_string(marks_file(place)).unwrap();
    text.lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["body"].take())
        .collect()
}

/// 無効にしていない印の番号
fn live(place: &Place) -> Vec<u64> {
    let lines = lines(place);
    let n = |line: &Value| line["n"].as_u64().unwrap();
    let void: Vec<u64> = lines
        .iter()
        .filter(|l| l.get("void").is_some())
        .map(n)
        .collect();
    let marks = lines.iter().filter(|l| l.get("marks").is_some()).map(n);
    marks.filter(|n| !void.contains(n)).collect()
}

/// `meta` の、印の番号、Turnの上限、更新番号の上限
fn meta(place: &Place) -> (i64, i64, i64) {
    let sql = "SELECT mark, turn_ceiling, number_ceiling FROM meta";
    let row = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?));
    place.direct().query_row(sql, [], row).unwrap()
}

fn denied(place: &Place) -> bool {
    place.count("threads WHERE ai LIKE '%deny%'") == 1
}

fn add_turn(writer: &mut Writer, number: u64) -> Result<(), StoreError> {
    writer.change(|tx| {
        let sql = "INSERT INTO turns (thread_id, number, state, created_at) VALUES (?1, ?2, 'waiting', 'x')";
        tx.conn().execute(sql, (THREAD, number as i64))?;
        Ok(())
    })
}

fn set_value(writer: &mut Writer, ai: &str) -> Result<(), StoreError> {
    writer.change(|tx| {
        tx.conn().execute("UPDATE threads SET ai = ?1", [ai])?;
        Ok(())
    })
}

/// 上限も印も要る、一回の変更
pub(super) fn tighten_and_send(writer: &mut Writer) -> Result<(), StoreError> {
    writer.change(|tx| {
        tx.conn().execute("UPDATE threads SET ai = ?1", [DENY])?;
        let sql = "INSERT INTO turns (thread_id, number, state, created_at) VALUES (?1, 2, 'waiting', 'x')";
        tx.conn().execute(sql, [THREAD])?;
        Ok(())
    })
}

/// 厳しくしては緩める。返事をした回数を出す
pub(super) fn keep_changing(root: &DataRoot) {
    let mut writer = Writer::open(root, SystemSource).unwrap();
    for turn in 1..=u64::MAX {
        let ai = if turn % 2 == 1 {
            DENY
        } else {
            r#"{"all":"allow"}"#
        };
        set_value(&mut writer, ai).unwrap();
        // 上限を何度も伸ばす
        let sql = "SELECT ifnull(max(number), 0) + 700 FROM turns";
        let next: i64 = writer.conn.query_row(sql, [], |row| row.get(0)).unwrap();
        add_turn(&mut writer, next as u64).unwrap();
        println!("\n{turn}");
    }
}

/// ACZ-42
#[test]
fn the_ceiling_is_written_ahead_of_the_numbers() {
    let place = talk();
    let mut writer = place.open().unwrap();
    assert_eq!(
        numbers(&place)["ceilings"],
        json!({"turns": 0, "numbers": 0})
    );
    add_turn(&mut writer, 2).unwrap();
    assert_eq!(numbers(&place)["ceilings"]["turns"], 1002);
    let writes = numbers(&place)["place"]["writes"].clone();
    // 上限までは、書き直さない
    add_turn(&mut writer, 1002).unwrap();
    assert_eq!(numbers(&place)["place"]["writes"], writes);
    add_turn(&mut writer, 1003).unwrap();
    assert_eq!(numbers(&place)["ceilings"]["turns"], 2003);
    assert_eq!(numbers(&place)["place"], place_mark(&place));

    // 更新番号は、別に数える
    let raise = "UPDATE threads SET rev = 5000";
    writer
        .change(|tx| Ok::<_, StoreError>(tx.conn().execute(raise, [])?))
        .unwrap();
    assert_eq!(
        numbers(&place)["ceilings"],
        json!({"turns": 2003, "numbers": 6000})
    );
    assert_eq!(meta(&place), (0, 2003, 6000));
    assert!(live(&place).is_empty());
}

#[test]
fn numbers_past_the_largest_are_refused() {
    // JSONの整数として、どの言語でも崩れない最も大きい数
    let most = (1_u64 << 53) - 1;
    let place = talk();
    let mut writer = place.open().unwrap();
    add_turn(&mut writer, most).unwrap();
    assert_eq!(numbers(&place)["ceilings"]["turns"], most);
    assert_eq!(meta(&place).1, most as i64);
    assert_eq!(code(add_turn(&mut writer, most + 1)), "internal");
    drop(writer);
    drop(place.open().unwrap());
    assert_eq!(numbers(&place)["ceilings"]["turns"], most);
}

/// ACZ-44：確定する前に書く。確定しなかった印は、次に開いたときに無効になる
#[test]
fn a_mark_is_written_before_the_commit_and_void_without_it() {
    for (point, ceiling, written) in [
        ("change:done", 0, false),
        ("commit:ceiling", 1002, false),
        ("commit:appended", 1002, true),
        ("commit:marked", 1002, true),
    ] {
        let place = talk();
        drop(place.open().unwrap());
        drop(stopped(&place, "mark", point));
        assert_eq!(numbers(&place)["ceilings"]["turns"], ceiling, "{point}");
        assert_eq!(!live(&place).is_empty(), written, "{point}");
        assert_eq!(
            (meta(&place), denied(&place)),
            ((0, 0, 0), false),
            "{point}"
        );

        // 開くと、印は無効になり、上限は `meta` にも入る。場所の印もそろう
        let mut writer = place.open().unwrap();
        assert_eq!((live(&place), meta(&place).1), (vec![], ceiling), "{point}");
        assert_eq!(numbers(&place)["place"], place_mark(&place), "{point}");

        // もう一度行うと、続きの番号の印が残る
        tighten_and_send(&mut writer).unwrap();
        let n = if written { 2 } else { 1 };
        assert_eq!(
            (live(&place), meta(&place).0),
            (vec![n], n as i64),
            "{point}"
        );
        drop(writer);
        // 何度開いても、確定した印は残る
        for _ in 0..2 {
            drop(place.open().unwrap());
            assert_eq!(live(&place), [n], "{point}");
        }
    }
}

/// 無効にした後に、続けて落ちても見分ける
#[test]
fn marks_void_twice_in_a_row() {
    let place = talk();
    drop(place.open().unwrap());
    for _ in 0..3 {
        drop(stopped(&place, "mark", "commit:marked"));
        drop(place.open().unwrap());
        assert_eq!((live(&place), meta(&place).0), (vec![], 0));
    }
    tighten_and_send(&mut place.open().unwrap()).unwrap();
    assert_eq!((live(&place), meta(&place).0), (vec![4], 4));
}

/// 失われた印を書き始め直す途中で落ちても、次に開けば、そろって使える。世代は、いつも新しくなる
#[test]
fn a_new_generation_cut_off_by_a_kill_is_finished() {
    for point in ["marks:written", "marks:renewed"] {
        let place = talk();
        set_value(&mut place.open().unwrap(), DENY).unwrap();
        let series = |place: &Place| place_file(place)["marks"]["series"].clone();
        let before = series(&place);
        fs::remove_file(marks_file(&place)).unwrap();
        drop(stopped(&place, "hold", point));
        let mut writer = place.open().unwrap();
        let after = series(&place);
        assert!(after.as_str() > before.as_str(), "{point}");
        let sql = "SELECT mark_series FROM meta";
        let saved: String = place.direct().query_row(sql, [], |row| row.get(0)).unwrap();
        assert_eq!(after, json!(saved), "{point}");
        set_value(&mut writer, r#"{"all":"allow"}"#).unwrap();
        set_value(&mut writer, DENY).unwrap();
        drop(writer);
        let marks = lines(&place);
        drop(place.open().unwrap());
        assert_eq!(lines(&place), marks, "開くだけで変わった");
        assert_eq!(place_file(&place)["marks"]["last"], json!(meta(&place).0));
    }
}

/// `place.json` が覚えている最後の印は、いつも、DBに確定した最後の印と同じになる
#[test]
fn the_place_knows_the_last_mark() {
    let place = talk();
    let mut writer = place.open().unwrap();
    for (ai, last) in [(DENY, 1), (r#"{"all":"allow"}"#, 1), (DENY, 2)] {
        set_value(&mut writer, ai).unwrap();
        assert_eq!(place_file(&place)["marks"]["last"], last);
        assert_eq!(meta(&place).0, last);
    }
    // 印の付かない確定では、書き直さない
    let written = fs::metadata(place.root.sky().join("place.json")).unwrap();
    add_turn(&mut writer, 3).unwrap();
    add_turn(&mut writer, 4).unwrap();
    let modified = || {
        let file = fs::metadata(place.root.sky().join("place.json")).unwrap();
        file.modified().unwrap()
    };
    let first = modified();
    assert!(first > written.modified().unwrap());
    add_turn(&mut writer, 5).unwrap();
    assert_eq!(modified(), first);
}

/// 決めていない時点で止めても、確定した変更には印があり、確定しなかった印は残らない
#[test]
fn marks_agree_with_the_data_after_a_kill_at_any_moment() {
    let place = talk();
    for round in 0..6 {
        let mut running = Running::start(&place, "marks", "");
        running.wait_for(|line| line.parse::<u64>().is_ok_and(|turn| turn > round * 2));
        drop(running);
        drop(place.open().unwrap());
        let (mark, turns, _) = meta(&place);
        assert_eq!(live(&place).last().copied(), Some(mark as u64));
        assert_eq!(numbers(&place)["ceilings"]["turns"], turns);
        let used: i64 = place
            .direct()
            .query_row("SELECT max(number) FROM turns", [], |row| row.get(0))
            .unwrap();
        assert!(used <= turns);
    }
}

/// 書けなければ確定しない。書けるようになれば、続けられる
#[test]
fn a_change_is_refused_when_its_mark_cannot_be_written() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let (file, aside) = (marks_file(&place), place.root.backup().join("aside"));
    fs::rename(&file, &aside).unwrap();
    fs::create_dir(&file).unwrap();
    assert_eq!(code(set_value(&mut writer, DENY)), "internal");
    assert!(!denied(&place));
    assert_eq!(code(set_value(&mut writer, DENY)), "internal");
    fs::remove_dir(&file).unwrap();
    fs::rename(&aside, &file).unwrap();
    set_value(&mut writer, DENY).unwrap();
    assert!(denied(&place));
    assert_eq!((live(&place).len(), meta(&place).0), (1, 1));
}

/// 印を書いた後に確定が失敗したら、開き直さなくても、次に書く前に無効にする
#[test]
fn a_mark_is_void_when_the_commit_fails() {
    let place = talk();
    let mut writer = place.open().unwrap();
    // 口を開けたままでは、確定できない
    let failed = writer.change(|tx| {
        tx.conn().execute("UPDATE threads SET ai = ?1", [DENY])?;
        tx.conn()
            .execute("INSERT INTO erase_gate DEFAULT VALUES", [])?;
        Ok::<_, StoreError>(())
    });
    assert_eq!(code(failed), "internal");
    assert_eq!((live(&place), denied(&place)), (vec![1], false));
    add_turn(&mut writer, 2).unwrap();
    assert_eq!((live(&place), meta(&place).0), (vec![], 0));
    set_value(&mut writer, DENY).unwrap();
    assert_eq!((live(&place), meta(&place).0), (vec![2], 2));
}

/// 失われたか壊れたファイルは、`meta` から作り直す。壊れたものは、別の名前で残す
#[test]
fn lost_and_broken_files_are_made_again() {
    let place = talk();
    tighten_and_send(&mut place.open().unwrap()).unwrap();
    let (before, mut saved) = (numbers(&place)["ceilings"].clone(), meta(&place));
    let paths = [
        place.root.backup().join("numbers.json"),
        marks_file(&place),
        place.root.sky().join("place.json"),
    ];
    for path in &paths {
        for broken in [false, true] {
            if broken {
                fs::write(path, "{\"body\":{},\"sum\":\"x\"}\n{}\n").unwrap();
            } else {
                fs::remove_file(path).unwrap();
            }
            drop(place.open().unwrap());
            assert_eq!(numbers(&place)["ceilings"], before, "{path:?}");
            assert_eq!(numbers(&place)["place"], place_mark(&place), "{path:?}");
            // 印を書き始め直したら、番号を進める。前の控えの後の印が、揃っているように見せない
            let renewed = i64::from(path == &marks_file(&place));
            let (mark, turns, numbers) = saved;
            saved = (mark + renewed, turns, numbers);
            assert_eq!(meta(&place), saved, "{path:?}");
            drop(place.open().unwrap());
            assert_eq!(meta(&place), saved, "{path:?}");
        }
    }
    // 前の印が揃っていないと分かる
    let first = &lines(&place)[0];
    assert_eq!(
        (first["n"].as_i64(), first.get("start").is_some()),
        (Some(saved.0), true)
    );
    let names = fs::read_dir(place.root.backup()).unwrap();
    let names = names.map(|f| f.unwrap().file_name().into_string().unwrap());
    assert_eq!(names.filter(|name| name.contains(".broken-")).count(), 2);
}

/// 書いている途中で落ちた終わりの行は切り取る。その前の印は残る
#[test]
fn a_torn_last_line_is_cut_off() {
    let place = talk();
    tighten_and_send(&mut place.open().unwrap()).unwrap();
    let whole = fs::read(marks_file(&place)).unwrap();
    for torn in ["{\"body\":{\"n\":2", "{\"body\":{\"n\":2}}\n"] {
        fs::write(marks_file(&place), [&whole[..], torn.as_bytes()].concat()).unwrap();
        drop(place.open().unwrap());
        assert_eq!(fs::read(marks_file(&place)).unwrap(), whole);
    }
}

/// 確定した印の行が壊れたら、書きかけとは見なさず、揃っていないことを残す
#[test]
fn a_broken_line_of_a_committed_mark_is_not_cut_off() {
    let place = talk();
    tighten_and_send(&mut place.open().unwrap()).unwrap();
    let mut bytes = fs::read(marks_file(&place)).unwrap();
    let near_the_end = bytes.len() - 20;
    bytes[near_the_end] ^= 1;
    fs::write(marks_file(&place), &bytes).unwrap();
    drop(place.open().unwrap());
    let lines = lines(&place);
    assert_eq!(lines.len(), 2);
    assert_eq!(
        (lines[1]["n"].as_i64(), lines[1].get("start").is_some()),
        (Some(2), true)
    );
    assert_ne!(lines[0]["start"]["series"], lines[1]["start"]["series"]);
    let names = fs::read_dir(place.root.backup()).unwrap();
    let mut names = names.map(|f| f.unwrap().path());
    let aside = names.find(|path| path.to_string_lossy().contains(".broken-"));
    assert_eq!(fs::read(aside.unwrap()).unwrap(), bytes);
}

/// 上限が二回分より離れていれば、印が同じでも、DBは古い。`meta` を合わせて、最新に見せない
#[test]
fn an_older_database_is_not_made_to_look_the_latest() {
    let place = talk();
    drop(place.open().unwrap());
    let old = place.root.sky().join("old");
    fs::copy(place.root.db(), &old).unwrap();
    let mut writer = place.open().unwrap();
    for number in [2, 1500, 3000] {
        add_turn(&mut writer, number).unwrap();
    }
    drop(writer);
    fs::copy(&old, place.root.db()).unwrap();
    for _ in 0..2 {
        drop(place.open().unwrap());
        assert_eq!(meta(&place), (0, 0, 0));
        assert_eq!(numbers(&place)["ceilings"]["turns"], 4000);
    }
}

/// DBを手で古いものに替えられたら、印を無効にせず、合っているようにも見せない
#[test]
fn an_older_database_does_not_void_the_marks() {
    let place = talk();
    drop(place.open().unwrap());
    let old = place.root.sky().join("old");
    fs::copy(place.root.db(), &old).unwrap();
    let mut writer = place.open().unwrap();
    for ai in [DENY, r#"{"all":"allow"}"#, DENY] {
        set_value(&mut writer, ai).unwrap();
    }
    drop(writer);
    assert_eq!(live(&place), [1, 2]);
    fs::copy(&old, place.root.db()).unwrap();
    drop(place.open().unwrap());
    assert_eq!((live(&place), meta(&place).0), (vec![1, 2], 0));

    // 反対に、ファイルの方が古ければ、上限は `meta` に合わせ、印が揃っていないことを残す
    let place = talk();
    drop(place.open().unwrap());
    let keep = |name: &str| fs::read(place.root.backup().join(name)).unwrap();
    let files = [
        ("numbers.json", keep("numbers.json")),
        ("marks.jsonl", keep("marks.jsonl")),
    ];
    tighten_and_send(&mut place.open().unwrap()).unwrap();
    for (name, bytes) in &files {
        fs::write(place.root.backup().join(name), bytes).unwrap();
    }
    drop(place.open().unwrap());
    assert_eq!(numbers(&place)["ceilings"]["turns"], 1002);
    assert_eq!(numbers(&place)["place"], place_mark(&place));
    let last = lines(&place).pop().unwrap();
    assert_eq!(
        (last["n"].as_i64(), last.get("start").is_some()),
        (Some(2), true)
    );
}

/// フォルダごと動かしても、DBが最新なら、使い続けていた場所のまま
#[test]
fn a_moved_place_is_written_again() {
    let place = talk();
    tighten_and_send(&mut place.open().unwrap()).unwrap();
    let before = place_mark(&place);
    let dir = tempfile::tempdir().unwrap();
    let root = DataRoot::new(dir.path().join("moved")).unwrap();
    fs::rename(place.root.path(), root.path()).unwrap();
    let moved = Place { _dir: dir, root };
    // 読むだけでは、書き直さない
    Reader::open(&moved.root).unwrap();
    assert_eq!(place_mark(&moved), before);
    drop(moved.open().unwrap());
    let after = place_mark(&moved);
    assert_eq!(after["id"], before["id"]);
    assert_ne!(after["folder"], before["folder"]);
    assert_eq!(numbers(&moved)["place"], after);
    assert_eq!(live(&moved), [1]);

    // もう動かしていなければ、書き直さない
    drop(moved.open().unwrap());
    assert_eq!(place_mark(&moved), after);
}

/// 印の行が増えたときの時間を測る。`cargo test --release -- --ignored --nocapture` で流す
#[test]
#[ignore = "時間を測るだけ"]
fn how_long_many_marks_take() {
    let clock = |name: &str, f: &mut dyn FnMut()| {
        let from = std::time::Instant::now();
        f();
        println!("  {name}: {:.3} 秒", from.elapsed().as_secs_f64());
    };
    for count in [0_u64, 10_000, 30_000, 60_000] {
        let place = talk();
        let mut writer = place.open().unwrap();
        let info = super::backup::take(&mut writer);
        drop(writer);
        let mut text = fs::read_to_string(marks_file(&place)).unwrap();
        for n in 1..=count {
            let row = [format!("{n:026}")];
            let ai = json!({"all": "allow", "except": {"codex": "deny"}});
            let mark = json!({"what": "value", "table": "turn_inputs", "row": row, "ai": ai});
            let line = json!({"n": n, "at": "2030-01-01T00:00:00.000Z", "marks": [mark]});
            text += &crate::sealed::seal(&line).unwrap();
            text.push('\n');
        }
        fs::write(marks_file(&place), text).unwrap();
        place.raw(&format!("UPDATE meta SET mark = {count}"));
        println!("印 {count} 行");
        let mut writer = None;
        clock("開く", &mut || writer = Some(place.open().unwrap()));
        let mut writer = writer.unwrap();
        assert_eq!(meta(&place).0, count as i64);
        clock("印のある確定 100回", &mut || {
            for _ in 0..100 {
                set_value(&mut writer, DENY).unwrap();
                set_value(&mut writer, r#"{"all":"allow"}"#).unwrap();
            }
        });
        let outside = crate::ledger::Outside::read(&place.root, &[]).unwrap();
        clock("戻すときに集める", &mut || {
            assert_eq!(outside.marks(&info).len() as u64, count + 100);
        });
        drop(writer);
        let from = crate::RestoreFrom::Here(info.id.parse().unwrap());
        clock("戻す", &mut || {
            crate::restore(&place.root, SystemSource, &from, None, false).unwrap();
        });
    }
}

/// 時計が戻っていても、新しい世代は、前の世代より後になる
#[test]
fn a_new_generation_is_later_even_if_the_clock_went_back() {
    let place = talk();
    set_value(&mut place.open().unwrap(), DENY).unwrap();
    let series = || place_file(&place)["marks"]["series"].to_string();
    let before = series();
    fs::remove_file(marks_file(&place)).unwrap();
    // DBの中のIDからは、前の世代が分からない
    place.raw("UPDATE meta SET generation = '00000000000000000000000001'");
    let old = Fixed([1_000_000_000_000].into(), 1);
    drop(Writer::open(&place.root, old).unwrap());
    assert!(series() > before);
}

/// DBと印のファイルの両方が古い写しに替わっても、`place.json` で気づく。`place.json` と印のファイルが古ければ、
/// DBで気づく。どちらも、新しい世代で書き始め直す
#[test]
fn two_older_files_are_noticed_by_the_third() {
    for older_db in [true, false] {
        let place = talk();
        set_value(&mut place.open().unwrap(), DENY).unwrap();
        let second = if older_db {
            place.root.db()
        } else {
            place.root.sky().join("place.json")
        };
        let paths = [marks_file(&place), second];
        let old = paths.each_ref().map(|path| fs::read(path).unwrap());
        let mut writer = place.open().unwrap();
        set_value(&mut writer, r#"{"all":"allow"}"#).unwrap();
        set_value(&mut writer, DENY).unwrap();
        drop(writer);
        let before = lines(&place)[0]["start"]["series"].clone();
        for (path, bytes) in paths.iter().zip(old) {
            fs::write(path, bytes).unwrap();
        }
        drop(place.open().unwrap());
        let last = lines(&place).pop().unwrap();
        assert!(last["start"]["series"].as_str() > before.as_str());
        assert_eq!(last["n"], 3);
    }
}

/// 印のファイルを失っていても、`place.json` の番号と比べて、DBが古いものに替えられたと分かる
#[test]
fn an_older_database_is_noticed_without_the_marks() {
    let place = talk();
    drop(place.open().unwrap());
    let old = fs::read(place.root.db()).unwrap();
    let mut writer = place.open().unwrap();
    for ai in [DENY, r#"{"all":"allow"}"#, DENY] {
        set_value(&mut writer, ai).unwrap();
    }
    drop(writer);
    fs::write(place.root.db(), old).unwrap();
    fs::remove_file(marks_file(&place)).unwrap();
    drop(place.open().unwrap());
    let series = place_file(&place)["marks"]["series"].clone();
    let sql = "SELECT mark_series FROM meta";
    let saved: String = place.direct().query_row(sql, [], |row| row.get(0)).unwrap();
    // 新しい世代は、DBには書かない。合っているように見せない
    assert_ne!(series, json!(saved));
    assert_eq!(meta(&place).0, 0);
}
