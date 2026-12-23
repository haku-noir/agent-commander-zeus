//! 壊れたDBと、扱えないDB。取り違えて作り直さず、調べただけでは変えない。

use std::collections::BTreeMap;

use super::*;

/// `sky/` のすぐ下の、鍵と共有メモリのほかのファイルの中身
fn contents(place: &Place) -> BTreeMap<String, Vec<u8>> {
    let files = fs::read_dir(place.root.sky()).unwrap();
    files
        .map(|file| file.unwrap())
        .filter(|file| file.file_type().unwrap().is_file())
        .map(|file| (file.file_name().into_string().unwrap(), file.path()))
        .filter(|(name, _)| name != "lock" && !name.ends_with("-shm"))
        .map(|(name, path)| (name, fs::read(path).unwrap()))
        .collect()
}

/// `conn` が書いている途中で電源が落ちたのと同じファイルを、別の場所に作る
fn cut_off(place: &Place) -> Place {
    let copy = empty();
    fs::create_dir_all(copy.root.sky()).unwrap();
    for (name, bytes) in contents(place) {
        fs::write(copy.root.sky().join(name), bytes).unwrap();
    }
    copy
}

/// 三つの口のどれも断り、ファイルが一バイトも変わらないこと
#[track_caller]
fn refused_untouched(place: &Place, wanted: &str) {
    let before = contents(place);
    let ways: [(&str, &dyn Fn() -> &'static str); 3] = [
        ("読む", &|| code(Reader::open(&place.root))),
        ("書く", &|| code(place.open())),
        ("作る", &|| {
            code(Writer::create(&place.root, SystemSource))
        }),
    ];
    for (name, way) in ways {
        let found = way();
        assert!(contents(place) == before, "{name}口が、ファイルを変えた");
        assert_eq!(found, wanted, "{name}");
    }
}

fn wal(place: &Place) -> std::path::PathBuf {
    place.root.sky().join("acz.sqlite3-wal")
}

/// 作り終えた直後に落ち、WALが壊れたDBを、「まだない」と見分け違えない
#[test]
fn a_database_with_a_broken_wal_is_not_made_again() {
    let place = empty();
    let mut running = Running::start(&place, "hold-new", "");
    running.wait_for(|line| line == REACHED);
    let generation = Reader::open(&place.root).unwrap().generation().unwrap();
    drop(running);
    if wal(&place).exists() {
        let mut bytes = fs::read(wal(&place)).unwrap();
        bytes.iter_mut().take(64).for_each(|byte| *byte = !*byte);
        fs::write(wal(&place), bytes).unwrap();
    }
    assert_eq!(code(Writer::create(&place.root, SystemSource)), "blocked");
    assert_eq!(place.open().unwrap().generation().unwrap(), generation);
}

/// 本体に表がなく、WALが壊れている。作りかけとは見なさず、触らずに止める
#[test]
fn a_database_whose_tables_were_only_in_a_broken_wal_is_left_as_it_is() {
    let place = empty();
    fs::create_dir_all(place.root.sky()).unwrap();
    let conn = place.direct();
    conn.execute_batch("PRAGMA journal_mode = WAL; BEGIN")
        .unwrap();
    conn.execute_batch(FORMS[0]).unwrap();
    conn.execute_batch("COMMIT").unwrap();
    let copy = cut_off(&place);
    let mut bytes = fs::read(wal(&copy)).unwrap();
    bytes.iter_mut().take(64).for_each(|byte| *byte = !*byte);
    fs::write(wal(&copy), bytes).unwrap();
    refused_untouched(&copy, "internal");
}

/// 新しい形の版が、まだWALにしかない
#[test]
fn a_newer_form_in_the_wal_is_left_as_it_is() {
    let place = made();
    let conn = place.direct();
    conn.execute_batch("PRAGMA user_version = 99").unwrap();
    let copy = cut_off(&place);
    assert!(!contents(&copy)["acz.sqlite3-wal"].is_empty());
    let before = contents(&copy);
    for error in [
        Reader::open(&copy.root).err().unwrap(),
        copy.open().err().unwrap(),
    ] {
        assert!(matches!(error, StoreError::TooNew { found: 99, .. }));
        assert!(contents(&copy) == before, "調べただけで、ファイルを変えた");
    }
    assert_eq!(code(Writer::create(&copy.root, SystemSource)), "blocked");
    assert!(contents(&copy) == before, "作る口が、ファイルを変えた");
}

/// ほかの製品のDBを、書いている途中で落ちた状態で置く
fn theirs(mode: &str) -> Place {
    let place = empty();
    fs::create_dir_all(place.root.sky()).unwrap();
    let conn = place.direct();
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = {mode}; PRAGMA cache_size = 2;
         CREATE TABLE theirs (x BLOB);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 50)
             INSERT INTO theirs SELECT randomblob(3000) FROM n;
         BEGIN IMMEDIATE; UPDATE theirs SET x = randomblob(3000);"
    ))
    .unwrap();
    cut_off(&place)
}

#[test]
fn a_database_of_another_product_is_left_as_it_is() {
    let wal = theirs("WAL");
    assert!(contents(&wal)["acz.sqlite3-wal"].len() > 4096);
    refused_untouched(&wal, "unsupported");

    // 復旧用のジャーナルが残っている。開くと、SQLiteが巻き戻して本体を書き換え得る
    let journal = theirs("DELETE");
    assert!(contents(&journal)["acz.sqlite3-journal"].len() > 4096);
    refused_untouched(&journal, "unsupported");
}

/// 本体がないか空なのに、復旧用のファイルがある。中身が失われたおそれがあるので、作らずに止める
#[test]
fn a_remnant_without_its_database_is_not_taken_as_new() {
    for remnant in ["acz.sqlite3-wal", "acz.sqlite3-journal", "none"] {
        for main in [Some(b"".as_slice()), None] {
            let place = empty();
            fs::create_dir_all(place.root.sky()).unwrap();
            if let Some(bytes) = main {
                fs::write(place.root.db(), bytes).unwrap();
            }
            if remnant != "none" {
                fs::write(place.root.sky().join(remnant), "残った中身".repeat(500)).unwrap();
            }
            if (remnant, main) == ("none", None) {
                Writer::create(&place.root, SystemSource).unwrap();
            } else {
                refused_untouched(&place, "internal");
            }
        }
    }
}

/// 作りかけは、中身が壊れていても捨てて、初めから作る
#[test]
fn an_unfinished_creation_is_thrown_away() {
    let place = empty();
    fs::create_dir_all(place.root.sky()).unwrap();
    for name in ["acz.sqlite3.new", "acz.sqlite3.new-wal"] {
        fs::write(place.root.sky().join(name), "書きかけ".repeat(500)).unwrap();
    }
    Writer::create(&place.root, SystemSource).unwrap();
    let left = contents(&place);
    assert!(left.keys().all(|name| !name.contains(".new")));
}

/// DBだけが消え、外に置いたものが残っている。新しく作ると、残ったものが何の結果か分からなくなる
#[test]
fn files_left_without_a_database_are_not_taken_as_new() {
    for folder in ["results", "backup", "attachments"] {
        let place = empty();
        let folder = place.root.sky().join(folder);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("left"), "残った中身").unwrap();
        for found in [
            code(Reader::open(&place.root)),
            code(place.open()),
            code(Writer::create(&place.root, SystemSource)),
        ] {
            assert_eq!(found, "internal", "{folder:?}");
        }
        assert!(!place.root.db().exists());
        // 空のフォルダだけなら、まだ何もない
        fs::remove_file(folder.join("left")).unwrap();
        Writer::create(&place.root, SystemSource).unwrap();
    }
}
