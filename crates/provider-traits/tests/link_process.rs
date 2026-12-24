//! 接続が使うプロセスの、起動、読み書き、終わり方。偽の CLI と、この試験の実行ファイルを動かす。

use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use acz_fake_provider::binary;
use acz_fake_provider::harness::{LIMIT, Records, Script};
use acz_os_platform::is_process_alive;
use acz_provider_traits::link::{EnvVars, Exit, Heard, Launch, LinkProcess, Unwritten, Wrote};
use serde_json::json;

const ROLE: &str = "ACZ_TEST_ROLE";
const PID_FILE: &str = "ACZ_TEST_PID_FILE";
const SECRET: &str = "fictional-secret-value";

/// 書き終わらない書き込みを待つ上限。入力を読まない相手にだけ使う。
const WRITE_LIMIT: Duration = Duration::from_secs(1);

fn start(
    program: &str,
    args: &[String],
    cwd: &Path,
    env: Vec<(String, String)>,
    write_limit: Duration,
) -> (LinkProcess, Receiver<Heard>) {
    let env = EnvVars::new(env);
    let (process, reader) = LinkProcess::spawn(&Launch {
        program,
        args,
        cwd,
        env: &env,
        write_limit,
    })
    .unwrap();
    let (sender, heard) = channel();
    reader.start(move |h| {
        let _ = sender.send(h);
    });
    (process, heard)
}

/// 台本で動く偽の `claude`。
fn fake(dir: &Path, script: &Script) -> (LinkProcess, Receiver<Heard>, Records) {
    let (mut env, records) = script.write(dir);
    env.push(("ACZ_TOKEN".into(), SECRET.into()));
    let (process, heard) = start(&binary("fake-claude"), &[], dir, env, LIMIT);
    (process, heard, records)
}

/// 終わりまで読む。返すのは、出た行と、終わり方。
fn finish(heard: &Receiver<Heard>) -> (Vec<String>, Exit) {
    let mut lines = Vec::new();
    loop {
        match heard.recv_timeout(Duration::from_secs(20)).unwrap() {
            Heard::Line(line) => lines.push(line),
            Heard::Exit(exit) => {
                assert!(exit.complete);
                // これより後には、何も来ない。
                assert!(heard.recv_timeout(Duration::from_secs(5)).is_err());
                return (lines, exit);
            }
        }
    }
}

/// この試験の実行ファイルを、`role` の役で動かす。
fn role(dir: &Path, role: &str) -> (LinkProcess, Receiver<Heard>) {
    let args = ["--exact", "act", "--include-ignored", "--nocapture"].map(String::from);
    let pid = dir.join("pid").to_str().unwrap().to_string();
    let env = vec![(ROLE.into(), role.into()), (PID_FILE.into(), pid)];
    let program = std::env::current_exe().unwrap();
    start(program.to_str().unwrap(), &args, dir, env, WRITE_LIMIT)
}

#[test]
#[ignore = "ほかの試験が、子プロセスとして動かす"]
fn act() {
    match std::env::var(ROLE).as_deref() {
        // 出力を握ったままの子を残して、先に終わる。
        Ok("leaver") => {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "act", "--include-ignored", "--nocapture"])
                .env(ROLE, "deaf")
                .spawn()
                .unwrap();
            std::fs::write(std::env::var(PID_FILE).unwrap(), child.id().to_string()).unwrap();
            println!("\nlast words");
            std::process::exit(5);
        }
        // 入力を読まない。
        Ok("deaf") => std::thread::sleep(Duration::from_secs(60)),
        _ => {}
    }
}

#[test]
fn only_the_listed_variables_reach_the_cli() {
    // 試験の実行には、cargo が付けた環境変数がある。
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
    let dir = tempfile::tempdir().unwrap();
    let (process, heard, records) = fake(dir.path(), &Script::new().then("await_input"));
    records.wait_line(1);
    process.close();
    assert!(finish(&heard).1.closed);

    let start = &records.of("start")[0];
    assert_eq!(
        start["env_names"],
        json!(["ACZ_FAKE_RECORD_DIR", "ACZ_FAKE_SCRIPT", "ACZ_TOKEN"])
    );
    assert!(!start["args"].to_string().contains(SECRET));
    assert_eq!(start["pid"], process.id().pid);
}

#[test]
fn an_exit_carries_the_code_and_the_masked_end_of_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let long = format!("{}\nstarted with {SECRET}\nlast line", "あ".repeat(5_000));
    let script = Script::new()
        .then("await_input")
        .then("ack")
        .with(json!({ "do": "stderr", "text": long }))
        .with(json!({ "do": "exit", "code": 3 }));
    let (process, heard, _) = fake(dir.path(), &script);
    let input = json!({ "type": "user", "uuid": "u1", "message": { "content": "one" } });
    assert_eq!(process.write(&input.to_string()), Wrote::Written);

    let (lines, exit) = finish(&heard);
    assert!(lines.iter().any(|line| line.contains("\"started\"")));
    assert_eq!((exit.code, exit.closed), (Some(3), false));
    assert!(exit.stderr.ends_with("started with [伏せた値]\nlast line"));
    assert!(exit.stderr.len() <= 4 * 1024);
    // 終わった後は、何も書かない。
    assert!(matches!(
        process.write("{}"),
        Wrote::NotWritten(Unwritten::Closed(_))
    ));
    assert!(!is_process_alive(process.id().pid));
}

#[test]
fn a_secret_cut_at_the_edge_of_the_kept_stderr_is_not_shown() {
    let dir = tempfile::tempdir().unwrap();
    // 残す長さの境目が、必ず鍵の途中に来る。伏せると短くなり、先頭まで伝わる。
    let long = format!("{} end", SECRET.repeat(2_000));
    let script = Script::new()
        .with(json!({ "do": "stderr", "text": long }))
        .with(json!({ "do": "exit" }));
    let (_process, heard, _) = fake(dir.path(), &script);
    assert_eq!(finish(&heard).1.stderr, "end");
}

#[test]
fn a_child_that_keeps_the_output_open_does_not_hide_the_exit() {
    let dir = tempfile::tempdir().unwrap();
    let (_process, heard) = role(dir.path(), "leaver");
    let (lines, exit) = finish(&heard);
    assert!(lines.iter().any(|line| line == "last words"));
    assert_eq!((exit.code, exit.closed), (Some(5), false));
    let child = std::fs::read_to_string(dir.path().join("pid")).unwrap();
    assert!(!is_process_alive(child.parse().unwrap()));
}

/// 読まれない長い行を、別のスレッドで書く。混んだPCではスレッドの始まりが遅れるので、書く直前まで待って返る。
fn write_too_much<'a>(
    scope: &'a std::thread::Scope<'a, '_>,
    process: &'a LinkProcess,
) -> std::thread::ScopedJoinHandle<'a, Wrote> {
    let line = "x".repeat(4 << 20);
    let (tell, begun) = channel();
    let writing = scope.spawn(move || {
        tell.send(()).unwrap();
        process.write(&line)
    });
    begun.recv().unwrap();
    writing
}

#[test]
fn closing_ends_a_write_the_cli_never_reads() {
    let dir = tempfile::tempdir().unwrap();
    let (process, heard) = role(dir.path(), "deaf");
    std::thread::scope(|scope| {
        let writing = write_too_much(scope, &process);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!writing.is_finished());
        process.close();
        assert!(matches!(writing.join().unwrap(), Wrote::Unclear(_)));
    });
    assert!(finish(&heard).1.closed);
}

#[test]
fn a_cli_that_stops_reading_does_not_hold_the_writer_forever() {
    let dir = tempfile::tempdir().unwrap();
    let (process, heard) = role(dir.path(), "deaf");
    std::thread::scope(|scope| {
        let first = write_too_much(scope, &process);
        std::thread::sleep(WRITE_LIMIT / 5);
        // 詰まった書き込みの後ろに並んだものは、書き始めていないと言い切れる。
        let second = scope.spawn(|| process.write("{}"));
        assert!(matches!(first.join().unwrap(), Wrote::Unclear(_)));
        assert!(matches!(second.join().unwrap(), Wrote::NotWritten(_)));
    });
    let start = std::time::Instant::now();
    assert!(matches!(process.write("{}"), Wrote::NotWritten(_)));
    assert!(start.elapsed() < WRITE_LIMIT / 2);
    process.close();
    assert!(finish(&heard).1.closed);
}

#[test]
fn a_program_that_is_not_there_is_an_error_without_the_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let env = EnvVars::new(vec![("ACZ_TOKEN".into(), SECRET.into())]);
    let result = LinkProcess::spawn(&Launch {
        program: dir.path().join("none").to_str().unwrap(),
        args: &[],
        cwd: dir.path(),
        env: &env,
        write_limit: WRITE_LIMIT,
    });
    let error = result.err().unwrap().to_string();
    assert!(!error.contains(SECRET), "{error}");
}
