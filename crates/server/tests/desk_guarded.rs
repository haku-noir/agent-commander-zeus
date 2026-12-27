//! 送らない場所（`path_rules`）を道具で読んだ会話は、送れないプロバイダへ、そのまま替えられない（9章、ACZ-22）。
//! 本物のサーバーと、偽のCLIで動かす。

mod common;

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;

const KEPT: &str = "SELECT count(*) FROM given_items WHERE section = 'place'";
const HOLDS: &str = "SELECT group_concat(reason) FROM thread_holds";

/// 作業フォルダの中の `closed` に、`provider` へ送らない規則を置く
fn close(house: &House, folder: &str, provider: &str) {
    let path = acz_os_platform::real_place(&house.at("work")).unwrap();
    let path = path.join(folder);
    let path = path.to_string_lossy();
    let path = path.trim_end_matches(['/', '\\']);
    let key = acz_os_platform::workspace_path_key(path);
    house.sql(&format!(
        r#"INSERT INTO path_rules VALUES ('{key}', '{path}', '{{"all":"allow","except":{{"{provider}":"deny"}}}}', 'x')
               ON CONFLICT DO UPDATE SET ai = excluded.ai"#
    ));
}

/// 2番目の応答で `reads` を行い、替えた先で返答する会話
fn house(kind: Kind, reads: &[Value], after: Option<&str>) -> House {
    let mut script = Script::new().with(launch(1));
    script = kind.begin(script).with(text("一番の返答")).then("complete");
    script = reads
        .iter()
        .fold(kind.begin(script), |script, one| script.with(one.clone()));
    script = script.with(text("秘密を引いた返答")).then("complete");
    if let Some(words) = after {
        script = Kind::Codex.begin(script.with(launch(2)));
        script = script.with(text(words)).then("complete");
    }
    let house = House::new(kind, &script);
    std::fs::create_dir_all(house.at("work/closed")).unwrap();
    std::fs::write(house.at("work/closed/a.txt"), "秘密").unwrap();
    // 登録した場所の書き方を、作業場所とそろえる
    let work = acz_os_platform::real_place(&house.at("work")).unwrap();
    let work = work.to_string_lossy();
    house.sql(&format!(
        "UPDATE workspaces SET path = '{work}', path_key = '{}'",
        acz_os_platform::workspace_path_key(&work)
    ));
    house
}

fn talked(house: &House) -> Live {
    let live = house.start();
    for (n, words) in ["一番の依頼", "二番の依頼"].into_iter().enumerate() {
        house.say(words);
        house.until(STATES, &vec!["completed"; n + 1].join(" "));
    }
    // 変わったファイルは、応答の後に記録される。確かめに入るので、終わるのを待つ
    house.until("SELECT count(*) > 0 FROM turn_files WHERE turn = 2", "1");
    live
}

fn check(house: &House) -> Value {
    house.get(&format!("{}?provider=codex", house.thread("switch")))
}

fn switch(house: &House, seen: &Value, answer: &str) -> Told {
    let body = json!({ "operation": new_operation(), "provider": "codex", "check": seen["check"], "answer": answer });
    house.change("POST", &house.thread("switch"), &body)
}

/// 道具で読む、どの形でも、そのままは替えられず、わけに場所の名前が出る。抜けば、中身は渡らない
#[test]
fn acz_22_a_talk_that_read_a_closed_place_is_not_handed_over() {
    let table = [
        json!({ "do": "tool", "path": "closed/a.txt", "output": "秘密" }),
        json!({ "do": "tool", "command": "cat closed/a.txt", "output": "秘密" }),
        json!({ "do": "tool", "command": "cd closed && cat a.txt", "output": "秘密" }),
        json!({ "do": "tool", "command": "rg word", "output": "秘密" }),
    ];
    std::thread::scope(|scope| {
        for read in &table {
            scope.spawn(move || {
                let house = house(Kind::Claude, std::slice::from_ref(read), Some("三番の返答"));
                close(&house, "closed", "codex");
                let _live = talked(&house);
                let seen = check(&house);
                assert_eq!(
                    (&seen["blocked"], &seen["until"]),
                    (&json!([2]), &json!(1)),
                    "{read} {seen}"
                );
                let title = seen["sources"][0]["title"].as_str().unwrap();
                assert!(
                    title.starts_with("送らない場所：") && title.ends_with("closed"),
                    "{seen}"
                );
                // 渡したものではなく、エージェントが読んだもの
                assert_eq!(seen["sources"][0]["opened"], json!(true), "{seen}");
                assert_eq!(switch(&house, &seen, "go").status, 409);
                let told = switch(&house, &seen, "cut");
                assert_eq!(told.status, 200, "{told:?}");
                let before = house.records.of("stdin").len();
                house.say("三番の依頼");
                house.until(STATES, "completed completed completed");
                let got = house.records.of("stdin").split_off(before);
                let got: String = got.iter().map(Value::to_string).collect();
                assert!(
                    got.contains("一番の返答") && !got.contains("秘密を引いた"),
                    "{got}"
                );
                assert!(!got.contains("送らない場所"), "エージェントには言わない");
            });
        }
    });
}

/// agyは、作業フォルダの中を、尋ねずに読む。読んだ後でも、値は付く
#[test]
fn acz_22_what_agy_reads_without_asking_counts_too() {
    let read = json!({ "do": "tool", "command": "cat closed/a.txt", "output": "秘密" });
    let house = house(Kind::Agy, &[read], None);
    close(&house, "closed", "codex");
    let _live = talked(&house);
    assert_eq!(house.one(KEPT), "1");
    assert_eq!(check(&house)["blocked"], json!([2]));
}

/// 読んだ後に規則が厳しくなれば、替える前と、次の応答の前に見つかる。読んでいない場所の規則では、止まらない
#[test]
fn acz_22_a_rule_made_stricter_later_is_found_before_sending() {
    let read = json!({ "do": "tool", "command": "cat closed/a.txt", "output": "秘密" });
    let house = house(Kind::Claude, &[read], None);
    close(&house, "closed", "agy");
    let _live = talked(&house);
    close(&house, "elsewhere", "codex");
    assert_eq!(check(&house)["blocked"], json!([]));
    close(&house, "closed", "codex");
    assert_eq!(check(&house)["blocked"], json!([2]));

    close(&house, "closed", "claude");
    house.say("三番の依頼");
    house.until(HOLDS, "confirm_send");
    let sent = json!(house.records.of("stdin")).to_string();
    assert!(!sent.contains("三番の依頼"), "{sent}");
}

/// 作業フォルダが場所の中にあれば、道具を使わなくても値が付く。今のプロバイダに送れなければ、何も送らずに止まる
#[test]
fn acz_22_a_talk_working_inside_a_closed_place_is_closed_too() {
    let house = house(Kind::Claude, &[], None);
    close(&house, "", "codex");
    let live = talked(&house);
    assert_eq!(check(&house)["blocked"], json!([1, 2]));
    assert_eq!(house.one(KEPT), "2");
    drop(live);

    let house = self::house(Kind::Claude, &[], None);
    close(&house, "", "claude");
    let _live = house.start();
    house.say("一番の依頼");
    house.until(HOLDS, "confirm_send");
    assert_eq!(house.records.of("stdin").len(), 0);
    let why = "SELECT body ->> 'why' FROM notifications WHERE kind = 'confirm_send'";
    assert!(
        house.one(why).contains("作業フォルダ"),
        "{}",
        house.one(why)
    );
}
