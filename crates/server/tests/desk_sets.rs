//! 組に入っているWMHとKBPの控えを、端末から確かめる・戻す（11章「控え、復元、書き出し」）。本物の `acz` と、偽の `wmh`、`kbp`
//! で動かす。

mod common;

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;
use common::outside::*;
use common::wmh::USER;

const PERSON: [(&str, &str); 1] = [("ACZ_FOR", "human")];
/// 組の分より前にある、相手の控え
const OLD: &str = "01QAP8QZ0021Y437ZX1PCGV5ZZ";
const OLDER: &str = "01QAP8QZ0021Y437ZX1PCGV5ZY";

/// 組を一つ取ってある家と、その番号
fn with_set(wmh: &Value, kbp: &Value) -> (House, String) {
    let house = house_with(&Script::new(), wmh, kbp);
    // 設定ファイルは、始めたときにできる
    house.start().kill();
    let args = ["backup", "create", "--as", USER, "--json"];
    let (_, out, err) = house.acz(&args, &PERSON);
    let made: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}{err}"));
    let id = made["data"]["backup"]["id"].as_str().unwrap().to_owned();
    (house, id)
}

/// 返事の全体
fn ask(house: &House, args: &[&str]) -> Value {
    let (_, out, err) = house.acz(&[args, &["--json"]].concat(), &PERSON);
    serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}{err}"))
}

fn restore(house: &House, id: &str, more: &[&str]) -> Value {
    let base = ["backup", "restore", id, "--as", USER];
    ask(house, &[&base[..], more].concat())
}

/// 約束の形の、試しか、戻した結果
fn back(position: Value) -> Value {
    let previous = position.as_str().map(|_| "backups/架空");
    data(
        json!({ "backup": {}, "position": position, "numbers": "carried",
        "reapplied": { "visibility": 3, "redacted": 1 }, "previous_place": previous, "complete": true }),
    )
}

fn fine() -> Value {
    json!({ "backup restore --dry-run": back(Value::Null), "backup restore": back(json!("後:1")) })
}

/// 書いたものだけを替えた台本
fn but(change: Value) -> Value {
    let mut all = fine();
    let changes = change.as_object().unwrap().clone();
    all.as_object_mut().unwrap().extend(changes);
    all
}

/// 相手が、試しでなく、戻すように頼まれた回数
fn done(house: &House, name: &str) -> usize {
    asked(house, name, false).len()
}

fn asked(house: &House, name: &str, dry: bool) -> Vec<(Vec<String>, Value)> {
    let all = sent(house, name, "backup restore").into_iter();
    let is_dry = |argv: &[String]| argv.iter().any(|word| word == "--dry-run");
    all.filter(|(argv, _)| is_dry(argv) == dry).collect()
}

fn generation(house: &House) -> String {
    house.one("SELECT generation FROM meta")
}

#[track_caller]
fn refused(told: &Value, code: &str) -> String {
    assert_eq!(told["error"]["code"], json!(code), "{told}");
    told["error"]["message"].as_str().unwrap().into()
}

/// どれを戻すかを書かなければ、何も戻さずに断り、選び方を示す。書き方が違うときも同じ。`acz` だけなら、相手を呼ばない
#[test]
fn a_set_is_not_restored_until_the_products_are_chosen() {
    let (house, id) = with_set(&fine(), &fine());
    let before = generation(&house);
    let every = "--only wmh,kbp,acz";
    for more in [
        &[][..],
        &["--dry-run"],
        &["--only", ""],
        &["--only", "wmh,wmh"],
        &["--only", "wmh,架空"],
    ] {
        let told = restore(&house, &id, more);
        refused(&told, "invalid_input");
        let missing = &told["error"]["missing"][0];
        assert_eq!(missing["field"], "only");
        assert!(
            missing["message"].as_str().unwrap().contains(every),
            "{told}"
        );
        let next = json!([
            format!("backup restore {every}"),
            "backup restore --only acz"
        ]);
        assert_eq!(told["error"]["next"], next);
    }
    assert!(
        sent(&house, "wmh", "backup restore").is_empty()
            && sent(&house, "kbp", "backup restore").is_empty()
    );
    assert_eq!(generation(&house), before);

    // ほかの場所へ写した控えからは、ACZだけ
    let place = house
        .root
        .sky()
        .join("backup")
        .join(format!("{id}.sqlite3.gz"));
    let place = place.to_string_lossy();
    let base = ["backup", "restore", "--as", USER, "--place", &place];
    refused(&ask(&house, &base), "invalid_input");
    let told = ask(&house, &[&base[..], &["--only", "kbp"]].concat());
    refused(&told, "unsupported");

    let told = restore(&house, &id, &["--only", "acz"]);
    assert_eq!(told["ok"], true, "{told}");
    assert_eq!(told["data"].get("products"), None);
    assert!(told["data"]["position"].is_string());
    assert_ne!(generation(&house), before);
    assert_eq!((done(&house, "wmh"), done(&house, "kbp")), (0, 0));
}

/// 取ったときにつないでいなかった製品は、選べない。組にACZの控えしかなければ、今までどおり
#[test]
fn a_product_that_was_not_linked_is_not_in_the_set() {
    let house = house_with(&Script::new(), &fine(), &fine());
    house.start().kill();
    house.sql(r#"UPDATE settings SET value = '["kbp"]' WHERE key = 'linked_products'"#);
    let take = ["backup", "create", "--as", USER];
    let made = ask(&house, &take);
    let id = made["data"]["backup"]["id"].as_str().unwrap();
    let told = restore(&house, id, &["--only", "wmh,acz"]);
    assert!(refused(&told, "invalid_input").contains("WMHはつないでいなかった"));
    let every = &told["error"]["missing"][0]["message"];
    assert!(every.as_str().unwrap().contains("`--only kbp,acz`"));

    house.sql("UPDATE settings SET value = '[]' WHERE key = 'linked_products'");
    let made = ask(&house, &take);
    assert_eq!(made["data"]["backup"].get("products"), None);
    let id = made["data"]["backup"]["id"].as_str().unwrap();
    assert_eq!(restore(&house, id, &[])["ok"], true);
}

/// 3製品とも試してから、WMH、KBP、ACZの順に、同じ操作IDで戻す。送り直しても、同じ結果
#[test]
fn acz_43_three_products_are_tried_and_restored_in_order() {
    let (house, id) = with_set(&fine(), &fine());
    let before = generation(&house);
    let tried = restore(&house, &id, &["--dry-run", "--only", "acz,kbp,wmh"]);
    assert_eq!(tried["ok"], true, "{tried}");
    let parts = |told: &Value| told["data"]["products"].clone();
    let names = |told: &Value| {
        let all = parts(told).as_array().unwrap().clone();
        all.iter()
            .map(|one| format!("{}:{}", one["product"], one["state"]).replace('"', ""))
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&tried), ["wmh:tried", "kbp:tried"]);
    let first = &parts(&tried)[0];
    assert_eq!(
        first["reapplied"],
        json!({ "visibility": 3, "redacted": 1 })
    );
    assert_eq!(
        (&first["position"], &first["in_set"], &first["accept_loss"]),
        (&Value::Null, &json!(true), &json!(false))
    );
    assert_eq!(tried["data"]["database"], "readable");
    assert_eq!(
        (generation(&house), done(&house, "wmh"), done(&house, "kbp")),
        (before.clone(), 0, 0)
    );

    let args = ["backup", "restore", &id, "--as", USER, "--dry-run"];
    let (_, words, _) = house.acz(&[&args[..], &["--only", "wmh,acz"]].concat(), &PERSON);
    assert!(
        words.contains("WMH: 控え") && words.contains("送れる先3件") && !words.contains("KBP:"),
        "{words}"
    );

    let op = new_operation();
    let more = ["--only", "wmh,kbp,acz", "--op", &op];
    let told = restore(&house, &id, &more);
    assert_eq!(told["ok"], true, "{told}");
    assert_eq!(names(&told), ["wmh:restored", "kbp:restored"]);
    assert_eq!(parts(&told)[1]["position"], "後:1");
    assert!(told["data"]["position"].is_string());
    assert_ne!(generation(&house), before);
    let after = generation(&house);
    assert_eq!(restore(&house, &id, &more)["data"], told["data"]);
    assert_eq!(generation(&house), after, "ACZは、二度戻さない");
    let listed = ask(&house, &["backup", "list"]);
    let sets = listed["data"]["backups"].as_array().unwrap().clone();
    let set = sets.iter().find(|one| one["id"] == json!(id)).unwrap();
    for (at, name) in ["wmh", "kbp"].into_iter().enumerate() {
        for (argv, input) in asked(&house, name, false) {
            let has = |key: &str, value: &str| {
                let at = argv.iter().position(|word| word == key).unwrap();
                argv[at + 1] == value
            };
            assert!(
                has("--op", &op) && has("--as", USER) && has("--for", "human"),
                "{argv:?}"
            );
            assert_eq!(input, json!({ "backup": set["products"][at]["id"] }));
        }
        assert_eq!(done(&house, name), 2);
    }
}

/// 試しで一つでも駄目なら、どれも戻さない
#[test]
fn acz_43_one_refusal_keeps_every_product_as_it_was() {
    for (kbp, code) in [
        (
            but(json!({ "backup restore --dry-run": refuse("needs_person") })),
            "needs_person",
        ),
        (
            but(
                json!({ "version": { "data": { "product": "9.0.0", "contract": "9.0", "schema": 1 } } }),
            ),
            "unsupported",
        ),
        (
            but(json!({ "backup restore --dry-run": { "raw": "読めない" } })),
            "unavailable",
        ),
        // 組の分も、代わりもない
        (
            but(json!({ "backup restore --dry-run": refuse("not_found"),
                "backup list": data(json!({ "backups": [] })) })),
            "not_found",
        ),
    ] {
        let (house, id) = with_set(&fine(), &fine());
        set(&house, &fine(), &kbp);
        let before = generation(&house);
        let told = restore(&house, &id, &["--only", "wmh,kbp,acz", "--accept-loss"]);
        let say = refused(&told, code);
        assert!(
            say.contains("KBP") && say.contains("何も戻していない"),
            "{say}"
        );
        assert_eq!(told["error"]["next"], json!(["backup restore --only acz"]));
        assert_eq!(
            (generation(&house), done(&house, "wmh"), done(&house, "kbp")),
            (before, 0, 0),
            "{code}"
        );
    }
}

/// 承知が要るのは、すべては分からないとき、組の分がないとき、担当がいなくなるとき。承知は、足りない製品だけに渡す
#[test]
fn acz_44_what_may_be_lost_is_accepted_product_by_product() {
    // WMHは断って示し、KBPは断らずに数だけを返す
    let mut unknown = back(Value::Null);
    unknown["data"]["complete"] = Value::Null;
    unknown["data"]["unknown_texts"] = json!(1);
    let mut loose = back(Value::Null);
    loose["data"]["complete"] = json!(false);
    let blocked = but(json!({ "backup restore --dry-run": [refuse("blocked"), loose] }));
    let lacking = but(json!({ "backup restore --dry-run": unknown }));
    let list = |at: &str| {
        data(json!({ "backups": [
            { "id": OLDER, "at": "2020-01-01T00:00:00.000Z" }, { "id": OLD, "at": at },
            { "id": OLDER, "at": "2090-01-01T00:00:00.000Z" }] }))
    };
    let gone = json!({ "backup restore --dry-run": [refuse("not_found"), back(Value::Null)],
        "backup list": list("2020-01-02T00:00:00.000Z") });
    let doubt = |say: &str, product: &str| format!("{product}：{say}");
    let (unsure, before) = (
        "控えの後に厳しくしたものと消したものが、すべては分からない",
        "組の分がなく、それより前の控えを使う",
    );
    for (wmh, kbp, says, accepted) in [
        (&blocked, &fine(), vec![doubt(unsure, "WMH")], [true, false]),
        (&fine(), &lacking, vec![doubt(unsure, "KBP")], [false, true]),
        (
            &fine(),
            &but(gone.clone()),
            vec![doubt(before, "KBP")],
            [false, false],
        ),
        (
            &but(gone.clone()),
            &fine(),
            vec![doubt(before, "WMH"), "つなぎ直しが要る".into()],
            [false, false],
        ),
    ] {
        // 台本の並びは、呼ばれた回数で進むので、一つずつ、新しい家で
        let (house, id) = with_set(&fine(), &fine());
        let again = |more: &[&str]| {
            std::fs::remove_dir_all(house.at("conf/fake-wmh.calls")).unwrap();
            std::fs::remove_dir_all(house.at("conf/fake-kbp.calls")).unwrap();
            restore(&house, &id, &[&["--only", "wmh,kbp,acz"], more].concat())
        };
        set(&house, wmh, kbp);
        // 代わりの控えより後に登録した担当
        house.sql(
            r#"UPDATE settings SET value = '"wmh:actor/01QAP386009DMAPE27ZVD7TV32"' WHERE key = 'automation_actor'"#,
        );
        let was = generation(&house);
        let told = again(&[]);
        let say = refused(&told, "blocked");
        // 次の指定に、選んだ製品がないと、また断られる
        let next = json!(["backup restore --only wmh,kbp,acz --accept-loss"]);
        assert_eq!(told["error"]["next"], next);
        assert!(says.iter().all(|one| say.contains(one)), "{say}");
        assert_eq!(
            (generation(&house), done(&house, "wmh"), done(&house, "kbp")),
            (was, 0, 0)
        );
        let tried = again(&["--dry-run"]);
        let needs = |at: usize| tried["data"]["products"][at]["accept_loss"] == true;
        let named = |name: &str| says[0].starts_with(name);
        assert_eq!(
            [needs(0), needs(1)],
            [named("WMH"), named("KBP")],
            "{tried}"
        );

        let told = again(&["--accept-loss"]);
        assert_eq!(told["ok"], true, "{told}");
        for (name, accepted) in ["wmh", "kbp"].into_iter().zip(accepted) {
            let input = asked(&house, name, false).pop().unwrap().1;
            assert_eq!(
                input.get("accept_loss").is_some(),
                accepted,
                "{name} {input}"
            );
        }
        if says[0].contains(before) {
            let at = usize::from(says[0].starts_with("KBP"));
            let part = &told["data"]["products"][at];
            assert_eq!(
                (
                    &part["backup"]["id"],
                    &part["in_set"],
                    part["relink"] == true
                ),
                (&json!(OLD), &json!(false), at == 0)
            );
            assert!(part["minutes_apart"].as_i64().unwrap() < -1_000_000);
        }
    }
}

/// 途中で断られたら止まり、済んだ製品と、まだの製品を示す。同じ操作IDで続けると、残りを戻して終わる
#[test]
fn acz_43_a_restore_goes_on_from_where_it_stopped() {
    let (house, id) = with_set(&fine(), &fine());
    let before = generation(&house);
    let op = new_operation();
    let more = ["--only", "wmh,kbp,acz", "--op", &op, "--accept-loss"];
    set(
        &house,
        &fine(),
        &but(json!({ "backup restore": refuse("busy") })),
    );
    let told = restore(&house, &id, &more);
    let say = refused(&told, "busy");
    assert!(say.contains("WMHは戻し終えた。KBPとACZは、まだ"), "{say}");
    let next = format!("backup restore --only wmh,kbp,acz --accept-loss --op {op}");
    assert_eq!(told["error"]["next"], json!([next]));
    assert_eq!(generation(&house), before, "ACZは、まだ");

    // 前に承知して済ませた製品は、承知の有無が違うと断る。続きは、その結果を受け取って進む。答えは、試しも合わせて、呼ばれた
    // 順。前の回に2度、今の回の試しに1度呼んである
    let done_before = json!({ "backup restore --dry-run": back(json!("後:1")),
        "backup restore": [{}, {}, {}, refuse("op_mismatch"), back(json!("後:1"))] });
    set(&house, &done_before, &fine());
    let told = restore(&house, &id, &more);
    assert_eq!(told["ok"], true, "{told}");
    assert_ne!(generation(&house), before);
    let accepts: Vec<bool> = asked(&house, "wmh", false)
        .iter()
        .map(|(_, input)| input.get("accept_loss").is_some())
        .collect();
    assert_eq!(accepts, [false, false, true]);
}

/// 途中で落とす `acz`。試験が落ちても、必ず終わらせる
struct Cut(Child);

impl Cut {
    fn end(&mut self) {
        let _ = self.0.kill();
        self.0.wait().unwrap();
    }
}

impl Drop for Cut {
    fn drop(&mut self) {
        self.end();
    }
}

/// 続きの回で断られたとき、「何も戻していない」とは言わない。前の回で戻し終えた製品を示し、承知を求めず、続け方だけを勧める。
/// ACZだけを戻すと、3製品の時点がずれたまま終わる
#[test]
fn acz_43_a_later_refusal_tells_what_was_restored_before() {
    let (house, id) = with_set(&fine(), &fine());
    let op = new_operation();
    let every = ["--only", "wmh,kbp,acz", "--op", &op];
    let busy = but(json!({ "backup restore --dry-run": refuse("busy") }));
    let forget = || {
        for name in ["wmh", "kbp"] {
            std::fs::remove_dir_all(house.at(&format!("conf/fake-{name}.calls"))).unwrap();
        }
    };
    // 初めの回。WMHの試しが通れば、まだと分かる。通らなければ、続きかもしれない
    set(&house, &fine(), &busy);
    let told = restore(&house, &id, &every);
    let say = refused(&told, "busy");
    assert!(say.contains("。何も戻していない。ACZだけなら"), "{say}");
    assert_eq!(told["error"]["next"], json!(["backup restore --only acz"]));
    let go_on = format!("backup restore --only wmh,kbp,acz --op {op}");
    set(&house, &busy, &fine());
    let told = restore(&house, &id, &every);
    let say = refused(&told, "busy");
    assert!(
        say.contains("この回では、まだ何も")
            && say.contains("WMHとKBPは、前の回で戻し終えていても、ここでは分からない"),
        "{say}"
    );
    let next = json!([go_on, "backup restore --only acz"]);
    assert_eq!(told["error"]["next"], next);

    // 前の回に、承知してWMHを戻し終えてある。WMHは、承知の有無が違うと断り、合えば最初の結果を返す
    let mut before = back(json!("後:1"));
    before["data"]["complete"] = json!(false);
    let done = but(json!({ "backup restore --dry-run": [refuse("op_mismatch"), before] }));
    set(&house, &done, &busy);
    forget();
    let told = restore(&house, &id, &every);
    let say = refused(&told, "busy");
    for part in [
        "この回では、まだ何も戻していない",
        "WMHは、前の回で戻し終えている",
        "KBPは、前の回で",
    ] {
        assert!(say.contains(part), "{say}");
    }
    assert!(!say.contains("--only acz"), "{say}");
    assert_eq!(told["error"]["next"], json!([go_on]));

    // 承知を求めるのは、まだの製品にだけ
    let mut unknown = back(Value::Null);
    unknown["data"]["unknown_count"] = json!(1);
    set(
        &house,
        &done,
        &but(json!({ "backup restore --dry-run": unknown })),
    );
    forget();
    let told = restore(&house, &id, &every);
    let say = refused(&told, "blocked");
    assert!(
        say.starts_with("KBP：")
            && say.contains("WMHは、前の回で戻し終えている。KBPは、まだ戻していない"),
        "{say}"
    );
    let next = format!("backup restore --only wmh,kbp,acz --accept-loss --op {op}");
    assert_eq!(told["error"]["next"], json!([next]));
    forget();
    let tried = restore(&house, &id, &[&every[..], &["--dry-run"]].concat());
    let parts = &tried["data"]["products"];
    assert_eq!(
        (
            &parts[0]["state"],
            &parts[0]["position"],
            &parts[0]["accept_loss"]
        ),
        (&json!("restored"), &json!("後:1"), &json!(false)),
        "{tried}"
    );
    assert_eq!(
        (&parts[1]["state"], &parts[1]["accept_loss"]),
        (&json!("tried"), &json!(true))
    );
    // 選び方を書き忘れても、同じ
    let told = restore(&house, &id, &["--op", &op]);
    assert!(refused(&told, "invalid_input").ends_with("この回では、何も戻していない"));

    // すべて戻し終えた後の送り直しで断られたら、そう言う
    set(&house, &fine(), &fine());
    assert_eq!(restore(&house, &id, &every)["ok"], true);
    set(&house, &fine(), &busy);
    let say = refused(&restore(&house, &id, &every), "busy");
    assert!(
        say.contains("選んだ製品は、前の回で、すべて戻し終えている"),
        "{say}"
    );
}

/// 戻している途中で端末が落ちても、同じ操作IDで続きから戻せる。戻している間は、鍵を放さない
#[test]
fn acz_43_the_lock_is_kept_and_a_cut_restore_is_finished() {
    let (house, id) = with_set(&fine(), &fine());
    let before = generation(&house);
    set(
        &house,
        &fine(),
        &but(json!({ "backup restore": { "hang": true } })),
    );
    let op = new_operation();
    let more = ["--only", "wmh,kbp,acz", "--op", &op];
    let base = ["backup", "restore", &id, "--as", USER, "--json"];
    let cut = Command::new(acz())
        .args([&base[..], &more].concat())
        .env("ACZ_CONFIG", house.at("conf"))
        .env("ACZ_DATA", house.root.path())
        .env("ACZ_FOR", "human")
        .env_remove("ACZ_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut cut = Cut(cut);
    let end = Instant::now() + LIMIT;
    while done(&house, "kbp") == 0 {
        assert!(Instant::now() < end, "KBPまで進まない");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(done(&house, "wmh"), 1);
    let busy = ask(&house, &["backup", "create", "--as", USER]);
    refused(&busy, "busy");
    cut.end();
    assert_eq!(generation(&house), before);

    set(&house, &fine(), &fine());
    let told = restore(&house, &id, &more);
    assert_eq!(told["ok"], true, "{told}");
    assert_ne!(generation(&house), before);
    assert_eq!((done(&house, "wmh"), done(&house, "kbp")), (2, 2));
}

/// ACZだけを選んでも、すべては分からないときの、次の指定には、選んだ製品が入る
#[test]
fn the_next_step_keeps_what_was_chosen() {
    let (house, id) = with_set(&fine(), &fine());
    std::fs::remove_file(house.root.sky().join("backup/marks.jsonl")).unwrap();
    house.sql("UPDATE meta SET generation = '01QAP8QZ0021Y437ZX1PCGV5ZZ'");
    let told = restore(&house, &id, &["--only", "acz"]);
    refused(&told, "blocked");
    let next = json!(["backup restore --only acz --accept-loss"]);
    assert_eq!(told["error"]["next"], next);
    let told = restore(&house, &id, &["--only", "acz", "--accept-loss"]);
    assert_eq!(told["ok"], true, "{told}");
}

/// 組の分を取れていない製品も選べる。断る文に、選ぶとどの控えで戻すかを書く。代わりもなければ、選び方に並べない
#[test]
fn a_product_without_its_part_is_offered_with_the_former_backup() {
    let list = |all: Value| {
        let mut fine = fine();
        fine["backup list"] = data(json!({ "backups": all }));
        fine
    };
    let old = json!([{ "id": OLD, "at": "2020-01-02T00:00:00.000Z" }]);
    let (house, id) = with_set(&fine(), &json!({ "backup create": refuse("busy") }));
    for (kbp, says, every) in [
        (
            list(old),
            "KBPの分は取れていない。選ぶと、その前の控え（2020-01-02T00:00:00.000Z。ACZの控えの",
            "wmh,kbp,acz",
        ),
        (
            json!({ "backup list": refuse("busy") }),
            "前の控えがあるかは、今は確かめられない",
            "wmh,kbp,acz",
        ),
        (list(json!([])), "代わりに使える前の控えもない", "wmh,acz"),
    ] {
        set(&house, &fine(), &kbp);
        let told = restore(&house, &id, &[]);
        let say = refused(&told, "invalid_input");
        assert!(
            say.contains(says) && say.ends_with("何も戻していない"),
            "{say}"
        );
        let next = json!([
            format!("backup restore --only {every}"),
            "backup restore --only acz"
        ]);
        assert_eq!(told["error"]["next"], next);
    }
    let old = json!([{ "id": OLD, "at": "2020-01-02T00:00:00.000Z" }]);
    set(&house, &fine(), &list(old));
    let told = restore(&house, &id, &["--only", "wmh,kbp,acz", "--accept-loss"]);
    let part = &told["data"]["products"][1];
    assert_eq!(
        (&part["backup"]["id"], &part["in_set"]),
        (&json!(OLD), &json!(false)),
        "{told}"
    );

    // 版が合わない製品の印は、知らせの記号と同じ名前。製品の版（`version`）と取り違えない
    let other =
        json!({ "version": { "data": { "product": "9.0.0", "contract": "9.0", "schema": 1 } } });
    set(&house, &fine(), &other);
    let made = ask(&house, &["backup", "create", "--as", USER]);
    let kbp = &made["data"]["backup"]["products"][1];
    assert_eq!(
        (&kbp["missing"], &kbp["version"]),
        (&json!("product_mismatch"), &Value::Null),
        "{made}"
    );
}

/// WMHとKBPだけを戻すこともできる。ACZは変えない
#[test]
fn acz_can_be_left_as_it_is() {
    let (house, id) = with_set(&fine(), &fine());
    let before = generation(&house);
    let told = restore(&house, &id, &["--only", "kbp"]);
    assert_eq!(told["ok"], true, "{told}");
    // 約束で必ず要る項目は空で返し、省ける項目は付けない
    for key in [
        "position",
        "numbers",
        "complete",
        "reapplied",
        "previous_place",
        "lost_threads",
        "unsure",
    ] {
        assert_eq!(told["data"].get(key), Some(&Value::Null), "{key}");
    }
    assert_eq!(told["data"].get("processes_left"), None);
    assert_eq!(told["data"]["products"].as_array().map(Vec::len), Some(1));
    assert_eq!(generation(&house), before);
    assert_eq!((done(&house, "wmh"), done(&house, "kbp")), (0, 1));
}

/// 確かめられなければ、「よい」とは言わない。もうなければ、代わりに使える控えを示す
#[test]
fn a_set_is_checked_in_every_product() {
    let (house, id) = with_set(&json!({}), &json!({}));
    // 偽の相手の控えの番号は、組の番号と同じ
    let own = format!("backup verify {id}");
    let says = |say: Value| json!({ &own: say });
    let good = says(data(json!({ "good": true, "problems": [] })));
    set(&house, &good, &good);
    let check = || {
        let told = ask(&house, &["backup", "verify", &id]);
        assert_eq!(told["data"]["good"], true, "ACZの分: {told}");
        let all = told["data"]["products"].as_array().unwrap().clone();
        <[Value; 2]>::try_from(all).unwrap()
    };
    let [wmh, kbp] = check();
    for (one, name) in [(&wmh, "wmh"), (&kbp, "kbp")] {
        let wanted = json!({ "product": name, "good": true, "problems": [], "nearest": null });
        assert_eq!(one, &wanted);
    }
    let bad = says(data(json!({ "good": false, "problems": ["架空の壊れ方"] })));
    set(&house, &says(refuse("busy")), &bad);
    let [wmh, kbp] = check();
    assert_eq!(
        (&wmh["good"], &kbp["good"], &kbp["problems"]),
        (&Value::Null, &json!(false), &json!(["架空の壊れ方"]))
    );
    let all = json!({ "backups": [{ "id": OLD, "at": "2020-01-02T00:00:00.000Z" },
        { "id": OLDER, "at": "2020-01-01T00:00:00.000Z" }, { "id": OLDER, "at": "2090-01-01T00:00:00.000Z" }] });
    let mut gone = says(refuse("not_found"));
    let nothing = gone.clone();
    gone["backup list"] = data(all);
    set(&house, &gone, &nothing);
    let [wmh, kbp] = check();
    assert_eq!(
        (&wmh["good"], &wmh["nearest"]["id"]),
        (&json!(false), &json!(OLD))
    );
    assert_eq!(
        (&kbp["good"], &kbp["nearest"]),
        (&json!(false), &Value::Null)
    );

    let listed = ask(&house, &["backup", "list"]);
    let set = &listed["data"]["backups"][0]["products"];
    assert_eq!(
        (&set[0]["product"], &set[1]["product"], &set[0]["missing"]),
        (&json!("wmh"), &json!("kbp"), &Value::Null)
    );
    assert!(set[0]["minutes_apart"].is_i64() && set[0]["id"].is_string());
}

const BASE_AT: &str = "2020-01-01T00:00:00.000Z";
const DURING: &str = "2020-01-02T00:00:00.000Z";
const WARNING: &str = "そのとき捨てた内容が戻ることがある";

fn missing(house: &House) -> String {
    set(house, &fine(), &json!({"backup create": refuse("busy")}));
    let made = ask(house, &["backup", "create", "--as", USER]);
    made["data"]["backup"]["id"].as_str().unwrap().into()
}

fn listed_before(extra: Value, changes: Value) -> Value {
    let mut all = vec![json!({"id": OLDER, "at": BASE_AT, "position": format!("{OLDER}:1")})];
    all.extend(extra.as_array().unwrap().iter().cloned());
    but(json!({"backup list":data(json!({"backups":all})), "changes":changes}))
}

/// ACZ-43/44、R17B。意図して古い組へ戻す場合と、戻した後で欠けた場合。
#[test]
fn r17b_earlier_across_a_restore() {
    let made = data(json!({"backup":{"id":OLDER,"at":BASE_AT,"position":format!("{OLDER}:1")}}));
    let (house, first) = with_set(&fine(), &but(json!({"backup create":made})));
    let middle = missing(&house);
    let op = new_operation();
    let go = ["--only", "kbp", "--op", &op];
    set(&house, &fine(), &fine());
    let ok = restore(&house, &first, &go);
    assert_eq!(ok["ok"], true, "{ok}");
    let after = missing(&house);
    let during = json!({"id": OLD, "at": DURING});
    let check =
        |id: &str| ask(&house, &["backup", "verify", id])["data"]["products"][1]["nearest"].clone();
    let script = |all| listed_before(all, refuse("busy"));
    set(&house, &fine(), &script(json!([during])));
    assert_eq!(check(&middle)["id"], OLD);
    assert_eq!(check(&after)["id"], OLDER);
    let history = house.root.sky().join("backup/peer-kbp.json");
    let saved = std::fs::read(&history).unwrap();
    assert!(!String::from_utf8_lossy(&saved).contains("架空"));
    assert_eq!(restore(&house, &first, &go)["ok"], true);
    assert_eq!(std::fs::read(&history).unwrap(), saved);
    let before = generation(&house);
    assert_eq!(restore(&house, &first, &["--only", "acz"])["ok"], true);
    assert_ne!(generation(&house), before);
    assert_eq!(std::fs::read(&history).unwrap(), saved);
    let list = ask(&house, &["backup", "list"]);
    let find = |id: &str| {
        list["data"]["backups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(find(&first)["products"][1]["id"], OLDER);
    assert_eq!(find(&after)["products"][1]["missing"], "busy");
    // 直前の写しの時刻が丸められ、組と同じミリ秒に見えても、場所で見分ける。
    let copy = json!({"id":first,"at":find(&after)["at"],"place":"backups/架空"});
    set(&house, &fine(), &script(json!([copy])));
    assert_eq!(check(&after)["id"], OLDER);
    let newer = json!({"id":after,"at":find(&after)["at"],"place":"backups/after"});
    set(&house, &fine(), &script(json!([newer, copy, during])));
    assert_eq!(check(&after)["id"], after);
    set(&house, &fine(), &script(json!([copy, during])));
    // 組の分が後で見つからなくなった場合も、同じ前の控えを示す。
    let whole = ask(&house, &["backup", "create", "--as", USER]);
    let gone = whole["data"]["backup"]["id"].as_str().unwrap();
    let mut absent = script(json!([copy, during]));
    absent[format!("backup verify {gone}")] = refuse("not_found");
    let mut tries = vec![refuse("not_found"); sent(&house, "kbp", "backup restore").len() + 1];
    tries.push(back(Value::Null));
    absent["backup restore --dry-run"] = json!(tries);
    set(&house, &fine(), &absent);
    assert_eq!(check(gone)["id"], OLDER);
    assert!(refused(&restore(&house, gone, &[]), "invalid_input").contains(BASE_AT));
    let tried = restore(&house, gone, &["--only", "kbp", "--dry-run"]);
    assert_eq!(
        tried["data"]["products"][0]["backup"]["id"], OLDER,
        "{tried}"
    );
    set(&house, &fine(), &script(json!([copy, during])));
    let note = refused(&restore(&house, &after, &[]), "invalid_input");
    assert!(note.contains(BASE_AT), "{note}");
    let blocked = refused(&restore(&house, &after, &["--only", "kbp"]), "blocked");
    assert!(
        blocked.contains(OLDER) && blocked.contains(BASE_AT),
        "{blocked}"
    );
    for flag in ["--dry-run", "--accept-loss"] {
        let result = restore(&house, &after, &["--only", "kbp", flag]);
        assert_eq!(
            result["data"]["products"][0]["backup"]["id"], OLDER,
            "{result}"
        );
    }
    assert_eq!(
        asked(&house, "kbp", false).last().unwrap().1["backup"],
        OLDER
    );
    std::fs::write(&history, "壊れた").unwrap();
    assert!(check(&after).is_null());
    let count = done(&house, "kbp");
    refused(
        &restore(&house, &after, &["--only", "kbp", "--accept-loss"]),
        "unavailable",
    );
    assert_eq!(done(&house, "kbp"), count);
}

/// ACZ-44、R17B。相手だけを戻した場合。位置の番号だけの違いや取得失敗では警告しない。
#[test]
fn r17b_generation_warning() {
    let (house, id) = with_set(&fine(), &json!({"backup create":refuse("busy")}));
    let only = ["--only", "kbp"];
    for (changes, warn) in [
        (data(json!({"position":format!("{OLDER}:98")})), false),
        (refuse("busy"), false),
        (data(json!({"position":format!("{OLD}:1")})), true),
    ] {
        set(&house, &fine(), &listed_before(json!([]), changes));
        let dry = restore(&house, &id, &["--only", "kbp", "--dry-run"]);
        assert_eq!(dry["data"]["products"][0]["accept_loss"], true, "{dry}");
        assert_eq!(dry["warnings"].to_string().contains(WARNING), warn, "{dry}");
        let choice = refused(&restore(&house, &id, &[]), "invalid_input");
        assert_eq!(choice.contains(WARNING), warn, "{choice}");
        let note = refused(&restore(&house, &id, &only), "blocked");
        assert_eq!(note.contains(WARNING), warn, "{note}");
        let (_, out, err) = house.acz(
            &[
                "backup",
                "restore",
                &id,
                "--as",
                USER,
                "--only",
                "kbp",
                "--dry-run",
            ],
            &PERSON,
        );
        assert_eq!(format!("{out}{err}").contains(WARNING), warn, "{out}{err}");
    }
    assert_eq!(done(&house, "kbp"), 0);
}
