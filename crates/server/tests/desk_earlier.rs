//! 秘密を消した後に、それより前の控えに戻せること（11章「秘密を消す」「ACZを戻すとき」）。本物の `acz` とサーバーで動かす。
//! 文字列は架空。

mod common;

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;
use common::outside::*;
use common::wmh::USER;

const KEY: &str = "hidden-word-77";
const PERSON: [(&str, &str); 1] = [("ACZ_FOR", "human")];

fn ask(house: &House, args: &[&str], input: &str) -> Value {
    // 渡された読む相手は、引数では替えられない
    let env = if args[0] == "changes" {
        &[][..]
    } else {
        &PERSON
    };
    let (_, out, err) = house.acz_with(&[args, &["--json"]].concat(), env, input);
    let told: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}{err}"));
    assert_eq!(told["ok"], true, "{args:?} {told}");
    told["data"].clone()
}

fn backup(house: &House) -> String {
    let made = ask(house, &["backup", "create", "--as", USER], "");
    made["backup"]["id"].as_str().unwrap().into()
}

/// 控えを取った後に、同じ会話のTurnと、新しい会話に書いた文字列を、画面、端末、3製品の端末のそれぞれで消す。どの控えにも、
/// 二度続けて戻せ、文字列は戻らず、消したことは、会話ごとに一度だけ知らせる
#[test]
fn acz_46_a_backup_before_the_erased_turn_can_be_restored() {
    let none = json!({ "found": [], "erased": false, "pending": false, "backups_erased": 0, "outside": [] });
    let back = |position: Value| {
        data(
            json!({ "backup": {}, "position": position, "numbers": "carried",
            "reapplied": { "visibility": 0, "redacted": 0 }, "previous_place": null, "complete": true }),
        )
    };
    let product = json!({ "redact --dry-run": data(none.clone()), "redact": data(none),
        "backup restore --dry-run": back(Value::Null), "backup restore": back(json!("後:1")) });
    for how in ["端末", "画面", "3製品"] {
        let kind = Kind::Claude;
        let script = ["一", "二"].iter().fold(Script::new(), |script, said| {
            kind.begin(script).with(text(said)).then("complete")
        });
        let house = house_with(&script, &product, &product);
        let live = house.start();
        // Turnがまだない控え、途中まである控え
        let mut kept = vec![backup(&house)];
        house.say("一番");
        house.until(STATES, "completed");
        kept.push(backup(&house));
        house.say(&format!("二番の {KEY} です"));
        house.until(STATES, "completed completed");
        let first = house.one("SELECT id FROM threads");
        // 控えには、会話ごとない
        let new = json!({ "operation": new_operation(), "workspace": house.one("SELECT id FROM workspaces"),
            "provider": kind.name(), "title": format!("新しい {KEY}") });
        let made = house.change("POST", "/api/v1/threads", &new);
        assert_eq!(made.status, 200, "{made:?}");
        let second = house.one("SELECT max(id) FROM threads");

        let base = ["redact", "--match", "-", "--as", USER, "--reason", "架空"];
        match how {
            "端末" => _ = ask(&house, &base, KEY),
            "3製品" => _ = ask(&house, &[&base[..], &["--everywhere"]].concat(), KEY),
            _ => {
                let seen = house.change("POST", "/api/v1/erasures/look", &json!({ "word": KEY }));
                let body = json!({ "operation": new_operation(), "word": KEY, "seen": seen.body["seen"], "reason": "架空" });
                assert_eq!(house.change("POST", "/api/v1/erasures", &body).status, 200);
                house.until(
                    "SELECT count(*) FROM erasures_elsewhere WHERE state = 'done'",
                    "3",
                );
            }
        }
        live.kill();
        assert_eq!(
            house.one("SELECT count(*) FROM changes WHERE type = 'redacted'"),
            "2"
        );
        for id in &kept {
            for only in ["acz", "acz", "wmh,kbp,acz"] {
                let told = ask(
                    &house,
                    &["backup", "restore", id, "--as", USER, "--only", only],
                    "",
                );
                assert!(told["position"].is_string(), "{how} {told}");
                // 消したTurnも、新しい会話も、控えにまだないので、会話の全部とする
                let after = house.one("SELECT group_concat(thread_id || ':' || ifnull(first_turn, '-')) FROM (SELECT * FROM changes WHERE type = 'redacted' ORDER BY thread_id)");
                assert_eq!(after, format!("{first}:-,{second}:-"), "{how}");
                let left = "SELECT count(*) FROM turn_inputs WHERE body LIKE '%hidden-word%'";
                assert_eq!(house.one(left), "0");
                // 索引として読む製品には、戻した所からの変化として、一度だけ出る
                let start = format!("{}:0", house.one("SELECT generation FROM meta"));
                let told = ask(
                    &house,
                    &[
                        "changes",
                        "--after",
                        &start,
                        "--type",
                        "redacted,visibility",
                        "--for",
                        "index",
                    ],
                    "",
                );
                let items = told["items"].as_array().unwrap();
                let refs: Vec<_> = items.iter().map(|one| &one["ref"]).collect();
                let want = [&first, &second].map(|id| json!(format!("acz:thread/{id}")));
                assert_eq!(refs, want.iter().collect::<Vec<_>>(), "{told}");
                assert!(
                    items.iter().all(|one| one["first_turn"].is_null()),
                    "{told}"
                );
            }
        }
    }
}
