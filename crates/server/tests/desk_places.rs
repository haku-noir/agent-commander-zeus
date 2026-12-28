//! 会話から作業場所を作る（10章「作業場所を作る」）。本物の口と、本物の `git` で動かす。

mod common;

use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use acz_fake_provider::SCRIPT_FILE;
use acz_fake_provider::harness::{Records, Script};
use acz_rules::ThreadId;
use acz_server::desk::http::{Hub, local};
use acz_server::desk::scene::Shared;
use acz_server::desk::{Desk, Here};
use acz_store::{
    GitPlace, Making, NewThread, NewWorkspace, NewWorktree, Operation, SystemSource, Ulid, Writer,
};
use acz_workspace_git::Reading;
use serde_json::{Value, json};

use common::live::*;
use common::{made, operation};

const CREATE: &str = "/agent/v1/workspace/create";
/// 作った作業場所の、名前と様子
const ROWS: &str = "SELECT group_concat(name || ':' || ifnull(making, 'ok'), ' ')
    FROM (SELECT * FROM workspaces WHERE kind = 'worktree' ORDER BY name)";

/// 口だけを動かす。CLIは開かない。
struct Stage {
    // 口を動かすものから捨てる。`house` が持つフォルダは、DBを開いている `desk` より後
    _runtime: tokio::runtime::Runtime,
    desk: Arc<Desk>,
    house: House,
    port: u32,
    keys: Vec<String>,
}

fn root_of(house: &House) -> String {
    git(&house.at("work"), &["rev-list", "--max-parents=0", "HEAD"])
        .trim()
        .into()
}

/// `work` を、Gitのリポジトリとして登録し直す
fn registered(house: &House) -> Writer {
    let mut writer = Writer::open(&house.root, SystemSource).unwrap();
    let work = acz_os_platform::real_place(&house.at("work")).unwrap();
    let place = NewWorkspace {
        name: "仕事".into(),
        path: work.to_string_lossy().into_owned(),
        git: Some(GitPlace {
            worktree: false,
            roots: vec![root_of(house)],
            cut: false,
        }),
    };
    writer.add_workspace(&operation(501), &place).unwrap();
    house.sql(&format!(
        "UPDATE workspaces SET path = '{}'",
        work.display()
    ));
    writer
}

fn stage(root: impl FnOnce(&House) -> Option<PathBuf>) -> Stage {
    let house = House::new(Kind::Claude, &Script::new());
    let mut writer = registered(&house);
    let new = NewThread {
        title: None,
        workspace: house.one("SELECT id FROM workspaces").parse().unwrap(),
        profile: None,
        provider: Some("claude".into()),
        model: None,
        effort: None,
    };
    let other = made(writer.add_thread(&operation(502), &new).unwrap());
    let here = Here {
        data: house.root.clone(),
        config: house.at("conf"),
        url: "http://127.0.0.1:1".into(),
        screens: vec![],
        remote: None,
        push_broker: false,
        push_hook: false,
        push_grant: Duration::from_secs(3600),
        worktrees: root(&house),
        connected: Default::default(),
        peers: None,
        sources: Default::default(),
        registrar: Default::default(),
    };
    let shared = Shared::of(&house.at("bin/git-remote-acz"), "");
    let (desk, _) = Desk::open(&here, &shared, &Default::default(), writer, |_| {}).unwrap();
    let desk = Arc::new(desk);
    let hub = Hub::default();
    hub.show(Some(desk.clone()));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"));
    let listener = listener.unwrap();
    let port = listener.local_addr().unwrap().port().into();
    let app = local(hub, Default::default());
    runtime.spawn(async move { axum::serve(listener, app).await });
    let keys = [house.who, ThreadId(other.number())].map(|who| {
        let (key, held) = desk.keys.give(who).unwrap();
        // 試験の間、使えるままにする
        std::mem::forget(held);
        key
    });
    Stage {
        house,
        desk,
        port,
        keys: keys.into(),
        _runtime: runtime,
    }
}

fn ask(operation: &str, name: &str) -> Value {
    json!({ "operation": operation, "ask": { "name": name } })
}

impl Stage {
    fn call(&self, who: usize, body: &Value) -> Told {
        let key = format!("Bearer {}", self.keys[who]);
        call_at(
            self.port,
            "POST",
            &[("Authorization", &key)],
            CREATE,
            Some(body),
        )
        .unwrap()
    }

    #[track_caller]
    fn made(&self, name: &str) -> Told {
        let told = self.call(0, &ask(&new_operation(), name));
        assert_eq!(told.status, 200, "{told:?}");
        told
    }

    /// 断ったわけ。何も残っていないことも確かめる
    #[track_caller]
    fn refused(&self, name: &str) -> String {
        let before = (self.house.one(ROWS), self.branches());
        let told = self.call(0, &ask(&new_operation(), name));
        assert!([400, 409].contains(&told.status), "{told:?}");
        assert_eq!((self.house.one(ROWS), self.branches()), before);
        told.body["message"].as_str().unwrap().into()
    }

    fn branches(&self) -> String {
        git(
            &self.house.at("work"),
            &["for-each-ref", "--format=%(refname:short)"],
        )
    }

    fn tree(&self, name: &str) -> PathBuf {
        self.house.at("work-worktrees").join(name)
    }
}

/// 作ると、番号、場所、ブランチ、いつもの `git` と違うところを返す。仕掛けたプログラムは動かない。送り直しても、
/// 二つはできない（ACZ-56）
#[test]
fn acz_56_57_a_worktree_is_made_once_and_runs_nothing() {
    let stage = stage(|_| None);
    let work = stage.house.at("work");
    let mark = stage.house.at("mark").to_string_lossy().replace('\\', "/");
    std::fs::write(work.join(".gitattributes"), "*.bin filter=lfs\n").unwrap();
    std::fs::write(work.join("b.bin"), "指し先\n").unwrap();
    git(&work, &["add", ".gitattributes", "b.bin"]);
    git(&work, &["commit", "-q", "-m", "y"]);
    let program = format!("echo x >> '{mark}'");
    let smudge = format!("sh -c \"{program}; cat\"");
    let watch = format!("{program}; :");
    for (name, value) in [
        ("filter.lfs.smudge", smudge.as_str()),
        ("hook.x.event", "post-checkout"),
        ("hook.x.command", &program),
        ("core.fsmonitor", &watch),
    ] {
        git(&work, &["config", name, value]);
    }

    let first = ask(&new_operation(), "fix-1");
    let told = stage.call(0, &first);
    assert_eq!(told.status, 200, "{told:?}");
    let at = &told.body["place"];
    assert_eq!(at["branch"], "fix-1");
    let path = PathBuf::from(at["path"].as_str().unwrap());
    assert_eq!(
        path,
        acz_os_platform::real_place(&stage.tree("fix-1")).unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(path.join("b.bin")).unwrap(),
        "指し先\n"
    );
    let warned = &told.body["warnings"];
    assert_eq!(warned[0]["code"], "filters_not_applied", "{warned}");
    assert_eq!(warned.as_array().unwrap().len(), 1);
    let id = told.body["items"][0]["ref"].as_str().unwrap();
    let id = id.strip_prefix("acz:workspace/").unwrap();
    let row = format!(
        "SELECT w.kind || (w.made_from = f.id) || (w.repository_id = f.repository_id)
             || (w.archived_at IS NULL) FROM workspaces AS w JOIN workspaces AS f ON f.kind = 'git'
         WHERE w.id = '{id}'"
    );
    assert_eq!(stage.house.one(&row), "worktree111");
    assert!(!stage.house.at("mark").exists());

    let again = stage.call(0, &first);
    assert_eq!(again.body["again"], json!(true), "{again:?}");
    assert_eq!(again.body["items"], told.body["items"]);
    assert_eq!(again.body["place"], told.body["place"]);
    assert_eq!(stage.house.one(ROWS), "fix-1:ok");
    // 名乗りの違うものと、ほかの会話には、前の返事を渡さない
    let mut named = first.clone();
    named["claims"] = json!({ "actor": "wmh:actor/1" });
    assert_eq!(stage.call(0, &named).status, 403);
    assert_eq!(stage.call(1, &first).body["error"], "op_mismatch");
    // コミットに入っていない規則は、付いて行かない。入れれば、付いて行く
    std::fs::create_dir(work.join(".acz")).unwrap();
    std::fs::write(work.join(".acz/rules.toml"), "").unwrap();
    let codes = |told: &Told| -> Vec<String> {
        let all = told.body["warnings"].as_array().unwrap().iter();
        all.map(|one| one["code"].as_str().unwrap().into())
            .collect()
    };
    let bare = codes(&stage.made("bare"));
    assert_eq!(bare, ["filters_not_applied", "rules_not_carried"]);
    git(&work, &["-c", "core.fsmonitor=false", "add", ".acz"]);
    git(&work, &["commit", "-q", "-m", "規則"]);
    assert_eq!(codes(&stage.made("whole")), ["filters_not_applied"]);
    // 作った場所を片付けた後でも、送り直しの返事は同じ
    std::fs::remove_dir_all(&path).unwrap();
    assert_eq!(stage.call(0, &first).body["items"], told.body["items"]);
    stage.desk.talks.close();
}

/// 使えない名前と場所は断り、何も残さない
#[test]
fn a_place_that_cannot_be_used_is_refused() {
    let stage = stage(|_| None);
    let work = stage.house.at("work");
    for name in ["", "../a", "a/b", "-b", "nul", "a.lock"] {
        assert!(stage.refused(name).contains("名前は、英数字"), "{name}");
    }
    git(&work, &["branch", "taken"]);
    assert!(stage.refused("taken").contains("もうある"));
    std::fs::create_dir_all(stage.tree("there")).unwrap();
    assert!(stage.refused("there").contains("もうある"));
    stage.made("a");
    assert!(stage.refused("a").contains("もうある"));

    // 送れない場所と、ほかの作業場所の中は、同じ文
    let real = acz_os_platform::real_place(&stage.house.at("work-worktrees")).unwrap();
    let key = |path: &std::path::Path| acz_os_platform::workspace_path_key(&path.to_string_lossy());
    let rule = |path: &std::path::Path| {
        format!(
            "INSERT INTO path_rules VALUES ('{}', '{}', '{{\"all\":\"deny\"}}', 'x')",
            key(path),
            path.display()
        )
    };
    stage.house.sql(&rule(&real.join("away")));
    let hidden = stage.refused("away");
    stage.house.sql("DELETE FROM path_rules");
    let outer = real.join("outer");
    stage.house.sql(&format!(
        "INSERT INTO workspaces (id, name, kind, path, path_key, created_at)
         VALUES ('{}', 'x', 'folder', '{}', '{}', 'x')",
        Ulid::from_number(7),
        outer.join("in").display(),
        key(&outer.join("in"))
    ));
    assert_eq!(stage.refused("outer"), hidden);
    assert!(!hidden.contains("送れない"), "{hidden}");

    // 元の中の送れない場所は、新しい場所でも送れない
    let secret = acz_os_platform::real_place(&work).unwrap().join("secret");
    stage.house.sql(&rule(&secret));
    stage.made("b");
    let there = "SELECT count(*) FROM path_rules WHERE path_key = ";
    let there = format!("{there}'{}'", key(&real.join("b").join("secret")));
    assert_eq!(stage.house.one(&there), "1");

    // 凍結した後は作れない
    stage.house.sql("UPDATE repositories SET frozen_at = 'x'");
    assert!(stage.refused("c").contains("凍結"));
    stage.house.sql("UPDATE repositories SET frozen_at = NULL");
    // 作業場所が、リポジトリの一部だけ
    std::fs::create_dir(work.join("src")).unwrap();
    let part = acz_os_platform::real_place(&work.join("src")).unwrap();
    let to = |path: &std::path::Path| {
        format!(
            "UPDATE workspaces SET path = '{}' WHERE kind = 'git'",
            path.display()
        )
    };
    stage.house.sql(&to(&part));
    assert!(stage.refused("c").contains("根ではない"));
    stage.house.sql(&to(&stage.house.at("home")));
    assert!(stage.refused("c").contains("Gitのリポジトリではない"));
    stage.desk.talks.close();
}

/// 設定で決めた根元に置く。3製品のデータと設定の中には置かない
#[test]
fn acz_39_the_root_can_be_set_but_not_inside_the_data() {
    let inside = [
        |house: &House| Some(house.root.path().into()),
        |house: &House| Some(house.at("conf")),
    ];
    let mut said = vec![];
    for root in inside {
        let stage = stage(root);
        said.push(stage.refused("a"));
        stage.desk.talks.close();
    }
    assert_eq!(said[0], said[1]);
    let stage = stage(|house| Some(house.at("home")));
    let told = stage.made("a");
    let at = stage.house.at("home").join("work-worktrees").join("a");
    let at = acz_os_platform::real_place(&at).unwrap();
    assert_eq!(told.body["place"]["path"], *at.to_string_lossy());
    stage.desk.talks.close();
}

/// 二つの会話が、同じ名前を同時に作っても、できるのは一つ。負けた方は、勝った方のものを消さない
#[test]
fn two_talks_making_the_same_name_get_one() {
    let stage = stage(|_| None);
    for round in 0..3 {
        let name = format!("same-{round}");
        let together = Barrier::new(2);
        let all: Vec<Told> = std::thread::scope(|scope| {
            let one = |who| {
                let body = ask(&new_operation(), &name);
                let (stage, together) = (&stage, &together);
                scope.spawn(move || {
                    together.wait();
                    stage.call(who, &body)
                })
            };
            let all = [one(0), one(1)];
            all.into_iter().map(|one| one.join().unwrap()).collect()
        });
        let mut status: Vec<u16> = all.iter().map(|told| told.status).collect();
        status.sort_unstable();
        assert_eq!(status, [200, 409], "{all:?}");
        let state = git(&stage.tree(&name), &["status", "--porcelain", "--branch"]);
        assert_eq!(state.trim(), format!("## {name}"));
    }
    assert_eq!(stage.house.one(ROWS), "same-0:ok same-1:ok same-2:ok");
    stage.desk.talks.close();
}

const LEFT: &str = "SELECT count(*) FROM notifications WHERE kind = 'worktree_left'";

/// Gitが作り終えてから、使えるようにする前に落ちたら、消さずに知らせる。同じ操作の送り直しに、できたとは答えない。
/// 何もできていなければ、忘れる
#[test]
fn a_crash_before_the_last_save_is_told_to_the_user() {
    let house = House::new(Kind::Claude, &Script::new());
    let mut writer = registered(&house);
    let work = acz_os_platform::real_place(&house.at("work")).unwrap();
    let reading = Reading::open(&house.root.sky().join("push"), &work).unwrap();
    let folder = reading.worktrees_folder(None).unwrap();
    let input = json!({ "name": "half" });
    let caller = format!("acz:thread/{}", Ulid::from_number(house.who.0));
    for (number, name) in [(601, "half"), (602, "none")] {
        let from = house.one("SELECT id FROM workspaces WHERE kind = 'git'");
        let new = new_tree(&house, from.parse().unwrap(), folder.join(name), name);
        let operation = Operation {
            id: Ulid::from_number(number),
            name: "workspace_create",
            caller: &caller,
            input: &input,
        };
        writer
            .begin_worktree(&operation, Some(house.who), &new)
            .unwrap();
    }
    reading.add_worktree(&folder, "half").unwrap();
    drop(writer);

    let live = house.start();
    assert_eq!(house.one(ROWS), "half:left");
    assert_eq!(house.one(LEFT), "1");
    let shown = house.get("/api/v1/workspaces");
    assert_eq!(
        shown["workspaces"].as_array().unwrap().len(),
        1,
        "まだ使えない"
    );
    live.kill();
    let _live = house.start();
    assert_eq!(house.one(LEFT), "1");
    // 利用者が登録すれば、そのまま使える
    let body = json!({ "operation": new_operation(), "path": folder.join("half") });
    let told = house.change("POST", "/api/v1/workspaces", &body);
    assert_eq!(told.status, 200, "{told:?}");
    assert_eq!(house.one(ROWS), "half:ok");
}

/// 落とす所。ここに名前のあるものが、できた時に落とす。初めと終わりは、行の様子で決める
const STAGES: [&str; 7] = [
    "",
    "work-worktrees/a",
    "work/.git/refs/heads/a",
    "work/.git/worktrees/a/gitdir",
    "work-worktrees/a/0.txt",
    "work/.git/worktrees/a/index",
    "使えるようになった",
];

/// エージェントの `acz` から作る。作っている間のどこで落ちても、始め直すと、できたか、知らせてあるか、何もないかの
/// どれかになる
#[test]
fn a_kill_at_any_stage_leaves_a_known_state() {
    std::thread::scope(|all| {
        for stage in STAGES {
            all.spawn(move || killed_at(stage));
        }
    });
}

fn killed_at(stage: &str) {
    let run = json!({ "do": "run", "argv": ["acz", "workspace", "create", "a", "--json"] });
    let script = Kind::Claude.begin(Script::new()).with(run).then("hold");
    let house = House::new(Kind::Claude, &script);
    drop(registered(&house));
    for number in 0..200 {
        std::fs::write(house.at("work").join(format!("{number}.txt")), "x\n").unwrap();
    }
    git(&house.at("work"), &["add", "-A"]);
    git(&house.at("work"), &["commit", "-q", "-m", "多い"]);
    let live = house.start();
    house.say("始めて");
    let count = |sql: &str| format!("SELECT count(*) FROM workspaces WHERE kind = 'worktree'{sql}");
    match stage {
        "" => house.until(&count(""), "1"),
        "使えるようになった" => house.until(&count(" AND making IS NULL"), "1"),
        made => {
            let end = Instant::now() + LIMIT;
            while !house.at(made).exists() {
                assert!(Instant::now() < end, "{made}\n{}", house.picture());
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
    live.kill();
    let _live = house.start();
    let there = house.at("work-worktrees").join("a");
    let rows = house.one(ROWS);
    match rows.as_str() {
        "" => assert!(!there.exists(), "{stage}"),
        "a:left" => {
            assert!(there.exists(), "{stage}");
            assert_eq!(house.one(LEFT), "1");
        }
        "a:ok" => {
            let recorded = "SELECT count(*) FROM requests WHERE operation = 'workspace_create'";
            assert_eq!(house.one(recorded), "1");
            let state = git(&there, &["status", "--porcelain", "--branch"]);
            assert_eq!(state.trim(), "## a");
        }
        other => panic!("{stage}: {other}"),
    }
    assert!(stage != "使えるようになった" || rows == "a:ok", "{rows}");
    git(&house.at("work"), &["fsck"]);
    eprintln!("落とした所「{stage}」: {rows}");
}

/// 本物の `acz` の返す形
#[test]
fn the_command_answers_with_the_place() {
    let run = |args: &[&str]| {
        let argv: Vec<&str> = ["acz", "workspace"].iter().chain(args).copied().collect();
        json!({ "do": "run", "argv": argv })
    };
    let op = new_operation();
    let script = Kind::Claude.begin(Script::new());
    let script = script
        .with(run(&["create", "a", "--op", &op, "--json"]))
        .with(run(&["create", "a", "--op", &op]))
        .with(run(&["create", "a", "--json"]))
        .with(run(&["create"]))
        .then("complete");
    let house = House::new(Kind::Claude, &script);
    drop(registered(&house));
    let _live = house.start();
    house.say("始めて");
    house.until(STATES, "completed");
    let all = house.records.of("command");
    let out = |at: usize| all[at]["stdout"].as_str().unwrap();
    let first: Value = serde_json::from_str(out(0)).unwrap();
    assert_eq!(
        (&first["ok"], &first["op"]),
        (&json!(true), &json!(op)),
        "{first}"
    );
    assert_eq!(first["data"]["place"]["branch"], "a");
    let path = first["data"]["place"]["path"].as_str().unwrap();
    assert!(
        out(1).contains(path) && out(1).contains("送り直し"),
        "{}",
        out(1)
    );
    let taken: Value = serde_json::from_str(out(2)).unwrap();
    assert_eq!(taken["error"]["code"], "blocked", "{taken}");
    let codes: Vec<&Value> = all.iter().map(|one| &one["code"]).collect();
    assert_eq!(codes[..2], [&json!(0), &json!(0)]);
    assert_ne!(codes[3], &json!(0));
    house.check();
}

/// 途中で移ると、今の応答は前の場所で終わり、待っていた入力から、新しい場所の新しいSessionで続く。引き継ぎも、元の
/// 作業場所の指示も渡る。戻っても、離れていた間のことが渡る
#[test]
fn a_talk_moves_with_what_was_said_and_what_is_waiting() {
    each(|kind| {
        let house = House::new(kind, &Script::new());
        let mut writer = registered(&house);
        let from: Ulid = house.one("SELECT id FROM workspaces").parse().unwrap();
        let rule = "この場所では、架空の決まりを守る";
        let unwritten = acz_store::SharedRow::unwritten().seen;
        writer
            .change_instructions(&operation(601), Some(from), &unwritten, rule)
            .unwrap();
        let (to, place) = tree_of(&house, &mut writer, from, "a");
        drop(writer);
        let moves = |to: Ulid| {
            let to = format!("acz:workspace/{to}");
            json!({ "do": "run", "argv": ["acz", "workspace", "use", to, "--json"] })
        };
        let script = kind.begin(Script::new()).with(moves(to));
        let script = script
            .with(json!({ "do": "wait", "file": "go" }))
            .with(text("一番の返答"))
            .then("complete");
        let script = kind.begin(script.with(launch(2)));
        house.set_script(&script.with(text("三番の返答")).then("complete"));
        let script = kind.begin(Script::new()).with(text("二番の返答"));
        let script = script.with(moves(from)).then("complete");
        std::fs::write(place.join(SCRIPT_FILE), script.to_string()).unwrap();
        let theirs = Records::new(place.join(format!("{SCRIPT_FILE}.records")));

        let _live = house.start();
        house.say("一番の依頼");
        house.until(&format!("SELECT workspace_id = '{to}' FROM threads"), "1");
        // 移った後、まだ応答しているうちに届く
        house.say("二番の依頼");
        assert!(theirs.of("start").is_empty());
        house.go("go");
        house.until(STATES, "completed completed");
        let input: String = theirs.of("stdin").iter().map(Value::to_string).collect();
        for words in [
            "一番の依頼",
            "一番の返答",
            "二番の依頼",
            "作業場所を移った。",
        ] {
            assert!(input.contains(words), "{kind:?} {words}\n{input}");
        }
        assert_eq!(house.arrivals("二番の依頼"), 0, "{kind:?}");
        let field = theirs.of("turn")[0]["instructions"].to_string();
        assert!(field.contains(rule), "{kind:?} {field}");
        let session = format!(
            "SELECT workspace_version || (instructed_from = '{from}') FROM sessions WHERE workspace_id = '{to}'"
        );
        assert_eq!(house.one(&session), "11");
        let given = "SELECT group_concat(DISTINCT range) FROM given_items WHERE section = 'rules:workspace'";
        assert_eq!(house.one(given), format!("v1@acz:workspace/{from}"));

        house.say("三番の依頼");
        house.until(STATES, "completed completed completed");
        let all = house.records.of("stdin");
        let all: String = all.iter().map(Value::to_string).collect();
        for words in ["二番の依頼", "二番の返答", "三番の依頼"] {
            assert!(all.contains(words), "{kind:?} {words}\n{all}");
        }
        let why = "SELECT group_concat(turn, ' ') FROM events
                   WHERE kind = 'new_session' AND text LIKE '%作業場所を移った'";
        assert_eq!(house.one(why), "2 3", "{}", house.picture());
        for one in house
            .records
            .of("command")
            .iter()
            .chain(&theirs.of("command"))
        {
            let out: Value = serde_json::from_str(one["stdout"].as_str().unwrap()).unwrap();
            assert_eq!(out["ok"], json!(true), "{one}");
            let at = &out["data"]["place"];
            assert!(at["path"].is_string() && at["branch"].is_null(), "{out}");
        }
    });
}

/// 作り終えた作業場所と、そのフォルダ
fn tree_of(house: &House, writer: &mut Writer, from: Ulid, name: &str) -> (Ulid, PathBuf) {
    let work = acz_os_platform::real_place(&house.at("work")).unwrap();
    let reading = Reading::open(&house.root.sky().join("push"), &work).unwrap();
    let folder = reading.worktrees_folder(None).unwrap();
    let new = new_tree(house, from, folder.join(name), name);
    let operation = operation(700);
    let Making::Now(made) = writer
        .begin_worktree(&operation, Some(house.who), &new)
        .unwrap()
    else {
        panic!("前に作っている")
    };
    reading.add_worktree(&folder, name).unwrap();
    writer.finish_worktree(&operation, made).unwrap();
    (made, folder.join(name))
}

fn new_tree(house: &House, from: Ulid, path: PathBuf, name: &str) -> NewWorktree {
    NewWorktree {
        from,
        name: name.into(),
        path: path.to_string_lossy().into_owned(),
        there: false,
        git: GitPlace {
            worktree: false,
            roots: vec![root_of(house)],
            cut: false,
        },
    }
}
