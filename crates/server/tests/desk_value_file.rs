//! 会話の値のファイル（9章、ACZ-40）。本物の `acz` を、偽のCLIの中から動かし、制限のある会話を読んだ後に書いたものが、
//! 送れないプロバイダへ渡らないことを見る。

mod common;

use std::time::{Duration, Instant};

use acz_fake_provider::SCRIPT_FILE;
use acz_fake_provider::harness::{Records, Script};
use acz_store::{NewThread, NewWorkspace, SystemSource, Writer};
use serde_json::{Value, json};

use common::live::*;
use common::{made, operation};

fn acz_run(args: &[&str]) -> Value {
    let argv: Vec<&str> = ["acz"].iter().chain(args).copied().collect();
    json!({ "do": "run", "argv": argv })
}

fn wait(file: &str) -> Value {
    json!({ "do": "wait", "file": file })
}

/// 読む側の会話（`House` のもの）、Codexに送れない会話、Codexの会話
struct Three {
    house: House,
    secret: String,
    peer: String,
    theirs: Records,
}

impl Three {
    /// `script` は、送れない会話とCodexの会話の番号から、読む側の台本を作る
    fn new(kind: Kind, script: impl FnOnce(&str, &str) -> Script) -> Self {
        let house = House::new(kind, &Script::new());
        let mut writer = Writer::open(&house.root, SystemSource).unwrap();
        let mut number = 10;
        let mut talk = |name: &str, provider: Kind, script: Script| {
            let place = house.at(name);
            std::fs::create_dir_all(&place).unwrap();
            git(&place, &["init", "-q", "-b", "main"]);
            std::fs::write(place.join(SCRIPT_FILE), script.to_string()).unwrap();
            let workspace = NewWorkspace {
                name: name.into(),
                path: place.to_string_lossy().into_owned(),
                git: None,
            };
            number += 2;
            let workspace = writer.add_workspace(&operation(number), &workspace);
            let talk = NewThread {
                title: Some(format!("{name}の題")),
                workspace: made(workspace.unwrap()),
                profile: None,
                provider: Some(provider.name().into()),
                model: None,
                effort: None,
            };
            let made = made(writer.add_thread(&operation(number + 1), &talk).unwrap());
            made.to_string()
        };
        let words = Kind::Claude.begin(Script::new()).with(text("架空の秘密"));
        let secret = talk("secret", Kind::Claude, words.then("complete"));
        let read = Kind::Codex.begin(Script::new()).then("complete");
        let peer = talk("peer", Kind::Codex, read);
        drop(writer);
        house.sql(&format!(
            r#"INSERT INTO workspace_projects SELECT id, 'wmh:project/1' FROM workspaces;
            INSERT INTO profile_versions SELECT profile_id, version + 1, '', '', '{{}}',
                '{{"instruct":["same_project"],"contact":["same_project"]}}', '[]', '{{}}', 'x' FROM profile_versions;
            UPDATE threads SET ai = '{{"all":"allow","except":{{"codex":"deny"}}}}' WHERE id = '{secret}'"#,
        ));
        house.set_script(&script(&secret, &peer));
        let theirs = Records::new(house.at("peer").join(format!("{SCRIPT_FILE}.records")));
        Self {
            house,
            secret,
            peer,
            theirs,
        }
    }

    /// 送れない会話に、一度答えさせる
    fn tell_the_secret(&self) {
        let body = json!({ "operation": new_operation(), "text": "秘密を話して" });
        let path = format!("/api/v1/threads/{}/inputs", self.secret);
        assert_eq!(self.house.change("POST", &path, &body).status, 200);
        let state = format!(
            "SELECT state FROM turns WHERE thread_id = '{}'",
            self.secret
        );
        self.house.until(&state, "completed");
    }

    /// 読む側の会話について
    fn mine(&self, what: &str) -> String {
        let (secret, peer) = (&self.secret, &self.peer);
        format!("SELECT {what} FROM turns WHERE thread_id NOT IN ('{secret}', '{peer}')")
    }

    /// 読む側の会話で動かした `acz` の、終了コードと答え。`count` 個そろうまで待つ
    #[track_caller]
    fn commands(&self, count: usize) -> Vec<(i64, Value)> {
        let end = Instant::now() + LIMIT;
        loop {
            let all = self.house.records.of("command");
            if all.len() >= count {
                let read = |one: &Value| {
                    let out = serde_json::from_str(one["stdout"].as_str().unwrap());
                    let code = one["code"].as_i64().unwrap_or(-1);
                    (code, out.unwrap_or(Value::Null))
                };
                return all.iter().map(read).collect();
            }
            assert!(Instant::now() < end, "{}", self.house.picture());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn codex(&self) -> String {
        self.mine("ifnull(ai ->> '$.except.codex', 'allow')")
    }
}

/// 制限のある会話を読むと、読んだ会話の値も厳しくなり、その後に書いた依頼は、送れない相手に渡らない。読む前に
/// 書いた依頼は、渡せるまま
#[test]
fn acz_24_what_is_written_after_reading_a_restricted_talk_is_not_handed_over() {
    for kind in [Kind::Claude, Kind::Agy] {
        let three = Three::new(kind, |secret, peer| {
            let secret = format!("acz:thread/{secret}");
            let send = |body| {
                acz_run(&[
                    "send", "--to", peer, "--kind", "request", "--body", body, "--json",
                ])
            };
            let script = kind.begin(Script::new()).with(wait("1.go"));
            let script = script.with(send("読む前の依頼"));
            let script = script.with(acz_run(&["thread", "read", &secret, "--json"]));
            let script = script.with(send("読んだ後の依頼")).then("complete");
            (0..6).fold(script, |script, _| kind.begin(script).then("complete"))
        });
        let house = &three.house;
        let _live = house.start();
        three.tell_the_secret();
        house.say("始めて");
        house.until(&three.mine("group_concat(state)"), "sent");
        assert_eq!(house.one(&three.codex()), "allow");
        house.go("1.go");
        let all = three.commands(3);
        assert_eq!(all.iter().map(|one| one.0).collect::<Vec<_>>(), [0, 0, 0]);
        let read = &all[1].1;
        assert!(read["data"].to_string().contains("架空の秘密"), "{read}");
        assert_eq!(read["warnings"], json!([]), "ファイルに残せた");
        assert_eq!(house.one(&three.codex()), "deny", "{kind:?}");
        let opened = "SELECT group_concat(ref) FROM given_items WHERE how = 'opened'";
        let own = format!("acz:thread/{}#turn=1", three.secret);
        assert_eq!(house.one(opened), own);
        // 書いた時までに読んだ数。渡した「守ること」も数える
        let given = "SELECT count(*) || section FROM given_items WHERE how = 'given'
            AND thread_id = (SELECT from_thread FROM messages)";
        assert_eq!(house.one(given), "1rules:operations");
        let reads = "SELECT group_concat(written_reads) FROM (SELECT * FROM messages ORDER BY id)";
        assert_eq!(house.one(reads), "1,2");

        // 渡した環境変数。つないでいない製品の分は、渡さない
        let env = &house.records.of("start")[0]["env"];
        let place = acz_store::value_file(&house.root, house.who);
        assert_eq!(env["ACZ_AI"], json!(format!("@{}", place.display())));
        assert!(env["WMH_AI"].is_null() && env["KBP_AI"].is_null(), "{env}");

        let holds = format!(
            "SELECT group_concat(reason) FROM thread_holds WHERE thread_id = '{}'",
            three.peer
        );
        house.until(&holds, "confirm_send");
        // 読む前の依頼は、先に届いている。依頼は、一つのTurnに一件なので、止まるのは後のものだけ
        let arrived: String = three
            .theirs
            .of("stdin")
            .iter()
            .map(Value::to_string)
            .collect();
        assert!(arrived.contains("読む前の依頼"), "{arrived}");
        assert!(!arrived.contains("読んだ後の依頼"), "{arrived}");
        let blamed = "SELECT group_concat(m.body) FROM notifications AS n, json_each(n.body, '$.inputs') AS i
            JOIN turn_inputs AS t ON t.id = i.value JOIN messages AS m ON m.id = t.message_id
            WHERE n.kind = 'confirm_send'";
        assert_eq!(house.one(blamed), "読んだ後の依頼", "{kind:?}");
        house.check();
    }
}

/// 応答の途中でサーバーが落ちても、読んだことは失われない。落ちた会話を、送れない相手には読ませない
#[test]
fn acz_40_what_was_read_is_not_lost_when_the_server_dies() {
    let kind = Kind::Claude;
    let three = Three::new(kind, |secret, _| {
        let secret = format!("acz:thread/{secret}");
        let script = kind.begin(Script::new().with(launch(1)));
        let script = script.with(acz_run(&["thread", "read", &secret, "--json"]));
        let script = script.with(text("書き写した秘密")).then("hold");
        kind.begin(script.with(launch(2))).then("complete")
    });
    let house = &three.house;
    let live = house.start();
    three.tell_the_secret();
    house.say("始めて");
    house.wait_do("hold");
    // 書き写した文章が見えたら、もう、送れない相手には読めない
    let copied = "SELECT count(*) FROM events WHERE text LIKE '%書き写した秘密%'";
    house.until(copied, "1");
    let own = format!("acz:thread/{}", acz_store::Ulid::from_number(house.who.0));
    let read = || {
        house.acz(
            &["thread", "read", &own, "--for", "ai:codex", "--json"],
            &[],
        )
    };
    let refused = || {
        let (code, out, said) = read();
        assert_eq!(code, Some(1), "{out}{said}");
        assert!(out.contains("withheld") && !out.contains("秘密"), "{out}");
    };
    refused();
    live.kill();
    refused();

    let _live = house.start();
    house.until(&three.codex(), "deny");
    refused();
    house.say("続けて");
    house.until(&three.mine("group_concat(state)"), "interrupted,completed");
    let values = three.mine("group_concat(ai ->> '$.except.codex')");
    assert_eq!(house.one(&values), "deny,deny");
    let opened = "SELECT count(*) FROM given_items WHERE how = 'opened'";
    assert_eq!(house.one(opened), "1", "起動し直しても、二度は残らない");
}

/// 値のファイルは、つないだ製品にだけ、同じものを渡す。エージェントは、変えることも、直に書くこともできない
#[test]
fn acz_28_the_same_file_is_given_to_every_connected_product() {
    let names = |connected: &[&'static str]| {
        let desk = common::Desk::with(|here| here.connected = connected.iter().copied().collect());
        let place = acz_store::value_file(&desk.here().data, desk.who);
        let want = format!("@{}", place.display());
        let given = desk.here().given(desk.who, "claude", None);
        let given = given.into_iter().filter(|(name, _)| name.ends_with("_AI"));
        let names: Vec<_> = given
            .map(|(name, value)| {
                assert_eq!(value, want);
                name
            })
            .collect();
        for command in [
            "ACZ_AI=@other.jsonl acz thread read x".to_string(),
            "unset ACZ_AI; acz now".to_string(),
            format!("echo x >> '{}'", common::shown(&place)),
        ] {
            assert_eq!(
                desk.rule(&common::shell(&command)),
                common::Told::Deny,
                "{command}"
            );
        }
        names
    };
    assert_eq!(names(&[]), ["ACZ_AI"]);
    assert_eq!(names(&["wmh"]), ["ACZ_AI", "WMH_AI"]);
    assert_eq!(names(&["wmh", "kbp"]), ["ACZ_AI", "WMH_AI", "KBP_AI"]);
}
