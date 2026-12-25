//! pushの許可、まとめての許し、凍結と解除。本物のサーバーを、画面の口だけで動かす。
//!
//! 送るのも、凍結するのも、一時フォルダの中のリポジトリだけ。

mod common;

use std::ops::Deref;
use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use acz_os_platform::{BanError, WriteBan, lift_write_ban, write_ban};
use serde_json::{Value, json};

use common::live::*;

const KIND: Kind = Kind::Claude;
const HOLDS: &str = "SELECT group_concat(reason) FROM thread_holds";
/// このOSで、書き込みの拒否を付けられるか。
fn can_ban() -> bool {
    !matches!(write_ban(&std::env::temp_dir()), Err(BanError::Unsupported))
}

/// 凍結の印と、会話の理由。
const BOTH: &str = "SELECT (SELECT count(*) FROM repositories WHERE frozen_at IS NOT NULL)
    || (SELECT count(*) FROM thread_holds WHERE reason = 'frozen')";

/// ファイルの多いworktree。場所は名前の順に止めるので、`work` にOSの設定が付くのが、その分だけ遅れる。
const SLOW: &str = "many";

/// どう終わっても、凍結のOSの設定を外してから捨てる。
struct Yard {
    house: House,
    repository: String,
}

impl Deref for Yard {
    type Target = House;

    fn deref(&self) -> &House {
        &self.house
    }
}

impl Drop for Yard {
    fn drop(&mut self) {
        for place in ["work", SLOW] {
            let _ = lift_write_ban(&self.house.at(place));
        }
    }
}

fn push_to(script: Script, branch: &str) -> Script {
    let to = format!("main:refs/heads/{branch}");
    script.with(json!({ "do": "run", "argv": ["git", "push", "../dst.git", to] }))
}

/// 開くたびに、`times` 回の入力に答える。
fn answers(script: Script, times: usize) -> Script {
    (0..times).fold(script, |script, _| KIND.begin(script).then("complete"))
}

impl Yard {
    /// 作業フォルダを、Gitのリポジトリとして登録する。
    fn new(script: &Script) -> (Self, Live) {
        let house = House::with(KIND, script, "exit_limit_seconds = 10\n");
        git(
            &house.at("dst.git"),
            &["config", "core.logAllRefUpdates", "true"],
        );
        // 検査で見つかるものを、二つ入れる
        let found = ["one", "two"].map(|name| ["C:", "Users", "someone", name].join("\\"));
        let found = found.join("\n");
        std::fs::write(house.at("work/b.txt"), found).unwrap();
        git(&house.at("work"), &["add", "b.txt"]);
        git(&house.at("work"), &["commit", "-q", "-m", "y"]);
        let live = house.start();
        let place = json!({ "operation": new_operation(), "path": house.at("work") });
        let told = house.change("POST", "/api/v1/workspaces", &place);
        assert_eq!(told.status, 200, "{told:?}");
        let all = house.get("/api/v1/repositories");
        let repository = all["repositories"][0]["id"].as_str().unwrap().into();
        (Self { house, repository }, live)
    }

    #[track_caller]
    fn post(&self, path: &str, body: Value) -> Told {
        self.change("POST", path, &body)
    }

    #[track_caller]
    fn done(&self, path: &str, body: Value) -> Value {
        let told = self.post(path, body);
        assert_eq!(told.status, 200, "{path} {told:?}\n{}", self.picture());
        told.body
    }

    fn of(&self, rest: &str) -> String {
        format!("/api/v1/repositories/{}{rest}", self.repository)
    }

    #[track_caller]
    fn set(&self, what: Value) {
        let mut body = what;
        body["operation"] = json!(new_operation());
        let told = self.change("PATCH", &self.of(""), &body);
        assert_eq!(told.status, 200, "{told:?}");
    }

    /// 凍結か解除を頼む。
    #[track_caller]
    fn press(&self, what: &str) -> Value {
        self.done(
            &self.of(&format!("/{what}")),
            json!({ "operation": new_operation() }),
        )
    }

    #[track_caller]
    fn wait(&self, path: &str, ready: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + LIMIT;
        loop {
            let now = self.get(path);
            if ready(&now) {
                return now;
            }
            assert!(Instant::now() < end, "{path} {now}\n{}", self.picture());
            // 読むたびに、新しい接続を使う。短いと、同時に流したときに、PCの接続の番号を使い切る
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    /// 仕事が終わるのを待ち、結果を返す。
    #[track_caller]
    fn finished(&self, kind: &str) -> Value {
        let find = |all: &Value| {
            let all = all["works"].as_array().unwrap().iter();
            let mut mine = all.filter(|one| one["kind"] == kind);
            mine.next().cloned().unwrap_or_default()
        };
        let all = self.wait("/api/v1/works", |all| {
            !["running", ""].contains(&find(all)["state"].as_str().unwrap_or_default())
        });
        let mine = find(&all);
        assert_eq!(mine["state"], "done", "{mine}");
        mine["result"].clone()
    }

    /// `branch` への、調べ終えた確認の番号。
    #[track_caller]
    fn asked(&self, branch: &str) -> String {
        let name = format!("refs/heads/{branch}");
        let mine = |one: &&Value| {
            one["subject"]["refs"][0]["name"] == json!(name) && one["push"]["findings"].is_array()
        };
        let find = |all: &Value| {
            let all = all["approvals"].as_array().unwrap().iter();
            let found = all.filter(|one| one["state"] == "waiting").find(mine);
            found.map(|one| one["id"].as_str().unwrap().to_string())
        };
        let all = self.wait("/api/v1/approvals", |all| find(all).is_some());
        find(&all).unwrap()
    }

    #[track_caller]
    fn until_sent(&self, approval: &str, want: &str) {
        let sql = format!("SELECT send_state FROM approvals WHERE id = '{approval}'");
        self.until(&sql, want);
    }

    /// 送り先のブランチが動いた回数。
    fn updates(&self, branch: &str) -> usize {
        let log = self.at("dst.git/logs/refs/heads").join(branch);
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn can_write(&self) -> bool {
        let file = self.at("work/written.txt");
        let done = std::fs::write(&file, "x").is_ok();
        let _ = std::fs::remove_file(file);
        done
    }

    #[track_caller]
    fn until_writable(&self, want: bool) {
        let end = Instant::now() + LIMIT;
        while self.can_write() != want {
            assert!(Instant::now() < end, "{want}\n{}", self.picture());
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn push(approval: &str, what: &str) -> String {
    format!("/api/v1/approvals/{approval}/push/{what}")
}

fn refused(told: &Told) -> (u16, &str, Value) {
    let error = told.body["error"].as_str().unwrap_or_default();
    (told.status, error, told.body["needs"].clone())
}

const NOTHING: Value = Value::Null;

/// ACZ-31、34：何が要るかを順に返し、そろうまで送らない。許したら、何度押しても、送るのは一度だけ
#[test]
fn acz_31_what_is_lacking_is_told_and_it_is_sent_once() {
    let script = KIND.begin(Script::new().with(launch(1)));
    let script = push_to(push_to(script, "a"), "b").then("complete");
    let (yard, _live) = Yard::new(&answers(script, 3));
    yard.say("一番");
    let (a, b) = (yard.asked("a"), yard.asked("b"));
    let allow = |body: Value| yard.post(&push(&a, "allow"), body);
    let lacks = |needs: Value| (409, "blocked", needs);
    let both = json!(["audience", "findings"]);
    assert_eq!(refused(&allow(json!({}))), lacks(both));
    yard.set(json!({ "audience": "public" }));
    assert_eq!(refused(&allow(json!({}))), lacks(json!(["findings"])));
    let row = yard.get(&format!("/api/v1/approvals/{a}"));
    let count = row["push"]["findings"].as_array().unwrap().len();
    assert!(count >= 2, "{row}");
    let seen = |which: Vec<usize>| yard.post(&push(&a, "seen"), json!({ "findings": which }));
    assert_eq!(seen(vec![count]).status, 404);
    assert_eq!(seen(vec![0]).status, 200);
    assert_eq!(refused(&allow(json!({}))), lacks(json!(["findings"])));
    assert_eq!(seen((1..count).collect()).status, 200);
    // 公開のリポジトリは、まとめて許せない
    assert_eq!(
        refused(&allow(json!({ "hours": 1 }))),
        lacks(json!(["once"]))
    );
    for wrong in [json!({ "hours": 2 }), json!({ "every_thread": true })] {
        assert_eq!(allow(wrong).status, 400);
    }
    assert_eq!(yard.updates("a"), 0);

    // ふつうの許可の口では、答えられない
    let answer = format!("/api/v1/approvals/{a}/answer");
    assert_eq!(yard.post(&answer, json!({ "allow": true })).status, 409);
    let all: Vec<Told> = std::thread::scope(|scope| {
        let each: Vec<_> = (0..6).map(|_| scope.spawn(|| allow(json!({})))).collect();
        each.into_iter().map(|one| one.join().unwrap()).collect()
    });
    let first = all.iter().filter(|told| told.body["again"] == false);
    assert_eq!(first.count(), 1, "{all:?}");
    assert!(all.iter().all(|told| told.status == 200), "{all:?}");
    yard.until_sent(&a, "sent");
    assert_eq!(allow(json!({})).body["again"], json!(true));
    // 違う答えは、送り直しとみなさない
    assert_eq!(refused(&allow(json!({ "hours": 1 }))), lacks(NOTHING));
    let deny = |id: &str, text: &str| yard.post(&push(id, "deny"), json!({ "text": text }));
    assert_eq!(refused(&deny(&a, "x")), lacks(NOTHING));
    assert_eq!(deny(&b, "やめる").body["again"], json!(false));
    assert_eq!(deny(&b, "やめる").body["again"], json!(true));
    assert_eq!(refused(&deny(&b, "違う")), lacks(NOTHING));
    // 届いたと分かっているものは、確かめ直さない
    assert_eq!(yard.post(&push(&a, "check"), json!({})).status, 409);
    yard.settle();
    assert_eq!((yard.updates("a"), yard.updates("b")), (1, 0));
    assert_eq!(yard.arrivals("わけ：やめる"), 1);
}

/// 許すのと断るのが同時でも、効くのはどちらか一つで、送ったかはそのとおりになる
#[test]
fn acz_31_allowing_and_denying_at_once_does_one_of_them() {
    let names = ["a", "b", "c", "d", "e"];
    let script = KIND.begin(Script::new().with(launch(1)));
    let script = names
        .iter()
        .fold(script, |script, name| push_to(script, name));
    let (yard, _live) = Yard::new(&answers(script.then("complete"), 6));
    yard.set(json!({ "audience": "private" }));
    yard.say("一番");
    for name in names {
        let id = yard.asked(name);
        let told: Vec<(bool, Told)> = std::thread::scope(|scope| {
            let press = |allow: bool| {
                let (yard, id) = (&yard, &id);
                scope.spawn(move || {
                    let what = if allow { "allow" } else { "deny" };
                    (allow, yard.post(&push(id, what), json!({})))
                })
            };
            let each = [true, false, true, false].map(press);
            each.map(|one| one.join().unwrap()).into()
        });
        let row = yard.get(&format!("/api/v1/approvals/{id}"));
        let allowed = row["state"] == "allowed";
        for (allow, told) in told {
            let want = if allow == allowed { 200 } else { 409 };
            assert_eq!(told.status, want, "{name} {told:?}");
        }
        if allowed {
            yard.until_sent(&id, "sent");
        }
        assert_eq!(yard.updates(name), usize::from(allowed), "{name}");
    }
}

/// ACZ-41：許した範囲は、確認なしで送る。選び直しと取り消しは一度だけで、エージェントには、許しがあることを言わない
#[test]
fn acz_41_a_grant_is_given_renewed_and_revoked_on_the_screen() {
    let script = KIND.begin(Script::new().with(launch(1)));
    let script = push_to(script, "a").with(json!({ "do": "wait", "file": "more" }));
    let commit = [
        "git",
        "-c",
        "user.name=Dev",
        "-c",
        "user.email=dev@example.test",
    ];
    let commit = [&commit[..], &["commit", "-q", "--allow-empty", "-m", "z"]].concat();
    let again = |script: Script| {
        let script = script.with(json!({ "do": "run", "argv": commit }));
        push_to(script, "a")
    };
    let script = again(script).with(json!({ "do": "wait", "file": "last" }));
    let (yard, _live) = Yard::new(&answers(again(script).then("complete"), 3));
    yard.set(
        json!({ "audience": "private", "push_policy": "listed", "push_refs": ["refs/heads/a"] }),
    );
    // 作者欄のアドレスを許していないと、見つけたものがあるとして、1回ずつの確認に戻る
    yard.sql(
        "INSERT INTO settings (key, value, updated_at)
         VALUES ('allowed_addresses', '[\"dev@example.test\"]', 'x')",
    );
    yard.say("一番");
    let first = yard.asked("a");
    let allow = |hours: u64| yard.post(&push(&first, "allow"), json!({ "hours": hours }));
    assert_eq!(allow(1).body["again"], json!(false));
    assert_eq!(allow(1).body["again"], json!(true));
    assert_eq!(allow(4).status, 409);
    yard.until_sent(&first, "sent");
    let grants = || yard.get("/api/v1/push-grants")["grants"].clone();
    let old = grants();
    assert_eq!(old.as_array().unwrap().len(), 1, "{old}");
    assert!(old[0]["thread"].is_string());
    yard.go("more");
    // 混んでいると、一度のpushで動かす数十個の`git`だけで1分を超えるので、受け終えるのと、送り終えるのを、分けて待つ
    let granted = "SELECT count(*) FROM approvals WHERE grant_id NOTNULL";
    yard.until(granted, "1");
    yard.until(&format!("{granted} AND send_state = 'sent'"), "1");
    assert_eq!(yard.updates("a"), 2);
    let sent = yard.wait("/api/v1/push-grants", |all| {
        all["grants"][0]["pushes"][0]["send_state"] == "sent"
    });
    assert_eq!(sent["grants"][0]["pushes"].as_array().unwrap().len(), 1);

    let renew = |id: &Value| format!("/api/v1/push-grants/{}/renew", id.as_str().unwrap());
    let wider = json!({ "operation": new_operation(), "hours": 8, "every_thread": true });
    let made = yard.done(&renew(&old[0]["id"]), wider.clone());
    let same = yard.done(&renew(&old[0]["id"]), wider);
    assert_eq!(
        (&same["again"], &same["items"]),
        (&json!(true), &made["items"])
    );
    let new = grants();
    assert_eq!(new.as_array().unwrap().len(), 1, "{new}");
    assert!(new[0]["thread"].is_null() && new[0]["id"] != old[0]["id"]);
    let late = json!({ "operation": new_operation(), "hours": 1 });
    assert_eq!(yard.post(&renew(&old[0]["id"]), late).status, 409);
    let revoke = format!(
        "/api/v1/push-grants/{}/revoke",
        new[0]["id"].as_str().unwrap()
    );
    assert_eq!(yard.done(&revoke, json!({})), json!({ "again": false }));
    assert_eq!(yard.done(&revoke, json!({})), json!({ "again": true }));
    assert_eq!(grants(), json!([]));
    yard.go("last");
    yard.asked("a");
    assert_eq!(yard.updates("a"), 2);
    let ran = yard.records.of("command");
    let ran: String = ran.iter().map(Value::to_string).collect();
    assert!(!ran.contains("まとめ") && !ran.contains("許し"), "{ran}");
}

/// 許した直後に落ちても、二度は送らない。始め直してすぐの許可も、落ちる前のものと取り違えない
#[test]
fn acz_31_a_kill_right_after_the_answer_sends_nothing_twice() {
    for wait in [0, 150, 400, 900, 1500] {
        let script = KIND.begin(Script::new().with(launch(1)));
        let script = push_to(push_to(script, "a"), "b").then("complete");
        let script = answers(script, 1).with(launch(2));
        let (yard, live) = Yard::new(&answers(script, 4));
        yard.set(json!({ "audience": "private" }));
        yard.say("一番");
        let (a, b) = (yard.asked("a"), yard.asked("b"));
        yard.done(&push(&a, "allow"), json!({}));
        std::thread::sleep(Duration::from_millis(wait));
        live.kill();

        let _live = yard.start();
        // 片付けを待ってから受ける。落ちる前に許したものは、もう送り始めない
        assert_eq!(
            yard.done(&push(&b, "allow"), json!({}))["again"],
            json!(false)
        );
        assert_eq!(
            yard.done(&push(&a, "allow"), json!({}))["again"],
            json!(true)
        );
        yard.until_sent(&b, "sent");
        yard.until(
            "SELECT count(*) FROM approvals WHERE send_state = 'sending'",
            "0",
        );
        let sql = format!("SELECT send_state FROM approvals WHERE id = '{a}'");
        let ended = yard.one(&sql);
        let arrived = yard.updates("a");
        assert_eq!(yard.updates("b"), 1, "{wait}");
        match ended.as_str() {
            "sent" => assert_eq!(arrived, 1, "{wait}"),
            "failed" => assert_eq!(arrived, 0, "{wait}"),
            other => panic!("{wait} {other} {arrived}\n{}", yard.picture()),
        }
    }
}

/// 止める準備を始めたら、許可も凍結も受けない。確認は待ったまま残る
#[test]
fn nothing_is_begun_while_the_server_is_leaving() {
    let script = KIND.begin(Script::new().with(launch(1)));
    let (yard, live) = Yard::new(&push_to(script, "a").then("hold"));
    yard.set(json!({ "audience": "private" }));
    yard.say("一番");
    let a = yard.asked("a");
    yard.wait_do("hold");
    live.ask_to_stop();
    live.until_said("応答が終わるのを待って止める", 1);
    let new = || json!({ "operation": new_operation() });
    for (path, body) in [
        (push(&a, "allow"), json!({})),
        (push(&a, "deny"), json!({})),
        (yard.of("/freeze"), new()),
        (yard.of("/thaw"), new()),
    ] {
        assert_eq!(
            refused(&yard.post(&path, body)),
            (503, "unavailable", NOTHING),
            "{path}"
        );
    }
    assert_eq!(yard.one("SELECT state FROM approvals"), "waiting");
    assert_eq!((yard.one(BOTH).as_str(), yard.updates("a")), ("00", 0));
}

/// ACZ-35：応答をやめさせ、CLIが終わってから、書けないようにする。凍結している間は次を始めず、解除すると続く
#[test]
fn acz_35_a_frozen_place_stops_its_talks_until_it_is_thawed() {
    if !can_ban() {
        return;
    }
    let script = KIND.begin(Script::new().with(launch(1)));
    let script = push_to(script, "a").with(text("途中")).then("hold");
    let (yard, _live) = Yard::new(&answers(script.with(launch(2)), 2));
    yard.say("一番");
    let a = yard.asked("a");
    yard.wait_do("hold");
    std::fs::write(yard.at("work/half.txt"), "書きかけ").unwrap();
    yard.done(&yard.of("/look"), json!({}));
    let look = yard.finished("look");
    assert_eq!(look["gone"], json!([]));
    assert!(look["places"][0]["unsaved"].as_u64() >= Some(1), "{look}");
    yard.say("二番");

    let pids = yard.cli_pids();
    let freeze = json!({ "operation": new_operation() });
    let begun = Instant::now();
    let told = yard.done(&yard.of("/freeze"), freeze.clone());
    // 終わるのを待たせない。印と理由は、返事の前に付いている
    assert_eq!(
        (&told["again"], &told["work"]["state"]),
        (&json!(false), &json!("running"))
    );
    assert!(
        begun.elapsed() < Duration::from_secs(20),
        "{:?}",
        begun.elapsed()
    );
    assert_eq!(
        (yard.one(BOTH).as_str(), yard.one(HOLDS).as_str()),
        ("11", "frozen")
    );
    let again = yard.done(&yard.of("/freeze"), freeze);
    assert_eq!(
        (&again["again"], &again["work"]["kind"]),
        (&json!(true), &json!("freeze"))
    );
    let ended = yard.finished("freeze");
    assert_eq!(
        (&ended["done"], &ended["still_running"], &ended["unreached"]),
        (&json!(true), &json!([]), &json!([])),
        "{ended}"
    );
    yard.assert_ended(&pids);
    assert!(!yard.can_write());
    assert_eq!(yard.one(HOLDS), "frozen");
    assert_eq!(yard.one(STATES), "interrupted:stopped waiting");
    // 待っていた確認は取り下げてある。会話も作れず、利用者の操作でも、理由は外れない
    assert_eq!(yard.post(&push(&a, "allow"), json!({})).status, 409);
    let release = json!({ "operation": new_operation(), "reason": "frozen" });
    assert_eq!(yard.post(&yard.thread("release"), release).status, 409);
    yard.say("三番");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!((yard.arrivals("二番"), yard.arrivals("三番")), (0, 0));
    yard.done(&yard.of("/check"), json!({}));
    assert_eq!(yard.finished("check")["unreached"], json!([]));

    assert_eq!(yard.press("thaw")["again"], json!(false));
    assert_eq!(yard.finished("thaw")["done"], json!(true));
    assert!(yard.can_write());
    yard.settle();
    assert_eq!(
        (yard.one(BOTH).as_str(), yard.one(HOLDS).as_str()),
        ("00", "")
    );
    assert_eq!((yard.arrivals("二番"), yard.arrivals("三番")), (1, 1));
    // 前の応答が切れたことを、続きの入力と一緒に知らせる
    assert_eq!(yard.arrivals("利用者が止めたので、途中で終わっている"), 1);
    for (what, status) in [("/freeze", 404), ("/thaw", 404), ("/look", 404)] {
        let path = format!("/api/v1/repositories/none{what}");
        let body = match what {
            "/look" => json!({}),
            _ => json!({ "operation": new_operation() }),
        };
        assert_eq!(yard.post(&path, body).status, status, "{what}");
    }
}

/// 続けて押しても、最後に押したとおりになる。印、会話の理由、OSの設定がそろう
#[test]
fn acz_35_the_last_press_decides_everything() {
    if !can_ban() {
        return;
    }
    let (yard, _live) = Yard::new(&answers(Script::new(), 6));
    for (gap, presses) in [
        (0, &["freeze", "thaw"][..]),
        (0, &["freeze", "thaw", "freeze"]),
        (300, &["thaw", "freeze", "thaw"]),
        (
            0,
            &[
                "freeze", "thaw", "freeze", "thaw", "freeze", "thaw", "freeze",
            ],
        ),
        (100, &["thaw", "freeze", "freeze", "thaw"]),
        // 同じ方を続けて押す
        (0, &["freeze", "thaw", "thaw"]),
        (30, &["freeze", "freeze", "thaw", "thaw", "thaw"]),
    ] {
        for what in presses {
            yard.press(what);
            std::thread::sleep(Duration::from_millis(gap));
        }
        let last = *presses.last().unwrap();
        assert_eq!(yard.finished(last)["done"], json!(true), "{presses:?}");
        let frozen = last == "freeze";
        let want = if frozen { "11" } else { "00" };
        assert_eq!(yard.one(BOTH), want, "{presses:?}");
        assert_eq!(yard.can_write(), !frozen, "{presses:?}");
        let other = if frozen { "thaw" } else { "freeze" };
        let works = yard.get("/api/v1/works").to_string();
        assert!(!works.contains(&format!("\"{other}\"")), "{works}");
    }
    yard.say("一番");
    yard.settle();
    assert_eq!(yard.one(STATES), "completed");
}

/// 凍結と解除のどこで落ちても、印と会話の理由はそろっている。印が残れば、始め直した後に付け直す
#[test]
fn acz_35_a_kill_while_freezing_or_thawing_leaves_no_half() {
    if !can_ban() {
        return;
    }
    let script = Script::new().with(launch(1));
    let script = KIND.begin(script).with(text("途中")).then("hold");
    let (yard, mut live) = Yard::new(&answers(script.with(launch(2)), 8));
    yard.say("一番");
    yard.wait_do("hold");
    yard.until("SELECT count(received_at) FROM turns", "1");
    // 続けて落ちたとは、数えさせない
    let start = || {
        yard.sql("UPDATE meta SET crashed_at = NULL");
        yard.start()
    };
    for wait in [0, 300, 1200, 2500] {
        yard.press("freeze");
        std::thread::sleep(Duration::from_millis(wait));
        live.kill();
        assert_eq!(yard.one(BOTH), "11", "{wait}");
        live = start();
        assert_eq!(yard.one(BOTH), "11", "{wait}");
        yard.until_writable(false);
        yard.assert_ended(&yard.cli_pids());

        yard.press("thaw");
        std::thread::sleep(Duration::from_millis(wait / 4));
        live.kill();
        let left = yard.one(BOTH);
        assert!(["11", "00"].contains(&left.as_str()), "{wait} {left}");
        live = start();
        assert_eq!(yard.one(BOTH), left, "{wait}");
        yard.until_writable(left == "00");
        if left == "11" {
            yard.press("thaw");
            yard.finished("thaw");
        }
        assert_eq!(
            (yard.one(BOTH).as_str(), yard.can_write()),
            ("00", true),
            "{wait}"
        );
    }
    yard.say("二番");
    yard.settle();
    assert_eq!(yard.arrivals("二番"), 1);
    assert_eq!(yard.one(STATES), "interrupted:server_crash completed");
    yard.check();
}

/// 凍結の印を保存した後、OSの設定が付く前に落ちた。始め直して、まだ付かないうちに入力しても、応答は始まらない。
/// 解除すれば、一度だけ届く
#[test]
fn acz_35_an_input_before_the_ban_is_back_waits_for_the_thaw() {
    if !can_ban() {
        return;
    }
    let (yard, live) = Yard::new(&answers(Script::new(), 3));
    let tree = format!("../{SLOW}");
    git(&yard.at("work"), &["worktree", "add", "-q", &tree]);
    for n in 0..5000 {
        std::fs::write(yard.at(SLOW).join(format!("{n}.txt")), "").unwrap();
    }
    let banned = || write_ban(&yard.at("work")).unwrap();
    yard.say("一番");
    yard.until(STATES, "completed");
    let opened = yard.cli_pids().len();

    yard.press("freeze");
    live.kill();
    assert_eq!((yard.one(BOTH).as_str(), banned()), ("11", WriteBan::None));
    // 止まっている間に保存された入力と、始め直した直後の入力
    yard.say_offline("二番");
    let _live = yard.start();
    yard.say("三番");
    assert_eq!(banned(), WriteBan::None, "入力より先に、OSの設定が付いた");
    let waiting = |when: &str| {
        let picture = yard.picture();
        assert_eq!(yard.one(STATES), "completed waiting", "{when}\n{picture}");
        // ほかの理由で止まっているのではない
        assert_eq!(yard.one(HOLDS), "frozen", "{when}\n{picture}");
        assert_eq!(yard.cli_pids().len(), opened, "{when}: CLIを開いた");
    };
    while banned() != WriteBan::Whole {
        waiting("付く前");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_secs(1));
    waiting("付いた後");

    yard.press("thaw");
    yard.finished("thaw");
    yard.until(STATES, "completed completed");
    assert_eq!((yard.arrivals("二番"), yard.arrivals("三番")), (1, 1));
    yard.check();
}
