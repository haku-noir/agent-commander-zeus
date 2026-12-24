//! 大きな架空のリポジトリで、かかる時間を測る。ふだんは流さない。
//!
//! `cargo test --release -p acz-guard --test measure -- --ignored --nocapture`

mod common;

use std::fmt::Write as _;
use std::io::Write as _;
use std::process::Stdio;
use std::time::Instant;

use acz_guard::{Finder, Limits, Push, WordKind, scan};
use acz_workspace_git::Oid;
use common::{ALLOWED, Repo};

const FILES: usize = 20_000;
const COMMITS: usize = 10_000;

/// ファイル `file` の、`version` 番目の中身。約2 KBで、版ごとに2行だけ変わる。
fn body(file: usize, version: usize) -> String {
    let mut text = String::new();
    for line in 0..40 {
        let changed = if line / 2 == version % 20 { version } else { 0 };
        writeln!(
            text,
            "    let value_{file}_{line} = compute({changed}); // 計算する"
        )
        .unwrap();
    }
    text
}

#[test]
#[ignore = "測るときだけ流す"]
fn measure() {
    let repo = Repo::new();
    let mut child = repo
        .command(&["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut out = std::io::BufWriter::new(child.stdin.take().unwrap());
        let mut commit = |at: usize, files: &mut dyn Iterator<Item = usize>| {
            let who = format!("Dev <{ALLOWED}> {} +0000", 1_700_000_000 + at);
            let message = format!("{at}番目の変更");
            write!(
                out,
                "commit refs/heads/main\nauthor {who}\ncommitter {who}\ndata {}\n{message}\n",
                message.len()
            )
            .unwrap();
            for file in files {
                let text = body(file, at);
                let path = format!("src/m{}/f{file}.rs", file % 100);
                write!(out, "M 100644 inline {path}\ndata {}\n{text}\n", text.len()).unwrap();
            }
        };
        commit(0, &mut (0..FILES));
        for at in 1..COMMITS {
            commit(at, &mut (0..3).map(|n| (at * 7919 + n * 104_729) % FILES));
        }
        out.flush().unwrap();
    }
    assert!(child.wait().unwrap().success());

    let words = (0..300).map(|n| (WordKind::Video, format!("架空の題{n} zq{n}x")));
    let start = Instant::now();
    let finder = Finder::new(words, [ALLOWED.to_string()]).unwrap();
    println!("探す語300個の準備: {:?}", start.elapsed());

    let refs = vec![("refs/heads/main".to_string(), repo.oid("main"))];
    let reading = repo.reading();
    let run = |what: &str, known: &[Oid]| {
        let start = Instant::now();
        let push = Push { refs: &refs, known };
        let scanned = scan(&reading, push, &finder, Limits::default()).unwrap();
        println!(
            "{what}: {:?}（コミット{}、見つけたもの{}、調べていない{:?}）",
            start.elapsed(),
            scanned.commits,
            scanned.findings.len(),
            scanned.unscanned
        );
    };
    let before = |n: usize| [repo.oid(&format!("main~{n}"))];
    run("ふだんのpush（5コミット）", &before(5));
    run("100コミット", &before(100));
    run("履歴の全部", &[]);
    // 送り先に参照が多いとき。
    let mut many: Vec<Oid> = repo
        .git(&["rev-list", "main~5"])
        .lines()
        .map(|line| Oid::new(line).unwrap())
        .collect();
    many.extend((0..20_000).map(|n| Oid::new(&format!("{:040x}", n + 1)).unwrap()));
    run("送り先の参照が3万", &many);

    // 改行のない、大きな1行。
    let long: String = (0..500_000).map(|n| format!("a{n}=b;")).collect();
    repo.write("min.js", &long[..4 << 20]);
    repo.git(&["add", "min.js"]);
    repo.git(&["commit", "-q", "-m", "x"]);
    let refs = vec![("refs/heads/main".to_string(), repo.oid("HEAD"))];
    let known = [repo.oid("HEAD~1")];
    let push = Push {
        refs: &refs,
        known: &known,
    };
    let start = Instant::now();
    scan(&reading, push, &finder, Limits::default()).unwrap();
    println!("4 MBの1行: {:?}", start.elapsed());
}
