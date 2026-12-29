//! WMHとKBPで決まったことを、待っている会話に届ける（11章「変化を入力にする」）。偽の `wmh` と `kbp` を、本当に起動する。

mod common;

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use acz_fake_provider::binary;
use acz_fake_provider::harness::Folder;
use acz_fake_provider::peer::{calls, script};
use acz_os_platform::end_children_with_me;
use acz_provider_traits::link::Aside;
use acz_rules::ThreadId;
use acz_runner::{AskAlways, Parts, PrepareError, Ready, Runner, Scene, ToPrepare, Waits};
use acz_server::desk::changes::Changes;
use acz_server::desk::feed::{Feed, Feeds, Rhythm, Round};
use acz_server::desk::peers::{Peers, Product, Setup};
use acz_server::desk::reopen::Reopener;
use acz_server::desk::talks::Talks;
use acz_store::{DataRoot, Programs, Reader, Ulid};
use serde_json::{Value, json};

use common::Desk;

const LIMIT: Duration = Duration::from_secs(60);
const USER: &str = "wmh:actor/00000000000000000000000001";
const AUTOMATION: &str = "wmh:actor/00000000000000000000000009";
const ME: &str = "wmh:actor/0000000000000000000000000A";
const OTHER: &str = "wmh:actor/0000000000000000000000000B";
const Q: &str = "wmh:question/00000000000000000000000071";
const Q2: &str = "wmh:question/00000000000000000000000072";
const R: &str = "wmh:report/00000000000000000000000073";
const P: &str = "kbp:proposal/00000000000000000000000074";
const TASK: &str = "wmh:task/00000000000000000000000075";
const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;

const POSITION: &str = "SELECT ifnull(group_concat(product || position, ' '), '-')
    FROM (SELECT * FROM feed_positions WHERE purpose = 'inputs' ORDER BY product)";

/// 会話を動かさない。入力が届くまでだけを見る
struct Still;

impl Scene for Still {
    fn prepare(&self, _: &ToPrepare) -> Result<Ready, PrepareError> {
        Err(PrepareError::CannotStart("試験では送らない".into()))
    }

    fn aside(&self, _: &str) -> Option<Aside> {
        None
    }
}

fn op(number: u128) -> String {
    Ulid::from_number(number).to_string()
}

fn data(data: Value) -> Value {
    json!({ "data": data })
}

fn refuse(code: &str) -> Value {
    json!({ "error": [code, "架空のわけ"] })
}

/// `changes` の一件
fn change(reference: &str, kind: &str, number: u128, source: Value) -> Value {
    json!({ "ref": format!("{reference}@1"), "type": kind, "source": source, "actor": USER, "op": op(number), "at": "x" })
}

fn page(position: &str, items: &[Value], limited: u64) -> Value {
    json!({ "data": { "position": position, "items": items }, "more": { "limited": limited, "withheld": 0, "next": position } })
}

/// 履歴の一件
fn event(kind: &str, number: u128, from: Value, to: Value, reason: Value) -> Value {
    json!({ "type": kind, "op": op(number), "actor": USER, "from": from, "to": to, "reason": reason })
}

fn state(from: &str, to: &str, number: u128) -> Value {
    event("state", number, json!(from), json!(to), Value::Null)
}

fn history(events: &[Value]) -> Value {
    data(json!({ "events": events }))
}

/// 問いの `show`。`end` は、確定した操作
fn question(reference: &str, state: &str, by: &str, source: Value, end: Option<u128>) -> Value {
    let end = end.map(|end| json!({ "op": op(end), "choice": 1, "text": "甲で進める" }));
    data(
        json!({ "items": [{ "ref": reference, "status": "ok", "title": "架空の題", "state": state,
        "ai": serde_json::from_str::<Value>(NO_CODEX).unwrap(),
        "detail": { "created_by": by, "source": source, "options": [{ "no": 1, "label": "甲" }],
            "answers": [{ "op": op(1), "kind": "counter", "text": "どちらの意味か" }], "conclusion": end } }] }),
    )
}

struct World {
    here: acz_server::desk::Here,
    root: DataRoot,
    peers: Peers,
    talks: Talks,
    reopener: Reopener,
    who: [ThreadId; 3],
    // DBを開いているものより、後に捨てる
    folder: Folder,
}

impl World {
    /// 会話が三つある。初めの会話だけに、担当が付いている
    fn new(wmh: &Value, kbp: &Value) -> Self {
        Self::at(wmh, kbp, |_| binary("fake-kbp").into())
    }

    fn at(wmh: &Value, kbp: &Value, program: impl FnOnce(&std::path::Path) -> PathBuf) -> Self {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| end_children_with_me().unwrap());
        let mut desk = Desk::new();
        let who = [desk.who, desk.another_talk("b"), desk.another_talk("c")];
        let here = desk.here().clone();
        let root = here.data.clone();
        desk.sql(&format!(
            r#"INSERT INTO settings VALUES ('user_actor', '"{USER}"', 'x'), ('automation_actor', '"{AUTOMATION}"', 'x'),
                ('linked_products', '["kbp","wmh"]', 'x');
            INSERT INTO thread_actors (thread_id, actor, attached_at) VALUES ('{}', '{ME}', 'x')"#,
            ulid(who[0]),
        ));
        let Desk {
            dir: folder,
            writer,
            ..
        } = desk;
        let conf = folder.path().join("config");
        std::fs::create_dir_all(&conf).unwrap();
        script(&conf, "wmh", wmh);
        script(&conf, "kbp", kbp);
        let setup = Setup {
            data: root.clone(),
            config: conf,
            programs: Programs {
                wmh: Some(binary("fake-wmh").into()),
                kbp: Some(program(folder.path())),
                ..Programs::default()
            },
            path: OsString::new(),
            limit: Duration::from_secs(10),
        };
        let peers = Peers::start(setup, &Product::ALL).unwrap();
        let parts = Parts {
            connectors: HashMap::new(),
            scene: Arc::new(Still),
            gate: Arc::new(AskAlways),
            news: Box::new(|_| {}),
            waits: Waits::default(),
        };
        let (runner, _) = Runner::start(writer, parts).unwrap();
        let talks = Talks::new(runner, Changes::default());
        let reopener = Reopener::new(Some(peers.clone()));
        reopener.attach(talks.users());
        let world = Self {
            here,
            folder,
            root,
            peers,
            talks,
            reopener,
            who,
        };
        world.sql("INSERT INTO thread_holds (thread_id, reason, at) SELECT id, 'stopped', 'x' FROM threads");
        world
    }

    fn feed(&self, product: Product) -> Feed {
        let reader = Reader::open(&self.root).unwrap();
        Feed::new(
            product,
            self.peers.clone(),
            self.talks.clone(),
            self.reopener.clone(),
            reader,
        )
    }

    fn wmh(&self, says: &Value) {
        script(&self.folder.path().join("config"), "wmh", says);
    }

    fn called(&self, name: &str, operation: &str) -> usize {
        let all = calls(&self.folder.path().join("config"), name);
        all.iter()
            .filter(|call| call["operation"] == operation)
            .count()
    }

    fn db(&self) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(self.root.path().join("main/sky/acz.sqlite3")).unwrap();
        db.busy_timeout(LIMIT).unwrap();
        db
    }

    fn sql(&self, sql: &str) {
        self.db().execute_batch(sql).unwrap();
    }

    fn one(&self, sql: &str) -> String {
        let sql = format!("SELECT ifnull(CAST(({sql}) AS TEXT), '')");
        self.db().query_row(&sql, [], |row| row.get(0)).unwrap()
    }

    fn until(&self, sql: &str, want: &str) {
        let end = Instant::now() + LIMIT;
        while self.one(sql) != want {
            assert!(Instant::now() < end, "{sql}\n{} / {want}", self.one(sql));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// もう読み始めている
    fn read_from(&self, product: &str) {
        self.sql(&format!(
            "INSERT INTO feed_positions VALUES ('{product}', 'inputs', 'g:0', 'x', NULL)"
        ));
    }

    /// 会話が、対象を待っている
    fn waits(&self, who: usize, target: &str) {
        self.sql(&format!(
            "INSERT INTO awaited (id, thread_id, target_ref, asked_at)
             SELECT printf('%026d', count(*)), '{}', '{target}', 'x' FROM awaited",
            ulid(self.who[who])
        ));
    }

    /// 会話ごとの、届いた知らせの数
    fn arrived(&self) -> [String; 3] {
        self.who.map(|who| {
            self.one(&format!(
                "SELECT count(*) FROM turn_inputs WHERE kind IN ('wmh', 'kbp') AND thread_id = '{}'",
                ulid(who)
            ))
        })
    }

    /// 初めの会話の、待ちのTurnにあって、`provider` に送れない入力の数
    fn unsendable(&self, provider: &str) -> usize {
        let reader = Reader::open(&self.root).unwrap();
        let (again, turn) = (acz_store::Again::All, acz_rules::TurnNo(1));
        let before = reader.before_sending(self.who[0], turn, provider, again, None);
        before.unwrap().unsendable.len()
    }

    fn source(&self, who: usize) -> Value {
        json!(format!("acz:thread/{}#turn=1", ulid(self.who[who])))
    }

    /// 応答を終えたTurnが一つある。まだ尋ねていない
    fn ended(&self, who: usize) {
        self.sql(&format!(
            "INSERT INTO turns (thread_id, number, state, created_at, sent_at, received_at, tokens, answer_order, included)
             VALUES ('{0}', 1, 'sent', 'x', 'x', 'x', '[\"1\"]', 1, '[]');
             UPDATE turns SET state = 'completed', ended_at = 'x' WHERE thread_id = '{0}'",
            ulid(self.who[who])
        ));
    }
}

fn ulid(who: ThreadId) -> Ulid {
    Ulid::from_number(who.0)
}

/// 問いが確定した。`by` が作った
fn concluded(by: &str, source: Value) -> Value {
    json!({
        "changes": page("g:9", &[change(Q, "state", 5, source.clone())], 0),
        "show": question(Q, "resolved", by, source, Some(5)),
        "history": history(&[event("created", 4, Value::Null, json!("open"), Value::Null), state("open", "resolved", 5)]),
    })
}

/// 届け先のプロバイダと担当で読んだ中身が、値と一緒に届く。何度読んでも、一度だけ
#[test]
fn acz_30_a_ruling_reaches_the_waiting_talk_once() {
    let world = World::new(&concluded(ME, Value::Null), &json!({}));
    world.read_from("wmh");
    world.waits(0, Q);
    let mut feed = world.feed(Product::Wmh);
    for _ in 0..2 {
        assert_eq!(feed.read(), Round::Done);
        assert_eq!(world.arrived(), ["1", "0", "0"]);
        // 読み始めた時刻は、保存した時刻より前。消した時刻と比べるのに使う
        let read = "SELECT count(*) FROM turn_inputs WHERE kind = 'wmh' AND read_at <= created_at";
        assert_eq!(world.one(read), "1");
        assert_eq!(world.one(POSITION), "wmhg:9");
    }
    let body = world.one("SELECT body FROM turn_inputs");
    for words in [
        "確定した",
        Q,
        "架空の題",
        "選んだもの：甲",
        "答え：甲で進める",
    ] {
        assert!(body.contains(words), "{words} がない\n{body}");
    }
    let value = "SELECT source_ai || enforced_ai || (source_checked_at NOTNULL) FROM turn_inputs";
    assert_eq!(world.one(value), format!("{NO_CODEX}{NO_CODEX}1"));
    assert_eq!(world.one("SELECT count(ended_at) FROM awaited"), "1");
    let config = world.folder.path().join("config");
    let argv = calls(&config, "wmh").into_iter();
    let mut argv = argv.map(|call| call["argv"].to_string());
    assert!(
        argv.any(|argv| argv.contains("show") && argv.contains(ME) && argv.contains("ai:claude"))
    );
    // 送れるプロバイダには、そのまま送れる
    assert_eq!(world.unsendable("claude"), 0);
    assert_eq!(world.unsendable("codex"), 1);
}

/// 記録がなくても、発端の会話に届く。自分で行ったことは、届けない
#[test]
fn a_ruling_goes_to_the_talk_it_came_from() {
    let world = World::new(&json!({}), &json!({}));
    world.wmh(&concluded(USER, world.source(1)));
    world.read_from("wmh");
    assert_eq!(world.feed(Product::Wmh).read(), Round::Done);
    assert_eq!(world.arrived(), ["0", "1", "0"]);
    assert_eq!(
        world.one("SELECT count(*) || count(ended_at) FROM awaited"),
        "11"
    );

    let world = World::new(&json!({}), &json!({}));
    let mut own = concluded(ME, world.source(0));
    own["history"]["data"]["events"][1]["actor"] = json!(ME);
    world.wmh(&own);
    world.read_from("wmh");
    assert_eq!(world.feed(Product::Wmh).read(), Round::Done);
    assert_eq!(world.arrived(), ["0", "0", "0"]);
    assert_eq!(world.one(POSITION), "wmhg:9");
}

/// 届け先。空いた担当を別の仕事に使っていても、続きをしている会話か、待っていた会話に届く。どこにもなければ、利用者にだけ示す
#[test]
fn acz_30_the_receiver_is_not_mistaken() {
    let id = |world: &World, who: usize| ulid(world.who[who]).to_string();
    // 担当を外し、その担当が、今は別の会話で働いている
    let reused = |world: &World| {
        world.sql(&format!(
            "UPDATE thread_actors SET detached_at = 'x';
             INSERT INTO thread_actors (thread_id, actor, attached_at) VALUES ('{}', '{ME}', 'x')",
            id(world, 2)
        ));
    };
    let continued = |world: &World| {
        world.sql(&format!(
            "UPDATE threads SET continued_by = '{}' WHERE id = '{}'",
            id(world, 1),
            id(world, 0)
        ));
    };
    let archived = |world: &World, who| {
        world.sql(&format!(
            "UPDATE threads SET archived_at = 'x' WHERE id = '{}'",
            id(world, who)
        ));
    };
    type Change<'a> = &'a dyn Fn(&World);
    let cases: [(&str, bool, Change, [&str; 3], &str); 7] = [
        ("そのまま", true, &|_| {}, ["1", "0", "0"], "0"),
        ("担当を使い回した", true, &reused, ["1", "0", "0"], "0"),
        ("続けた", true, &continued, ["0", "1", "0"], "0"),
        (
            "続けた後、担当を使い回した",
            true,
            &|world| {
                continued(world);
                reused(world);
            },
            ["0", "1", "0"],
            "0",
        ),
        (
            "片付けた",
            true,
            &|world| archived(world, 0),
            ["0", "0", "0"],
            "1",
        ),
        (
            "続きも片付けた",
            true,
            &|world| {
                continued(world);
                archived(world, 1);
            },
            ["0", "0", "0"],
            "1",
        ),
        // 記録も発端もなければ、担当の今の会話
        ("記録がない", false, &reused, ["0", "0", "1"], "0"),
    ];
    for (name, waits, change, want, notices) in cases {
        let world = World::new(&concluded(ME, Value::Null), &json!({}));
        world.read_from("wmh");
        if waits {
            world.waits(0, Q);
        }
        change(&world);
        for _ in 0..2 {
            assert_eq!(world.feed(Product::Wmh).read(), Round::Done, "{name}");
            assert_eq!(world.arrived(), want, "{name}");
            let told = "SELECT count(*) FROM notifications WHERE kind = 'ruling_without_talk'";
            assert_eq!(world.one(told), notices, "{name}");
        }
    }
    // ACZの会話と関わりのない判断は、だれにも示さない
    let world = World::new(&concluded(OTHER, Value::Null), &json!({}));
    world.read_from("wmh");
    assert_eq!(world.feed(Product::Wmh).read(), Round::Done);
    assert_eq!(world.one("SELECT count(*) FROM notifications"), "0");
}

/// 変化は、省いた分がなくなるまで読んでから届ける。途中で取れなければ、何も届けず、位置も進めない
#[test]
fn acz_30_all_pages_are_read_before_anything_is_delivered() {
    let world = World::new(&json!({}), &json!({}));
    world.read_from("wmh");
    world.waits(0, Q);
    let first = page("g:5", &[change(Q, "answer", 1, Value::Null)], 1);
    let second = page("g:9", &[change(Q, "state", 5, Value::Null)], 0);
    let mut says = concluded(ME, Value::Null);
    says["history"] = history(&[
        event("answer", 1, Value::Null, Value::Null, Value::Null),
        state("open", "resolved", 5),
    ]);
    says["changes"] = json!([first, refuse("busy"), first, second]);
    world.wmh(&says);
    let mut feed = world.feed(Product::Wmh);
    assert_eq!(feed.read(), Round::Again);
    assert_eq!(
        (&*world.arrived()[0], &*world.one(POSITION)),
        ("0", "wmhg:0")
    );
    assert_eq!(feed.read(), Round::Done);
    assert_eq!(
        (&*world.arrived()[0], &*world.one(POSITION)),
        ("2", "wmhg:9")
    );
    let bodies = "SELECT group_concat(substr(body, 1, instr(body, char(10)) - 1), '/') FROM
        (SELECT * FROM turn_inputs ORDER BY id)";
    let bodies = world.one(bodies);
    let (back, end) = bodies.split_once('/').unwrap();
    assert!(
        back.contains("質問が返ってきた") && end.contains("確定した"),
        "{bodies}"
    );
}

/// 履歴か、届け先の中身を取れなければ、位置を進めない。ほかの対象は届け、取れるようになったら、残りだけを届ける
#[test]
fn acz_30_what_cannot_be_read_is_not_skipped() {
    let both = page(
        "g:9",
        &[
            change(Q, "state", 5, Value::Null),
            change(Q2, "state", 6, Value::Null),
        ],
        0,
    );
    let show = |reference: &str, end| question(reference, "resolved", ME, Value::Null, Some(end));
    let good = json!({
        "changes": both,
        format!("show {Q}"): show(Q, 5), format!("show {Q2}"): show(Q2, 6),
        format!("history {Q}"): history(&[state("open", "resolved", 5)]),
        format!("history {Q2}"): history(&[state("open", "resolved", 6)]),
    });
    let cut =
        json!({ "data": { "events": [] }, "more": { "limited": 3, "withheld": 0, "next": null } });
    for (key, say) in [
        (format!("history {Q}"), refuse("busy")),
        (format!("history {Q}"), json!({ "raw": "壊れた答え" })),
        // 途中で切れた履歴と、変化に出た操作のない履歴
        (format!("history {Q}"), cut),
        (
            format!("history {Q}"),
            history(&[state("open", "resolved", 7)]),
        ),
        (format!("show {Q}"), refuse("unavailable")),
        // 判断は分かったが、届け先として読めない
        (format!("show {Q} ai:claude"), refuse("busy")),
    ] {
        let mut bad = good.clone();
        bad[&key] = say.clone();
        let world = World::new(&bad, &json!({}));
        world.read_from("wmh");
        world.waits(0, Q);
        world.waits(1, Q2);
        let mut feed = world.feed(Product::Wmh);
        assert_eq!(feed.read(), Round::Again, "{key} {say}");
        assert_eq!(world.arrived(), ["0", "1", "0"], "{key} {say}");
        assert_eq!(world.one(POSITION), "wmhg:0", "{key} {say}");
        let open = "SELECT count(*) FROM awaited WHERE ended_at IS NULL";
        assert_eq!(world.one(open), "1", "{key} {say}");
        world.wmh(&good);
        assert_eq!(feed.read(), Round::Done, "{key} {say}");
        assert_eq!(world.arrived(), ["1", "1", "0"], "{key} {say}");
        assert_eq!(world.one(POSITION), "wmhg:9", "{key} {say}");
    }
}

/// 版が合わない間は、読まずに待つ。位置は進めない
#[test]
fn acz_49_changes_are_not_read_from_another_version() {
    let mut says = concluded(ME, Value::Null);
    says["version"] = data(json!({ "product": "0.2.0", "contract": "0.10", "schema": 1 }));
    let world = World::new(&says, &json!({}));
    world.read_from("wmh");
    world.waits(0, Q);
    world.ended(1);
    let mut feed = world.feed(Product::Wmh);
    assert_eq!(
        (feed.ask_links(), feed.read()),
        (Round::Again, Round::Again)
    );
    assert_eq!(world.arrived()[0], "0");
    assert_eq!(world.one(POSITION), "wmhg:0");
    assert_eq!(world.one("SELECT wmh_links FROM turns"), "wanted");
    assert_eq!(
        world.called("wmh", "changes") + world.called("wmh", "links"),
        0
    );
}

/// 相手の対象がなくなっていれば、進む
#[test]
fn a_target_that_is_gone_does_not_stop_the_rest() {
    let mut says = concluded(ME, Value::Null);
    says["show"] = data(json!({ "items": [{ "ref": Q, "status": "not_found" }] }));
    let world = World::new(&says, &json!({}));
    world.read_from("wmh");
    world.waits(0, Q);
    assert_eq!(world.feed(Product::Wmh).read(), Round::Done);
    assert_eq!(
        (&*world.arrived()[0], &*world.one(POSITION)),
        ("0", "wmhg:9")
    );
}

/// 相手が控えから戻った。`history` は、それぞれの問いの今の履歴
fn restored(all: &[(&str, Value)]) -> Value {
    let mut says = json!({
        "changes": page("新:7", &[], 0), "changes --after 新:7": page("新:7", &[], 0), "changes --after g:0": refuse("resync"),
    });
    for (reference, events) in all {
        says[format!("show {reference}")] = question(reference, "open", ME, Value::Null, None);
        says[format!("history {reference}")] = events.clone();
    }
    says
}

const NOTICES: &str = "SELECT group_concat(kind || ifnull(' ' || (body ->> 'ref'), ''), ' ') FROM (SELECT * FROM notifications ORDER BY id)";
const OPEN_WAITS: &str = "SELECT count(*) FROM awaited WHERE ended_at IS NULL";

impl World {
    /// 会話に、判断を届けてある
    fn told(&self, who: usize, target: &str, number: u128) {
        self.sql(&format!(
            "INSERT INTO delivered VALUES ('{}', '{target}', '{}', 'ruling', 'x')",
            op(number),
            ulid(self.who[who])
        ));
    }
}

/// 相手が控えから戻ったら、待っている対象と、届けたことのある対象の履歴を読み、まだ届けていないものだけを届ける。取れない
/// ものがあれば、位置を進めずに、残りを取り直す。何度読んでも、同じ判断は二度届かない
#[test]
fn acz_30_after_a_product_is_restored_only_the_missed_rulings_arrive() {
    let answered = |all: &[u128]| {
        let all = all
            .iter()
            .map(|op| event("answer", *op, Value::Null, Value::Null, Value::Null));
        history(&all.collect::<Vec<_>>())
    };
    let good = restored(&[(Q, answered(&[4, 5])), (Q2, answered(&[6]))]);
    let mut bad = good.clone();
    bad[format!("history {Q2}")] = refuse("busy");
    let world = World::new(&bad, &json!({}));
    world.read_from("wmh");
    world.waits(0, Q);
    world.waits(1, Q2);
    world.told(0, Q, 4);
    let mut feed = world.feed(Product::Wmh);
    for _ in 0..2 {
        assert_eq!(feed.read(), Round::Again);
        assert_eq!(world.arrived(), ["1", "0", "0"]);
        assert_eq!(world.one(POSITION), "wmhg:0");
    }
    world.wmh(&good);
    for _ in 0..2 {
        assert_eq!(feed.read(), Round::Done);
        assert_eq!(world.arrived(), ["1", "1", "0"]);
        assert_eq!(world.one(POSITION), "wmh新:7");
    }
    // 位置を失っても、鍵があるので二度届かない
    world.sql("UPDATE feed_positions SET position = 'g:0'");
    assert_eq!(feed.read(), Round::Done);
    assert_eq!(world.arrived(), ["1", "1", "0"]);
    assert_eq!(world.one(OPEN_WAITS), "2");
    assert_eq!(world.one(NOTICES), "");
}

/// 担当を続けた後に相手が戻っても、前の会話に届けたものは届けず、残りと、消えたことを、続きの会話に届ける
#[test]
fn acz_30_a_restored_product_is_reread_for_the_talk_that_goes_on() {
    let answer = |op| event("answer", op, Value::Null, Value::Null, Value::Null);
    let world = World::new(
        &restored(&[(Q, history(&[answer(4), answer(6)]))]),
        &json!({}),
    );
    world.read_from("wmh");
    world.waits(0, Q);
    for number in [4, 5] {
        world.told(0, Q, number);
    }
    world.sql(&format!(
        "UPDATE threads SET continued_by = '{1}' WHERE id = '{0}'; UPDATE awaited SET thread_id = '{1}'",
        ulid(world.who[0]), ulid(world.who[1])
    ));
    for _ in 0..2 {
        assert_eq!(world.feed(Product::Wmh).read(), Round::Done);
        assert_eq!(world.arrived(), ["0", "2", "0"]);
        world.sql("UPDATE feed_positions SET position = 'g:0'");
    }
    let keys = "SELECT group_concat(about || ltrim(op_id, '0'), ' ') FROM (SELECT * FROM delivered WHERE thread_id LIKE '%' ORDER BY rowid)";
    assert_eq!(world.one(keys), "ruling4 ruling5 ruling6 vanished5");
}

/// 届けた後に履歴から消えた判断は、利用者とその会話に、参照だけで一度示す。会話のプロバイダに送れない参照なら、利用者にだけ。
/// 答え直されたら、新しい判断として届く
#[test]
fn acz_30_a_ruling_lost_in_a_restore_is_told_once() {
    for (ai, arrives) in [
        (json!({ "all": "allow" }), "1"),
        (
            json!({ "all": "allow", "except": { "claude": "deny" } }),
            "0",
        ),
    ] {
        let mut says = restored(&[(Q, history(&[]))]);
        says[format!("show {Q}")]["data"]["items"][0]["ai"] = ai;
        let world = World::new(&says, &json!({}));
        world.read_from("wmh");
        world.waits(0, Q);
        world.told(0, Q, 5);
        let mut feed = world.feed(Product::Wmh);
        for _ in 0..2 {
            assert_eq!(feed.read(), Round::Done);
            assert_eq!(world.arrived(), [arrives, "0", "0"]);
            assert_eq!(world.one(NOTICES), format!("ruling_vanished {Q}"));
            world.sql("UPDATE feed_positions SET position = 'g:0'");
        }
        if arrives == "1" {
            let body = world.one("SELECT body FROM turn_inputs");
            assert!(
                body.starts_with(Q) && body.contains("残っていない") && !body.contains("題"),
                "{body}"
            );
            assert_eq!(world.unsendable("claude"), 0);
        }
        says["changes --after 新:7"] = page("新:8", &[change(Q, "answer", 6, Value::Null)], 0);
        says[format!("history {Q}")] =
            history(&[event("answer", 6, Value::Null, Value::Null, Value::Null)]);
        world.wmh(&says);
        world.sql("UPDATE feed_positions SET position = '新:7'");
        assert_eq!(feed.read(), Round::Done);
        let keys = "SELECT count(*) FROM delivered WHERE about = 'ruling'";
        assert_eq!(world.one(keys), "2");
    }
}

/// 待っている問いそのものがなくなったら、待ちを終え、一度だけ知らせる。会話には、送れると確かめてある参照だけを渡す
#[test]
fn acz_50_a_question_lost_in_a_restore_is_waited_for_no_longer() {
    let known = |value: &str| Some(value.to_owned());
    for (value, told_before, want) in [
        (known(OPEN), false, ["1", "awaited_lost"]),
        (
            known(r#"{"all":"allow","except":{"claude":"deny"}}"#),
            false,
            ["0", "awaited_lost"],
        ),
        (None, false, ["0", "awaited_lost"]),
        // 届けた答えも一緒に消えた。会話には、一つにまとめる
        (known(OPEN), true, ["1", "awaited_lost ruling_vanished"]),
    ] {
        let mut says = restored(&[]);
        says["show"] = data(json!({ "items": [{ "ref": Q, "status": "not_found" }] }));
        let world = World::that_read(&says, &json!({}), false);
        world.read_from("wmh");
        world.waits(0, Q);
        if let Some(value) = &value {
            world.sql(&format!(
                "INSERT INTO given_items (thread_id, turn, position, how, ref, source_ai, source_checked_at, enforced_ai)
                 VALUES ('{}', 1, 9, 'opened', '{Q}', '{OPEN}', '2030-01-01T00:00:00.000Z', '{value}')",
                ulid(world.who[0])
            ));
        }
        if told_before {
            world.told(0, Q, 5);
        }
        for _ in 0..2 {
            assert_eq!(world.feed(Product::Wmh).read(), Round::Done);
            assert_eq!(world.arrived()[0], want[0], "{value:?}");
            let kinds = "SELECT group_concat(kind, ' ') FROM (SELECT * FROM notifications WHERE kind <> 'cannot_start' ORDER BY kind)";
            assert_eq!(world.one(kinds), want[1], "{value:?}");
            assert_eq!(world.one(OPEN_WAITS), "0", "また催促する");
            world.sql("UPDATE feed_positions SET position = 'g:0' WHERE purpose = 'inputs'");
        }
    }
}

/// 終わっていない依頼のTaskは、今の報告をたどる。記録が一つもなくても、頼んだ会話に届く。閉じた依頼と、読めないTaskは、たどらない
#[test]
fn a_report_of_an_open_request_is_found_after_a_restore() {
    let report = json!({ "ref": R, "status": "ok", "title": "報告", "state": "accepted", "ai": { "all": "allow" },
        "detail": { "executor": OTHER, "requester": USER, "source": null, "task": format!("{TASK}@2") } });
    let task = |report: &Value| {
        let detail = json!({ "report_in_review": null, "acceptance": { "report": report } });
        data(
            json!({ "items": [{ "ref": TASK, "status": "ok", "state": "done", "detail": detail }] }),
        )
    };
    for (stage, shown, want) in [
        ("open", task(&json!(R)), Some("1")),
        ("closed", task(&json!(R)), Some("0")),
        (
            "open",
            data(json!({ "items": [{ "ref": TASK, "status": "withheld" }] })),
            Some("0"),
        ),
        ("open", refuse("busy"), None),
    ] {
        let mut says = restored(&[]);
        says[format!("show {TASK}")] = shown;
        says[format!("show {R}")] = data(json!({ "items": [report] }));
        says[format!("history {R}")] = history(&[event(
            "acceptance",
            5,
            json!("pending"),
            json!("accepted"),
            Value::Null,
        )]);
        let world = World::new(&says, &json!({}));
        world.read_from("wmh");
        world.ended(2);
        let closed = if stage == "closed" {
            "'result', 0, 'x', 'x'"
        } else {
            "NULL, 0, 'x', NULL"
        };
        world.sql(&format!(
            "INSERT INTO messages (id, kind, from_thread, from_turn, reply_thread, to_thread, body, task_ref, task_version, stage,
                     ending, written_reads, created_at, closed_at)
                 VALUES (printf('%026d', 1), 'request', '{1}', 1, '{1}', '{0}', '依頼', '{TASK}', 2, '{stage}', {closed})",
            ulid(world.who[1]), ulid(world.who[2])
        ));
        let end = world.feed(Product::Wmh).read();
        match want {
            Some(count) => assert_eq!((end, &*world.arrived()[2]), (Round::Done, count), "{stage}"),
            None => assert_eq!((end, &*world.one(POSITION)), (Round::Again, "wmhg:0")),
        }
    }
}

/// 変更案の判断は、版ごとにある。前の版で届けた判断を、消えたと取り違えない
#[test]
fn a_ruling_on_an_older_version_is_not_taken_as_lost() {
    let show = |version: u64, decisions: Value| {
        data(
            json!({ "ref": format!("{P}@{version}"), "state": "returned", "version": version, "title": "架空の案",
            "authors": [ME], "decisions": decisions, "ai": { "all": "allow" } }),
        )
    };
    let decision = |number| json!({ "result": "returned", "op": op(number), "recorded_by": USER, "reason": "例が足りない" });
    let mut says = restored(&[]);
    says[format!("proposal show {P}")] = show(3, json!([decision(7)]));
    says[format!("proposal show {P}@1")] = show(1, json!([decision(5)]));
    says[format!("proposal show {P}@2")] = show(2, json!([decision(6)]));
    let world = World::new(&json!({}), &says);
    world.read_from("kbp");
    world.waits(0, P);
    for number in [5, 7] {
        world.told(0, P, number);
    }
    assert_eq!(world.feed(Product::Kbp).read(), Round::Done);
    assert_eq!((&*world.arrived()[0], &*world.one(NOTICES)), ("1", ""));
}

/// どこにも送れない対象の判断は、操作ごとに一度、待っていた会話を持つ利用者にだけ、参照だけを示す。会話には何も届けず、催促も
/// しない。また送れるようになったら、届ける。待つ会話がなければ、示さない
#[test]
fn acz_23_a_ruling_nobody_may_read_is_told_only_to_the_person() {
    let withheld = data(json!({ "items": [{ "ref": Q, "status": "withheld" }] }));
    let says = json!({ "show": withheld, "history": refuse("withheld"),
        "changes": page("g:5", &[change(Q, "answer", 4, Value::Null), change(Q, "state", 5, Value::Null)], 0) });
    let world = World::new(&says, &json!({}));
    world.read_from("wmh");
    assert_eq!(world.feed(Product::Wmh).read(), Round::Done);
    assert_eq!(world.one(NOTICES), "", "だれも待っていない");
    world.waits(0, Q);
    for _ in 0..2 {
        assert_eq!(world.feed(Product::Wmh).read(), Round::Done);
        assert_eq!(world.arrived()[0], "0");
        assert_eq!(
            world.one(NOTICES),
            format!("ruling_hidden {Q} ruling_hidden {Q}")
        );
        assert_eq!(world.one(OPEN_WAITS), "1");
    }
    assert_eq!(
        world.one("SELECT group_concat(DISTINCT body) FROM notifications"),
        json!({ "ref": Q }).to_string()
    );
    let mut says = concluded(ME, Value::Null);
    says["changes"] = page("g:9", &[change(Q, "visibility", 8, Value::Null)], 0);
    world.wmh(&says);
    assert_eq!(world.feed(Product::Wmh).read(), Round::Done);
    assert_eq!(world.arrived()[0], "1");
}

/// どこにも送れなくなった対象は、利用者にだけ一度示し、記録を残して先へ進む。また送れるようになったら、届けていない判断を届ける
#[test]
fn a_target_nobody_may_read_is_kept_until_it_can_be_read() {
    let mut says = json!({
        "changes": page("g:5", &[change(Q, "visibility", 3, Value::Null)], 0),
        "show": data(json!({ "items": [{ "ref": Q, "status": "withheld" }] })),
        "history": refuse("withheld"),
    });
    let world = World::new(&says, &json!({}));
    world.read_from("wmh");
    world.waits(0, Q);
    let mut feed = world.feed(Product::Wmh);
    for _ in 0..2 {
        assert_eq!(feed.read(), Round::Done);
        assert_eq!(
            (&*world.arrived()[0], &*world.one(POSITION)),
            ("0", "wmhg:5")
        );
        let told =
            "SELECT group_concat(kind || thread_id || (body ->> '$.ref')) FROM notifications";
        let want = format!("awaited_hidden{}{Q}", ulid(world.who[0]));
        assert_eq!(world.one(told), want);
        let open = "SELECT count(*) FROM awaited WHERE ended_at IS NULL";
        assert_eq!(world.one(open), "1");
    }
    // その間に確定していて、公開範囲が戻った。確定の件は、変化には出ない
    says = concluded(ME, Value::Null);
    says["changes"] = page("g:9", &[change(Q, "visibility", 8, Value::Null)], 0);
    world.wmh(&says);
    for _ in 0..2 {
        assert_eq!(feed.read(), Round::Done);
        assert_eq!(world.arrived()[0], "1");
    }
}

/// 届け先のプロバイダに送れないものは、中身も値も付けずに届ける。準備で、送ってよいかの確認待ちになる
#[test]
fn what_the_receiver_may_not_read_arrives_bare() {
    let mut says = concluded(ME, Value::Null);
    says[format!("show {Q} ai:claude")] =
        data(json!({ "items": [{ "ref": Q, "status": "withheld" }] }));
    let world = World::new(&says, &json!({}));
    world.read_from("wmh");
    world.waits(0, Q);
    assert_eq!(world.feed(Product::Wmh).read(), Round::Done);
    let body = world.one("SELECT body FROM turn_inputs");
    assert_eq!(body, format!("{Q} について、動きがあった。"));
    assert_eq!(
        world.one("SELECT source_ai IS NULL AND enforced_ai IS NULL FROM turn_inputs"),
        "1"
    );
    assert_eq!(world.unsendable("claude"), 1);
}

/// 報告の判断は、報告した会話と、頼んだ会話の両方に届く。代理の取り消しは、代わりに記録した担当にも
#[test]
fn a_judged_report_reaches_both_sides() {
    let world = World::new(&json!({}), &json!({}));
    let returned = |proxy: &str, number| {
        let mut one = event(
            "acceptance",
            number,
            json!("pending"),
            json!("accepted"),
            Value::Null,
        );
        one["proxy"] = json!(proxy);
        one["actor"] = json!(ME);
        one
    };
    let undone = event(
        "acceptance",
        6,
        json!("accepted"),
        json!("returned"),
        json!("まだ見ていない"),
    );
    world.wmh(&json!({
        "changes": page("g:9", &[change(R, "acceptance", 6, world.source(1))], 0),
        "show": data(json!({ "items": [{ "ref": R, "status": "ok", "title": "報告", "state": "returned", "ai": { "all": "allow" },
            "detail": { "executor": OTHER, "requester": USER, "source": world.source(1), "task": format!("{TASK}@2") } }] })),
        "history": history(&[returned("rejected", 5), undone]),
    }));
    world.read_from("wmh");
    world.ended(2);
    world.sql(&format!(
        "INSERT INTO messages (id, kind, from_thread, from_turn, reply_thread, to_thread, body, task_ref, task_version, stage,
                 ending, written_reads, created_at, closed_at)
             VALUES (printf('%026d', 1), 'request', '{1}', 1, '{1}', '{0}', '依頼', '{TASK}', 2, 'closed',
                 'result', 0, 'x', 'x')",
        ulid(world.who[1]), ulid(world.who[2])
    ));
    assert_eq!(world.feed(Product::Wmh).read(), Round::Done);
    // 初めの会話は、代わりに記録した担当
    assert_eq!(world.arrived(), ["1", "1", "1"]);
    let body = world.one("SELECT body FROM turn_inputs LIMIT 1");
    assert!(
        body.contains("取り消した") && body.contains("わけ：まだ見ていない"),
        "{body}"
    );
}

/// 変更案の判断。取り下げと、直した版は、届けずに進む
#[test]
fn a_proposal_reaches_its_author() {
    let decision = |result: &str, number| json!({ "result": result, "op": op(number), "recorded_by": USER, "reason": "例が足りない" });
    let show = |decisions: Value| {
        data(
            json!({ "ref": format!("{P}@1"), "state": "returned", "version": 1, "title": "架空の案",
            "authors": [ME], "decisions": decisions, "ai": { "all": "allow" } }),
        )
    };
    let says = json!({
        "changes": page("k:9", &[change(P, "state", 5, Value::Null), change(P, "state", 6, Value::Null)], 0),
        "proposal show": show(json!([decision("returned", 5)])),
    });
    let world = World::new(&json!({}), &says);
    world.read_from("kbp");
    world.waits(0, P);
    for _ in 0..2 {
        assert_eq!(world.feed(Product::Kbp).read(), Round::Done);
        assert_eq!(world.arrived(), ["1", "0", "0"]);
        assert_eq!(world.one(POSITION), "kbpk:9");
    }
    let body = world.one("SELECT kind || body FROM turn_inputs");
    assert!(
        body.starts_with("kbp変更案が差し戻された") && body.contains("わけ：例が足りない"),
        "{body}"
    );
    // 差し戻しは、直した版の判断を待つ
    assert_eq!(
        world.one("SELECT count(*) FROM awaited WHERE ended_at IS NULL"),
        "1"
    );
}

/// 終わったTurnが出したもののうち、自分が答えを待つものだけを残す
#[test]
fn acz_50_what_a_turn_asked_is_recorded() {
    let world = World::new(&json!({}), &json!({}));
    let link = |reference: &str| json!({ "ref": format!("{reference}@1"), "role": "source", "state": "open" });
    let mine = question(Q, "open", ME, world.source(0), None)["data"]["items"][0].clone();
    // ほかの会話の問いに答えただけ
    let theirs = question(Q2, "open", OTHER, world.source(1), None)["data"]["items"][0].clone();
    let says = |withheld: u64| {
        json!({
            "links": { "data": { "items": [link(Q), link(Q2), link(TASK)] },
                "more": { "limited": 0, "withheld": withheld, "next": null } },
            "show": data(json!({ "items": [mine, theirs] })),
        })
    };
    world.wmh(&json!({ "links": refuse("busy") }));
    world.ended(0);
    let asked = "SELECT wmh_links FROM turns";
    let mut feed = world.feed(Product::Wmh);
    assert_eq!(feed.ask_links(), Round::Again);
    assert_eq!(world.one(asked), "wanted", "取れない間は、分からないまま");
    world.wmh(&says(0));
    assert_eq!(world.feed(Product::Wmh).ask_links(), Round::Done);
    assert_eq!(world.one(asked), "seen");
    let waits = "SELECT group_concat(thread_id || target_ref) FROM awaited";
    assert_eq!(world.one(waits), format!("{}{Q}", ulid(world.who[0])));
    assert_eq!(world.one("SELECT count(*) FROM notifications"), "0");

    world.sql("UPDATE turns SET wmh_links = 'wanted'");
    world.wmh(&says(1));
    assert_eq!(world.feed(Product::Wmh).ask_links(), Round::Done);
    assert_eq!(world.one(asked), "hidden");
    let told = "SELECT count(*) || kind FROM notifications";
    assert_eq!(world.one(told), "1awaited_hidden");
}

/// KBPが `changes` を扱えなくても、WMHの分は届く。扱えない間は試し続けず、実行ファイルが入れ替わったら読む
#[test]
#[cfg(windows)]
fn acz_49_a_product_that_cannot_tell_changes_stops_nothing_else() {
    let wrapper = |note: &str| format!("@rem {note}\r\n@\"{}\" %*\r\n", binary("fake-kbp"));
    let kbp = json!({ "changes": refuse("unsupported") });
    let world = World::at(&concluded(ME, Value::Null), &kbp, |folder| {
        let at = folder.join("kbp.cmd");
        std::fs::write(&at, wrapper("古い")).unwrap();
        at
    });
    world.read_from("wmh");
    world.waits(0, Q);
    // 答えの来ない問い。読み続ける
    world.waits(1, Q2);
    world.waits(0, P);
    let read = || Ok(Reader::open(&world.root).unwrap());
    let rhythm = Rhythm {
        viewing: Duration::from_millis(50),
        waiting: Duration::from_millis(50),
    };
    let (feeds, waking) = Feeds::new();
    waking
        .start(
            Some(&world.peers),
            &world.talks,
            &world.reopener,
            rhythm,
            read,
        )
        .unwrap();
    world.until(POSITION, "wmhg:9");
    assert_eq!(world.arrived()[0], "1");
    let end = Instant::now() + LIMIT;
    while world.called("wmh", "changes") < 5 {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(world.called("kbp", "changes"), 1);
    script(&world.folder.path().join("config"), "kbp", &json!({}));
    std::fs::write(world.folder.path().join("kbp.cmd"), wrapper("新しい版")).unwrap();
    world.until(POSITION, "kbp試験:1 wmhg:9");
    drop(feeds);
}

/// だれも待っていなければ、初めの位置を取るだけで、読みに行かない。片方の製品が答えなくても、もう片方は進む
#[test]
fn nothing_is_read_while_nobody_waits() {
    let world = World::new(&json!({ "changes": { "hang": true } }), &json!({}));
    let read = || Ok(Reader::open(&world.root).unwrap());
    let rhythm = Rhythm {
        viewing: Duration::from_millis(20),
        waiting: Duration::from_millis(20),
    };
    let (feeds, waking) = Feeds::new();
    waking
        .start(
            Some(&world.peers),
            &world.talks,
            &world.reopener,
            rhythm,
            read,
        )
        .unwrap();
    world.until(POSITION, "kbp試験:1");
    // 値のための位置は、別に取る
    world.until(READ, "kbp試験:11");
    // 送った操作を確かめ終えた位置も
    world.until(CHECKED, "試験:1");
    let before = world.called("kbp", "changes");
    // 終わったTurnを尋ね終えるまで、係は何度も回っている
    world.ended(0);
    feeds.wake();
    world.until("SELECT kbp_links FROM turns", "seen");
    assert_eq!((before, world.called("kbp", "changes")), (3, 3));
    world.waits(0, P);
    feeds.wake();
    let end = Instant::now() + LIMIT;
    while world.called("kbp", "changes") < 5 {
        assert!(Instant::now() < end, "読みに行かない");
        std::thread::sleep(Duration::from_millis(10));
    }
    // 固まった呼び出しは上限で打ち切られる。後は答えるようにして、読む係がDBを早く離すようにする
    world.wmh(&json!({}));
}

/// だれも待っていなくても、消えた判断は、それに頼っている会話に知らせる。準備で値を読んだときに気付くか、始めたときに読む
#[test]
fn acz_30_a_lost_ruling_is_told_even_if_nobody_waits() {
    for at_start in [true, false] {
        let lost = restored(&[(Q, history(&[]))]);
        let fine = json!({ "changes": page("g:0", &[], 0) });
        let world = World::new(if at_start { &lost } else { &fine }, &json!({}));
        world.read_from("wmh");
        world.told(0, Q, 5);
        world.sql(
            "INSERT INTO feed_positions SELECT 'wmh', 'visibility', 'g:0', 'x', generation FROM meta",
        );
        let read = || Ok(Reader::open(&world.root).unwrap());
        let rhythm = Rhythm {
            viewing: Duration::from_millis(20),
            waiting: Duration::from_millis(20),
        };
        let (_feeds, waking) = Feeds::new();
        let (peers, talks) = (&world.peers, &world.talks);
        waking
            .start(Some(peers), talks, &world.reopener, rhythm, read)
            .unwrap();
        if !at_start {
            let end = Instant::now() + LIMIT;
            while world.called("wmh", "changes") < 2 {
                assert!(Instant::now() < end, "始めたときに読まない");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(world.one(NOTICES), "");
            world.wmh(&lost);
            assert_eq!(world.caught(Product::Wmh), (false, true));
        }
        world.until(NOTICES, &format!("ruling_vanished {Q}"));
        assert_eq!(world.arrived(), ["1", "0", "0"]);
        assert_eq!(world.one(POSITION), "kbp試験:1 wmh新:7");
    }
}

const RECORD: &str = "00000000000000000000000091";
const SENT: &str = "SELECT group_concat(state, ' ') FROM (SELECT * FROM outbox ORDER BY op_id)";
const CHECKED: &str = "SELECT position FROM feed_positions WHERE purpose = 'sent'";

impl World {
    /// 行われたと分かっている操作
    fn made(&self, number: u128, product: &str, what: &str, target: &str, input: &Value) {
        let input =
            json!({ "what": what, "ref": target, "expect": 3, "input": input, "position": "g:0" });
        self.sql(&format!(
            "INSERT INTO outbox (op_id, product, command, input, actor, state, result, created_at, finished_at)
             VALUES ('{}', '{product}', 'x', '{input}', '{USER}', 'done', '{{\"items\":[]}}', 'x', 'x')",
            op(number)
        ));
    }
}

/// 相手が控えから戻ったら、行われたと分かっていた操作が残っているかを確かめる。消えていれば示すだけで、送らない。一つでも取れ
/// なければ、何も残さずに、初めからやり直す
#[test]
fn acz_29_what_was_sent_is_checked_after_a_restore() {
    let answered = |all: &[u128]| {
        let all = all
            .iter()
            .map(|op| event("answer", *op, Value::Null, Value::Null, Value::Null));
        history(&all.collect::<Vec<_>>())
    };
    let inbox = data(json!({ "items": [{ "kind": "proxy_review", "record": RECORD }] }));
    let mut says = restored(&[(Q, answered(&[1]))]);
    says[format!("history {Q2}")] = refuse("busy");
    says[format!("history {R}")] = refuse("not_found");
    says["inbox"] = inbox.clone();
    says["show"] = data(json!({ "items": [{ "ref": ME, "status": "not_found" }] }));
    let world = World::new(&says, &json!({}));
    let review = |record: &str| json!({ "items": [{ "record": record, "action": "confirm" }] });
    let none = json!({});
    // 画面が見せた参照には、版が付いている
    let versioned = &*format!("{Q2}@1");
    for (number, what, target, input) in [
        (1, "question.answer", Q, &none),
        (2, "question.answer", Q, &none),
        (3, "question.answer", versioned, &none),
        (4, "task.accept", R, &none),
        (5, "review.confirm", Q, &review(RECORD)),
        (
            6,
            "review.confirm",
            Q,
            &review("00000000000000000000000092"),
        ),
    ] {
        world.made(number, "wmh", what, target, input);
    }
    let mut feed = world.feed(Product::Wmh);
    // 初めは、位置を取るだけ
    assert_eq!(
        (feed.sent(), world.one(CHECKED)),
        (Round::Done, "新:7".into())
    );
    assert_eq!(world.called("wmh", "history"), 0);
    world.sql("UPDATE feed_positions SET position = 'g:0' WHERE purpose = 'sent'");
    for round in 0..2 {
        if round == 1 {
            // 履歴は続きまで取れたが、番の一覧に、省かれたものがある
            says[format!("history {Q2}")] = history(&[]);
            says[format!("history {Q2}")]["more"] =
                json!({ "limited": 1, "withheld": 0, "next": "続き" });
            says["history --after 続き"] = answered(&[3]);
            says["inbox"]["more"] = json!({ "limited": 1, "withheld": 0, "next": null });
            world.wmh(&says);
        }
        assert_eq!(
            (feed.sent(), world.one(CHECKED)),
            (Round::Again, "g:0".into())
        );
        assert_eq!(world.one(SENT), ["done"; 6].join(" "));
        assert_eq!(world.one(NOTICES), "");
    }
    says["inbox"] = inbox;
    world.wmh(&says);
    for _ in 0..2 {
        assert_eq!(
            (feed.sent(), world.one(CHECKED)),
            (Round::Done, "新:7".into())
        );
        assert_eq!(world.one(SENT), "done missing done missing missing done");
    }
    let told = "SELECT group_concat(kind || ifnull(body ->> 'count', body ->> 'actor'), ' ') FROM (SELECT * FROM notifications ORDER BY kind)";
    assert_eq!(world.one(told), format!("actor_lost{ME} decisions_lost3"));
    assert_eq!(
        world.called("wmh", "question answer") + world.called("wmh", "review"),
        0
    );
}

/// 変更案の判断は、`decisions` で確かめる。取り消しは `withdrawn` にある
#[test]
fn acz_29_what_was_sent_to_kbp_is_checked_in_its_decisions() {
    let shown = |decisions: Value| data(json!({ "ref": P, "decisions": decisions }));
    let mut says = restored(&[]);
    says[format!("proposal show {P}@1")] =
        shown(json!([{ "op": op(1), "withdrawn": { "op": op(2) } }]));
    let world = World::new(&json!({}), &says);
    for number in [1, 2, 3] {
        world.made(
            number,
            "kbp",
            "proposal.accept",
            &format!("{P}@1"),
            &json!({}),
        );
    }
    world.sql("INSERT INTO feed_positions VALUES ('kbp', 'sent', 'g:0', 'x', NULL)");
    assert_eq!(world.feed(Product::Kbp).sent(), Round::Done);
    assert_eq!(world.one(SENT), "done done missing");
}

/// 動いている間につないだ製品でも、すぐに位置を取る。取らないと、次に戻ったときに、消えたことに気付けない。
/// 動いている間に戻ったときも、始め直しを待たずに確かめる
#[test]
fn a_product_linked_while_running_is_watched_from_then_on() {
    let world = World::new(&json!({}), &json!({}));
    world.peers.link(Product::Wmh, false);
    let read = || Ok(Reader::open(&world.root).unwrap());
    let rhythm = Rhythm {
        viewing: Duration::from_millis(20),
        waiting: Duration::from_millis(20),
    };
    let (_feeds, waking) = Feeds::new();
    let (peers, talks) = (&world.peers, &world.talks);
    waking
        .start(Some(peers), talks, &world.reopener, rhythm, read)
        .unwrap();
    world.until(
        "SELECT group_concat(product) FROM feed_positions WHERE purpose = 'sent'",
        "kbp",
    );
    world.peers.link(Product::Wmh, true);
    world.until(
        "SELECT count(*) FROM feed_positions WHERE purpose = 'sent'",
        "2",
    );
    world.made(1, "wmh", "question.answer", Q2, &json!({}));
    let mut says = restored(&[(Q, history(&[])), (Q2, history(&[]))]);
    says["changes --after 試験:1"] = refuse("resync");
    says["show"] = data(json!({ "items": [{ "ref": ME, "status": "ok" }] }));
    world.wmh(&says);
    world.waits(0, Q);
    world.until(SENT, "missing");
}

// ── 値の読み直し ──

const DOC: &str = "wmh:doc/00000000000000000000000081";
const DOC2: &str = "wmh:doc/00000000000000000000000082@1";
const KNOWN: &str = "kbp:knowledge/00000000000000000000000083@1";
const OPEN: &str = r#"{"all":"allow"}"#;
/// 覚えている値が、Codexに送れないか。参照の順
const VALUES: &str = "SELECT group_concat(ifnull(enforced_ai ->> '$.except.codex', 'allow'), ' ')
    FROM (SELECT * FROM given_items WHERE ref NOTNULL ORDER BY ref)";
const READ: &str = "SELECT group_concat(product || ifnull(position, '-') || (generation IS (SELECT generation FROM meta)), ' ')
    FROM (SELECT * FROM feed_positions WHERE purpose = 'visibility' ORDER BY product)";

fn moved(position: &str, all: &[&str]) -> Value {
    let one = |reference: &&str| json!({ "ref": reference, "type": "visibility", "source": null, "actor": USER, "op": op(9), "at": "x" });
    page(position, &all.iter().map(one).collect::<Vec<_>>(), 0)
}

/// `resolve` の答え。`status` が `ok` なら、Codexに送れないとする
fn answers(all: &[(&str, &str)]) -> Value {
    let no: Value = serde_json::from_str(NO_CODEX).unwrap();
    let one = |(reference, status): &(&str, &str)| match *status {
        "ok" => json!({ "ref": reference, "status": "ok", "ai": no }),
        "open" => {
            json!({ "ref": reference, "status": "ok", "ai": { "all": "allow", "except": {} } })
        }
        status => json!({ "ref": reference, "status": status }),
    };
    data(json!({ "items": all.iter().map(one).collect::<Vec<_>>() }))
}

impl World {
    /// 会話が、三つの対象を、どこにも送れるものとして読んだ。控えから戻した後の様子にもできる
    fn that_read(wmh: &Value, kbp: &Value, restored: bool) -> Self {
        let world = Self::new(wmh, kbp);
        let who = world.who[0];
        let content = || acz_store::Content {
            body: Some("読んで".into()),
            ..Default::default()
        };
        let saved = world.talks.ask(|runner| {
            runner.save(|writer| {
                let with = acz_store::With {
                    input: Some(content()),
                    ..Default::default()
                };
                let arrive = |new: &mut acz_store::Fresh<'_, '_>| acz_rules::Op::Arrive {
                    input: new.input(acz_rules::Source::User),
                    duplicate: false,
                };
                writer.turn(who, arrive, &with)
            })
        });
        saved.unwrap().unwrap().unwrap();
        for (at, reference) in [&format!("{DOC}@1#line=1-2"), DOC2, KNOWN]
            .into_iter()
            .enumerate()
        {
            world.sql(&format!(
                "INSERT INTO given_items (thread_id, turn, position, how, ref, source_ai, source_checked_at, enforced_ai)
                 VALUES ('{}', 1, {}, 'opened', '{reference}', '{OPEN}', '2030-01-01T00:00:00.000Z', '{OPEN}')",
                ulid(who), at + 1
            ));
        }
        let generation = if restored {
            "NULL"
        } else {
            "(SELECT generation FROM meta)"
        };
        world.sql(&format!(
            "INSERT INTO feed_positions SELECT column1, 'visibility', '前:1', 'x', {generation}
                 FROM (VALUES ('wmh'), ('kbp'))"
        ));
        world
    }

    /// 厳しくなったか、読み終えたか
    fn caught(&self, product: Product) -> (bool, bool) {
        let reader = Reader::open(&self.root).unwrap();
        let until = Instant::now() + LIMIT;
        let caught = self.reopener.catch_up(&reader, product, until).unwrap();
        (caught.tightened, caught.done)
    }

    fn unread(&self) -> usize {
        Reader::open(&self.root)
            .unwrap()
            .unread_products()
            .unwrap()
            .len()
    }

    /// 開き直した参照
    fn reopened(&self, name: &str) -> Vec<String> {
        let all = calls(&self.folder.path().join("config"), name);
        let all = all.iter().filter(|call| call["operation"] == "resolve");
        let words = all.flat_map(|call| call["argv"].as_array().unwrap().clone());
        let words = words.filter_map(|word| word.as_str().map(str::to_owned));
        words
            .filter(|word| {
                word.starts_with(name) && word.contains('/') && !word.contains(":actor/")
            })
            .collect()
    }
}

/// ふだんは、変化に出た参照だけを開き直す。知らされた版が違っても、同じ対象なら見る。答えが出なければ、位置を進めない
#[test]
fn acz_22_what_changed_is_reopened_whatever_its_version() {
    let doc = format!("{DOC}@1#line=1-2");
    let wmh = json!({ "changes": [moved("後:2", &[&format!("{DOC}@2")]), moved("後:2", &[&format!("{DOC}@2")]), page("後:2", &[], 0)],
        "resolve": [answers(&[(&doc, "unavailable")]), answers(&[(&doc, "ok")])] });
    let world = World::that_read(&wmh, &Value::Null, false);
    assert_eq!(world.caught(Product::Wmh), (false, true));
    assert_eq!(world.one(READ), "kbp前:11 wmh前:11", "取り直す");
    assert_eq!(world.caught(Product::Wmh), (true, true));
    assert_eq!(world.one(READ), "kbp前:11 wmh後:21");
    assert_eq!(world.one(VALUES), "allow deny allow");
    assert_eq!(world.caught(Product::Wmh), (false, true));
    assert_eq!(world.reopened("wmh"), [doc.clone(), doc]);
}

/// ACZを控えから戻した後は、変化に出ていなくても、全部を開き直すまで、読み終えたことにしない。片方の製品だけでは足りず、
/// 答えのないものが一つでもあれば、まだ。途中までに分かった厳しさは残る
#[test]
fn acz_24_after_a_restore_everything_is_reopened() {
    let doc = format!("{DOC}@1#line=1-2");
    let wmh = json!({ "changes": page("後:2", &[], 0),
        "resolve": [answers(&[(&doc, "ok")]), refuse("busy"), answers(&[(&doc, "open"), (DOC2, "ok")])] });
    let kbp = json!({ "changes": [json!({ "error": ["busy", "架空"] }), page("後:5", &[], 0)], "resolve": answers(&[(KNOWN, "open")]) });
    let world = World::that_read(&wmh, &kbp, true);
    let read = |reader| {
        let reading = acz_store::Reading::by(reader);
        let own = [format!("acz:thread/{}", ulid(world.who[1]))];
        Reader::open(&world.root)
            .unwrap()
            .resolve(&own, &reading)
            .map(|_| ())
    };
    let while_unread = |remaining| {
        assert_eq!(world.unread(), remaining);
        read(acz_rules::Reader::Human).unwrap();
        for reader in [
            acz_rules::Reader::Index,
            acz_rules::Reader::Ai(acz_rules::Provider("claude".into())),
            acz_rules::Reader::AnyAi,
        ] {
            assert_eq!(read(reader).unwrap_err().code(), "unavailable");
        }
    };
    while_unread(2);
    assert_eq!(world.caught(Product::Wmh), (true, false));
    assert_eq!(world.caught(Product::Wmh), (false, false));
    assert_eq!(world.one(VALUES), "allow deny allow");
    assert_eq!(world.caught(Product::Wmh), (true, true));
    // 緩んだ答えでは、緩めない
    assert_eq!(world.one(VALUES), "allow deny deny");
    assert_eq!(world.caught(Product::Kbp), (false, false));
    while_unread(1);
    assert_eq!(world.caught(Product::Kbp), (false, true));
    assert_eq!(world.unread(), 0);
    read(acz_rules::Reader::Index).unwrap();
    assert_eq!(world.one(READ), "kbp後:51 wmh後:21");
}

/// 製品が「この1件は、今は確かめられない」と答えたら、読み終える。その対象を持つ会話だけが残り、値が分かるまで、それだけを
/// 開き直す。製品の側が、ACZの答えを待っていることがあるため
#[test]
fn acz_24_one_value_that_cannot_be_confirmed_holds_only_its_talks() {
    let doc = format!("{DOC}@1#line=1-2");
    let wmh = json!({ "changes": page("後:2", &[], 0),
        "resolve": [answers(&[(&doc, "ok"), (DOC2, "unavailable")]), answers(&[(DOC2, "unavailable")]), refuse("busy"), answers(&[(DOC2, "ok")])] });
    let world = World::that_read(&wmh, &Value::Null, true);
    let held = || {
        let reader = Reader::open(&world.root).unwrap();
        let held = |who: ThreadId| reader.unsure_in(who).unwrap().len();
        world.who.map(held)
    };
    assert_eq!(world.caught(Product::Wmh), (true, true));
    assert_eq!(
        world.one("SELECT group_concat(product || ref) FROM unsure_refs"),
        format!("wmh{DOC2}")
    );
    assert_eq!(
        (world.unread(), held()),
        (1, [1, 0, 0]),
        "残るのは、KBPだけ"
    );
    assert_eq!(world.caught(Product::Wmh), (false, true));
    assert_eq!(
        world.caught(Product::Wmh),
        (false, true),
        "呼べない間も、読み終えたまま"
    );
    assert_eq!(held(), [1, 0, 0]);
    assert_eq!(world.caught(Product::Wmh), (true, true));
    assert_eq!(
        (held(), world.one(VALUES)),
        ([0; 3], "allow deny deny".into())
    );
    assert_eq!(world.caught(Product::Wmh), (false, true));
    assert_eq!(world.reopened("wmh"), [&doc, DOC2, DOC2, DOC2, DOC2]);
}

/// なくなっていた対象は、最後に確かめた値を使い、数と、いつの値かを利用者に示す
#[test]
fn what_is_gone_after_a_restore_is_told_with_the_time_of_its_value() {
    let doc = format!("{DOC}@1#line=1-2");
    let wmh = json!({ "changes": page("後:2", &[], 0), "resolve": answers(&[(&doc, "not_found"), (DOC2, "lost")]) });
    let world = World::that_read(&wmh, &Value::Null, true);
    assert_eq!(world.caught(Product::Wmh), (false, true));
    let told = "SELECT group_concat(body ->> 'count' || ' ' || (body ->> 'oldest')) FROM notifications WHERE kind = 'values_unconfirmed'";
    assert_eq!(world.one(told), "2 2030-01-01T00:00:00.000Z");
}

/// `changes` を扱えない製品も、全部を開き直せたら、読み終える。後で扱えるようになったら、位置を取って、もう一度全部を開き直す
#[test]
fn a_product_without_changes_is_read_by_reopening_everything() {
    let kbp = json!({ "changes": refuse("unsupported"), "resolve": answers(&[(KNOWN, "ok")]) });
    let mut world = World::that_read(&Value::Null, &kbp, true);
    assert_eq!(world.caught(Product::Kbp), (true, true));
    assert_eq!(world.one(READ), "kbp-1 wmh前:10");
    // ふだんは、もう何も開き直さず、`changes` も呼ばない
    assert_eq!(world.caught(Product::Kbp), (false, true));
    assert_eq!(world.reopened("kbp"), [KNOWN]);
    let conf = world.folder.path().join("config");
    let changes = || {
        calls(&conf, "kbp")
            .iter()
            .filter(|call| call["operation"] == "changes")
            .count()
    };
    assert_eq!(changes(), 1);
    // 新しい実行ファイル。扱えないことを、忘れる
    script(
        &conf,
        "kbp",
        &json!({ "resolve": answers(&[(KNOWN, "ok")]) }),
    );
    world.reopener = Reopener::new(Some(world.peers.clone()));
    world.reopener.attach(world.talks.users());
    assert_eq!(world.caught(Product::Kbp), (false, true));
    assert_eq!(world.reopened("kbp"), [KNOWN, KNOWN]);
    assert_eq!(world.one(READ), "kbp試験:11 wmh前:10");
}

/// 相手が控えから戻ったら、全部を開き直す。値が緩んで戻っていても、ACZの値は緩まない
#[test]
fn acz_22_a_restored_product_does_not_loosen_what_acz_knows() {
    let doc = format!("{DOC}@1#line=1-2");
    let wmh = json!({ "changes --after 前:1": refuse("resync"), "changes": page("新:7", &[], 0),
        "resolve": [answers(&[(&doc, "ok")]), answers(&[(&doc, "open"), (DOC2, "open")])] });
    let world = World::that_read(&wmh, &Value::Null, false);
    // 途中で答えがなくなった。位置は前のまま
    assert_eq!(world.caught(Product::Wmh), (true, true));
    assert_eq!(world.one(READ), "kbp前:11 wmh前:11");
    assert_eq!(world.caught(Product::Wmh), (false, true));
    assert_eq!(world.one(READ), "kbp前:11 wmh新:71");
    assert_eq!(world.one(VALUES), "allow deny allow");
}

/// 相手が控えから戻って、前に開けた参照が開けなくなったら、最後に覚えた題と日時を添えて、利用者に一度示す
#[test]
fn what_a_restored_product_lost_is_told_with_its_last_title() {
    let doc = format!("{DOC}@1#line=1-2");
    let wmh = json!({ "changes --after 前:1": refuse("resync"), "changes": page("新:7", &[], 0),
        "resolve": answers(&[(&doc, "not_found"), (DOC2, "open")]) });
    let world = World::that_read(&wmh, &Value::Null, false);
    world.sql(&format!(
        "UPDATE given_items SET title = '架空の題' WHERE ref = '{doc}'"
    ));
    assert_eq!(world.caught(Product::Wmh), (false, true));
    assert_eq!(world.caught(Product::Wmh), (false, true));
    let told = "SELECT group_concat(kind || (body ->> 'items')) FROM notifications";
    let want = json!([{ "at": "2030-01-01T00:00:00.000Z", "ref": doc, "shut": false, "title": "架空の題" }]);
    assert_eq!(world.one(told), format!("outside_lost{want}"));
}

/// 相手が控えから戻ったら、控えの後にしたことを、今の世代の初めから、続きまで読む。公開範囲を変えたことのある対象が開けなければ、
/// どのAIにも送らない。失われただけなら、最後の値のまま。途中で読めなければ、位置を残さずに、初めからやり直す
#[test]
fn acz_22_what_was_shut_before_the_restore_is_not_sent() {
    let shut = |position: &str, reference: &str, limited| {
        let mut page = moved(position, &[reference]);
        page["more"]["limited"] = json!(limited);
        page
    };
    let doc = format!("{DOC}@1#line=1-2");
    let rest = shut("新:5", "wmh:doc/00000000000000000000000099", 0);
    let mut wmh = json!({ "changes --after 前:1": refuse("resync"), "changes --after 新:0": shut("新:3", DOC, 1),
        "changes --after 新:3": refuse("busy"), "changes": page("新:7", &[], 0),
        "resolve": answers(&[(&doc, "not_found"), (DOC2, "lost")]) });
    let world = World::that_read(&wmh, &Value::Null, false);
    let whole = "SELECT group_concat(enforced_ai ->> '$.all', ' ') FROM (SELECT * FROM given_items ORDER BY ref)";
    for _ in 0..2 {
        assert_eq!(world.caught(Product::Wmh), (false, true));
        assert_eq!(world.one(READ), "kbp前:11 wmh前:11", "位置を残さない");
        assert_eq!(world.one(whole), "allow allow allow");
    }
    assert_eq!(world.called("wmh", "resolve"), 0);
    // 読み終えるまで、写しを渡さない。外した製品は、読めないままになるので、数えない
    assert_eq!(world.reopener.held(), [Product::Wmh]);
    world.peers.link(Product::Wmh, false);
    assert_eq!(world.reopener.held(), []);
    world.peers.link(Product::Wmh, true);
    wmh["changes --after 新:3"] = rest;
    world.wmh(&wmh);
    assert_eq!(world.caught(Product::Wmh), (true, true));
    assert_eq!(world.one(READ), "kbp前:11 wmh新:71");
    assert_eq!(world.reopener.held(), []);
    assert_eq!(world.one(whole), "allow deny allow");
    let told = "SELECT group_concat((body ->> 'count') || ' ' || (body ->> 'shut')) FROM notifications WHERE kind = 'outside_lost'";
    assert_eq!(world.one(told), "2 1");
    // 今の位置を先に取り、絞って読む
    let calls = calls(&world.folder.path().join("config"), "wmh");
    let changes = calls.iter().filter(|call| call["operation"] == "changes");
    let words: Vec<String> = changes
        .map(|call| {
            let argv = call["argv"].as_array().unwrap().iter();
            let words: Vec<_> = argv.map(|word| word.as_str().unwrap()).collect();
            let after = |name| {
                words
                    .iter()
                    .position(|one| *one == name)
                    .map(|at| words[at + 1])
            };
            format!(
                "{} {}",
                after("--after").unwrap_or("-"),
                after("--type").unwrap_or("-")
            )
        })
        .collect();
    let round = [
        "前:1 -",
        "- -",
        "新:0 redacted,visibility",
        "新:3 redacted,visibility",
    ];
    assert_eq!(words, round.repeat(3));
    // 次からは、控えた位置の先を読む
    world.caught(Product::Wmh);
    assert_eq!(world.one(whole), "allow deny allow");
    // 控えから戻ったのでなければ、開けないだけでは、値を変えない
    let gone = answers(&[(&doc, "not_found")]);
    let usual = json!({ "changes": moved("後:2", &[DOC]), "resolve": gone });
    let world = World::that_read(&usual, &Value::Null, false);
    assert_eq!(world.caught(Product::Wmh), (false, true));
    assert_eq!(world.one(whole), "allow allow allow");
}

/// 失われたものに値が付いていれば、前の値と厳しい方を使う
#[test]
fn acz_22_the_value_of_a_lost_target_is_taken_when_stricter() {
    let doc = format!("{DOC}@1#line=1-2");
    let mut lost = answers(&[(&doc, "lost"), (DOC2, "lost")]);
    lost["data"]["items"][1]["ai"] = serde_json::from_str(NO_CODEX).unwrap();
    let wmh = json!({ "changes --after 前:1": refuse("resync"), "changes": page("新:7", &[], 0), "resolve": lost });
    let world = World::that_read(&wmh, &Value::Null, false);
    assert_eq!(world.caught(Product::Wmh), (true, true));
    assert_eq!(world.one(VALUES), "allow allow deny");
}

/// 相手で消された対象は、写しを消し、渡したTurnを利用者に示す。実体が失われただけなら、写しは残す。渡していないものは示さない
#[test]
fn acz_46_what_a_product_erased_is_erased_here_and_told() {
    let one = |reference: &str, kind: &str, number| change(reference, kind, number, Value::Null);
    let wmh = json!({ "changes": page("後:2", &[one(DOC, "redacted", 5), one(DOC2.trim_end_matches("@1"), "lost", 6),
        one("wmh:doc/00000000000000000000000099", "redacted", 7)], 0) });
    let world = World::that_read(&wmh, &Value::Null, false);
    world.sql("UPDATE given_items SET title = '題' || position");
    let titles =
        "SELECT group_concat(title, ' ') FROM (SELECT * FROM given_items ORDER BY position)";
    let told = "SELECT group_concat(kind || ' ' || (body ->> 'ref') || ' ' || (body ->> 'count'), char(10))
                FROM (SELECT * FROM notifications ORDER BY id)";
    let want = format!("source_redacted {DOC}@1 1\nsource_lost {DOC2} 1");
    for _ in 0..2 {
        assert_eq!(world.caught(Product::Wmh), (false, true));
        assert_eq!(world.one(titles), "［消去］ 題2 題3");
        assert_eq!(world.one(told), want, "一度だけ示す");
        world.sql("UPDATE feed_positions SET position = '前:1'");
    }
    // 相手が控えから戻ると、済んだ消去も、もう一度読む。消した後に渡したものは、伏せず、知らせもしない
    let mut old = one(DOC, "redacted", 5);
    old["at"] = json!("2000-01-01T00:00:00.000Z");
    let again = json!({ "changes --after 前:1": refuse("resync"), "changes --after 新:0": page("新:5", &[old], 0),
        "changes": page("新:7", &[], 0), "resolve": answers(&[(&format!("{DOC}@1#line=1-2"), "open"), (DOC2, "open")]) });
    let world = World::that_read(&again, &Value::Null, false);
    world.sql("UPDATE given_items SET title = '題' || position");
    assert_eq!(world.caught(Product::Wmh), (false, true));
    assert_eq!(world.one(titles), "題1 題2 題3");
    let sources = "SELECT count(*) FROM notifications WHERE kind GLOB 'source_*'";
    assert_eq!(world.one(sources), "0");
    // いつ読んだか分からない文が混ざっていれば、それだけを伏せて、知らせる
    world.sql(&format!(
        "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, origin_ref, created_at)
             VALUES ('{}', '{}', 1, 'wmh', '前の文', '{DOC}', 'x');
         UPDATE feed_positions SET position = '前:1'",
        op(99),
        ulid(world.who[0])
    ));
    assert_eq!(world.caught(Product::Wmh), (false, true));
    assert_eq!(world.one(titles), "題1 題2 題3");
    let body = "SELECT body FROM turn_inputs WHERE kind = 'wmh'";
    assert_eq!(world.one(body), "［消去］");
    assert_eq!(world.one(sources), "1");
    // ACZが3製品から消したときの変化なら、写しは消すが、知らせない
    let world = World::that_read(&wmh, &Value::Null, false);
    world.sql(&format!(
        "UPDATE given_items SET title = '題' || position;
         INSERT INTO erasures_elsewhere VALUES ('{}', 'wmh', 'done', 1, 'わけ', NULL, 'x', 'x')",
        op(5)
    ));
    assert_eq!(world.caught(Product::Wmh), (false, true));
    assert_eq!(world.one(titles), "［消去］ 題2 題3");
    assert_eq!(world.one(told), format!("source_lost {DOC2} 1"));
}

/// ACZ-23 同じTurnで知識を書いて開き直す輪と、二つの会話で互いの知識を開く輪。
/// 偽KBPは実際の確認用の返事と知識自身の値を重ね、その値で次の resolve に答える。
#[test]
fn acz_23_r17_cycles_resolve_with_and_without_restore() {
    let other = "kbp:knowledge/00000000000000000000000084@1";
    for restore in [false, true] {
        for size in [1, 2] {
            let keys = &[KNOWN, other][..size];
            let unknown = keys
                .iter()
                .map(|key| (*key, "unavailable"))
                .collect::<Vec<_>>();
            let kbp = json!({"changes":moved("後:2",keys),"resolve":answers(&unknown)});
            let doc = format!("{DOC}@1#line=1-2");
            let wmh = json!({"changes":moved("後:2",&[DOC]),"resolve":answers(&[(&doc,"ok"),(DOC2,"open")])});
            let world = World::that_read(&wmh, &kbp, restore);
            if size == 2 {
                let b = ulid(world.who[1]);
                world.sql(&format!("INSERT INTO turns (thread_id,number,state,created_at) VALUES ('{b}',1,'waiting','x');
                    INSERT INTO given_items(thread_id,turn,position,how,ref,source_ai,source_checked_at,enforced_ai)
                    VALUES ('{b}',1,1,'opened','{other}','{OPEN}','x','{OPEN}')"));
            }
            let conf = world.folder.path().join("config");
            let run = |args: &[&str]| {
                let mut command = std::process::Command::new(common::live::acz());
                command
                    .args(args)
                    .arg("--json")
                    .env("ACZ_DATA", world.root.path())
                    .env("ACZ_CONFIG", &conf)
                    .env_remove("ACZ_TOKEN")
                    .env_remove("ACZ_FOR")
                    .env_remove("ACZ_AI");
                acz_os_platform::configure_background(&mut command);
                let result = command.output().unwrap();
                let value: Value =
                    serde_json::from_slice(&result.stdout).unwrap_or_else(|_| panic!("{result:?}"));
                value
            };
            let own = |i: usize| format!("acz:thread/{}#turn=1", ulid(world.who[i]));
            let resolve = |i| run(&["resolve", &own(i), "--for", "index"]);
            if restore {
                assert_eq!(resolve(0)["error"]["code"], "unavailable");
            }
            assert!(world.caught(Product::Wmh).1);
            assert!(world.caught(Product::Kbp).1);
            assert_eq!(
                world.one("SELECT count(*) FROM unsure_refs"),
                size.to_string()
            );
            let mut items = vec![];
            for (i, key) in keys.iter().enumerate() {
                // 知識iは次の会話が書いた。その会話は次の知識を開いた
                let writer = (i + 1) % size;
                let reply = resolve(writer);
                let read = run(&["thread", "read", &own(writer), "--for", "ai:claude"]);
                println!("IGK resolve {reply}\nIGK read {read}");
                assert_eq!(read["error"]["code"], "unavailable", "{read}");
                assert!(!read.to_string().contains(KNOWN));
                assert!(
                    reply["warnings"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|w| w["code"] == "stale_source" && w.get("ref").is_none())
                );
                let answer = &reply["data"]["items"][0];
                assert_eq!(answer["status"], "ok", "{reply}");
                assert_eq!(answer["hidden"], json!(["title"]));
                let partial: acz_store::AiValue = answer["ai"].to_string().parse().unwrap();
                assert_eq!(partial.allows("codex"), writer != 0);
                let mut ai = answer["ai"].clone();
                ai["except"]["agy"] = json!("deny");
                items.push(json!({"ref":key,"status":"ok","ai":ai}));
            }
            script(
                &conf,
                "kbp",
                &json!({"changes":page("後:2",&[],0),"resolve":data(json!({"items":items}))}),
            );
            assert!(world.caught(Product::Kbp).1);
            assert_eq!(world.one("SELECT count(*) FROM unsure_refs"), "0");
            for i in 0..size {
                let now = resolve(i);
                let denied = &now["data"]["items"][0]["ai"]["except"];
                assert_eq!(denied["agy"], "deny", "{now}");
                assert_eq!(denied["codex"], "deny", "{now}");
            }
        }
    }
}

/// ACZ-23 変更の合図のない不通は通す。個別の未確認は別の合図なしで解ける
#[test]
fn acz_23_r17_pending_from_changes_or_indirect_only() {
    let wmh = json!({"changes":[moved("後:2",&[DOC2]),page("後:2",&[],0)],"resolve":[answers(&[(DOC2,"unavailable")]),answers(&[(DOC2,"open")])]});
    let kbp = json!({"changes":page("後:2",&[],0),"resolve":[refuse("unavailable"),answers(&[(KNOWN,"unavailable")]),answers(&[(KNOWN,"ok")])]});
    let world = World::that_read(&wmh, &kbp, false);
    let reader = Reader::open(&world.root).unwrap();
    let held = || reader.unsure_in(world.who[0]).unwrap().len();
    let reopen = || {
        world
            .reopener
            .reopen(&world.root, world.who[0], Instant::now() + LIMIT)
            .unwrap()
    };
    assert!(world.caught(Product::Wmh).1);
    assert_eq!(held(), 1);
    assert!(reader.unsure_in(world.who[1]).unwrap().is_empty());
    assert!(world.caught(Product::Wmh).1);
    assert_eq!(held(), 0);
    reopen();
    assert_eq!(held(), 0);
    reopen();
    assert_eq!(held(), 1);
    assert!(world.caught(Product::Kbp).1);
    assert_eq!(held(), 0);
    assert_eq!(world.one(VALUES), "deny allow allow");
}

/// ACZ-23 位置を初めて取る読み直しでも、知識の個別の未確認を残す
#[test]
fn acz_23_r17_indirect_without_visibility() {
    let kbp = json!({"changes":page("後:2",&[],0),"resolve":[answers(&[(KNOWN,"unavailable")]), answers(&[(KNOWN,"ok")])]});
    let world = World::that_read(&Value::Null, &kbp, false);
    world.sql(
        "UPDATE feed_positions SET position=NULL WHERE product='kbp' AND purpose='visibility'",
    );
    assert!(world.caught(Product::Kbp).1);
    assert_eq!(world.one("SELECT ref FROM unsure_refs"), KNOWN);
    assert!(world.caught(Product::Kbp).1);
    assert_eq!(world.one("SELECT count(*) FROM unsure_refs"), "0");
}

/// ACZ-23・46 次のページを失っても、受けた消去と変更を守る
#[test]
fn acz_46_r17_first_page_survives_an_interrupted_read() {
    let first = page(
        "後:2",
        &[
            change(DOC, "redacted", 5, Value::Null),
            change(DOC2.trim_end_matches("@1"), "visibility", 6, Value::Null),
        ],
        1,
    );
    let wmh = json!({"changes":[first,refuse("busy")]});
    let world = World::that_read(&wmh, &Value::Null, false);
    world.sql("UPDATE given_items SET title='題'||position");
    world.caught(Product::Wmh);
    assert_eq!(
        world.one("SELECT title FROM given_items WHERE position=1"),
        "［消去］"
    );
    assert_eq!(world.one("SELECT ref FROM unsure_refs"), DOC2);
    assert_eq!(world.one(READ), "kbp前:11 wmh前:11");
}

/// ACZ-23 準備を始めた後に初めて未確認を知ったら、送信確定に渡す前に止める
#[test]
fn acz_23_r17_first_prepare_itself_waits() {
    use acz_server::desk::{
        keys::Keys,
        scene::{Shared, TalkScene},
    };
    let changes = page("後:2", &[], 0);
    let kbp = json!({"changes":changes,"resolve":answers(&[(KNOWN,"unavailable")])});
    let world = World::that_read(&json!({"changes":changes}), &kbp, false);
    let shared = Shared::of(&world.folder.path().join("bin/git-remote-acz"), "");
    let reader = Reader::open(&world.root).unwrap();
    let scene = TalkScene::new(world.here.clone(), shared, reader, Keys::default())
        .with_reopener(world.reopener.clone(), LIMIT);
    let result = scene.prepare(&ToPrepare {
        thread: world.who[0],
        turn: acz_rules::TurnNo(1),
        inputs: vec![acz_store::InputText {
            id: acz_rules::InputId(1),
            kind: "user".into(),
            body: Some("読んで".into()),
            attachments: vec![],
            about: None,
            question: None,
            origin: None,
        }],
        sessions: vec![],
        lost: None,
    });
    let Err(PrepareError::Materials(why)) = result else {
        panic!("準備の時点で保留されなかった")
    };
    assert!(
        why.contains("変更を確認中") && !why.contains(KNOWN),
        "{why}"
    );
}
