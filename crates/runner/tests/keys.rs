//! 開くたびに作る会話の鍵と、許可の判断に伝える出来事。

mod common;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use acz_provider_traits::link::{Ask, Item, Permission, ToolAct};
use acz_rules::{Stopper, ThreadId};
use acz_runner::{Gate, Heard, Opening, Request, Ruling};
use acz_store::Ulid;
use serde_json::json;

use common::play::*;
use common::puppet::{Did, Stage, exited};
use common::*;

/// 今使える鍵。捨てられたら消える。
#[derive(Clone, Default)]
struct Keys(Arc<Mutex<(u32, BTreeSet<String>)>>);

struct Kept(Keys, String);

impl Drop for Kept {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().1.remove(&self.1);
    }
}

impl Keys {
    fn opening(&self) -> Opening {
        let mut all = self.0.lock().unwrap();
        all.0 += 1;
        let key = format!("made-up-key-{:04}", all.0);
        all.1.insert(key.clone());
        Opening {
            env: vec![("ACZ_TOKEN".into(), key.clone())],
            keep: Some(Box::new(Kept(self.clone(), key))),
        }
    }

    fn now(&self) -> String {
        let all = self.0.lock().unwrap();
        all.1.iter().cloned().collect::<Vec<_>>().join(" ")
    }

    #[track_caller]
    fn until(&self, want: &str) {
        let end = std::time::Instant::now() + LIMIT;
        while self.now() != want {
            assert!(std::time::Instant::now() < end, "{} / {want}", self.now());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

fn key_of(stage: &Stage) -> String {
    let mut keys = stage.env.iter().filter(|(name, _)| *name == "ACZ_TOKEN");
    let key = keys.next().unwrap().1.to_string();
    assert!(keys.next().is_none());
    key
}

/// 鍵は、開くたびに替わる。前の接続の終わりで無効になるのは、前の鍵だけ。どこにも残らない
#[test]
fn a_key_lives_as_long_as_its_process_and_is_never_shown() {
    let keys = Keys::default();
    let model = Arc::new(Mutex::new("m1".to_string()));
    let play = play_with(|setup| {
        let (keys, model) = (keys.clone(), model.clone());
        setup.scene.opening = Box::new(move || keys.opening());
        setup.scene.prepare = Box::new(move |_, mut open| {
            open.model = Some(model.lock().unwrap().clone());
            Ok(open)
        });
    });
    let (stage, first) = play.answering();
    let old = key_of(&stage);
    // 分かれて届いても、道具の引数、結果、尋ねる内容にあっても、残さない
    stage.text(first, &format!("鍵は {}", &old[..9]));
    stage.text(first, &format!("{} です。", &old[9..]));
    let (call_id, name) = ("c1".to_string(), "Bash".to_string());
    let input = json!({ "command": format!("echo {old}") });
    let act = ToolAct::Unknown;
    stage.output(
        first,
        false,
        Item::ToolCall {
            call_id: call_id.clone(),
            name,
            input: input.clone(),
            act,
        },
    );
    let result = Item::ToolResult {
        call_id,
        output: json!(old),
        failed: Some(false),
        permission: Permission::Allowed,
    };
    stage.output(first, false, result);
    stage.ask_with("q1", Some(first), input);
    let approval = waiting_approval(&play.place);
    play.runner.answer(A, approval, false, None).unwrap();
    assert_eq!(stage.did(), Did::Answered("q1".into(), false));
    // 同じ接続を使う間は、同じ鍵
    stage.completed(first);
    say(&play.runner, A, "二");
    stage.completed(stage.sent("二"));
    play.until_states("completed completed");
    assert_eq!(keys.now(), old);

    *model.lock().unwrap() = "m2".into();
    say(&play.runner, A, "三");
    assert_eq!(stage.did(), Did::Closed);
    let stage = play.stage();
    let new = key_of(&stage);
    assert_ne!(old, new);
    let third = stage.sent("三");
    assert_eq!(keys.now(), new, "前の鍵だけが無効になる");
    stage.text(third, &format!("{new} です。"));
    stage.completed(third);
    play.until_states("completed completed completed");

    let all = "SELECT group_concat(x) FROM (
        SELECT ifnull(text, '') || ifnull(data, '') AS x FROM events
        UNION ALL SELECT subject FROM approvals UNION ALL SELECT body FROM notifications)";
    let all = play.place.one(all);
    assert!(
        all.contains("[伏せた値]") && !all.contains("made-up-key"),
        "{all}"
    );
    // プロセスが自分から終わっても、無効になる
    stage.tell(exited(None, false));
    keys.until("");
    play.finish();
}

/// 開けなかったときと、開いている間に止めたときも、鍵を残さない
#[test]
fn a_key_of_a_process_that_never_opened_is_dropped() {
    let keys = Keys::default();
    let play = play_with(|setup| {
        let keys = keys.clone();
        setup.scene.opening = Box::new(move || keys.opening());
    });
    play.puppet.next_open_fails("架空の誤り");
    say(&play.runner, A, "一");
    play.place.until(HOLDS, "cannot_start");
    keys.until("");

    let gate = play.puppet.hold_opening();
    say(&play.runner, B, "一");
    gate.wait_opening();
    assert_eq!(keys.now(), "made-up-key-0002");
    let request = Request {
        id: Ulid::from_number(77),
        name: "stop".into(),
        caller: "acz:browser/1".into(),
        input: json!({}),
    };
    play.runner
        .stop(B, Stopper::User, request)
        .unwrap()
        .unwrap();
    gate.open();
    // 開いたものは受け持つので、鍵もその間だけ残る。閉じれば無効になる
    let stage = play.stage();
    assert_eq!(keys.now(), key_of(&stage));
    play.runner.close();
    keys.until("");
}

#[derive(Clone, Default)]
struct Ears(Arc<Mutex<Vec<String>>>);

impl Gate for Ears {
    fn rule(&self, _: ThreadId, ask: &Ask) -> Ruling {
        self.0.lock().unwrap().push(format!("ask {}", ask.id.0));
        Ruling::Allow
    }

    fn hear(&self, who: ThreadId, heard: Heard<'_>) {
        let words = match heard {
            Heard::Opened { resumed, .. } => format!("opened {resumed}"),
            Heard::Tool(Item::ToolCall { call_id, .. }) => format!("call {call_id}"),
            Heard::Tool(_) => "result".into(),
            Heard::AnswerEnded => "ended".into(),
            Heard::Closed => "closed".into(),
        };
        assert_eq!(who, A);
        self.0.lock().unwrap().push(words);
    }
}

/// 許可の判断は、道具の呼び出しと結果を、問い合わせと同じ順番で知る
#[test]
fn the_gate_hears_what_happens_in_order() {
    let ears = Ears::default();
    let play = play_with(|setup| setup.gate = Arc::new(ears.clone()));
    let (stage, token) = play.answering();
    let call = |id: &str| Item::ToolCall {
        call_id: id.into(),
        name: "Bash".into(),
        input: json!({}),
        act: ToolAct::Unknown,
    };
    stage.output(token, false, call("c1"));
    stage.ask("q1", Some(token));
    assert_eq!(stage.did(), Did::Answered("q1".into(), true));
    let result = Item::ToolResult {
        call_id: "c1".into(),
        output: json!("ok"),
        failed: Some(false),
        permission: Permission::Allowed,
    };
    stage.output(token, false, result);
    stage.text(token, "済んだ。");
    stage.completed(token);
    play.until_states("completed");
    stage.tell(exited(None, false));
    say(&play.runner, A, "二");
    let stage = play.stage();
    stage.completed(stage.sent("二"));
    play.until_states("completed completed");
    play.finish();
    let heard = ears.0.lock().unwrap().join(", ");
    let first = "opened false, call c1, call q1, ask q1, result, ended, closed, opened true, ended";
    assert_eq!(heard, first);
}
