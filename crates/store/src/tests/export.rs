//! 書き出し。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::backup::take;
use super::results::{THREAD, long, save, talk};
use super::*;
use crate::export::EXPORTED;
use crate::table_tests::{erasing, fill};
use crate::{EXPORT_NOTICE, ExportError, Exported, Secrets, Wish};

/// データの隣の、まだないフォルダ
fn side(root: &DataRoot) -> PathBuf {
    root.path().parent().unwrap().join("out")
}

/// 子プロセスで、隣へ書き出す
pub(super) fn to_side(root: &DataRoot) {
    let mut writer = Writer::open(root, SystemSource).unwrap();
    export(&mut writer, &side(root)).unwrap();
}

fn export(writer: &mut Writer, to: &Path) -> Result<Exported, ExportError> {
    writer.start_export(to)?.finish()
}

fn lines(to: &Path) -> Vec<Value> {
    let text = fs::read_to_string(to.join("acz.jsonl")).unwrap();
    assert!(text.ends_with('\n'));
    let read = |line: &str| serde_json::from_str(line).unwrap_or_else(|_| panic!("{line}"));
    text.lines().map(read).collect()
}

fn of<'a>(lines: &'a [Value], kind: &str) -> Vec<&'a Value> {
    lines.iter().filter(|line| line["type"] == kind).collect()
}

fn run(writer: &mut Writer, sql: &str) {
    let sql = fill(sql);
    writer
        .change(|tx| Ok::<_, StoreError>(tx.conn().execute_batch(&sql)?))
        .unwrap();
}

/// 書き出すと決めた列は、どれも中身がそのまま出る。初めと終わりの行があり、件数が合う
#[test]
fn every_exported_column_is_written_as_it_is() {
    const WORD: &str = "引用\"と\\と\n改行";
    let place = empty();
    fs::create_dir_all(place.root.sky()).unwrap();
    erasing::full_of(WORD, &place.root.db());
    let mut writer = place.open().unwrap();
    let to = side(&place.root);
    let done = export(&mut writer, &to).unwrap();
    let all = lines(&to);
    let (first, last) = (&all[0], &all[all.len() - 1]);
    assert_eq!(
        (&first["type"], &last["type"]),
        (&json!("export"), &json!("end"))
    );
    assert_eq!(first["data"]["notice"], EXPORT_NOTICE);
    assert_eq!(
        first["data"]["generation"],
        writer.generation().unwrap().to_string()
    );

    let counts: BTreeMap<String, u64> =
        serde_json::from_value(last["data"]["counts"].clone()).unwrap();
    assert_eq!(counts, done.counts);
    assert_eq!(counts.values().sum::<u64>() as usize, all.len() - 2);
    let mut kinds: Vec<_> = all[1..all.len() - 1]
        .iter()
        .map(|line| &line["type"])
        .collect();
    kinds.dedup();
    assert_eq!(kinds.len(), EXPORTED.len(), "どの表にも行がある");

    for (table, column, _) in erasing::ERASABLE {
        let exported = EXPORTED.iter().find(|kind| {
            kind.table == *table && kind.columns.split_whitespace().any(|one| one == *column)
        });
        if exported.is_none() {
            continue;
        }
        fn has(value: &Value) -> bool {
            match value {
                Value::String(text) => text.contains(WORD),
                Value::Array(all) => all.iter().any(has),
                Value::Object(all) => all.values().any(has),
                _ => false,
            }
        }
        let found = all.iter().any(|line| has(&line["data"][*column]));
        assert!(found, "{table}.{column}");
    }
    // 参照の番号は、DBにあるままの形。大文字と小文字を変えない
    for line in &all {
        let Some(reference) = line["ref"].as_str() else {
            continue;
        };
        let id = reference.split(['/', '#']).nth(1).unwrap();
        let mut data = line["data"].as_object().unwrap().values();
        assert!(
            reference.starts_with("acz:") && data.any(|value| value == id),
            "{reference}"
        );
    }
}

/// 値は、その行のTurnの値。確かめたことのない参照があれば、どこにも送れない
#[test]
fn each_line_has_the_value_of_its_turn() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let ai = |claude: &str| format!(r#"{{"all":"allow","except":{{"codex":"{claude}"}}}}"#);
    run(
        &mut writer,
        &format!(
            "INSERT INTO turns (thread_id, number, state, created_at) VALUES ('{THREAD}', 2, 'waiting', 'x'), ('{THREAD}', 3, 'waiting', 'x');
             UPDATE turns SET ai = '{}' WHERE number = 2;
             INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
                 VALUES ('#1', '{THREAD}', 1, 'user', 'まだ', 'x'), ('#2', '{THREAD}', 2, 'user', '送れない', 'x');
             INSERT INTO turn_inputs (id, thread_id, turn, kind, body, origin_ref, created_at)
                 VALUES ('#3', '{THREAD}', 3, 'wmh', 'x', 'wmh:question/1', 'x');
             INSERT INTO given_texts VALUES ('#4', zeroblob(32), '引き継ぎ', 'x');
             INSERT INTO given_items (thread_id, turn, position, how, text_id) VALUES ('{THREAD}', 2, 1, 'given', '#4');
             INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at) VALUES ('{THREAD}', 1, '{{}}', 'user', NULL, NULL, 0, 'x');
             INSERT INTO threads (id, workspace_id, profile_id, ai, created_at, deleted_at)
                 SELECT '#D', workspace_id, profile_id, ai, 'x', 'x' FROM threads",
            ai("deny")
        ),
    );
    let to = side(&place.root);
    export(&mut writer, &to).unwrap();
    let all = lines(&to);
    let strict = &json!({"all": "allow", "except": {"codex": "deny"}});
    let ais = |kind: &str| -> Vec<Value> {
        of(&all, kind)
            .iter()
            .map(|line| line["ai"].clone())
            .collect()
    };
    let (open, closed) = (json!({"all": "allow"}), json!({"all": "deny"}));
    // 確かめたことのない参照が入ったTurnは、どこにも送れない
    let turns = [open, strict.clone(), closed.clone()];
    assert_eq!(ais("turn"), turns);
    assert_eq!(ais("input"), turns);
    assert_eq!(ais("given_text"), std::slice::from_ref(strict));
    assert_eq!(
        ais("note"),
        std::slice::from_ref(&closed),
        "利用者の書いた現在地は、会話の値"
    );
    assert_eq!(
        ais("thread"),
        [closed, Value::Null],
        "消した会話には、値がない"
    );
    let turn = format!("acz:thread/{THREAD}#turn=2");
    assert_eq!(of(&all, "input")[1]["ref"], turn);
    // 値のない種類には、項目そのものがない
    assert!(of(&all, "workspace")[0].get("ai").is_none());
    let text = fs::read_to_string(to.join("acz.jsonl")).unwrap();
    assert!(text.lines().all(|line| line.starts_with(r#"{"type":""#)));
}

/// 送り終えたTurnを足す。`context` は、会話に入っていた前のTurn
fn sent(thread: &str, turn: u64, ai: &str, context: &str) -> String {
    format!(
        "INSERT INTO turns (thread_id, number, state, created_at) VALUES ('{thread}', {turn}, 'waiting', 'x');
         INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
             VALUES ('#{turn}{}', '{thread}', {turn}, 'user', 'x', 'x');
         UPDATE turns SET state = 'sent', sent_at = 'x', tokens = '[\"t\"]', answer_order = {turn},
             included = '{context}', ai = '{ai}' WHERE thread_id = '{thread}' AND number = {turn};
         UPDATE turns SET received_at = 'x' WHERE thread_id = '{thread}' AND number = {turn};
         UPDATE turns SET state = 'completed', ended_at = 'x' WHERE thread_id = '{thread}' AND number = {turn};
         INSERT INTO events (id, thread_id, turn, kind, at, text)
             VALUES ('#9{turn}{}', '{thread}', {turn}, 'agent', 'x', '{turn}の発言');",
        &thread[25..],
        &thread[25..]
    )
}

/// 会話の値、渡したものの値、会話に入っていた前のTurnの値が後から厳しくなっても、緩い値を付けない。
/// 保存してある値を計算し直す前でも同じ
#[test]
fn no_line_is_looser_than_what_it_came_from() {
    const OPEN: &str = r#"{"all":"allow"}"#;
    const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;
    let place = talk();
    let mut writer = place.open().unwrap();
    let other = fill("#E");
    // Aの1、2、3。3には1だけが入っている。2でEへ依頼し、Eの1が受けた
    let sql = format!(
        "INSERT INTO threads (id, workspace_id, profile_id, ai, created_at)
             SELECT '{other}', workspace_id, profile_id, ai, 'x' FROM threads; {}{}{}
         INSERT INTO given_items (thread_id, turn, position, how, ref, enforced_ai) VALUES
             ('{THREAD}', 3, 1, 'given', 'wmh:doc/1', '{OPEN}'), ('{THREAD}', 3, 2, 'opened', 'wmh:doc/2', '{OPEN}');",
        sent(THREAD, 2, OPEN, "[]"),
        sent(THREAD, 3, OPEN, "[[2,2]]"),
        sent(THREAD, 4, OPEN, "[]"),
    );
    run(&mut writer, &sql);
    run(
        &mut writer,
        &format!(
            "INSERT INTO messages (id, kind, from_thread, from_turn, reply_thread, to_thread, body, written_reads,
                 stage, created_at) VALUES ('#M1', 'request', '{THREAD}', 3, '{THREAD}', '{other}', '一つ読んだ後', 1, 'open', 'x'),
                 ('#M2', 'question', '{THREAD}', 3, '{THREAD}', '{other}', '二つ読んだ後', 2, 'open', 'x'),
                 ('#M3', 'question', '{THREAD}', 3, '{THREAD}', '{other}', '記録より多く読んだ', 9, 'open', 'x');
             INSERT INTO turns (thread_id, number, state, created_at) VALUES ('{other}', 1, 'waiting', 'x'), ('{other}', 2, 'waiting', 'x');
             INSERT INTO turn_inputs (id, thread_id, turn, kind, from_thread, message_id, written_turn, written_reads, created_at)
                 VALUES ('#71', '{other}', 1, 'request', '{THREAD}', '#M1', 3, 1, 'x'), ('#72', '{other}', 2, 'question', '{THREAD}', '#M2', 3, 2, 'x');
             INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at) VALUES ('{THREAD}', 1, '{{}}', 'agent', 3, 1, 0, 'x'), ('{THREAD}', 2, '{{}}', 'agent', 3, 2, 0, 'x');"
        ),
    );
    // 行ごとの、codexに送ってよいか
    let mut count = 0;
    let mut codex = |writer: &mut Writer| -> BTreeMap<String, bool> {
        count += 1;
        let to = side(&place.root).with_extension(count.to_string());
        export(writer, &to).unwrap();
        let mut found = BTreeMap::new();
        for line in lines(&to) {
            let data = &line["data"];
            let name = match line["type"].as_str().unwrap() {
                "event" => data["text"].as_str().unwrap().to_owned(),
                "message" => data["body"].as_str().unwrap().to_owned(),
                "note" => format!("現在地{}", data["version"]),
                "input" => format!("入力{}", &data["id"].as_str().unwrap()[24..]),
                "given_item" => format!("資料{}", data["position"]),
                "thread" => format!("会話{}", &data["id"].as_str().unwrap()[25..]),
                _ => continue,
            };
            let ai: Option<crate::AiValue> = serde_json::from_value(line["ai"].clone()).unwrap();
            let open = ai.is_some_and(|ai| ai.of("codex") == crate::Access::Allow);
            found.insert(name, open);
        }
        found
    };
    let denied = |all: &BTreeMap<String, bool>| -> Vec<String> {
        let denied = all.iter().filter(|(_, open)| !**open);
        denied.map(|(name, _)| name.clone()).collect()
    };
    let known = ["記録より多く読んだ"];
    assert_eq!(denied(&codex(&mut writer)), known);

    // 開いた資料が厳しくなった。同じTurnと、それを読んだ後に書いたものと、その届け先だけ
    let set = |value: &str, row: &str| {
        format!("UPDATE given_items SET enforced_ai = '{value}' WHERE position = {row}")
    };
    run(&mut writer, &set(NO_CODEX, "2"));
    let all = denied(&codex(&mut writer));
    let wanted = [
        "3の発言",
        "二つ読んだ後",
        "会話A",
        "会話E",
        "入力3A",
        "入力72",
        "現在地2",
        "記録より多く読んだ",
        "資料1",
        "資料2",
    ];
    let mut wanted: Vec<_> = wanted.iter().map(|one| (*one).to_owned()).collect();
    wanted.sort();
    assert_eq!(all, wanted);
    run(&mut writer, &set(OPEN, "2"));

    // 前のTurnの値が厳しくなった。それが会話に入っていた3と、3で書いたものへ流れる。4には入っていない
    run(
        &mut writer,
        &format!("UPDATE turns SET ai = '{NO_CODEX}' WHERE number = 2 AND thread_id = '{THREAD}'"),
    );
    let all = codex(&mut writer);
    for name in ["2の発言", "3の発言", "一つ読んだ後", "入力71", "現在地1"] {
        assert!(!all[name], "{name}");
    }
    assert!(all["4の発言"] && all["入力4A"]);
    run(
        &mut writer,
        &format!("UPDATE turns SET ai = '{OPEN}' WHERE number = 2 AND thread_id = '{THREAD}'"),
    );

    // 会話の値を、利用者が厳しくした。どの行も送れない。依頼の届け先も
    run(
        &mut writer,
        &format!("UPDATE threads SET ai = '{NO_CODEX}' WHERE id = '{THREAD}'"),
    );
    let all = codex(&mut writer);
    assert!(all.values().all(|open| !open), "{all:?}");
}

/// 大きな結果と添付は横に写し、行から指す。ないものは、ないと示す
#[test]
fn large_results_and_attachments_are_beside() {
    let place = talk();
    let mut writer = place.open().unwrap();
    save(&mut writer, &long()).unwrap();
    save(&mut writer, &long()).unwrap();
    save(&mut writer, &format!("失われる{}", long())).unwrap();
    let digest = crate::digest::of(format!("失われる{}", long()).as_bytes());
    fs::remove_file(writer.result_store().files().path(&digest)).unwrap();
    let folder = place.root.attachments();
    fs::create_dir_all(&folder).unwrap();
    for id in ["#1", "#2"] {
        let sql = format!(
            "INSERT INTO attachments VALUES ('{id}', '{THREAD}', '図.png', 'image/png', 3, zeroblob(32), 'x')"
        );
        run(&mut writer, &sql);
    }
    fs::write(folder.join(fill("#1")), b"\0\x01\x02").unwrap();
    let to = side(&place.root);
    let done = export(&mut writer, &to).unwrap();
    assert_eq!(
        (done.results, done.attachments, done.lost.len()),
        (1, 1, 2),
        "{done:?}"
    );
    let all = lines(&to);
    let events = of(&all, "event");
    let file = events[0]["file"].as_str().unwrap();
    assert_eq!(fs::read_to_string(to.join(file)).unwrap(), long());
    assert_eq!(
        (&events[1]["file"], &events[2]["file"]),
        (&json!(file), &Value::Null)
    );
    let files = of(&all, "attachment");
    let file = files[0]["file"].as_str().unwrap();
    assert_eq!(fs::read(to.join(file)).unwrap(), b"\0\x01\x02");
    assert_eq!(
        (&files[1]["file"], &files[0]["data"]["name"]),
        (&Value::Null, &json!("図.png"))
    );
    assert_eq!(all.last().unwrap()["data"]["lost"], json!(done.lost));
}

/// 書いている途中のものを、終わったと見なさない。落ちたら、同じ場所へやり直せる
#[test]
fn an_export_cut_off_by_a_kill_never_looks_finished() {
    for (point, there) in [
        ("export:noted", false),
        ("export:table", false),
        ("export:written", false),
    ] {
        let place = talk();
        save(&mut place.open().unwrap(), &long()).unwrap();
        drop(stopped(&place, "export", point));
        let to = side(&place.root);
        assert_eq!(to.exists(), there, "{point}");
        // 途中のものにも中身があるので、書き出した場所として残っている
        let mut writer = place.open().unwrap();
        assert_eq!(crate::export::places(&place.root).unwrap().len(), 1);
        let done = export(&mut writer, &to).unwrap();
        assert_eq!(done.results, 1);
        assert_eq!(lines(&to).last().unwrap()["type"], "end");
        assert_eq!(crate::export::places(&place.root).unwrap().len(), 1);
        assert!(!crate::sealed::unfinished(&to).exists(), "{point}");
    }
}

/// あるものに上書きせず、データの中にも書かない
#[test]
fn an_export_goes_only_to_a_new_folder_outside() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let mut code = |to: &Path| export(&mut writer, to).unwrap_err().code();
    assert_eq!(code(Path::new("out")), "invalid_input");
    assert_eq!(code(&place.root.sky().join("out")), "invalid_input");
    assert_eq!(
        code(&side(&place.root).join("no").join("out")),
        "invalid_input"
    );
    let to = side(&place.root);
    fs::create_dir(&to).unwrap();
    assert_eq!(code(&to), "invalid_input");
    fs::remove_dir(&to).unwrap();
    // 書きかけに見えても、ACZが書いたと分からなければ、消さない
    let part = crate::sealed::unfinished(&to);
    fs::create_dir(&part).unwrap();
    assert_eq!(code(&to), "invalid_input");
    assert!(part.exists() && !place.root.exports().exists());
}

/// 書き終えた後に同じ名前で作られたものと、ACZが書いた形でないものは、消さない
#[test]
fn a_folder_of_someone_else_is_never_removed() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let to = side(&place.root);
    export(&mut writer, &to).unwrap();
    fs::rename(&to, to.with_extension("moved")).unwrap();
    let part = crate::sealed::unfinished(&to);
    let mine = |make: &dyn Fn()| {
        fs::create_dir(&part).unwrap();
        fs::write(part.join("mine.txt"), "自分のファイル").unwrap();
        make();
    };
    mine(&|| ());
    assert_eq!(
        export(&mut writer, &to).unwrap_err().code(),
        "invalid_input"
    );
    assert!(part.join("mine.txt").exists());
    fs::remove_dir_all(&part).unwrap();
    drop(writer);

    // 途中で落ちた跡でも、中が別の書き出しのものなら、消さない
    drop(stopped(&place, "export", "export:table"));
    let mut writer = place.open().unwrap();
    let old = fs::read_to_string(to.with_extension("moved").join("acz.jsonl")).unwrap();
    let own = fs::read(part.join("acz.jsonl")).unwrap();
    for other in ["", &old, "x"] {
        fs::write(part.join("acz.jsonl"), other).unwrap();
        assert_eq!(
            export(&mut writer, &to).unwrap_err().code(),
            "invalid_input",
            "{other}"
        );
        assert!(part.exists());
    }
    fs::write(part.join("acz.jsonl"), own).unwrap();
    export(&mut writer, &to).unwrap();
}

/// 一つの時点の内容を書き、その間も会話を続けられる。掃除と消去は断る
#[test]
fn talks_go_on_while_it_is_written() {
    let place = talk();
    let mut writer = place.open().unwrap();
    save(&mut writer, "前").unwrap();
    let to = side(&place.root);
    let exporting = writer.start_export(&to).unwrap();
    save(&mut writer, "後").unwrap();
    let wish = wish("前から");
    let refused = writer.redact(wish).unwrap_err();
    assert_eq!(refused.code(), "busy");
    exporting.finish().unwrap();
    assert_eq!(of(&lines(&to), "event").len(), 1);
}

fn wish(secret: &str) -> Wish {
    Wish {
        op: Ids::new(SystemSource).next().unwrap(),
        secrets: Secrets::new([secret.to_owned()]).unwrap(),
        reason: None,
        by: Some("wmh:actor/1".into()),
        continues: None,
        accept_unreachable: false,
        shown: None,
        attachments: vec![],
    }
}

/// 書き出したものには、消去が届かない。消す前にも、消した後にも示す。場所の名前に入った文字列は消す
#[test]
fn an_erasure_tells_where_it_was_exported() {
    let place = talk();
    let mut writer = place.open().unwrap();
    save(&mut writer, "a key-1234 b").unwrap();
    take(&mut writer);
    let to = side(&place.root).with_file_name("of key-1234");
    let done = export(&mut writer, &to).unwrap();
    assert_eq!(done.notice, EXPORT_NOTICE);
    let secrets = Secrets::new(["key-1234".to_owned()]).unwrap();
    let look = writer.redactor().look(&secrets).unwrap();
    let done = writer.redact(wish("key-1234")).unwrap().done();
    assert!(!done.pending && done.left.is_empty(), "{done:?}");
    for exports in [&look.exports, &done.exports] {
        assert_eq!(exports.len(), 1);
        assert!(exports[0].place.ends_with("of ［消去］"), "{exports:?}");
    }
    let kept = fs::read_to_string(place.root.exports()).unwrap();
    assert!(!kept.contains("key-1234"));
    let out = fs::read_to_string(to.join("acz.jsonl")).unwrap();
    assert!(out.contains("key-1234"), "外にあるものは、変えない");
}
