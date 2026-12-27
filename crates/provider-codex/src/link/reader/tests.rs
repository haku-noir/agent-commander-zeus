//! 知らせの順番を細かく変えて、伝える合図の列を確かめる。基になる順番は、実物の見本と同じ。

use std::sync::Mutex;

use acz_provider_traits::ShellOrigin;

use super::*;
use crate::link::show::steps;

const WAIT: Duration = Duration::from_secs(5);

struct Talk {
    reader: CodexReader,
    now: Instant,
    /// 会話の記録の読み取りの代わり。渡された応答の番号と、次に返す答え。
    looked: Arc<Mutex<Vec<String>>>,
}

impl Talk {
    fn open(resumed: bool) -> Self {
        let looked = Arc::new(Mutex::new(Vec::new()));
        let seen = looked.clone();
        let next = std::sync::atomic::AtomicU64::new(100);
        let mut reader = CodexReader::new(Setup {
            new_token: Arc::new(move || {
                let n = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Token(u128::from(n + 1))
            }),
            env: EnvVars::default(),
            effort: None,
            quota: Arc::default(),
            ask_limit: Duration::from_secs(23 * 3_600),
            interrupt_limit: Duration::from_secs(10),
            steer_limit: WAIT,
            look: Box::new(move |_, _, _, turn| {
                seen.lock().unwrap().push(turn.into());
                Seen::Clean
            }),
        });
        let known = HashSet::from(["stock".to_string()]);
        reader.cover(known).unwrap();
        let thread = json!({ "id": "main", "path": "rollout-main.jsonl" });
        let opened = json!({ "thread": thread, "model": "m" });
        let (sender, _reply) = std::sync::mpsc::channel();
        let (id, _) = reader
            .rpc
            .request("thread/start", json!({}), Call::Open(sender));
        let reply = json!({ "id": id, "result": opened });
        reader.line(&reply.to_string(), Instant::now());
        reader.opened(&opened, resumed);
        Self {
            reader,
            now: Instant::now(),
            looked,
        }
    }

    fn new() -> Self {
        Self::open(false)
    }

    /// U1 が、応答 `t1` で始まったところまで進める。
    fn started() -> Self {
        let mut talk = Self::new();
        let id = talk.send(1);
        let steps = talk.steps(&[started(id, "t1"), turn("started", "t1", ""), user("t1", 1)]);
        assert_eq!(steps, ["began U1"]);
        talk
    }

    fn send(&mut self, n: u128) -> i64 {
        self.reader.start(Token(n), json!([]), 0).unwrap().0
    }

    fn steer(&mut self, n: u128) -> i64 {
        self.reader.steer(Token(n), json!([]), self.now).unwrap().0
    }

    fn hear(&mut self, lines: &[Value]) -> Out {
        let mut all = Out::default();
        for line in lines {
            let out = self.reader.line(&line.to_string(), self.now);
            all.signals.extend(out.signals);
            all.replies.extend(out.replies);
            all.close |= out.close;
        }
        all
    }

    fn steps(&mut self, lines: &[Value]) -> Vec<String> {
        steps(&self.hear(lines).signals)
    }

    fn after(&mut self, time: Duration) -> Vec<String> {
        steps(&self.reader.tick(self.now + time).signals)
    }

    fn allow(&mut self, id: i64) -> Vec<String> {
        let id = AskId(id.to_string());
        self.reader.answer(&id, &Verdict::Allow).unwrap()
    }
}

/// `turn/start` の返事。
fn started(id: i64, turn: &str) -> Value {
    json!({ "id": id, "result": { "turn": { "id": turn, "status": "inProgress" } } })
}

fn accepted(id: i64) -> Value {
    json!({ "id": id, "result": { "turnId": "t1" } })
}

fn refused(id: i64, message: &str) -> Value {
    json!({ "id": id, "error": { "code": -32600, "message": message } })
}

fn notice(method: &str, params: Value) -> Value {
    json!({ "method": method, "params": params })
}

fn turn_in(thread: &str, event: &str, id: &str, status: &str) -> Value {
    let turn = json!({ "id": id, "status": status, "error": null });
    notice(
        &format!("turn/{event}"),
        json!({ "threadId": thread, "turn": turn }),
    )
}

fn turn(event: &str, id: &str, status: &str) -> Value {
    turn_in("main", event, id, status)
}

fn done(id: &str) -> Value {
    turn("completed", id, "completed")
}

fn item_in(thread: &str, event: &str, turn: &str, item: Value) -> Value {
    notice(
        &format!("item/{event}"),
        json!({ "threadId": thread, "turnId": turn, "item": item }),
    )
}

fn user(turn: &str, n: u128) -> Value {
    let item = json!({ "type": "userMessage", "id": "m", "clientId": token_text(Token(n)) });
    item_in("main", "started", turn, item)
}

fn delta(turn: &str, text: &str) -> Value {
    notice(
        "item/agentMessage/delta",
        json!({ "threadId": "main", "turnId": turn, "itemId": "a", "delta": text }),
    )
}

fn command(id: &str, status: &str) -> Value {
    json!({ "type": "commandExecution", "id": id, "command": "ls", "cwd": "w", "status": status })
}

fn ask_in(thread: &str, id: i64, turn: &str, item: &str) -> Value {
    json!({ "id": id, "method": "item/commandExecution/requestApproval", "params": {
        "threadId": thread, "turnId": turn, "itemId": item, "command": "ls", "cwd": "w" } })
}

fn ask(id: i64, turn: &str, item: &str) -> Value {
    ask_in("main", id, turn, item)
}

fn used_in(thread: &str, turn: &str, total: i64, last: i64) -> Value {
    let count = |n: i64| json!({ "inputTokens": n, "outputTokens": 0, "totalTokens": n });
    let usage = json!({ "total": count(total), "last": count(last), "modelContextWindow": 900 });
    notice(
        "thread/tokenUsage/updated",
        json!({ "threadId": thread, "turnId": turn, "tokenUsage": usage }),
    )
}

fn used(turn: &str, total: i64, last: i64) -> Value {
    used_in("main", turn, total, last)
}

/// 数えた入力のトークン。
fn counted(out: &Out) -> Vec<i64> {
    let usages = out.signals.iter().filter_map(|signal| match signal {
        Signal::Output {
            item: Item::Usage(usage),
            ..
        } => usage.input_tokens,
        _ => None,
    });
    usages.collect()
}

#[test]
fn a_whole_answer_in_the_real_order() {
    let mut talk = Talk::started();
    let wrong = talk.steer(2);
    let right = talk.steer(3);
    assert_eq!(
        talk.steps(&[
            item_in("main", "started", "t1", command("c1", "inProgress")),
            refused(wrong, "expected active turn id `x` but found `t1`"),
            accepted(right),
            user("t1", 3),
            item_in("main", "completed", "t1", command("c1", "completed")),
            delta("t1", "答え"),
            item_in(
                "main",
                "completed",
                "t1",
                json!({ "type": "agentMessage", "id": "a", "text": "答え" })
            ),
            done("t1"),
        ]),
        [
            "U1: call shell",
            "steer U2 Refused(WrongTurn)",
            "steer U3 Accepted",
            "began U3",
            "U1: result NeverAsked",
            "U1: text 答え",
            "completed U1+U3",
        ]
    );
    assert_eq!(*talk.looked.lock().unwrap(), ["t1"]);
}

// ---- 使用量 ----

#[test]
fn usage_told_again_after_a_resume_is_not_counted_again() {
    // 会話を開いた直後に届く（`r-ctx` の順番と数）。
    let mut talk = Talk::open(true);
    assert!(counted(&talk.hear(&[used("old", 17_946, 17_946)])).is_empty());
    let id = talk.send(1);
    let out = talk.hear(&[
        started(id, "t1"),
        user("t1", 1),
        used("t1", 35_955, 18_009),
        done("t1"),
    ]);
    assert_eq!(counted(&out), [18_009]);

    // 開いた返事のすぐ後、口の側が受け取るより先に届く。
    let mut talk = Talk::open(true);
    (talk.reader.resumed, talk.reader.thread) = (false, String::new());
    let (sender, _reply) = std::sync::mpsc::channel();
    let open = Call::Open(sender);
    let (id, _) = talk.reader.rpc.request("thread/resume", json!({}), open);
    let reply = json!({ "id": id, "result": { "thread": { "id": "main" } } });
    let out = talk.hear(&[reply, used("old", 17_946, 17_946)]);
    assert!(counted(&out).is_empty());

    // `turn/start` を書いた後、返事の前に届く（`r-prompt` の順番と数）。
    let mut talk = Talk::open(true);
    let id = talk.send(1);
    let out = talk.hear(&[used("old", 17_966, 17_966)]);
    assert!(counted(&out).is_empty());
    // 前の応答の番号を、今の入力のものと取り違えない。
    let out = talk.hear(&[
        started(id, "t1"),
        user("t1", 1),
        used("t1", 35_967, 18_001),
        done("t1"),
        // 終わった後に届くものは、この応答の分として数える。
        used("t1", 36_000, 33),
    ]);
    assert_eq!(counted(&out), [18_001, 33]);
}

#[test]
fn usage_is_counted_even_when_nothing_was_told_again() {
    // 再開で届け直されなければ、最初は、直近の分だけを数える。
    let mut talk = Talk::open(true);
    let id = talk.send(1);
    let out = talk.hear(&[
        started(id, "t1"),
        used("t1", 35_000, 500),
        used("t1", 35_700, 700),
    ]);
    assert_eq!(counted(&out), [500, 700]);
    // 新しい会話では、累計がそのまま今回の分。別のエージェントの分も数える。
    let mut talk = Talk::started();
    let out = talk.hear(&[used("t1", 300, 100), used_in("child", "x", 40, 40)]);
    assert_eq!(counted(&out), [300, 40]);
}

// ---- 返事と知らせの行き違い ----

#[test]
fn notices_that_overtake_the_reply_are_kept_for_it() {
    let mut talk = Talk::new();
    let id = talk.send(1);
    // 入力の番号がまだ出ないので、誰のものか決めずに待つ。
    let early = [
        turn("started", "t1", ""),
        delta("t1", "a"),
        ask(7, "t1", "c1"),
        done("t1"),
    ];
    assert!(talk.steps(&early).is_empty());
    assert_eq!(
        talk.steps(&[started(id, "t1")]),
        ["U1: text a", "U1: ask shell", "ask-gone", "completed U1"]
    );
    // 続けて使える。
    let id = talk.send(2);
    assert_eq!(
        talk.steps(&[started(id, "t2"), user("t2", 2), done("t2")]),
        ["began U2", "completed U2"]
    );
}

#[test]
fn the_number_of_the_input_settles_it_without_the_reply() {
    let mut talk = Talk::new();
    let id = talk.send(1);
    assert_eq!(
        talk.steps(&[
            turn("started", "t1", ""),
            user("t1", 1),
            delta("t1", "a"),
            // 後から来た返事は、もう分かっていること。
            started(id, "t1"),
            delta("t1", "b"),
            done("t1"),
        ]),
        ["began U1", "U1: text a", "U1: text b", "completed U1"]
    );
    // 終わった後に来た返事が、次の入力を乱さない。
    let late = talk.send(2);
    let steps = talk.steps(&[turn("started", "t2", ""), user("t2", 2), done("t2")]);
    assert_eq!(steps, ["began U2", "completed U2"]);
    let id = talk.send(3);
    assert_eq!(
        talk.steps(&[
            started(late, "t2"),
            started(id, "t3"),
            user("t3", 3),
            done("t3")
        ]),
        ["began U3", "completed U3"]
    );
}

#[test]
fn an_answer_whose_reply_never_comes_still_ends() {
    let mut talk = Talk::new();
    talk.send(1);
    talk.hear(&[turn("started", "t1", ""), done("t1")]);
    assert_eq!(talk.reader.next_deadline(), Some(talk.now + WAIT));
    assert!(talk.after(WAIT / 2).is_empty());
    assert_eq!(talk.after(WAIT), ["completed U1"]);
}

#[test]
fn a_refused_start_is_the_end_of_that_input() {
    let mut talk = Talk::new();
    let id = talk.send(1);
    assert_eq!(
        talk.steps(&[refused(id, "bad request")]),
        ["broken U1 Failed"]
    );
    let limit = json!({ "id": talk.send(2), "error": { "code": -32000, "message": "limit",
        "data": { "codexErrorInfo": "usageLimitExceeded" } } });
    assert_eq!(talk.steps(&[limit]), ["broken U2 Limit"]);
    // 進み始めたと分かった後の誤りの返事では、終わらせない。
    let id = talk.send(3);
    assert_eq!(
        talk.steps(&[user("t3", 3), refused(id, "?"), done("t3")]),
        ["began U3", "completed U3"]
    );
}

#[test]
fn an_interrupt_waits_for_the_number_of_the_answer() {
    for first in [true, false] {
        let mut talk = Talk::new();
        let id = talk.send(1);
        assert_eq!(talk.reader.interrupt(talk.now), Ok(None));
        // 番号が、返事で分かっても、知らせで分かっても、そこで求める。
        let line = if first {
            started(id, "t1")
        } else {
            user("t1", 1)
        };
        let out = talk.hear(&[line]);
        assert!(out.replies[0].contains("turn/interrupt") && out.replies[0].contains("t1"));
        let steps = talk.steps(&[turn("completed", "t1", "interrupted")]);
        assert_eq!(steps, ["broken U1 Interrupted"]);
        assert_eq!(talk.reader.next_deadline(), None);
    }
}

// ---- 差し込み ----

#[test]
fn an_end_waits_for_the_answers_to_the_steers() {
    // 断られたと分かれば、待ちに戻せる。その間に届いたものは、終わりの後に渡す。
    let mut talk = Talk::started();
    let id = talk.steer(2);
    let late = item_in("main", "completed", "t1", command("c1", "completed"));
    assert!(talk.steps(&[done("t1"), late]).is_empty());
    assert_eq!(
        talk.reader.steer(Token(3), json!([]), talk.now),
        Err(Unwritten::NotAnswering)
    );
    assert_eq!(
        talk.steps(&[refused(id, "no active turn to steer")]),
        [
            "steer U2 Refused(NotAnswering)",
            "completed U1",
            "U1 late: result NeverAsked"
        ]
    );

    // 預かったのに、読まれないまま終わった。
    let mut talk = Talk::started();
    let id = talk.steer(2);
    assert_eq!(
        talk.steps(&[done("t1"), accepted(id)]),
        ["steer U2 Accepted", "steer U2 NoAnswer", "completed U1"]
    );
    // 後の応答で読まれたと分かれば、一度だけ伝える。
    assert_eq!(
        talk.steps(&[
            turn("started", "t2", ""),
            user("t2", 2),
            user("t2", 2),
            done("t2")
        ]),
        ["self-began S101", "began U2", "completed S101"].map(|s| s.replace("S101", "S1"))
    );

    // 返事が来ない。
    let mut talk = Talk::started();
    talk.steer(2);
    assert!(talk.steps(&[done("t1")]).is_empty());
    assert_eq!(talk.after(WAIT), ["steer U2 NoAnswer", "completed U1"]);
}

#[test]
fn an_interrupt_with_a_steer_left_over_closes_the_process() {
    for (left, close) in [(true, true), (false, false)] {
        let mut talk = Talk::started();
        if left {
            let id = talk.steer(2);
            talk.hear(&[accepted(id)]);
        }
        talk.reader.interrupt(talk.now).unwrap();
        let out = talk.hear(&[turn("completed", "t1", "interrupted")]);
        assert_eq!(out.close, close);
    }
}

// ---- MCP ----

fn mcp(name: &str, status: &str) -> Value {
    notice(
        "mcpServer/startupStatus/updated",
        json!({ "threadId": "main", "name": name, "status": status }),
    )
}

#[test]
fn a_server_that_starts_before_the_check_is_remembered() {
    let looked = |lines: &[Value]| {
        let mut talk = Talk::new();
        (talk.reader.covered, talk.reader.met) = (None, Vec::new());
        assert!(talk.steps(lines).is_empty());
        talk.reader.cover(HashSet::from(["stock".to_string()]))
    };
    assert!(looked(&[mcp("stock", "starting"), mcp("stock", "ready")]).is_ok());
    assert!(looked(&[mcp("hidden", "failed")]).is_ok());
    let why = looked(&[mcp("stock", "ready"), mcp("hidden", "starting")]).unwrap_err();
    assert!(why.contains("hidden"), "{why}");
    // 確かめた後に現れたもの。
    let mut talk = Talk::new();
    let out = talk.hear(&[
        mcp("stock", "ready"),
        mcp("hidden", "ready"),
        mcp("hidden", "ready"),
    ]);
    assert_eq!(steps(&out.signals), ["warning"]);
    assert!(out.close);
}

fn elicit(id: i64, arguments: Value, fields: Value) -> Value {
    json!({ "id": id, "method": "mcpServer/elicitation/request", "params": {
        "threadId": "main", "turnId": "t1", "serverName": "stock", "mode": "form",
        "requestedSchema": { "type": "object", "properties": fields },
        "_meta": { "tool_name": "read", "tool_params": arguments } } })
}

#[test]
fn a_server_question_finds_its_call() {
    let call = |id: &str, item: &str| {
        let call = json!({ "type": "mcpToolCall", "id": id, "server": "stock", "tool": "read",
                           "arguments": { "item": item }, "status": "inProgress" });
        item_in("main", "started", "t1", call)
    };
    let call_id = |out: &Out| match out.signals.as_slice() {
        [Signal::Ask(ask)] => ask.call_id.clone(),
        other => panic!("{other:?}"),
    };
    let mut talk = Talk::started();
    talk.hear(&[call("m1", "a"), call("m2", "b")]);
    let out = talk.hear(&[elicit(1, json!({ "item": "b" }), json!({}))]);
    assert_eq!(call_id(&out), "m2");
    assert!(talk.allow(1)[0].contains(r#""action":"accept""#));
    // 同じ呼び出しが並んでいれば、どれかを決めつけない。それでも尋ねる。
    talk.hear(&[call("m3", "a")]);
    let out = talk.hear(&[elicit(2, json!({ "item": "a" }), json!({}))]);
    assert_eq!(call_id(&out), "");
    // 利用者に書かせる問い合わせには、答えられない。断って、記録に残す。
    let out = talk.hear(&[elicit(
        3,
        json!({}),
        json!({ "name": { "type": "string" } }),
    )]);
    assert_eq!(
        steps(&out.signals),
        ["unknown mcpServer/elicitation/request"]
    );
    assert!(out.replies[0].contains("decline"));
}

// ---- 許可 ----

#[test]
fn running_again_outside_is_a_new_question() {
    let mut talk = Talk::started();
    talk.hear(&[
        item_in("main", "started", "t1", command("c1", "inProgress")),
        ask(1, "t1", "c1"),
    ]);
    assert!(talk.allow(1)[0].contains("accept"));
    // 囲いの中で失敗し、同じ呼び出しのまま、外で動かしたいと求めてきた。
    let mut outside = ask(2, "t1", "c1");
    outside["params"]["reason"] = json!("外で動かす");
    let out = talk.hear(&[outside]);
    assert!(out.replies.is_empty());
    let [Signal::Ask(ask)] = out.signals.as_slice() else {
        panic!("{:?}", out.signals)
    };
    assert_eq!(ask.outside.as_deref(), Some("外で動かす"));
}

/// 中断を求めた後に届いた問い合わせは、渡さない。渡すと、規則が自動で許可し、止めたはずの道具が動く。
/// 取り下げを伝える前に終わりが届いても、取り下げが先。二度は伝えない。
#[test]
fn a_question_is_taken_back_before_the_end_is_told() {
    let mut talk = Talk::started();
    talk.hear(&[ask(1, "t1", "c1")]);
    talk.reader.interrupt(talk.now).unwrap();
    assert_eq!(
        talk.steps(&[turn("completed", "t1", "interrupted")]),
        ["ask-gone", "broken U1 Interrupted"]
    );
    assert!(talk.reader.give_up_asks().signals.is_empty());
}

#[test]
fn a_question_after_the_interrupt_is_refused_on_the_spot() {
    let mut talk = Talk::started();
    talk.hear(&[ask(1, "t1", "c1"), ask(2, "t1", "c2")]);
    talk.allow(1);
    assert!(talk.reader.interrupt(talk.now).unwrap().is_some());
    // 求めた時点で、もう答えられない。
    let id = AskId("2".into());
    assert!(talk.reader.answer(&id, &Verdict::Allow).is_none());
    let out = talk.reader.give_up_asks();
    assert_eq!(steps(&out.signals), ["ask-gone"]);
    assert!(out.replies[0].contains("decline"));
    // 前に許可した同じ呼び出しでも、許可で返さない。MCP も同じ。
    for line in [
        ask(3, "t1", "c1"),
        ask(4, "t1", "c3"),
        elicit(5, json!({}), json!({})),
    ] {
        let out = talk.hear(&[line]);
        assert!(out.signals.is_empty(), "{:?}", out.signals);
        assert!(out.replies[0].contains("decline"));
    }
    // 別のエージェントの分は、渡し続ける。応答が終わっても残る。
    assert_eq!(
        talk.steps(&[ask_in("child", 6, "k1", "k")]),
        ["U1: ask shell"]
    );
    let ended = |id: &str| item_in("main", "completed", "t1", command(id, "declined"));
    assert_eq!(
        talk.steps(&[
            ended("c1"),
            ended("c2"),
            ended("c3"),
            turn("completed", "t1", "interrupted")
        ]),
        [
            "U1: result Denied",
            "U1: result Denied",
            "U1: result Denied",
            "broken U1 Interrupted"
        ]
    );
    assert!(talk.allow(6)[0].contains("accept"));
    // 次の応答では、また尋ねる。
    let id = talk.send(2);
    assert_eq!(
        talk.steps(&[started(id, "t2"), ask(7, "t2", "c4")]),
        ["U2: ask shell"]
    );
    // 応答の番号が分かる前に求めた中断でも同じ。
    let mut talk = Talk::new();
    let id = talk.send(1);
    talk.reader.interrupt(talk.now).unwrap();
    let out = talk.hear(&[started(id, "t1"), ask(8, "t1", "c1")]);
    assert!(out.signals.is_empty());
    assert!(out.replies.iter().any(|line| line.contains("decline")));
}

#[test]
fn a_permission_that_gives_more_than_it_shows_is_unknown() {
    let act = |fields: Value| {
        let mut request = ask(1, "t1", "c1");
        for (key, value) in fields.as_object().unwrap() {
            request["params"][key] = value.clone();
        }
        let out = Talk::started().hear(&[request]);
        match out.signals.as_slice() {
            [Signal::Ask(ask)] => ask.act.clone(),
            other => panic!("{other:?}"),
        }
    };
    assert_ne!(act(json!({})), ToolAct::Unknown);
    for fields in [
        json!({ "additionalPermissions": { "network": true } }),
        json!({ "networkApprovalContext": { "host": "example.invalid" } }),
        json!({ "command": null }),
        json!({ "command": "powershell -EncodedCommand AAAA" }),
    ] {
        assert_eq!(act(fields.clone()), ToolAct::Unknown, "{fields}");
    }

    let mut talk = Talk::started();
    let change = json!({ "type": "fileChange", "id": "f1",
                         "changes": [{ "path": "a", "kind": { "type": "add" } }] });
    talk.hear(&[item_in("main", "started", "t1", change)]);
    for (id, root, known) in [(1, Value::Null, true), (2, json!("w"), false)] {
        let request = json!({ "id": id, "method": "item/fileChange/requestApproval", "params": {
            "threadId": "main", "turnId": "t1", "itemId": "f1", "grantRoot": root } });
        let out = talk.hear(&[request]);
        // 書く中身は求めにないので、項目の変更を足して渡す
        assert!(matches!(out.signals.as_slice(),
            [Signal::Ask(ask)] if (ask.act != ToolAct::Unknown) == known
                && ask.raw["changes"][0]["path"].is_string() == known));
    }
}

#[test]
fn requests_with_no_way_to_answer_are_refused_and_recorded() {
    let mut talk = Talk::started();
    for (method, reply) in [
        ("item/permissions/requestApproval", r#""permissions":{}"#),
        ("item/tool/requestUserInput", "error"),
        ("execCommandApproval", "error"),
        ("brand/new", "error"),
    ] {
        let out = talk.hear(&[json!({ "id": 5, "method": method, "params": {} })]);
        assert_eq!(steps(&out.signals), [format!("unknown {method}")]);
        assert!(
            out.replies[0].contains(reply),
            "{method}: {:?}",
            out.replies
        );
    }
}

#[test]
fn a_question_is_dropped_when_codex_takes_it_back() {
    let mut talk = Talk::started();
    let back = |id: i64| {
        notice(
            "serverRequest/resolved",
            json!({ "threadId": "main", "requestId": id }),
        )
    };
    assert_eq!(
        talk.steps(&[ask(1, "t1", "c1"), back(1), ask(2, "t1", "c2")]),
        ["U1: ask shell", "ask-gone", "U1: ask shell"]
    );
    // 答えた後にも届く。
    talk.allow(2);
    assert!(talk.steps(&[back(2)]).is_empty());
    // 長く答えがなければ、拒否で答える。
    talk.hear(&[ask(3, "t1", "c3")]);
    let out = talk.reader.tick(talk.now + Duration::from_secs(23 * 3_600));
    assert_eq!(steps(&out.signals), ["ask-gone"]);
    assert!(out.replies[0].contains("decline"));
}

// ---- 別のエージェント ----

#[test]
fn another_agent_neither_ends_the_answer_nor_goes_unheard() {
    let mut talk = Talk::started();
    let said = json!({ "type": "agentMessage", "id": "x", "text": "下" });
    assert_eq!(
        talk.steps(&[
            turn_in("child", "started", "k1", ""),
            item_in("child", "started", "k1", command("c1", "inProgress")),
            ask_in("child", 1, "k1", "c1"),
            item_in("child", "completed", "k1", said),
            turn_in("child", "completed", "k1", "completed"),
            done("t1"),
        ]),
        [
            "U1: call shell",
            "U1: ask shell",
            "U1: nested 下",
            "completed U1",
        ]
    );
    // 親の応答が終わっても、答えられる。結果も届く。
    talk.allow(1);
    assert_eq!(
        talk.steps(&[item_in(
            "child",
            "completed",
            "k1",
            command("c1", "completed")
        )]),
        ["U1 late: result Allowed"]
    );
}

#[test]
fn tools_that_never_ended_are_forgotten_with_their_answer() {
    let mut talk = Talk::started();
    talk.hear(&[
        item_in("main", "started", "t1", command("c1", "inProgress")),
        item_in("main", "started", "t1", command("c2", "inProgress")),
        item_in("child", "started", "k1", command("c1", "inProgress")),
        ask(1, "t1", "c1"),
    ]);
    talk.allow(1);
    talk.hear(&[turn("completed", "t1", "interrupted")]);
    let left: Vec<&String> = talk.reader.items.keys().collect();
    assert_eq!(left.len(), 1);
    assert!(left[0].contains("child"));
    // 終わった後に届く結果の扱いは、変わらない。
    assert_eq!(
        talk.steps(&[item_in("main", "completed", "t1", command("c1", "failed"))]),
        ["U1 late: result Allowed"]
    );
}

// ---- 終わり方と、そのほかの知らせ ----

#[test]
fn the_ends_are_told_apart() {
    let failed = |info: Value| {
        let mut line = turn("completed", "t1", "failed");
        line["params"]["turn"]["error"] = json!({ "message": "x", "codexErrorInfo": info });
        line
    };
    for (info, want) in [
        (json!("usageLimitExceeded"), "broken U1 Limit"),
        (json!("sessionBudgetExceeded"), "broken U1 Limit"),
        (json!("rateLimitExceeded"), "broken U1 Limit"),
        (json!("serverOverloaded"), "broken U1 Failed"),
        (json!("cyberPolicy"), "broken U1 Safety"),
        (json!("contextWindowExceeded"), "broken U1 Failed"),
        (
            json!({ "httpConnectionFailed": { "httpStatusCode": 503 } }),
            "broken U1 Failed",
        ),
        (Value::Null, "broken U1 Failed"),
    ] {
        assert_eq!(
            Talk::started().steps(&[failed(info.clone())]),
            [want],
            "{info}"
        );
    }
    // わけが、先に届いた誤りの知らせにだけある。
    let error = |retry: bool| {
        let error = json!({ "message": "x", "codexErrorInfo": "usageLimitExceeded" });
        notice(
            "error",
            json!({ "threadId": "main", "turnId": "t1", "error": error, "willRetry": retry }),
        )
    };
    let end = turn("completed", "t1", "failed");
    let steps = Talk::started().steps(&[error(false), end.clone()]);
    assert_eq!(steps, ["broken U1 Limit"]);
    // やり直すと言っているものは、終わりのわけにしない。
    let steps = Talk::started().steps(&[error(true), end]);
    assert_eq!(steps, ["warning", "broken U1 Failed"]);
}

#[test]
fn a_long_reason_is_cut() {
    let mut talk = Talk::started();
    let message = "あ".repeat(5_000);
    talk.reader.setup.look = Box::new(move |_, _, _, _| {
        Seen::Stopped(json!({ "message": message, "codex_error_info": "cyber_policy" }))
    });
    let out = talk.hear(&[done("t1")]);
    let [
        Signal::Broken {
            why: Break::Safety { message },
            ..
        },
    ] = out.signals.as_slice()
    else {
        panic!("{:?}", out.signals)
    };
    assert!(message.len() <= 2 * 1024 && message.starts_with('あ'));
}

#[test]
fn compaction_and_unknown_notices_are_passed_on() {
    let mut talk = Talk::started();
    let compact = |event: &str, status: Value| {
        let item = json!({ "type": "contextCompaction", "id": "z", "status": status });
        item_in("main", event, "t1", item)
    };
    assert_eq!(
        talk.steps(&[
            compact("started", Value::Null),
            compact("completed", Value::Null),
            compact("started", Value::Null),
            compact("completed", json!("failed")),
            notice("brand/new", json!({ "x": 1 })),
            item_in(
                "main",
                "started",
                "t1",
                json!({ "type": "novelty", "id": "n" })
            ),
            notice("turn/diff/updated", json!({ "threadId": "main" })),
        ]),
        [
            "compaction Started",
            "compaction Completed",
            "compaction Started",
            "compaction Failed",
            "unknown brand/new",
            "unknown item/novelty",
        ]
    );
    let out = talk.reader.line("not json", talk.now);
    assert_eq!(steps(&out.signals), ["unknown text"]);
}

#[test]
fn only_what_follows_the_input_counts_as_having_spoken() {
    let exit = || Exit {
        code: Some(1),
        closed: false,
        complete: true,
        stderr: String::new(),
    };
    let end = |lines: &[Value]| {
        let mut talk = Talk::new();
        talk.send(1);
        talk.hear(lines);
        steps(&talk.reader.exit(exit()).signals).pop().unwrap()
    };
    let warning = notice("configWarning", json!({ "summary": "x" }));
    assert_eq!(end(&[]), "exited U1 silent");
    assert_eq!(end(&[mcp("stock", "ready"), warning]), "exited U1 silent");
    assert_eq!(end(&[turn("started", "t1", "")]), "exited U1");
    assert_eq!(end(&[json!({ "id": 999, "result": {} })]), "exited U1");
    let mut talk = Talk::new();
    let id = talk.send(1);
    talk.hear(&[started(id, "t1")]);
    assert_eq!(steps(&talk.reader.exit(exit()).signals), ["exited U1"]);
    // こちらが止めたか、中断を求めた。読んだ後に、出す前に止まっただけかもしれない。
    let mut talk = Talk::new();
    talk.send(1);
    let closed = Exit {
        closed: true,
        ..exit()
    };
    assert_eq!(
        steps(&talk.reader.exit(closed).signals),
        ["exited U1 closed"]
    );
    let mut talk = Talk::new();
    talk.send(1);
    talk.reader.interrupt(talk.now).unwrap();
    assert_eq!(steps(&talk.reader.exit(exit()).signals), ["exited U1"]);
    // 返事を待つ間に終わった。取っておいた分も、伝えてから終わる。
    let mut talk = Talk::new();
    talk.send(1);
    talk.hear(&[turn("started", "t1", ""), delta("t1", "a"), done("t1")]);
    assert_eq!(
        steps(&talk.reader.exit(exit()).signals),
        ["U1: text a", "completed U1", "exited -"]
    );
}

// ---- 応答の外に残っているもの ----

impl Talk {
    fn left(&mut self, lines: &[Value]) -> Vec<String> {
        let shown = self.hear(lines).signals;
        let shown = shown.iter().map(crate::link::show::show);
        shown.filter(|s| s.starts_with("background")).collect()
    }

    fn watched() -> Self {
        let mut talk = Self::started();
        let first = talk.reader.begin_left();
        assert_eq!(first.signals, [Signal::Background(Leftover::NOTHING)]);
        talk
    }
}

/// 見本の順番：裏に回したコマンドは、応答が終わっても続き、前の応答の番号のまま終わる
#[test]
fn a_command_left_running_is_counted_until_it_ends() {
    let mut talk = Talk::watched();
    let begin = |id: &str| item_in("main", "started", "t1", command(id, "inProgress"));
    let end = |id: &str| item_in("main", "completed", "t1", command(id, "completed"));
    // 応答の中の道具は数えない
    let lines = [begin("a"), end("a"), begin("b"), begin("c")];
    assert!(talk.left(&lines).is_empty());
    assert_eq!(talk.left(&[done("t1")]), ["background 2"]);
    assert_eq!(
        talk.left(&[end("b"), end("c")]),
        ["background 1", "background 0"]
    );
}

/// 途中で終わった応答のコマンドと、裏に回せない道具は、動いているか分からない
#[test]
fn what_never_said_it_ended_is_not_taken_for_nothing() {
    let mcp = json!({ "type": "mcpToolCall", "id": "m", "server": "stock", "tool": "read",
                      "status": "inProgress" });
    for (item, status) in [
        (command("a", "inProgress"), "interrupted"),
        (mcp.clone(), "completed"),
    ] {
        let mut talk = Talk::watched();
        let begin = item_in("main", "started", "t1", item.clone());
        assert!(talk.left(&[begin]).is_empty());
        assert_eq!(
            talk.left(&[turn("completed", "t1", status)]),
            ["background ?"]
        );
        let end = item_in("main", "completed", "t1", item);
        assert_eq!(talk.left(&[end]), ["background 0"]);
    }
}

/// 別のエージェントは、応答が終わっても、自分の会話で続く
#[test]
fn another_agent_that_goes_on_is_counted() {
    let mut talk = Talk::watched();
    let lines = [
        turn_in("child", "started", "k1", ""),
        item_in("child", "started", "k1", command("c1", "inProgress")),
    ];
    assert_eq!(
        talk.left(&lines),
        ["background 1"],
        "中の道具は、重ねて数えない"
    );
    assert!(talk.left(&[done("t1")]).is_empty());
    let end = turn_in("child", "completed", "k1", "completed");
    assert!(talk.left(&[end]).is_empty(), "裏に回したコマンドが残る");
    let last = item_in("child", "completed", "k1", command("c1", "completed"));
    assert_eq!(talk.left(&[last]), ["background 0"]);
}

/// 問い合わせに作業場所がなければ、同じ会話の、同じ応答の、同じ項目のものを使う。
#[test]
fn a_question_takes_its_place_from_its_own_item() {
    let place = |thread: &str, turn: &str, item: &str, cwd: Value| {
        let mut talk = Talk::started();
        talk.hear(&[item_in(
            "main",
            "started",
            "t1",
            command("c1", "inProgress"),
        )]);
        let mut question = ask_in(thread, 1, turn, item);
        question["params"]["cwd"] = cwd;
        let out = talk.hear(&[question]);
        let [Signal::Ask(ask)] = out.signals.as_slice() else {
            panic!("{:?}", out.signals)
        };
        match &ask.act {
            ToolAct::Shell { cwd, .. } => cwd.clone(),
            other => panic!("{other:?}"),
        }
    };
    let at = |path: &str| ShellOrigin::Directory(path.into());
    assert_eq!(place("main", "t1", "c1", Value::Null), at("w"));
    // 問い合わせにあれば、そちらを使う。
    assert_eq!(place("main", "t1", "c1", json!("lib")), at("lib"));
    for (thread, turn, item) in [
        ("child", "t1", "c1"),
        ("main", "t0", "c1"),
        ("main", "t1", "c2"),
    ] {
        assert_eq!(
            place(thread, turn, item, Value::Null),
            ShellOrigin::Unknown,
            "{thread} {turn} {item}"
        );
    }
}
