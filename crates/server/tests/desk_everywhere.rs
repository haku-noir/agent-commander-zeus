//! 端末の `acz redact --everywhere`（11章「秘密を消す」）。本物の `acz` とサーバー、偽の `wmh`・`kbp` で動かす。文字列は架空。

mod common;

use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;
use common::outside::*;
use common::wmh::USER;

const KEY: &str = "hidden-word-77";
const DOC: &str = "wmh:doc/00000000000000000000000071@1";
const ENTRY: &str = "kbp:entry/00000000000000000000000072";
const PERSON: [(&str, &str); 1] = [("ACZ_FOR", "human")];
const BASE: [&str; 6] = ["redact", "--everywhere", "--match", "-", "--as", USER];
const WHY: [&str; 2] = ["--reason", "鍵を貼った"];

/// 製品の答え
fn told(reference: &str, count: u64) -> Value {
    let found = (count > 0).then(|| json!({ "ref": reference, "field": "body", "count": count }));
    data(
        json!({ "found": found.into_iter().collect::<Vec<_>>(), "erased": count > 0, "pending": false,
        "backups_erased": 2, "outside": [{ "kind": "source", "place": DOC, "at": null }] }),
    )
}

/// 見ると `count` 件あり、消すと、終わりにはなくなっている。`before` は、この台本で消し始める前に、見られた回数。答えは、
/// 見る、直前に見る、消す、終わりに見る、の順
fn holds(reference: &str, count: u64, before: usize) -> Value {
    let mut dry = vec![told(reference, count); before + 3];
    dry.push(told(reference, 0));
    json!({ "redact --dry-run": dry, "redact": told(reference, count) })
}

/// 鍵を書いた会話が一つある家
fn talked(wmh: &Value, kbp: &Value) -> (House, Live) {
    let said = format!("鍵は {KEY} です");
    let turns = Kind::Claude.begin(Script::new()).with(text(&said));
    let house = house_with(&turns.then("complete"), wmh, kbp);
    let live = house.start();
    house.say("一番");
    house.until(STATES, "completed");
    (house, live)
}

/// 標準出力にも標準エラーにも、文字列は出ない
#[track_caller]
fn redact_word(house: &House, word: &str, more: &[&str]) -> Value {
    let args = [&BASE[..], more, &["--json"]].concat();
    let (_, out, err) = house.acz_with(&args, &PERSON, word);
    assert!(!out.contains(KEY) && !err.contains(KEY), "{out}{err}");
    serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}{err}"))
}

#[track_caller]
fn redact(house: &House, more: &[&str]) -> Value {
    redact_word(house, KEY, more)
}

#[track_caller]
fn refused(told: &Value, code: &str) -> String {
    assert_eq!(told["error"]["code"], json!(code), "{told}");
    told["error"]["message"].as_str().unwrap().into()
}

fn states(told: &Value) -> Vec<String> {
    let all = told["data"]["products"].as_array();
    let all = all.unwrap_or_else(|| panic!("{told}")).iter();
    all.map(|one| {
        format!(
            "{}:{}:{}",
            one["product"].as_str().unwrap(),
            one["state"].as_str().unwrap(),
            one["count"]
        )
    })
    .collect()
}

/// 消すように頼まれたもの。見るだけの呼び出しは除く
fn erasing(house: &House, name: &str) -> Vec<(Vec<String>, Value)> {
    let all = sent(house, name, "redact").into_iter();
    all.filter(|(argv, _)| !argv.iter().any(|word| word == "--dry-run"))
        .collect()
}

fn codes(told: &Value) -> Vec<String> {
    let all = told["warnings"].as_array().unwrap().iter();
    all.map(|one| one["code"].as_str().unwrap().to_owned())
        .collect()
}

/// データのどのファイルにも、文字列がない
#[track_caller]
fn assert_nowhere(folder: &Path) {
    for file in std::fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        if path.is_dir() {
            assert_nowhere(&path);
            continue;
        }
        let bytes = std::fs::read(&path).unwrap_or_default();
        let has = |part: &[u8]| part == KEY.as_bytes();
        assert!(!bytes.windows(KEY.len()).any(has), "{path:?}");
    }
}

/// サーバーに頼んでも、止まっていて直に行っても、WMH、KBP、ACZの順に、同じ操作IDで消す。送り直しは、同じ答えを返すだけ
#[test]
fn acz_46_the_terminal_erases_everywhere_with_and_without_the_server() {
    let mut answers = vec![];
    for alone in [false, true] {
        let (house, live) = talked(&holds(DOC, 3, 1), &holds(ENTRY, 1, 1));
        if alone {
            live.kill();
        }
        let seen = redact(&house, &["--dry-run"]);
        assert_eq!(states(&seen), ["wmh:read:3", "kbp:read:1", "acz:read:1"]);
        let flags = [&seen["data"]["needs_count"], &seen["data"]["erased"]];
        assert_eq!(flags, [&json!(false); 2]);
        assert_eq!(seen["data"]["needs"], json!([]));
        assert!(erasing(&house, "wmh").is_empty());
        assert_eq!(house.one("SELECT count(*) FROM erasures_elsewhere"), "0");

        let op = new_operation();
        let more = [&WHY[..], &["--op", &op]].concat();
        let done = redact(&house, &more);
        assert_eq!(states(&done), ["wmh:done:3", "kbp:done:1", "acz:done:1"]);
        let own = &done["data"];
        assert_eq!(
            (
                &own["erased"],
                &own["pending"],
                own["found"].as_array().map(Vec::len)
            ),
            (&json!(true), &json!(false), Some(1)),
            "{done}"
        );
        // ACZの項目は、付けないときと同じ形
        for one in own["outside"].as_array().unwrap() {
            let keys: Vec<_> = one.as_object().unwrap().keys().collect();
            assert_eq!(keys, ["at", "kind", "place"]);
        }
        for (name, count) in [("wmh", "3"), ("kbp", "1")] {
            let all = erasing(&house, name);
            let [(argv, input)] = &all[..] else {
                panic!("{all:?}");
            };
            let after = |word: &str| &argv[argv.iter().position(|one| one == word).unwrap() + 1];
            assert_eq!(
                [
                    after("--op"),
                    after("--count"),
                    after("--reason"),
                    after("--as")
                ],
                [&op, count, WHY[1], USER]
            );
            assert!(input == &json!(KEY) && !argv.join(" ").contains(KEY));
        }
        // 開いている画面は、この回数で気付く
        let erased = "SELECT count(*) FROM requests WHERE operation = 'redact'";
        assert_eq!(house.one(erased), "1");
        if !alone {
            let state = house.get("/api/v1/state");
            assert_eq!(state["erased"]["words"], json!(1), "{state}");
        }
        let last = sent(&house, "wmh", "redact").len();
        let again = redact(&house, &more);
        assert_eq!(again["data"], done["data"]);
        let other = redact(&house, &["--reason", "別のわけ", "--op", &op]);
        refused(&other, "op_mismatch");
        assert_eq!(sent(&house, "wmh", "redact").len(), last);
        assert_nowhere(house.root.path());
        // ACZの分の「届かない所」は、応答のときに作られたファイルで変わる
        let products = &done["data"]["products"];
        answers.push([products[0].clone(), products[1].clone()]);
    }
    assert_eq!(answers[0], answers[1], "どちらも、同じ答え");
}

/// 画面で始めて止まったものを、端末が、同じ操作IDで続ける。文字列が違うかもしれなければ、件数を確かめる
#[test]
fn acz_46_what_the_screen_began_is_finished_from_the_terminal() {
    let stuck = json!({ "redact --dry-run": told(ENTRY, 2), "redact": refuse("busy") });
    let (house, live) = talked(&holds(DOC, 3, 0), &stuck);
    let seen = house.change("POST", "/api/v1/erasures/look", &json!({ "word": KEY }));
    let op = new_operation();
    let body = json!({ "operation": op, "word": KEY, "seen": seen.body["seen"], "reason": WHY[1] });
    let begun = house.change("POST", "/api/v1/erasures", &body);
    assert_eq!(begun.status, 200, "{begun:?}");
    let sides = "SELECT group_concat(product || ':' || state, ' ') FROM (SELECT * FROM erasures_elsewhere ORDER BY product = 'acz', product = 'kbp')";
    house.until(sides, "wmh:done kbp:waiting acz:done");
    let end = Instant::now() + LIMIT;
    while !house.get("/api/v1/erasures")["erasures"][0]["now"].is_null() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    live.kill();

    // 違う文字列を渡しても、消えたことにしない
    let kbp =
        |count| json!({ "redact --dry-run": told(ENTRY, count), "redact": told(ENTRY, count) });
    set(&house, &json!({}), &kbp(0));
    let wrong = redact_word(&house, "another-word-88", &["--op", &op]);
    let say = refused(&wrong, "blocked");
    // 0件でよいかは尋ねない。渡されても、呼ばないため
    assert!(
        say.contains("KBPは、初めは2件あったが、この文字列では見つからない")
            && !say.contains("--count"),
        "{say}"
    );
    assert_eq!(wrong["error"]["missing"][0]["field"], "match", "{wrong}");
    let tried = redact_word(&house, "another-word-88", &["--dry-run", "--op", &op]);
    assert_eq!(tried["data"]["products"][1]["unsure"], true, "{tried}");
    let left = redact_word(
        &house,
        "another-word-88",
        &["--op", &op, "--count", "kbp=0"],
    );
    let kbp_ = &left["data"]["products"][1];
    assert_eq!(
        (&kbp_["state"], &kbp_["unsure"], &left["data"]["pending"]),
        (&json!("waiting"), &json!(true), &json!(true)),
        "{left}"
    );
    assert!(
        left["warnings"].to_string().contains("一覧から閉じる"),
        "{left}"
    );
    assert_eq!(wrong["error"]["next"], json!(["redact --dry-run"]));
    assert_eq!(
        erasing(&house, "kbp").len(),
        1,
        "画面からの、断られた一度だけ"
    );

    set(&house, &json!({}), &kbp(2));
    let seen = redact(&house, &["--dry-run", "--op", &op]);
    let before = json!({ "state": "waiting", "shown": 2 });
    assert_eq!(seen["data"]["products"][1]["before"], before, "{seen}");
    let done = redact(&house, &["--op", &op]);
    assert_eq!(
        (
            &done["data"]["products"][1]["state"],
            &done["data"]["pending"]
        ),
        (&json!("done"), &json!(false)),
        "{done}"
    );
    assert!(
        codes(&done).contains(&"not_erased".to_owned()),
        "終わりにもある: {done}"
    );
    let (argv, _) = erasing(&house, "kbp").pop().unwrap();
    assert!(
        argv.contains(&op) && argv.contains(&WHY[1].to_owned()),
        "初めのわけを使う"
    );
    assert_eq!(erasing(&house, "wmh").len(), 1, "済んだ製品は、呼ばない");
}

/// 消している途中で端末が落ちても、済んだものと、分からないものが残り、同じ操作IDで続けられる。間は、鍵を放さない
#[test]
fn acz_46_a_cut_erasure_is_finished_with_the_same_operation() {
    struct Cut(Child);
    impl Drop for Cut {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let hang = json!({ "redact --dry-run": told(ENTRY, 2), "redact": { "hang": true } });
    let (house, live) = talked(&holds(DOC, 3, 0), &hang);
    live.kill();
    let op = new_operation();
    let cut = Command::new(acz())
        .args([&BASE[..], &WHY, &["--op", &op, "--json"]].concat())
        .env("ACZ_CONFIG", house.at("conf"))
        .env("ACZ_DATA", house.root.path())
        .env("ACZ_FOR", "human")
        .env_remove("ACZ_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut cut = Cut(cut);
    let mut input = cut.0.stdin.take().unwrap();
    input.write_all(KEY.as_bytes()).unwrap();
    drop(input);
    let end = Instant::now() + LIMIT;
    while erasing(&house, "kbp").is_empty() {
        assert!(Instant::now() < end, "KBPまで進まない");
        std::thread::sleep(Duration::from_millis(20));
    }
    refused(&redact(&house, &WHY), "busy");
    drop(cut);
    let sides = "SELECT group_concat(product || ':' || state, ' ') FROM (SELECT * FROM erasures_elsewhere ORDER BY product = 'acz', product = 'kbp')";
    assert_eq!(house.one(sides), "wmh:done kbp:unknown acz:waiting");
    let kbp = json!({ "redact --dry-run": told(ENTRY, 2), "redact": told(ENTRY, 2) });
    set(&house, &json!({}), &kbp);
    let done = redact(&house, &["--op", &op]);
    assert_eq!(states(&done)[1..], ["kbp:done:2", "acz:done:1"]);
    assert_nowhere(house.root.path());
}

/// 消してはいけないときは、どの製品も呼ばずに断る。読めない製品と、短い文字列は、承知と件数を求める
#[test]
fn acz_46_nothing_is_erased_until_everything_is_known() {
    let (house, live) = talked(
        &holds(DOC, 3, 9),
        &json!({ "redact --dry-run": refuse("busy") }),
    );
    live.kill();
    let bad = format!("{KEY} を貼った");
    for (more, code, field) in [
        (vec![], "invalid_input", Some("reason")),
        (vec!["--reason", &bad], "invalid_input", None),
        (vec!["--reason", "a", "--count", "5"], "invalid_input", None),
        (
            vec!["--reason", "a", "--count", "wmh=1,wmh=1"],
            "invalid_input",
            None,
        ),
        (
            vec!["--reason", "a", "--count", "架空=1"],
            "invalid_input",
            None,
        ),
        (
            vec!["--reason", "a", "--continues", "01QAP8QZ0021Y437ZX1PCGV5ZZ"],
            "invalid_input",
            None,
        ),
        (
            vec!["--reason", "a", "--accept-unread", "acz"],
            "invalid_input",
            None,
        ),
        // KBPを読めない
        (WHY.to_vec(), "blocked", Some("accept_unread")),
        // 件数を渡したら、いつも比べる
        (
            [
                &WHY[..],
                &["--accept-unread", "kbp", "--count", "wmh=2,acz=1"],
            ]
            .concat(),
            "blocked",
            Some("count"),
        ),
    ] {
        let told = redact(&house, &more);
        refused(&told, code);
        if let Some(field) = field {
            assert_eq!(told["error"]["missing"][0]["field"], field, "{told}");
        }
    }
    let seen = redact(&house, &["--dry-run"]);
    assert_eq!(seen["data"]["needs"], json!(["kbp_unread"]));
    assert_eq!(states(&seen)[1], "kbp:unavailable:null");
    assert!(erasing(&house, "wmh").is_empty());
    assert_eq!(house.one("SELECT count(*) FROM erasures_elsewhere"), "0");
    // 付けない `acz redact` には、使えない
    let args = [
        "redact",
        "--match",
        "-",
        "--as",
        USER,
        "--accept-unread",
        "kbp",
        "--json",
    ];
    let (_, out, _) = house.acz_with(&args, &PERSON, KEY);
    refused(&serde_json::from_str(&out).unwrap(), "invalid_input");

    let more = [&WHY[..], &["--accept-unread", "kbp"]].concat();
    let done = redact(&house, &more);
    assert_eq!(
        states(&done),
        ["wmh:done:3", "kbp:waiting:null", "acz:done:1"]
    );
    assert_eq!(done["data"]["pending"], true);
    let say = done["warnings"].to_string();
    assert!(
        say.contains("erasure_unfinished") && say.contains("--op"),
        "{say}"
    );

    // 短い文字列では、見た件数がないと消さない
    set(
        &house,
        &json!({ "redact --dry-run": told(DOC, 0), "redact": told(DOC, 0) }),
        &json!({ "redact --dry-run": told(ENTRY, 0), "redact": told(ENTRY, 0) }),
    );
    let short = |more: &[&str]| redact_word(&house, "一番", &[&WHY[..], more].concat());
    let say = refused(&short(&[]), "blocked");
    let count = say.split("--count ").nth(1).unwrap();
    let count = count.split(['`', ' ']).next().unwrap().to_owned();
    assert!(count.contains("wmh=0") && count.contains("acz="), "{say}");
    let done = short(&["--count", &count]);
    assert_eq!(done["ok"], true, "{done}");
}

/// 端末でも、一つの製品だけが断った後に、違う文字列では、その製品を呼ばず、終わったことにしない。正しい文字列で続ければ消える
#[test]
fn acz_46_a_wrong_word_from_the_terminal_calls_nothing() {
    for (at, name, place) in [(0, "wmh", DOC), (1, "kbp", ENTRY)] {
        let busy = json!({ "redact --dry-run": told(place, 3), "redact": refuse("busy") });
        let fine = |place| json!({ "redact --dry-run": told(place, 0), "redact": told(place, 0) });
        let both = |one: Value| match at {
            0 => (one, fine(ENTRY)),
            _ => (fine(DOC), one),
        };
        let (wmh, kbp) = both(busy);
        let (house, live) = talked(&wmh, &kbp);
        live.kill();
        let op = new_operation();
        let first = redact(&house, &[&WHY[..], &["--op", &op]].concat());
        assert_eq!(first["data"]["products"][at]["state"], "waiting", "{first}");
        let called = erasing(&house, name).len();

        let (wmh, kbp) = both(fine(place));
        set(&house, &wmh, &kbp);
        let count = format!("{name}=0");
        for more in [&[][..], &["--count", &count]] {
            let wrong = redact_word(&house, "another-word-88", &[&["--op", &op], more].concat());
            assert_eq!(wrong["ok"], !more.is_empty(), "{wrong}");
            assert_eq!(erasing(&house, name).len(), called, "{name} を呼ばない");
        }
        assert_eq!(
            house.one("SELECT group_concat(state, ' ') FROM (SELECT DISTINCT state FROM erasures_elsewhere ORDER BY state)"),
            "done waiting"
        );

        let (wmh, kbp) =
            both(json!({ "redact --dry-run": told(place, 3), "redact": told(place, 3) }));
        set(&house, &wmh, &kbp);
        let done = redact(&house, &["--op", &op]);
        assert_eq!(done["data"]["pending"], false, "{done}");
        assert_eq!(done["data"]["products"][at].get("unsure"), None);
        assert_eq!(erasing(&house, name).last().unwrap().1, json!(KEY));
    }
}

/// `--json` を付けなければ、人向けに出す。KBPが索引を調べきれないときは、流すコマンドを全部の名前で言う
#[test]
fn the_terminal_tells_what_was_found_in_words() {
    let mut kbp = holds(ENTRY, 1, 1);
    let warned = json!([{ "code": "index_unavailable", "message": "sync の後に search で確かめる", "ref": null }]);
    for one in kbp["redact --dry-run"].as_array_mut().unwrap() {
        one["warnings"] = warned.clone();
    }
    let (house, _live) = talked(&holds(DOC, 3, 1), &kbp);
    let run = |more: &[&str]| {
        let args = [&BASE[..], more].concat();
        let (code, out, err) = house.acz_with(&args, &PERSON, KEY);
        assert_eq!(code, Some(0), "{out}{err}");
        assert!(!out.contains(KEY) && !err.contains(KEY), "{out}{err}");
        (out, err)
    };
    let (out, err) = run(&["--dry-run"]);
    assert!(out.starts_with("調べた。何も消していない。"), "{out}");
    assert!(
        out.contains("WMH：3件") && out.contains("KBP：1件"),
        "{out}"
    );
    assert!(out.contains(&format!("  {DOC}　本文　3件")), "{out}");
    assert!(out.contains("消えないもの："), "{out}");
    assert!(!out.contains('{'), "{out}");
    assert!(
        err.contains("`kbp sync` を実行してから") && err.contains("`kbp search <語>`"),
        "{err}"
    );
    let (out, _) = run(&WHY);
    assert!(out.starts_with("消した。"), "{out}");
    assert!(
        out.contains("WMH：消した") && out.contains("ACZ：消した"),
        "{out}"
    );
}
