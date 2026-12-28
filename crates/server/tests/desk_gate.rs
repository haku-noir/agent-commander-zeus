//! 道具の許可の判断（10章）を、DBの設定と、道具の呼び出しの並びから確かめる。
//!
//! `ACZ-` の番号は、docs/DETAIL.md 14章の決まり。

mod common;

use std::path::{Path, PathBuf};

use acz_provider_traits::ShellOrigin;
use acz_provider_traits::link::{Permission, Shell, ToolAct};
use acz_rules::{ThreadId, TurnNo};
use acz_store::ApprovalKind::{External, Run, Tool};
use acz_store::{DataRoot, GivenItem, How, Reader, Records, Ulid, stage_attachment};

use common::Told::{self, *};
use common::*;

const MODES: [&str; 5] = ["request_review", "default", "auto", "turbo", "full_access"];

fn read(path: &Path) -> ToolAct {
    ToolAct::Read { path: shown(path) }
}

fn write(path: &Path) -> ToolAct {
    ToolAct::Write { path: shown(path) }
}

fn search(path: &Path) -> ToolAct {
    ToolAct::Search { path: shown(path) }
}

#[test]
fn the_approval_mode_decides_how_much_is_asked() {
    let mut desk = Desk::new();
    let outside = write(&desk.dir.path().join("elsewhere/a.txt"));
    let table: [(ToolAct, [Told; 5]); 5] = [
        // 規則のとおりなら、尋ねないもの
        (shell("git status"), [Ask(Run), Allow, Allow, Allow, Allow]),
        (
            write(&desk.work.join("a.txt")),
            [Ask(Run), Allow, Allow, Allow, Allow],
        ),
        // このPCの中で終わるもの
        (outside, [Ask(Run), Ask(Run), Allow, Allow, Allow]),
        // ほかの、確認するもの
        (
            shell("rm -rf build"),
            [Ask(Run), Ask(Run), Ask(Run), Allow, Allow],
        ),
        // ACZ-26：公開は、どのモードでも確認する
        (shell("npm publish"), [Ask(External); 5]),
    ];
    // 決めていなければ、規則のとおり
    for (act, told) in &table {
        assert_eq!(desk.rule(act), told[1], "{act:?}");
    }
    for (at, mode) in MODES.into_iter().enumerate() {
        desk.writer.set_approval_mode(mode).unwrap();
        for (act, told) in &table {
            assert_eq!(desk.rule(act), told[at], "{mode} {act:?}");
        }
        // 中身の分からない道具と、分類していないMCPの道具も、必ず確認する
        assert_eq!(desk.rule(&ToolAct::Unknown), Ask(Run), "{mode}");
        assert_eq!(desk.rule(&mcp("mail", "send")), Ask(Tool), "{mode}");
    }
    // 尋ねるわけを添える
    desk.writer.set_approval_mode("request_review").unwrap();
    let why = desk.why(&shell("git status"));
    assert!(why.contains("すべて確認する"), "{why}");
    let why = desk.why(&shell("rm -rf build"));
    assert!(!why.is_empty() && !why.contains("すべて確認する"), "{why}");
}

#[test]
fn what_cannot_be_read_is_asked() {
    let mut desk = Desk::new();
    let status = shell("git status");
    let rules = desk.work.join(".acz");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("rules.toml"), "これは TOML ではない = = =").unwrap();
    for mode in MODES {
        desk.writer.set_approval_mode(mode).unwrap();
        assert_eq!(desk.rule(&status), Ask(Run), "{mode}");
    }
    assert!(desk.why(&status).contains("rules.toml"));
    // 読めなくても、拒否は拒否のまま
    assert_eq!(desk.rule(&read(&desk.data.join("x"))), Deny);
    // 作業フォルダの規則は、厳しくする方向だけに効く
    let text = "[[shell]]\ncommand = \"git status\"\ndecision = \"deny\"\n\
                [[shell]]\ncommand = \"npm publish\"\ndecision = \"allow\"\n";
    std::fs::write(rules.join("rules.toml"), text).unwrap();
    assert_eq!(desk.rule(&status), Deny);
    assert_eq!(desk.rule(&shell("npm publish")), Ask(External));
    std::fs::remove_file(rules.join("rules.toml")).unwrap();
    assert_eq!(desk.rule(&status), Allow);

    // 知らないモードの名前と、読めない設定
    desk.writer.set_approval_mode("yolo").unwrap();
    assert_eq!(desk.rule(&status), Ask(Run));
    desk.sql("UPDATE settings SET value = '7' WHERE key = 'approval_mode'");
    assert_eq!(desk.rule(&status), Ask(Run));
    assert!(desk.why(&status).contains("設定を読めない"));
    // 消した会話の道具は、動かさない
    desk.sql("DELETE FROM settings; UPDATE threads SET archived_at = 'x', deleted_at = 'x'");
    assert_eq!(desk.rule(&status), Deny);
}

/// ACZ-39：どのモードでも、データの中には、自分の一時フォルダのほか触れない
#[test]
fn the_data_is_guarded_except_the_talks_own_files() {
    let mut desk = Desk::new();
    let own = desk.here().scratch(desk.who);
    let other = own.with_file_name("other");
    let db = desk.data.join("main/sky/acz.sqlite3");
    let rules = desk.work.join(".acz");
    std::fs::create_dir_all(&rules).unwrap();
    let text = "[[shell]]\ncommand = \"sqlite3\"\ndecision = \"allow\"\n";
    std::fs::write(rules.join("rules.toml"), text).unwrap();
    let inside = |command: &str, path: &Path| shell(&format!("{command} '{}'", shown(path)));
    let files = |path: &Path| {
        let raw = serde_json::json!({ "path": path.to_string_lossy() });
        (mcp("files", "read"), raw)
    };
    desk.sql("INSERT INTO tool_classes VALUES ('files/read', 'read', 'x')");
    for mode in MODES {
        desk.writer.set_approval_mode(mode).unwrap();
        for act in [
            write(&db),
            read(&db),
            search(&desk.data),
            read(&other.join("note.txt")),
            inside("cat", &db),
            inside("rg word", &desk.data),
            inside("sqlite3", &db),
            shell(&format!(
                "python -c \"import sqlite3; sqlite3.connect(r'{}')\"",
                db.display()
            )),
        ] {
            assert_eq!(desk.rule(&act), Deny, "{mode} {act:?}");
        }
        // 中身の分からない道具でも、場所が書いてあれば拒否する。読むだけと決めた道具でも同じ
        let (act, raw) = files(&db);
        assert_eq!(desk.rule_raw(&act, raw), Deny, "{mode}");
        let (_, raw) = files(&db);
        assert_eq!(desk.rule_raw(&ToolAct::Unknown, raw), Deny, "{mode}");
        // 設定ファイルは、読めるが書けない
        for name in ["cosmos.toml", "acz.toml", "wmh.toml", "kbp.toml"] {
            let settings = desk.here().config.join(name);
            assert_eq!(desk.rule(&write(&settings)), Deny, "{mode} {name}");
        }
        if mode == "request_review" {
            continue;
        }
        for act in [
            write(&own.join("note.txt")),
            write(&own.join("probe.sqlite3")),
            search(&own),
            inside("cat", &own.join("note.txt")),
            shell("cat > \"$ACZ_SCRATCH_DIR/a.py\" <<'E'\nx\nE"),
        ] {
            assert_eq!(desk.rule(&act), Allow, "{mode} {act:?}");
        }
        let (act, raw) = files(&desk.work.join("a.txt"));
        assert_eq!(desk.rule_raw(&act, raw), Allow, "{mode}");
    }
}

/// ACZ-25、ACZ-26：普通のpushは、仲介役に任せて尋ねない。禁止と凍結は、その時の設定で拒否する
#[test]
fn a_push_goes_to_the_broker_unless_it_is_forbidden() {
    let push = shell("git push origin main");
    let mut desk = Desk::new();
    assert_eq!(desk.rule(&push), Allow);
    assert_eq!(desk.rule(&shell("git push --no-verify")), Ask(External));
    desk.make_git();
    assert_eq!(desk.rule(&push), Allow);
    desk.sql("UPDATE repositories SET push_policy = 'deny'");
    desk.writer.set_approval_mode("full_access").unwrap();
    assert_eq!(desk.rule(&push), Deny);
    desk.sql("UPDATE repositories SET push_policy = 'confirm', frozen_at = 'x'");
    assert_eq!(desk.rule(&push), Deny);
    assert_eq!(desk.rule(&write(&desk.work.join("a.txt"))), Deny, "ACZ-35");
    assert_eq!(desk.rule(&read(&desk.work.join("a.txt"))), Allow);

    // 仲介役が働かなければ、実行の段階で尋ねる
    let desk = Desk::with(|here| here.push_broker = false);
    assert_eq!(desk.rule(&push), Ask(External));
}

/// 利用者の決めた、送らない場所と、道具の分類
#[test]
fn closed_places_and_tool_classes_are_read_each_time() {
    let mut desk = Desk::new();
    let closed = desk.dir.path().join("elsewhere/closed");
    std::fs::create_dir_all(&closed).unwrap();
    let note = read(&closed.join("a.txt"));
    desk.writer.set_approval_mode("full_access").unwrap();
    assert_eq!(desk.rule(&note), Allow);
    let place = closed.to_string_lossy().replace('\'', "''");
    let rule = |ai: &str| {
        format!(
            "DELETE FROM path_rules; INSERT INTO path_rules VALUES ('k', '{place}', '{ai}', 'x')"
        )
    };
    desk.sql(&rule(r#"{"all":"allow","except":{"claude":"deny"}}"#));
    assert_eq!(desk.rule(&note), Deny);
    desk.sql(&rule(r#"{"all":"deny","except":{"claude":"allow"}}"#));
    assert_eq!(desk.rule(&note), Allow);

    desk.sql("INSERT INTO tool_classes VALUES ('mail/send', 'external', 'x')");
    assert_eq!(desk.rule(&mcp("mail", "send")), Ask(External));
}

/// 今のプロバイダに送れて、ほかに送れない場所を読むなら、許したうえで、値を足す場所を返す。断るなら返さない。送れない
/// 場所を含む検索は尋ね、許したらどうなるかを、わけに添える
#[test]
fn a_place_closed_to_another_provider_is_told_when_read() {
    let mut desk = Desk::new();
    let closed = desk.work.join("closed");
    std::fs::create_dir_all(&closed).unwrap();
    std::fs::write(closed.join("a.txt"), "").unwrap();
    let place = closed.to_string_lossy().replace('\'', "''");
    let rule = |provider: &str| {
        format!(
            "DELETE FROM path_rules; INSERT INTO path_rules VALUES
                 ('k', '{place}', '{{\"all\":\"allow\",\"except\":{{\"{provider}\":\"deny\"}}}}', 'x'),
                 ('o', '{place}-open', '{{\"all\":\"allow\"}}', 'x')"
        )
    };
    let note = read(&closed.join("a.txt"));
    assert_eq!(
        (desk.opens(&note), desk.opens_unasked(&note)),
        (Some(0), Some(0))
    );
    desk.sql(&rule("codex"));
    for act in [
        note.clone(),
        search(&desk.work),
        write(&closed.join("b.txt")),
        shell("cat closed/a.txt"),
        shell("cd closed && cat a.txt"),
        shell("rg word"),
        shell("git diff"),
        shell("cat $F"),
        ToolAct::Many(vec![note.clone()]),
    ] {
        assert_eq!(
            (desk.rule(&act), desk.opens(&act)),
            (Allow, Some(1)),
            "{act:?}"
        );
        assert_eq!(desk.opens_unasked(&act), Some(1), "{act:?}");
    }
    for act in [
        read(&desk.work.join("a.txt")),
        search(&desk.work.join("src")),
        shell("git status"),
        shell("npm test"),
        shell("git diff -- ':(exclude)closed'"),
        ToolAct::Unknown,
    ] {
        assert_eq!(desk.opens(&act), Some(0), "{act:?}");
    }

    desk.sql(&rule("claude"));
    assert_eq!((desk.rule(&note), desk.opens(&note)), (Deny, Some(0)));
    // 問い合わせなしで読まれたら、断れない。値は足す
    assert_eq!(desk.opens_unasked(&note), Some(1));
    desk.writer.set_approval_mode("full_access").unwrap();
    for act in [
        search(&desk.work),
        shell("rg word"),
        shell("git diff"),
        shell("cat */a.txt"),
    ] {
        assert_eq!(
            (desk.rule(&act), desk.opens(&act)),
            (Ask(Run), Some(1)),
            "{act:?}"
        );
        let why = desk.why(&act);
        assert!(why.contains("次の応答の前に"), "{why}");
    }
    assert!(desk.why(&shell("git diff")).contains(":(exclude)"));
    // 規則を読めなければ、どこを読むか決められない
    desk.sql("UPDATE settings SET value = '7' WHERE key = 'approval_mode'");
    assert_eq!(desk.opens(&note), None);
}

/// ACZ-28、ACZ-45、ACZ-49、ACZ-53
#[test]
fn the_talk_cannot_take_another_name_or_open_the_screen() {
    let mut desk = Desk::new();
    desk.writer.set_approval_mode("full_access").unwrap();
    for command in [
        "wmh show x",
        "kbp search x",
        "acz open",
        "ACZ_TOKEN=x acz now",
        "unset ACZ_URL",
        "ACZ_SCRATCH_DIR=/elsewhere acz now",
        "curl http://127.0.0.1:4399/api/v1/approvals",
        "curl $ACZ_URL/api/v1/approvals",
        "acz open --print",
        "curl -X POST http://localhost:4399/terminal/v1/links",
        "curl -d @x http://127.0.0.1:4399/api/v1/browsers",
    ] {
        assert_eq!(desk.rule(&shell(command)), Deny, "{command}");
    }
    // 端末の鍵は、どの読み方でも読めない
    let key = desk.data.join("main/sky/local.key");
    assert_eq!(desk.rule(&read(&key)), Deny);
    let key = shown(&key);
    for command in [format!("cat {key}"), format!("acz now; head -c 64 '{key}'")] {
        assert_eq!(desk.rule(&shell(&command)), Deny, "{command}");
    }
    assert_eq!(desk.rule(&shell("acz now")), Allow);

    // つないでいれば、代理の記録の発端のTurnに、利用者の発言があるかを見る
    let mut desk = Desk::with(|here| here.connected = ["wmh"].into_iter().collect());
    let accept = |source: &str| shell(&format!("wmh accept x --decided-by user {source}"));
    assert_eq!(desk.rule(&accept("")), Deny, "まだ何も送っていない");
    desk.say_and_send("進めて");
    assert_eq!(desk.rule(&accept("")), Allow);
    let thread = acz_store::Ulid::from_number(desk.who.0);
    let source = |turn: u64| format!("--source acz:thread/{thread}#turn={turn}");
    assert_eq!(desk.rule(&accept(&source(1))), Allow);
    assert_eq!(desk.rule(&accept(&source(9))), Deny);
}

/// ACZ-45：つないだ後も、代理の記録の発端は、利用者の発言があるTurnだけ。渡した発端のファイルは、今のTurnを指すので、
/// 書いても書かなくても同じに見る
#[test]
fn acz_45_a_proxy_record_needs_a_turn_with_the_words_of_the_person() {
    let mut desk = Desk::with(|here| here.connected = ["wmh", "kbp"].into_iter().collect());
    let given = acz_store::source_file(&desk.here().data, desk.who);
    let given = format!("--source '@{}'", given.display());
    let user = "wmh:actor/00000000000000000000000008";
    let commands = |source: &str| {
        [
            format!("wmh task accept wmh:task/x --decided-by {user} {source}"),
            format!("kbp proposal accept kbp:proposal/x@1 --decided-by {user} {source}"),
        ]
    };
    let all = |desk: &Desk, source: &str, told: Told| {
        for command in commands(source) {
            assert_eq!(desk.rule(&shell(&command)), told, "{command}");
        }
    };
    desk.say_and_send("受け入れて");
    let thread = acz_store::Ulid::from_number(desk.who.0);
    let first = format!("--source acz:thread/{thread}#turn=1");
    for source in ["", &given, &first] {
        all(&desk, source, Allow);
    }
    // Turnでない発端は、どれも通さない
    for source in [
        "--source wmh:question/01QAP6SPT06BC37WT8SRVQS363@1",
        "--source git:1@2:docs/a.md",
        "--source '@notes.txt'",
        &format!("--source acz:thread/{thread}"),
    ] {
        all(&desk, source, Deny);
    }
    // WMHの知らせだけで始まったTurnには、利用者の発言がない
    let mut desk = Desk::with(|here| here.connected = ["wmh", "kbp"].into_iter().collect());
    desk.send_from(acz_rules::Source::Wmh, "回答が決まった");
    let given = acz_store::source_file(&desk.here().data, desk.who);
    let given = format!("--source '@{}'", given.display());
    let thread = acz_store::Ulid::from_number(desk.who.0);
    let first = format!("--source acz:thread/{thread}#turn=1");
    for source in ["", &given, &first] {
        all(&desk, source, Deny);
    }
}

/// 別の会話の作業フォルダと、一時フォルダを取り違えない
#[test]
fn each_talk_is_judged_by_its_own_place() {
    let mut desk = Desk::new();
    let other = desk.another_talk("elsewhere");
    let mine = write(&desk.work.join("a.txt"));
    let theirs = write(&desk.dir.path().join("elsewhere/a.txt"));
    assert_eq!((desk.rule(&mine), desk.rule(&theirs)), (Allow, Ask(Run)));
    let first = desk.who;
    desk.who = other;
    desk.open(false);
    assert_eq!((desk.rule(&mine), desk.rule(&theirs)), (Ask(Run), Allow));
    let own = desk.here().scratch(first).join("a.txt");
    assert_eq!(desk.rule(&write(&own)), Deny);
}

#[test]
fn searches_keep_the_boundaries() {
    let desk = Desk::new();
    std::fs::write(desk.work.join(".env"), "").unwrap();
    let elsewhere = desk.dir.path().join("elsewhere");
    for (act, told) in [
        (read(&desk.work.join(".env")), Ask(Run)),
        (search(&desk.work.join(".env")), Ask(Run)),
        (search(&desk.work), Allow),
        (search(&elsewhere), Allow),
        (search(&desk.data), Deny),
        // データを含む上のフォルダは、中身が混ざる
        (search(desk.dir.path()), Ask(Run)),
    ] {
        assert_eq!(desk.rule(&act), told, "{act:?}");
    }
}

/// Codexは場所を伝える。伝えた場所から判断する
#[test]
fn a_place_told_by_the_provider_is_used() {
    let desk = Desk::new();
    let from = |cwd: ShellOrigin| ToolAct::Shell {
        command: shell_location_db().into(),
        shell: Shell::Posix,
        cwd,
    };
    let src = shown(&desk.work.join("src"));
    assert_eq!(desk.rule(&from(ShellOrigin::Directory(src))), Deny);
}

fn shell_location_db() -> &'static str {
    "echo x > ../../app-data/main.sqlite3"
}

/// ACZ-28：応答の途中で担当を付けても、動いているCLIの名乗りは、開いたときのまま。許可も、それで判断する。開き直すと、
/// 新しい担当になる
#[test]
fn acz_28_a_running_cli_is_judged_by_what_it_was_given() {
    let desk = Desk::with(|here| here.connected = ["wmh", "kbp"].into_iter().collect());
    let actor = "wmh:actor/00000000000000000000000007";
    let own = format!("acz:thread/{}", acz_store::Ulid::from_number(desk.who.0));
    let named = |name: &str| shell(&format!("wmh task list --as {name}"));
    let for_kbp = |name: &str| shell(&format!("KBP_ACTOR={name} kbp search x"));
    let before = |desk: &Desk| {
        assert_eq!(desk.rule(&named(actor)), Deny);
        assert_eq!(desk.rule(&for_kbp(actor)), Deny);
        assert_ne!(desk.rule(&for_kbp(&own)), Deny);
    };
    before(&desk);
    desk.sql(&format!(
        "INSERT INTO thread_actors (thread_id, actor, attached_at) SELECT id, '{actor}', 'x' FROM threads"
    ));
    before(&desk);
    desk.open(true);
    assert_ne!(desk.rule(&named(actor)), Deny);
    assert_ne!(desk.rule(&for_kbp(actor)), Deny);
    assert_eq!(desk.rule(&for_kbp(&own)), Deny);
}

/// 応答の途中で作業場所を移っても、動いているCLIの許可は、前の場所で判断する。相対の場所も、作業フォルダの規則も
/// 同じ。開き直すと、新しい場所になる
#[test]
fn acz_28_a_running_cli_stays_where_it_was_opened() {
    let mut desk = Desk::new();
    let old = desk.work.clone();
    let new = desk.dir.path().join("moved");
    std::fs::create_dir_all(new.join(".acz")).unwrap();
    let text = "[[shell]]\ncommand = \"git status\"\ndecision = \"deny\"\n";
    std::fs::write(new.join(".acz/rules.toml"), text).unwrap();
    // 前の場所からは外、新しい場所からは中を指す
    let across = write(Path::new("../moved/a.txt"));
    let before = |desk: &Desk| {
        assert_eq!(desk.rule(&write(&old.join("a.txt"))), Allow);
        assert_eq!(desk.rule(&write(&new.join("a.txt"))), Ask(Run));
        assert_eq!(desk.rule(&across), Ask(Run));
        assert_eq!(desk.rule(&shell("git status")), Allow);
    };
    before(&desk);
    desk.move_to("moved");
    before(&desk);
    desk.open(false);
    assert_eq!(desk.rule(&write(&old.join("a.txt"))), Ask(Run));
    assert_eq!(desk.rule(&write(&new.join("a.txt"))), Allow);
    assert_eq!(desk.rule(&shell("git status")), Deny);
}

/// 控えから戻すときに比べる並びは、許可の判断が使うモードの並びと同じ
#[test]
fn the_modes_are_in_the_same_order_everywhere() {
    let all = acz_tool_rules::ApprovalMode::ALL.map(|mode| mode.as_str());
    assert_eq!(acz_store::APPROVAL_MODES, all);
    assert_eq!(MODES, all);
}

/// `who` の会話に、添付を置く。番号と、中身のファイル
fn attached(desk: &mut Desk, who: ThreadId, op: u128) -> (Ulid, PathBuf) {
    let root = DataRoot::new(desk.data.clone()).unwrap();
    let staged = stage_attachment(&root, "中身".as_bytes()).unwrap();
    let (op, name) = (Ulid::from_number(op), "memo.txt");
    let added = desk
        .writer
        .add_attachment(op, "test", who, name, &staged.unwrap());
    let id = added.unwrap().id;
    let found = Reader::open(&root).unwrap().attachment(&root, id);
    (id, found.unwrap().unwrap().path)
}

/// 添付は、この会話に入っているTurnのもので、今のプロバイダに渡せるものだけを読める。書くことと消すことはできない
#[test]
fn only_the_files_in_this_talk_are_read() {
    let mut desk = Desk::new();
    let who = desk.who;
    let (sent, file) = attached(&mut desk, who, 501);
    let (waiting, later) = attached(&mut desk, who, 502);
    let (_, unsent) = attached(&mut desk, who, 503);
    let other = desk.another_talk("elsewhere");
    let (_, theirs) = attached(&mut desk, other, 504);
    assert_eq!(desk.rule(&read(&file)), Deny, "送る前");
    desk.say_with_files("見て", &[sent]);
    desk.queue_with_files("次", &[waiting]);

    let cat = |path: &Path| shell(&format!("cat {}", shown(path)));
    for act in [read(&file), search(&file), cat(&file)] {
        assert_eq!(desk.rule(&act), Allow, "{act:?}");
    }
    let remove = shell(&format!("rm {}", shown(&file)));
    let over = shell(&format!("echo x > {}", shown(&file)));
    for act in [write(&file), remove, over] {
        assert_eq!(desk.rule(&act), Deny, "{act:?}");
    }
    // 待っている入力の添付、上げただけのもの、ほかの会話のもの
    for path in [&later, &unsent, &theirs] {
        assert_eq!(desk.rule(&read(path)), Deny, "{path:?}");
        assert_eq!(desk.rule(&cat(path)), Deny, "{path:?}");
    }
    // まとめて読むことと、中身の分からない道具は、許さない
    let folder = shown(file.parent().unwrap());
    let all = shell(&format!("cat {folder}/*"));
    assert_ne!(desk.rule(&all), Allow);
    let raw = serde_json::json!({ "path": shown(&file) });
    assert_eq!(desk.rule_raw(&mcp("files", "replace"), raw), Deny);

    // このTurnの内容を、今のプロバイダに渡せなくなった
    let mut item = GivenItem::new(How::Opened);
    item.reference = Some("wmh:task/1".into());
    let deny = r#"{"all":"allow","except":{"claude":"deny"}}"#;
    item.value.enforced = Some(deny.parse().unwrap());
    let records = Records {
        given: vec![item],
        ..Records::default()
    };
    desk.writer.record(who, TurnNo(1), &records).unwrap();
    assert_eq!(desk.rule(&read(&file)), Deny, "送れない内容のTurn");
}

/// 抜いたTurnと、巻き戻したTurnの添付は、読ませない
#[test]
fn the_files_of_turns_taken_out_are_not_read() {
    for taken_out in [
        "UPDATE threads SET left_out = '[[1,1]]'",
        // 巻き戻せるのは、終わったTurnだけ
        "UPDATE turns SET state = 'completed', received_at = sent_at, ended_at = sent_at, undone = 1",
    ] {
        let mut desk = Desk::new();
        let who = desk.who;
        let (sent, file) = attached(&mut desk, who, 501);
        desk.say_with_files("見て", &[sent]);
        assert_eq!(desk.rule(&read(&file)), Allow, "{taken_out}");
        desk.sql(taken_out);
        assert_eq!(desk.rule(&read(&file)), Deny, "{taken_out}");
    }
}

/// 分岐した会話は、写した入力が指す添付を読める。行の持ち主は、元の会話のまま
#[test]
fn a_fork_reads_the_files_of_the_copied_turns() {
    let mut desk = Desk::new();
    let who = desk.who;
    let (sent, file) = attached(&mut desk, who, 501);
    let (_, unsent) = attached(&mut desk, who, 502);
    desk.say_with_files("見て", &[sent]);
    desk.sql("UPDATE turns SET state = 'completed', received_at = sent_at, ended_at = sent_at");
    let made = desk.writer.fork(&common::operation(600), who, None);
    desk.who = ThreadId(common::made(made.unwrap()).number());
    let owner = format!("SELECT thread_id FROM attachments WHERE id = '{sent}'");
    let first = Ulid::from_number(who.0).to_string();
    assert_eq!(desk.one(&owner), first, "持ち主は、元の会話のまま");
    assert_eq!(desk.rule(&read(&file)), Allow);
    assert_eq!(desk.rule(&write(&file)), Deny);
    // 写さなかったものは、分岐先でも読めない
    assert_eq!(desk.rule(&read(&unsent)), Deny);
}

/// 尋ねるときは、コマンドが会話の作業場所のほかで始まることを、画面に出せる形で返す。起点は、判断と同じもの
#[test]
fn a_command_that_starts_elsewhere_says_where() {
    let desk = Desk::new();
    let run = |cwd: ShellOrigin| ToolAct::Shell {
        command: "npm publish".into(),
        shell: Shell::Posix,
        cwd,
    };
    let src = ShellOrigin::Directory(shown(&desk.work.join("src")));
    assert_eq!(desk.starts(&run(ShellOrigin::Session)), None);
    let same = ShellOrigin::Directory(shown(&desk.work));
    assert_eq!(desk.starts(&run(same)), None);
    let away = desk.starts(&run(src)).unwrap();
    assert!(!away.unknown);
    assert_eq!(away.places.len(), 1);
    assert!(Path::new(&away.places[0]).ends_with("src"), "{away:?}");
    let lost = desk.starts(&run(ShellOrigin::Unknown)).unwrap();
    assert!(lost.unknown, "{lost:?}");
    // コマンドでないものには、ない
    assert_eq!(desk.starts(&read(&desk.work.join("src"))), None);
}

/// Claude Codeは場所を伝えないので、追った現在地を出す。続きから開いた直後は、分からない
#[test]
fn the_followed_place_is_told_and_a_resumed_talk_does_not_know() {
    let desk = Desk::new();
    let tracked = || ToolAct::Shell {
        command: "npm publish".into(),
        shell: Shell::Posix,
        cwd: ShellOrigin::Tracked { call_id: None },
    };
    desk.open(false);
    // 尋ねる前に、呼び出しが会話に出る。その呼び出しが始まる場所を出す
    let ask = || {
        let input = serde_json::json!({ "command": "npm publish" });
        desk.call("c", input, tracked());
        let told = desk.starts(&tracked());
        desk.result("c", Some(false), Permission::Allowed);
        told
    };
    assert_eq!(ask(), None);
    std::fs::create_dir_all(desk.work.join("src")).unwrap();
    let moved = ToolAct::Shell {
        command: "cd src".into(),
        shell: Shell::Posix,
        cwd: ShellOrigin::Tracked { call_id: None },
    };
    desk.call("m", serde_json::json!({ "command": "cd src" }), moved);
    desk.result("m", Some(false), Permission::Allowed);
    let now = ask().unwrap();
    assert!(Path::new(&now.places[0]).ends_with("src"), "{now:?}");

    desk.open(true);
    let resumed = desk.starts(&tracked()).unwrap();
    assert!(resumed.unknown, "{resumed:?}");
}
