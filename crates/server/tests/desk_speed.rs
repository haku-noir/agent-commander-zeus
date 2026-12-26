//! 会話500、応答5万、記録50万行のときと、応答が1,000ある会話の、読む速さを測る。普段は流さない。製品と同じに、
//! 最適化して組み立てる。
//!
//! ```sh
//! cargo test --release -p acz-server --test desk_speed -- --ignored --nocapture
//! ```

mod common;

use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use acz_rules::{Provider, Reader as For, ThreadId, TurnNo};
use acz_store::{Again, Reader, Reading, Ulid};
use rusqlite::OpenFlags;

use common::live::*;

/// 会話500 × 応答100 × 記録10。
const MANY: &str = "
    INSERT INTO threads (id, title, workspace_id, profile_id, provider, ai, created_at)
        SELECT printf('01%024d', value), '架空の会話 ' || value, t.workspace_id, t.profile_id, 'claude', t.ai,
            '2030-01-01T00:00:00.000Z'
        FROM generate_series(1, 499), (SELECT * FROM threads LIMIT 1) AS t;
    INSERT INTO turns (thread_id, number, state, tokens, created_at, sent_at, received_at, ended_at,
            answer_order, ai)
        SELECT t.id, value, 'completed', json_array(printf('02%010d%014d', t.rowid, value)),
            '2030-01-01T00:00:00.000Z', '2030-01-01T00:00:00.000Z', '2030-01-01T00:00:00.000Z',
            '2030-01-01T00:00:00.000Z', value, t.ai
        FROM (SELECT id, ai, row_number() OVER () AS rowid FROM threads) AS t, generate_series(1, 100);
    INSERT INTO turn_inputs (id, thread_id, turn, kind, body, token, created_at)
        SELECT printf('03%024d', row_number() OVER ()), thread_id, number, 'user',
            '架空の頼み ' || hex(zeroblob(100)), tokens ->> 0, created_at FROM turns;
    INSERT INTO events (id, thread_id, turn, kind, at, text, data)
        SELECT printf('04%024d', row_number() OVER ()), thread_id, number,
            iif(value % 2, 'agent', 'tool_call'), created_at,
            iif(value % 2, '架空の返事 ' || hex(zeroblob(200)), NULL),
            iif(value % 2, NULL, json_object('call_id', 'c' || value, 'input', hex(zeroblob(200))))
        FROM turns, generate_series(1, 10) ORDER BY number, thread_id;
    INSERT INTO messages (id, kind, from_thread, from_turn, reply_thread, to_thread, body, written_reads,
            stage, ending, created_at, closed_at)
        SELECT printf('05%024d', 1), 'notice', a.id, 100, a.id, b.id, '架空の連絡', 0, 'closed', 'notice',
            a.created_at, a.created_at
        FROM threads AS a, threads AS b WHERE a.id = printf('01%024d', 1) AND b.id = printf('01%024d', 2);
    INSERT INTO turn_inputs (id, thread_id, turn, kind, from_thread, message_id, written_turn, written_reads,
            token, created_at)
        SELECT printf('06%024d', 1), to_thread, 100, 'notice', from_thread, id, 100, 0,
            printf('07%024d', 1), created_at
        FROM messages;";

/// 3番目に足した会話を、応答1,000にする。終わりに、待ちを一つ置き、止めておく（待ちがあると、送る順を読むため）。
const LONG: &str = "
    INSERT INTO turns (thread_id, number, state, tokens, created_at, sent_at, received_at, ended_at,
            answer_order, ai)
        SELECT t.id, value + 100, 'completed', json_array(printf('07%024d', value)),
            '2030-01-01T00:00:00.000Z', '2030-01-01T00:00:00.000Z', '2030-01-01T00:00:00.000Z',
            '2030-01-01T00:00:00.000Z', value + 100, t.ai
        FROM threads AS t, generate_series(1, 900) WHERE t.id = printf('01%024d', 3);
    INSERT INTO turn_inputs (id, thread_id, turn, kind, body, token, created_at)
        SELECT printf('08%024d', number), thread_id, number, 'user', '架空の頼み ' || hex(zeroblob(100)),
            tokens ->> 0, created_at
        FROM turns WHERE thread_id = printf('01%024d', 3) AND number > 100;
    INSERT INTO events (id, thread_id, turn, kind, at, text)
        SELECT printf('09%012d%012d', number, value), thread_id, number, 'agent', created_at,
            '架空の返事 ' || hex(zeroblob(200))
        FROM turns, generate_series(1, 10)
        WHERE thread_id = printf('01%024d', 3) AND number > 100 ORDER BY number;
    INSERT INTO turns (thread_id, number, state, created_at)
        VALUES (printf('01%024d', 3), 1001, 'waiting', '2030-01-01T00:00:00.000Z');
    INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
        VALUES (printf('10%024d', 1), printf('01%024d', 3), 1001, 'user', '待っている頼み',
            '2030-01-01T00:00:00.000Z');
    INSERT INTO thread_holds (thread_id, reason, at)
        VALUES (printf('01%024d', 3), 'stopped', '2030-01-01T00:00:00.000Z');";

fn fill(house: &House) {
    let conn = house.db(OpenFlags::SQLITE_OPEN_READ_WRITE);
    // 正しい順に一つずつ作る代わりに、終わった形で入れる。トリガーは、後で戻す
    let mut read = conn
        .prepare("SELECT name, sql FROM sqlite_schema WHERE type = 'trigger'")
        .unwrap();
    let all = read.query_map([], |row| Ok((row.get(0)?, row.get(1)?)));
    let all: Vec<(String, String)> = all.unwrap().map(Result::unwrap).collect();
    drop(read);
    let series = "generate_series(1, ";
    let values = |sql: &str| {
        sql.split(series)
            .enumerate()
            .map(|(at, part)| match at {
                0 => part.to_string(),
                _ => {
                    let (most, rest) = part.split_once(')').unwrap();
                    format!(
                        "(WITH RECURSIVE s(value) AS (SELECT 1 UNION ALL SELECT value + 1 FROM s
                      WHERE value < {most}) SELECT value FROM s){rest}"
                    )
                }
            })
            .collect::<String>()
    };
    conn.execute_batch("PRAGMA foreign_keys = OFF; BEGIN")
        .unwrap();
    for (name, _) in &all {
        conn.execute_batch(&format!("DROP TRIGGER {name}")).unwrap();
    }
    conn.execute_batch(&values(MANY)).unwrap();
    conn.execute_batch(&values(LONG)).unwrap();
    for (_, sql) in &all {
        conn.execute_batch(sql).unwrap();
    }
    conn.execute_batch("COMMIT; PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
}

/// 何度か呼び、まん中と、最も長くかかった時間を示す。
fn measure(what: &str, mut work: impl FnMut()) -> Duration {
    let mut all: Vec<Duration> = (0..20)
        .map(|_| {
            let start = Instant::now();
            work();
            start.elapsed()
        })
        .collect();
    all.sort();
    println!("{what}: {:?}（最も長いもの {:?}）", all[10], all[19]);
    all[10]
}

#[test]
#[ignore = "速さを測る"]
fn reading_stays_quick_with_many_talks() {
    let kind = Kind::Claude;
    let script = (0..40).fold(Script::new(), |script, _| {
        kind.begin(script).then("complete")
    });
    let house = House::new(kind, &script);
    fill(&house);
    println!("記録: {}", house.one("SELECT count(*) FROM events"));
    let reader = Reader::open(&house.root).unwrap();
    let who = house.one("SELECT to_thread FROM messages").parse::<Ulid>();
    let who = ThreadId(who.unwrap().number());
    let checked = measure(
        "届いたものを送ってよいか（準備のたび）",
        || {
            let again = Again::Changed;
            let held = reader.before_sending(who, TurnNo(100), "claude", again, None);
            assert_eq!(held.unwrap().unsendable, []);
        },
    );
    let claude = Reading::by(For::Ai(Provider("claude".into())));
    let listed = measure("会話からの一覧（acz thread status）", || {
        let all = reader.statuses(who, 50, None, &claude).unwrap();
        assert_eq!((all.rows.len(), all.withheld), (50, 0));
    });
    let start = Instant::now();
    let _live = house.start();
    println!("起動: {:?}", start.elapsed());
    let mine = house.thread("");
    let first = house.get(&house.thread("events"));
    let before = first["events"][0]["seq"].as_i64().unwrap();
    // 準備の初めに待つ上限（2秒）に、収まること
    let long = [("送ってよいか", checked), ("会話からの一覧", listed)];
    let long = long
        .iter()
        .filter(|(_, took)| *took > Duration::from_secs(2));
    let mut slow: Vec<String> = long.map(|(what, _)| what.to_string()).collect();
    let mut reads = |what: &str, path: &str| {
        let took = measure(what, || drop(house.get(path)));
        slow.extend((took > Duration::from_millis(500)).then(|| what.to_string()));
    };
    reads("様子（鍵の確かめだけ）", "/api/v1/approvals?waiting=true");
    reads("会話の一覧", "/api/v1/threads");
    reads("会話の行", &mine);
    reads("応答、終わりの100", &format!("{mine}/turns"));
    reads("記録、終わりの100", &format!("{mine}/events"));
    reads("記録、前の100", &format!("{mine}/events?before={before}"));
    reads(
        "記録、前の500",
        &format!("{mine}/events?before={before}&limit=500"),
    );
    let long = format!("/api/v1/threads/01{:024}", 3);
    reads("応答1,000の会話：行", &long);
    reads(
        "応答1,000の会話：応答、終わりの100",
        &format!("{long}/turns"),
    );
    reads(
        "応答1,000の会話：記録、終わりの100",
        &format!("{long}/events"),
    );
    reads(
        "応答1,000の会話：渡したもの",
        &format!("{long}/turns/1000/given"),
    );
    // 全部のTurnをたどるので、ほかより長い。画面は、頼まれたときだけ呼ぶ
    let path = format!("{long}/switch?provider=codex");
    let took = measure("応答1,000の会話：送れる先の確かめ", || {
        drop(house.get(&path));
    });
    slow.extend((took > Duration::from_secs(2)).then(|| "送れる先の確かめ".to_string()));
    let mut count = 0;
    measure("入力の保存", || {
        count += 1;
        house.say(&format!("入力{count}番"));
    });
    // 止めて待たせた1件のほかは、全部が終わる
    house.until(
        "SELECT count(*) FROM turns WHERE state IN ('waiting', 'sent')",
        "1",
    );
    assert!(slow.is_empty(), "遅い: {slow:?}");
}

fn git(at: &std::path::Path, args: &[&str]) {
    let done = std::process::Command::new("git")
        .arg("-C")
        .arg(at)
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}");
}

/// 作業場所がGitで、ファイルが5,000あるとき。準備（送ってよいかの計算と `git status`）と、応答の終わりの `git status`
/// を合わせて、入力してからTurnが終わるまでを測る。偽のCLIは、すぐに答える
#[test]
#[ignore = "速さを測る"]
fn a_turn_stays_quick_with_many_talks_and_files() {
    let kind = Kind::Claude;
    let script = (0..25).fold(Script::new(), |script, _| {
        kind.begin(script).then("complete")
    });
    let house = House::new(kind, &script);
    let work = house.at("work");
    for folder in 0..50 {
        let folder = work.join(format!("folder{folder}"));
        std::fs::create_dir(&folder).unwrap();
        for file in 0..100 {
            let text = format!("架空の中身 {file}\n").repeat(50);
            std::fs::write(folder.join(format!("file{file}.txt")), text).unwrap();
        }
    }
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "files"]);
    fill(&house);
    let _live = house.start();
    let ended = format!(
        "SELECT count(*) FROM turns WHERE thread_id = '{}' AND state = 'completed' AND number > 100",
        Ulid::from_number(house.who.0)
    );
    let mut count = 0;
    let mut turn = || {
        count += 1;
        house.say(&format!("入力{count}番"));
        house.until(&ended, &count.to_string());
    };
    let start = Instant::now();
    turn();
    println!("初めの応答（CLIを開く）: {:?}", start.elapsed());
    let took = measure("入力から、応答の終わりまで", turn);

    let reader = Reader::open(&house.root).unwrap();
    let who = house.who;
    let checked = measure("準備のうち、送ってよいかの確かめ", || {
        let again = Again::Changed;
        let held = reader.before_sending(who, TurnNo(122), "claude", again, None);
        assert!(!held.unwrap().denied);
    });
    let rooms = house.root.sky().join("push");
    let seen = acz_workspace_git::Reading::open(&rooms, &work).unwrap();
    let mut before = None;
    measure("準備のうち、git status", || {
        before = Some(seen.snapshot().unwrap())
    });
    let before = before.unwrap();
    measure("応答の終わりの git status", || {
        assert!(seen.changed_since(&before).unwrap().is_empty());
    });
    println!("確かめだけ {checked:?}、全体 {took:?}");
}
