//! `acz resolve`、`acz thread read`、`acz changes` を、本物の `acz` を起こして確かめる。
//!
//! 約束の例は、`world` のDBから、そのままの答えになる。会話はすべて架空。

mod world;

use std::fs;
use std::process::{Child, Command, Output, Stdio};

use acz_store::Writer;
use serde_json::{Value, json};
use world::{DIR, GEN, LEAD, MSG, NO_CODEX, World, at, id};

fn start(world: &World, env: &[(&str, &str)], args: &[&str]) -> Child {
    let mut command = Command::new(env!("CARGO_BIN_EXE_acz"));
    command.args(args).current_dir(world.path());
    for name in ["ACZ_FOR", "ACZ_AI", "ACZ_TOKEN", "ACZ_URL"] {
        command.env_remove(name);
    }
    command
        .env("ACZ_DATA", world.root.path())
        .env("ACZ_CONFIG", world.path());
    command.envs(env.iter().copied());
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command.spawn().unwrap()
}

fn acz(world: &World, env: &[(&str, &str)], args: &[&str]) -> (Option<i32>, Value) {
    let out: Output = start(world, env, args).wait_with_output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let read = serde_json::from_str(&text);
    (
        out.status.code(),
        read.unwrap_or_else(|_| panic!("{args:?}: {text}")),
    )
}

/// 相手 `reader` に読ませる
fn ask(world: &World, reader: &str, args: &[&str]) -> Value {
    let args = [args, &["--for", reader, "--json"]].concat();
    acz(world, &[], &args).1
}

fn thread(id: &str, turn: &str) -> String {
    format!("acz:thread/{id}{turn}")
}

/// 約束の例のとおりに答える
#[test]
fn every_example_of_the_contract_is_answered_as_written() {
    // 読む口の例だけ。ほかの操作は、それぞれの試験で確かめる
    let mut examples = world::examples(|op| ["resolve", "thread read", "changes"].contains(&op));
    // 控えから戻す例は、戻すところから流すので、tests/backup.rs で比べる
    examples.retain(|one| one["name"] != "changes.after-restore");
    assert_eq!(examples.len(), 33);
    let check = |example: &Value| {
        let name = example["name"].as_str().unwrap();
        let world = World::of(name);
        let env = example["env"].as_object().unwrap().iter();
        let env: Vec<_> = env
            .map(|(k, v)| (k.as_str(), v.as_str().unwrap()))
            .collect();
        let argv = example["argv"].as_array().unwrap()[1..].iter();
        // 変化のないまま、30秒は待たない
        let argv = argv
            .map(|a| a.as_str().unwrap())
            .map(|a| if a == "30" { "1" } else { a });
        let (code, got) = acz(&world, &env, &argv.collect::<Vec<_>>());
        assert_eq!(got, example["stdout"], "{name}\n{got:#}");
        assert_eq!(code.map(i64::from), example["exit"].as_i64(), "{name}");
    };
    std::thread::scope(|scope| {
        for some in examples.chunks(7) {
            scope.spawn(move || some.iter().for_each(check));
        }
    });
}

/// ACZ-23。送れないTurnの発言、会話の題、要点、値が、どの操作のどの答えにも出ない
#[test]
fn acz_23_nothing_withheld_is_in_any_answer() {
    let world = World::new();
    let (lead, message) = (thread(LEAD, ""), format!("acz:message/{MSG}"));
    let turns = [
        "#turn=4",
        "#turn=7",
        "#turn=10-12",
        "#turn=11",
        "#turn=1-18",
    ];
    let turns = turns.map(|turn| thread(LEAD, turn));
    let changes = ["changes", "--after", &format!("{GEN}:0")];
    let mut calls = vec![vec!["resolve", &lead, &message], changes.to_vec()];
    calls.extend(turns.iter().map(|one| vec!["resolve", one.as_str()]));
    calls.extend(turns.iter().map(|one| vec!["thread", "read", one.as_str()]));
    calls.push(vec!["thread", "read", &lead]);
    // 題、要点、Turn 11より後の発言と、送れない値
    let hidden = [
        "分けて進める",
        "差し戻しました",
        "Turn 12の応答",
        "Turn 18の応答",
        "deny",
    ];
    for reader in ["ai:codex", "ai"] {
        for call in &calls {
            let got = ask(&world, reader, call).to_string();
            for word in hidden {
                assert!(!got.contains(word), "{reader} {call:?} {word}: {got}");
            }
            // 依頼の題は、依頼に付いたTaskの題。会話の題と同じ文なので、依頼のほかで見る
            let title = got.replace("依頼：撮った日で並べ替える", "");
            assert!(
                !title.contains("撮った日で並べ替える"),
                "{reader} {call:?}: {got}"
            );
        }
        assert_eq!(ask(&world, reader, &changes)["more"]["withheld"], 3);
    }
    // 送れるTurnは、題がなくても読める
    let got = ask(&world, "ai:codex", &["resolve", &turns[0]]);
    assert_eq!(got["data"]["items"][0]["title"], "会話");
    assert_eq!(got["data"]["items"][0]["hidden"], json!(["title"]));
    assert_eq!(got["warnings"][0]["code"], "title_withheld");
    assert_eq!(got["warnings"][0]["ref"], turns[0]);
}

/// `index` には、題の値がTurnの値より厳しければ、題を返さない。Turnの値で題を覚えると、送れない相手に出るため
#[test]
fn the_index_never_gets_a_title_looser_than_it_is() {
    let world = World::new();
    let open = thread(LEAD, "#turn=4");
    let got = ask(&world, "index", &["thread", "read", &open]);
    assert_eq!(got["data"]["title"], Value::Null);
    assert_eq!(got["data"]["turns"][0]["status"], "ok");
    let got = ask(
        &world,
        "index",
        &["resolve", &open, &thread(LEAD, "#turn=11")],
    );
    assert_eq!(got["data"]["items"][0]["title"], "会話");
    assert_eq!(got["data"]["items"][1].get("hidden"), None);
    assert_eq!(got["data"]["items"][1]["title"], "撮った日で並べ替える");
    // どのAIにも送れない会話は、`index` にも返さない
    world.run(&format!(
        "UPDATE threads SET ai = '{{\"all\":\"deny\"}}' WHERE id = '{LEAD}'"
    ));
    let got = ask(&world, "index", &["thread", "read", &open]);
    assert_eq!(got["error"]["code"], "withheld");
    let got = ask(
        &world,
        "index",
        &["changes", "--after", &format!("{GEN}:54")],
    );
    assert_eq!(got["data"]["items"].as_array().unwrap().len(), 3);
}

/// 値を書いていない送信済みのTurnは、どこにも送れない
#[test]
fn a_sent_turn_without_a_value_goes_nowhere() {
    let world = World::new();
    world.turn(DIR, 19, (11, 0), None, &["値のない発言"]);
    let one = thread(DIR, "#turn=19");
    for reader in ["ai:claude", "ai", "index"] {
        let got = ask(&world, reader, &["thread", "read", &one]);
        assert_eq!(got["error"]["code"], "withheld", "{reader}");
        // 会話全体の値も、最も厳しいものになる
        let got = ask(&world, reader, &["resolve", &thread(DIR, "")]);
        assert_eq!(got["data"]["items"][0]["status"], "withheld", "{reader}");
    }
    let got = ask(&world, "human", &["thread", "read", &one]);
    assert_eq!(
        got["data"]["turns"][0]["ai"],
        json!({"all": "deny", "except": {}})
    );
}

/// 送り手のTurnが、届いたTurnより厳しければ、その参照は出さない。ACZの知らせが指す依頼の本文も出さない
#[test]
fn what_an_utterance_points_to_is_not_revealed() {
    let world = World::new();
    let four = thread(LEAD, "#turn=4");
    let turn = |reader: &str| {
        let got = ask(&world, reader, &["thread", "read", &four]);
        got["data"]["turns"][0].clone()
    };
    let sender = |reader: &str| {
        let turn = turn(reader);
        // 伏せたことは、そのTurnの直下にだけ示す
        let hidden = turn.get("hidden").is_some();
        let speaker = turn["utterances"][0]["speaker"].clone();
        assert_eq!(hidden, speaker.get("thread").is_none(), "{reader}");
        speaker
    };
    assert_eq!(sender("index")["thread"], thread(DIR, "#turn=3"));
    // 送り手は、依頼を書いた後に、codexに送れないものを開いた
    world.given(DIR, 3, "wmh:doc/2", NO_CODEX);
    for reader in ["ai:codex", "ai:claude", "index"] {
        let sender = sender(reader);
        assert_eq!(sender.get("thread"), None, "{reader}");
        assert_eq!(sender["message"], format!("acz:message/{MSG}"), "{reader}");
    }
    let hidden = json!(["utterances.0.speaker.thread"]);
    assert_eq!(turn("index")["hidden"], hidden);
    assert_eq!(sender("human")["thread"], thread(DIR, "#turn=3"));

    world.turn(DIR, 19, (11, 0), Some(world::ALLOW), &["催促を読んだ"]);
    world.run(&format!(
        "INSERT INTO turns (thread_id, number, state, created_at) VALUES ('{DIR}', 20, 'waiting', '{0}');
         INSERT INTO turn_inputs (id, thread_id, turn, kind, message_id, created_at)
             VALUES ('{1}', '{DIR}', 20, 'reminder', '{MSG}', '{0}')",
        at(11, 5),
        id(9000)
    ));
    let got = ask(
        &world,
        "human",
        &["thread", "read", &thread(DIR, "#turn=20")],
    );
    assert_eq!(got["data"]["turns"][0]["utterances"], json!([]));
}

/// 少しずつ保存した応答は、道具の呼び出しで分け、切れ目にかかる鍵も伏せる
#[test]
fn a_key_saved_in_pieces_is_hidden() {
    let world = World::new();
    let key = ["ghp_", &"a1".repeat(12)].concat();
    world.turn(DIR, 19, (11, 0), Some(world::ALLOW), &["鍵は ", &key[..9]]);
    world.event(DIR, 19, "tool_call", None);
    world.event(DIR, 19, "tool_result", Some("結果は出さない"));
    world.event(DIR, 19, "agent", Some(&key[9..]));
    world.event(DIR, 19, "agent", Some(" です。"));
    let got = ask(
        &world,
        "human",
        &["thread", "read", &thread(DIR, "#turn=19")],
    );
    let said = got["data"]["turns"][0]["utterances"].as_array().unwrap();
    let said: Vec<_> = said
        .iter()
        .map(|one| (one["text"].as_str().unwrap(), &one["masked"]))
        .collect();
    assert_eq!(
        said[1..],
        [("鍵は [伏せた値]", &json!(1)), (" です。", &json!(0))]
    );
}

/// 続きを読むと、どのTurnも一度ずつ返る。大きさの上限は、Turnの単位で守る
#[test]
fn pages_cover_every_turn_once() {
    let world = World::new();
    let big = "写真".repeat(20_000);
    for no in 19..=23 {
        world.turn(DIR, no, (11, 0), Some(world::ALLOW), &[&big]);
    }
    let all = thread(DIR, "");
    let (mut seen, mut next, mut left) = (vec![], None::<String>, None);
    loop {
        let mut args = vec!["thread", "read", &all];
        if let Some(next) = &next {
            args.extend(["--after", next.as_str()]);
        }
        let got = ask(&world, "ai:claude", &args);
        let turns = got["data"]["turns"].as_array().unwrap();
        assert!(turns.len() == 1 || got["data"]["turns"].to_string().len() <= 256 * 1024);
        let limited = got["more"]["limited"].as_u64().unwrap();
        if let Some(left) = left {
            assert_eq!(left, limited + turns.len() as u64);
        }
        left = Some(limited);
        seen.extend(turns.iter().map(|turn| turn["no"].as_i64().unwrap()));
        next = got["more"]["next"].as_str().map(Into::into);
        if next.is_none() {
            assert_eq!(limited, 0);
            break;
        }
    }
    assert_eq!(seen, (1..=23).collect::<Vec<_>>());
}

/// 失われた番号とまだない番号。戻すと番号が大きく飛ぶので、広い範囲でも、返す分だけを作る
#[test]
fn numbers_that_are_lost_or_not_yet_there() {
    let world = World::new();
    let far = 3_000_000_000_i64;
    world.lost(DIR, 19, far - 1);
    world.turn(DIR, far, (11, 0), Some(world::ALLOW), &["戻した後"]);
    let read = |turn: &str, more: &[&str]| {
        let one = thread(DIR, turn);
        ask(
            &world,
            "ai:claude",
            &[&["thread", "read", &one], more].concat(),
        )
    };
    let got = read(&format!("#turn=18-{far}"), &["--limit", "2"]);
    let turns = &got["data"]["turns"];
    assert_eq!(
        (&turns[0]["no"], &turns[1]),
        (&json!(18), &json!({"no": 19, "status": "lost"}))
    );
    assert_eq!(got["more"]["limited"], far - 19);
    assert_eq!(got["more"]["next"], "20");
    let got = read("#turn=20-30", &[]);
    assert_eq!(got["data"]["status"], "lost");
    assert_eq!(got["data"]["title"], Value::Null);
    // 範囲を渡さなければ、残っているTurnだけ
    let got = read("", &["--after", "18"]);
    assert_eq!(got["data"]["turns"][1]["no"], far);
    for turn in [
        format!("#turn={}", far + 1),
        format!("#turn=18-{}", far + 1),
        "#turn=99999999999999999999".into(),
    ] {
        assert_eq!(read(&turn, &[])["error"]["code"], "not_found", "{turn}");
        let got = ask(&world, "human", &["resolve", &thread(DIR, &turn)]);
        assert_eq!(got["data"]["items"][0]["status"], "not_found", "{turn}");
    }
    // 一部だけ失われた範囲は、値を決められない
    let got = ask(&world, "human", &["resolve", &thread(DIR, "#turn=17-19")]);
    assert_eq!(got["data"]["items"][0]["status"], "lost");
}

/// 読む相手がAIなら、返すものの値を、返す前にファイルへ足す。足せなければ、制限のあるものを返さない
#[test]
fn what_an_agent_reads_is_written_down_first() {
    let world = World::new();
    let file = world.path().join("ai.jsonl");
    let first = "{\"ai\":{\"all\":\"allow\"}}";
    fs::write(&file, first).unwrap();
    let place = format!("@{}", file.display());
    let read = |reader: &str, place: &str, args: &[&str]| {
        let env = [
            ("ACZ_FOR", reader),
            ("ACZ_AI", place),
            ("ACZ_TOKEN", "made-up"),
        ];
        let env = if reader.starts_with("ai") {
            &env[..]
        } else {
            &env[..2]
        };
        acz(&world, env, &[args, &["--json"]].concat())
    };
    let lines = || -> Vec<Value> {
        let text = fs::read_to_string(&file).unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let (open, strict) = (thread(DIR, "#turn=12"), thread(LEAD, "#turn=11"));
    let four = thread(LEAD, "#turn=4");
    for reader in ["human", "index"] {
        read(reader, &place, &["resolve", &open, &strict]);
        assert_eq!(fs::read_to_string(&file).unwrap(), first, "{reader}");
    }
    // 送れないものは、返さないので書かない
    read("ai:codex", &place, &["resolve", &open, &strict]);
    // 題を返したら、会話全体の値も書く
    read("ai:claude", &place, &["thread", "read", &four]);
    let (allow, no_codex) = (
        json!({"all": "allow"}),
        json!({"all": "allow", "except": {"codex": "deny"}}),
    );
    let expected = [
        json!({"ai": allow}),
        json!({"ref": open, "ai": allow}),
        json!({"ref": four, "ai": allow}),
        json!({"ref": thread(LEAD, ""), "ai": no_codex}),
    ];
    assert_eq!(lines(), expected);

    let missing = format!("@{}", world.path().join("no.jsonl").display());
    for place in [missing.as_str(), "ai.jsonl", ""] {
        let (code, got) = read("ai:claude", place, &["resolve", &open, &strict, &four]);
        let items = &got["data"]["items"];
        assert_eq!((code, &items[0]["status"]), (Some(0), &json!("ok")));
        assert_eq!(items[1], json!({"ref": strict, "status": "unavailable"}));
        // 題の方だけに制限がある
        assert_eq!(items[2]["title"], "会話");
        let mut codes: Vec<_> = got["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| &w["code"])
            .collect();
        assert_eq!(codes.pop().unwrap(), "value_file_failed");
        let (code, got) = read("ai:claude", place, &["thread", "read", &strict]);
        assert_eq!(
            (code, &got["error"]["code"]),
            (Some(3), &json!("unavailable"))
        );
    }
    assert!(!world.path().join("no.jsonl").exists());
}

/// 位置は返した所まで。`--type` で絞ったときは、送れない件数を示さない
#[test]
fn changes_are_read_to_the_end() {
    let world = World::new();
    let after = |seq: u64| format!("{GEN}:{seq}");
    let got = ask(
        &world,
        "index",
        &["changes", "--after", &after(54), "--limit", "2"],
    );
    assert_eq!(got["data"]["position"], after(56));
    assert_eq!(
        (&got["more"]["limited"], &got["more"]["next"]),
        (&json!(1), &json!(after(56)))
    );
    let got = ask(
        &world,
        "ai:codex",
        &["changes", "--after", &after(56), "--type", "visibility"],
    );
    assert_eq!(got["data"], json!({"position": after(57), "items": []}));
    assert_eq!(got["more"]["withheld"], Value::Null);
    let got = ask(
        &world,
        "index",
        &["changes", "--after", &after(54), "--type", "lost"],
    );
    assert_eq!(got["data"]["items"][0]["type"], "lost");
    // 今より先の位置は、このDBのものではない
    let got = ask(&world, "index", &["changes", "--after", &after(58)]);
    assert_eq!(got["error"]["code"], "resync");
}

/// 控えから戻ったと知った側は、消したことを、今の世代の初めから読む。続きがあれば、続きまで読める
#[test]
fn what_was_erased_is_read_from_the_beginning() {
    let world = World::new();
    world.change(58, "redacted", LEAD, Some(7), None, at(10, 41));
    world.change(59, "redacted", LEAD, None, None, at(10, 42));
    for reader in ["human", "index"] {
        let mut from = format!("{GEN}:0");
        let mut found = vec![];
        loop {
            let args = [
                "changes", "--after", &from, "--type", "redacted", "--limit", "1",
            ];
            let got = ask(&world, reader, &args);
            assert_eq!(got["ok"], true, "{reader} {got}");
            let items = got["data"]["items"].as_array().unwrap();
            assert!(items.iter().all(|one| one["type"] == "redacted"), "{got}");
            found.extend(items.iter().map(|one| one["first_turn"].clone()));
            let Some(next) = got["more"]["next"].as_str() else {
                assert_eq!(got["data"]["position"], format!("{GEN}:59"));
                break;
            };
            from = next.into();
        }
        // 番号がなければ、会話の全部
        assert_eq!(found, [json!(7), Value::Null], "{reader}");
        // 公開範囲と、まとめて読む。ほかの種類は混ざらない
        let from = format!("{GEN}:0");
        let types = |of: &str| {
            let args = ["changes", "--after", &from, "--type", of];
            let got = ask(&world, reader, &args);
            let items = got["data"]["items"].as_array().expect(of);
            let all = items
                .iter()
                .map(|one| one["type"].as_str().unwrap().to_owned());
            all.collect::<Vec<_>>()
        };
        let both = types("redacted,visibility");
        assert_eq!(
            both.len(),
            types("redacted").len() + types("visibility").len()
        );
        assert!(!types("visibility").is_empty() && !both.iter().any(|one| one == "lost"));
    }
}

/// 待っている間に書かれた変化を、時間が来る前に返す。書く口が開いていても読める
#[test]
fn waiting_ends_when_a_change_is_written() {
    let world = World::new();
    let writer = Writer::open(&world.root, acz_store::SystemSource).unwrap();
    let position = format!("{GEN}:57");
    let args = [
        "changes", "--after", &position, "--wait", "600", "--for", "index", "--json",
    ];
    let mut child = start(&world, &[], &args);
    world.change(58, "redacted", LEAD, Some(7), None, at(10, 41));
    let status = child.wait().unwrap();
    assert!(status.success());
    let got: Value = serde_json::from_reader(child.stdout.take().unwrap()).unwrap();
    assert_eq!(got["data"]["position"], format!("{GEN}:58"));
    drop(writer);
}

#[test]
fn a_wrong_call_is_refused_without_echoing_it() {
    let world = World::new();
    let one = thread(DIR, "#turn=1");
    let many = vec![one.as_str(); 51];
    for args in [
        &["resolve"][..],
        &[&["resolve"], &many[..]].concat(),
        &["resolve", "合言葉"],
        &["resolve", "acz:thread/合言葉"],
        &["resolve", &format!("{one}合言葉")],
        &["resolve", &thread(DIR, "#turn=0")],
        &["resolve", &one, "--limit", "1"],
        &["resolve", &one, "--for", "合言葉"],
        &["resolve", &one, "--合言葉"],
        &["thread", "read"],
        &["thread", "read", &one, &one],
        &["thread", "read", "wmh:task/合言葉"],
        &["thread", "read", &one, "--limit", "0"],
        &["thread", "read", &one, "--after", "合言葉"],
        &["changes", "合言葉"],
        &["changes", "--after", "合言葉"],
        &["changes", "--type", "合言葉"],
        &["changes", "--type", "redacted,合言葉"],
        &["changes", "--type", "redacted,"],
        &["changes", "--after"],
        &["changes", "--wait", "3601"],
    ] {
        let (code, got) = acz(&world, &[], &[args, &["--json"]].concat());
        assert_eq!(
            (code, &got["error"]["code"]),
            (Some(2), &json!("invalid_input")),
            "{args:?}"
        );
        assert!(!got.to_string().contains("合言葉"), "{args:?}: {got}");
    }
    let (_, got) = acz(
        &world,
        &[],
        &["resolve", &one, "--space", "other", "--json"],
    );
    assert_eq!(
        (&got["space"], &got["error"]["code"]),
        (&Value::Null, &json!("unsupported"))
    );
}
