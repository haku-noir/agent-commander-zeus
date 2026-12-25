//! `acz send`、`reply`、`withdraw` の、サーバーに届くまで。届いた後は、`acz-server` の `desk_letters` が確かめる。

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

const TO: &str = "00000000000000000000000001";

fn acz(url: Option<&str>, args: &[&str], input: &[u8]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_acz"));
    command
        .args(args)
        .env_remove("ACZ_FOR")
        .env_remove("ACZ_TOKEN");
    if let Some(url) = url {
        command.env("ACZ_URL", url).env("ACZ_TOKEN", "k");
    }
    let pipes = command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = pipes.stderr(Stdio::piped()).spawn().unwrap();
    // 読まずに終わることもある
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

/// 一度だけ受けて、`answer` を返すサーバー。返すのは、場所と、受けたものを読む口。
fn server(answer: &'static str) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let heard = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (mut all, mut part) = (vec![], [0; 4096]);
        loop {
            let size = stream.read(&mut part).unwrap();
            all.extend(&part[..size]);
            let text = String::from_utf8_lossy(&all);
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let lines = head.lines().filter_map(|line| line.split_once(": "));
            let mut lines = lines.filter(|(name, _)| name.eq_ignore_ascii_case("content-length"));
            let size: usize = lines.next().unwrap().1.parse().unwrap();
            if body.len() >= size {
                break;
            }
        }
        let _ = stream.write_all(answer.as_bytes());
        String::from_utf8(all).unwrap()
    });
    (url, heard)
}

fn reply(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap()
}

fn said(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

const SEND: [&str; 5] = ["send", "--to", TO, "--kind", "request"];

/// 頼む前に操作IDが出て、返事がなければ、同じ操作IDで送り直せると分かる
#[test]
fn acz_56_the_operation_is_named_before_it_is_asked() {
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let nobody = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let (silent, heard) = server("");
    let (broken, broken_heard) = server("HTTP/1.1 200 OK\r\ncontent-length: 1\r\n\r\nx");
    for (url, code, exit, sure) in [
        (&nobody, "unavailable", 3, true),
        (&silent, "unavailable", 3, false),
        (&broken, "internal", 4, false),
    ] {
        let out = acz(
            Some(url),
            &[&SEND[..], &["--body", "x", "--json"]].concat(),
            b"",
        );
        assert_eq!(out.status.code(), Some(exit));
        let answer = reply(&out);
        let op = answer["op"].as_str().unwrap();
        assert_eq!(said(&out), format!("op: {op}\n"));
        let say = answer["error"]["message"].as_str().unwrap();
        assert_eq!(answer["error"]["code"], json!(code));
        assert!(say.contains(&format!("--op {op}")), "{say}");
        assert_eq!(say.contains("まだ行っていない"), sure, "{say}");
        assert_eq!(say.contains("行われたか分からない"), !sure, "{say}");
    }
    heard.join().unwrap();
    broken_heard.join().unwrap();
}

/// 本文は、引数、ファイル、標準入力のどれからでも、同じ形で渡る。渡された操作IDと名乗りも、そのまま渡る
#[test]
fn a_body_comes_from_any_of_three_places() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a.txt");
    // Windowsの道具が付ける印は、本文に入れない
    std::fs::write(&file, "\u{feff}一行目\n二行目\n").unwrap();
    let told = json!({ "again": true, "items": [{ "ref": "acz:message/1", "state": "open", "version": null,
        "rev": 1, "created": true }] });
    let told = told.to_string();
    let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}", told.len());
    let done: &'static str = format!("{head}\r\n\r\n{told}").leak();
    let op = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let shared = ["--op", op, "--for", "ai", "--confirm"];
    for (body, input) in [
        (["--body", "一行目\n二行目\n"], &b""[..]),
        (["--input", file.to_str().unwrap()], b""),
        (["--input", "-"], "一行目\n二行目\n".as_bytes()),
    ] {
        let (url, heard) = server(done);
        // 指定は、操作の名前の前にも置ける
        let out = acz(Some(&url), &[&shared[..], &SEND, &body].concat(), input);
        assert_eq!(out.status.code(), Some(0), "{}", said(&out));
        let heard = heard.join().unwrap();
        assert!(heard.starts_with("POST /agent/v1/send "), "{heard}");
        let asked: Value = serde_json::from_str(heard.split_once("\r\n\r\n").unwrap().1).unwrap();
        let expected = json!({
            "operation": op,
            "claims": { "actor": null, "reader": "ai" },
            "ask": { "to": TO, "kind": "request", "confirm": true, "body": "一行目\n二行目\n" },
        });
        assert_eq!(asked, expected);
        let told = String::from_utf8(out.stdout).unwrap();
        assert!(
            told.contains("acz:message/1") && told.contains("送り直し"),
            "{told}"
        );
    }
}

/// 頼む前に断るもの。操作IDを出さず、渡された値を文に出さない
#[test]
fn a_wrong_call_is_refused_before_it_is_asked() {
    let url = Some("http://127.0.0.1:9");
    let secret = "合言葉";
    let body = ["--body", "x"];
    let calls: [(&[&str], &str, i32); 12] = [
        (
            &["send", "--to", TO, "--kind", "request"],
            "invalid_input",
            2,
        ),
        (
            &["send", "--to", TO, "--kind", secret, "--body", "x"],
            "invalid_input",
            2,
        ),
        (
            &["send", "--kind", "notice", "--body", "x"],
            "invalid_input",
            2,
        ),
        (
            &[
                "send",
                "--to",
                TO,
                "--kind",
                "notice",
                "--confirm",
                "--body",
                "x",
            ],
            "invalid_input",
            2,
        ),
        (
            &[
                "send", secret, "--to", TO, "--kind", "notice", "--body", "x",
            ],
            "invalid_input",
            2,
        ),
        (
            &["send", "--to", TO, "--kind", "notice", "--body", " \n"],
            "invalid_input",
            2,
        ),
        (
            &[
                "send", "--to", TO, "--kind", "notice", "--input", "-", "--body", "x",
            ],
            "invalid_input",
            2,
        ),
        (
            &["send", "--to", TO, "--kind", "notice", "--input", "-"],
            "invalid_input",
            2,
        ),
        (&["reply", TO, "--as", "result"], "invalid_input", 2),
        (&["reply", TO, "--合言葉"], "invalid_input", 2),
        (&["withdraw", TO, "--op", secret], "invalid_input", 2),
        (&["withdraw", TO, "--dry-run"], "unsupported", 2),
    ];
    for (args, code, exit) in calls {
        // 標準入力は、文字でないもの
        let out = acz(url, &[args, &["--json"]].concat(), &[0xff, 0xfe]);
        let answer = reply(&out);
        assert_eq!(out.status.code(), Some(exit), "{args:?}");
        assert_eq!(
            (&answer["error"]["code"], &answer["op"]),
            (&json!(code), &Value::Null),
            "{args:?}"
        );
        assert!(
            !format!("{answer}{}", said(&out)).contains(secret),
            "{args:?}"
        );
        assert!(!said(&out).contains("op:"), "{args:?}");
    }
    // 使えない領域では、領域が決まらない
    for (space, shown) in [("other", Value::Null), ("main", json!("main"))] {
        let out = acz(None, &["withdraw", TO, "--space", space, "--json"], b"");
        assert_eq!(reply(&out)["space"], shown);
    }
    // 本文は、`--` で始まってもよい。ほかの値は、次の指定を取り違えない
    let out = acz(None, &[&SEND[..], &["--body", "--- 題"]].concat(), b"");
    assert!(said(&out).starts_with("not_permitted"), "{}", said(&out));
    let out = acz(None, &["withdraw", TO, "--op", "--json"], b"");
    assert_eq!(reply(&out)["error"]["code"], json!("invalid_input"));
    // 鍵がないか、鍵を外へ送ることになる
    let out = acz(None, &[&SEND[..], &body].concat(), b"");
    assert_eq!(out.status.code(), Some(1));
    assert!(said(&out).starts_with("not_permitted"));
    let out = acz(
        Some("http://example.com"),
        &[&SEND[..], &body].concat(),
        b"",
    );
    assert_eq!(out.status.code(), Some(2));
    let out = acz(None, &["reply", "--help"], b"");
    assert_eq!(out.status.code(), Some(0));
}
