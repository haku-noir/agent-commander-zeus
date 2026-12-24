//! 送るコミットの検査（10章、ACZ-32、ACZ-33）。架空の名前と鍵だけを使う。

mod common;

use acz_guard::{Finder, Kind, Limits, Name, Place, Push, Scanned, Unscanned, Why, WordKind, scan};
use acz_workspace_git::{Oid, ReadError, Reading};
use common::{ALLOWED, Repo};
use proptest::prelude::*;

const PERSON: &str = "Quillon Zarb";
const CHANNEL: &str = "架空ちゃんねる";

/// 見本の鍵。このファイルが検査に当たらないよう、動かすときに作る。
fn key() -> String {
    ["ghp_", &"q7Z".repeat(12)].concat()
}

fn home() -> String {
    ["C:/Us", "ers/zarbq/work"].concat()
}

fn finder() -> Finder {
    let words = [
        (WordKind::Personal, PERSON.to_string()),
        (WordKind::Video, CHANNEL.to_string()),
    ];
    Finder::new(words, [ALLOWED.to_string()]).unwrap()
}

fn refs(repo: &Repo, names: &[&str]) -> Vec<(String, Oid)> {
    let each = names
        .iter()
        .map(|n| (format!("refs/heads/{n}"), repo.oid(n)));
    each.collect()
}

fn scan_with(repo: &Repo, names: &[&str], known: &[Oid], limits: Limits) -> Scanned {
    let refs = refs(repo, names);
    let push = Push { refs: &refs, known };
    scan(&repo.reading(), push, &finder(), limits).unwrap()
}

fn scan_main(repo: &Repo, known: &[Oid]) -> Scanned {
    scan_with(repo, &["HEAD"], known, Limits::default())
}

/// 種類と場所を、`種類 場所` の形で並べる。
fn found(scanned: &Scanned) -> Vec<String> {
    let each = scanned.findings.iter();
    let mut all: Vec<String> = each
        .map(|f| format!("{} {}", f.kind.as_str(), f.place))
        .collect();
    all.sort();
    all
}

fn missed(scanned: &Scanned) -> Vec<String> {
    let each = scanned.unscanned.iter();
    let mut all: Vec<String> = each
        .map(|u| format!("{} {}", u.why.as_str(), u.place))
        .collect();
    all.sort();
    all
}

/// 返したものの、どの表し方にも、値が入っていない。
#[track_caller]
fn holds_no_value(scanned: &Scanned, values: &[&str]) {
    let mut shown = format!("{scanned:?} {:?}", finder());
    for finding in &scanned.findings {
        shown += &format!("{} {:?}", finding.place, finding);
    }
    let shown = shown.to_lowercase();
    for (at, value) in values.iter().enumerate() {
        assert!(
            !shown.contains(&value.to_lowercase()),
            "{at}番目の値が出ている"
        );
    }
}

#[test]
fn a_value_removed_in_a_later_commit_is_still_found() {
    let repo = Repo::new();
    repo.write("a.txt", "one\n");
    let sent = repo.commit("first");
    repo.write("a.txt", format!("one\ntoken = {}\n", key()));
    let leaked = repo.commit("second");
    repo.write("a.txt", "one\ntwo\n");
    repo.commit("third");

    let scanned = scan_main(&repo, &[sent]);
    assert_eq!(scanned.commits, 2);
    assert_eq!(found(&scanned), ["key a.txt:2"]);
    assert_eq!(scanned.findings[0].at.as_ref(), Some(&leaked));
    assert!(!scanned.is_clean());
    holds_no_value(&scanned, &[&key()]);
}

#[test]
fn every_part_of_a_commit_is_searched() {
    let repo = Repo::new();
    repo.write("a.txt", format!("見て {CHANNEL} を\nat {}\n", home()));
    repo.write(&format!("notes/{CHANNEL}.md"), "x\n");
    repo.git(&["add", "-A"]);
    let message = format!("{PERSON} が直す\n\n本文\n{} を使う", key());
    let out = repo
        .command(&["commit", "-q", "-m", &message])
        .env("GIT_AUTHOR_NAME", PERSON)
        .env("GIT_AUTHOR_EMAIL", "quillon@corp.example")
        .status();
    assert!(out.unwrap().success());
    repo.git(&["tag", "-a", "v1", "-m", &format!("タグ\n{CHANNEL}")]);

    let refs = vec![(format!("refs/tags/{PERSON}"), repo.oid("v1"))];
    let push = Push {
        refs: &refs,
        known: &[],
    };
    let scanned = scan(&repo.reading(), push, &finder(), Limits::default()).unwrap();
    assert_eq!(
        found(&scanned),
        [
            "absolute_path a.txt:2",
            "author_address 作者欄",
            "key コミット文の4行目",
            "personal 1番目のブランチかタグの名前",
            "personal コミット文の題",
            "personal 作者欄",
            "video a.txt:1",
            "video タグの文の2行目",
            "video ファイル名 （名前を伏せた）",
        ]
    );
    assert_eq!(scanned.sent[0].subject, Name::Hidden);
    let values = [PERSON, CHANNEL, &key(), "zarbq", "quillon@corp.example"];
    holds_no_value(&scanned, &values);
    let debug = format!("{push:?}");
    assert!(!debug.contains(PERSON));
}

/// 送り先が持つ行は、数えない。改名、移動、行の終わりの変更でも。
#[test]
fn lines_that_were_already_there_are_not_counted_again() {
    let repo = Repo::new();
    let old = format!("a {}\nb\nc {PERSON}\n", key());
    repo.write("a.txt", &old);
    repo.write("b.txt", "keep\n");
    let sent = repo.commit("first");
    repo.git(&["mv", "a.txt", "sub-a.txt"]);
    repo.commit("rename");
    repo.write("sub-a.txt", format!("new\n{old}more\n"));
    repo.commit("edit");
    repo.write(
        "sub-a.txt",
        format!("new\n{old}more\n").replace('\n', "\r\n"),
    );
    repo.commit("line ends");
    repo.write("sub-a.txt", "new\n");
    repo.write("moved.txt", &old);
    repo.commit("move to another file");
    let scanned = scan_main(&repo, std::slice::from_ref(&sent));
    assert_eq!((scanned.commits, found(&scanned)), (4, vec![]));
    assert!(scanned.is_clean());
    // 送り先に何もなければ、初めの分から全部を見る。
    let all = scan_main(&repo, &[]);
    assert_eq!(found(&all), ["key a.txt:1", "personal a.txt:3"]);
}

/// 移した行の中に、新しい値が混ざっていれば、それだけを数える。
#[test]
fn a_new_value_among_moved_lines_is_found() {
    let repo = Repo::new();
    repo.write("a.txt", format!("x {PERSON}\ny\n"));
    let sent = repo.commit("first");
    std::fs::remove_file(repo.root.join("a.txt")).unwrap();
    repo.write("b.txt", format!("x {PERSON}\ny\nz {PERSON}\n{}\n", key()));
    repo.commit("move and add");
    let scanned = scan_main(&repo, &[sent]);
    assert_eq!(found(&scanned), ["key b.txt:4", "personal b.txt:3"]);
}

/// 統合では、どの親にもない行だけを数える。
#[test]
fn a_merge_counts_only_what_no_parent_had() {
    let repo = Repo::new();
    repo.write("a.txt", "1\n2\n3\n");
    let sent = repo.commit("base");
    repo.git(&["switch", "-qc", "side"]);
    repo.write("a.txt", format!("1\n2\n3\nside {}\n", key()));
    let side = repo.commit("side");
    repo.git(&["switch", "-q", "main"]);
    repo.write("a.txt", "0\n1\n2\n3\n");
    let main = repo.commit("main");
    repo.git(&["merge", "-q", "--no-commit", "side"]);
    repo.write(
        "a.txt",
        format!("0\n1\n2\n3\nside {}\nfixed {PERSON}\n", key()),
    );
    let merged = repo.commit("merge");

    // 両方の親を送ってあれば、統合で加えた行だけ。
    let scanned = scan_main(&repo, &[main, side.clone()]);
    assert_eq!(found(&scanned), ["personal a.txt:6"]);
    assert_eq!(scanned.findings[0].at.as_ref(), Some(&merged));
    let scanned = scan_main(&repo, &[sent]);
    assert_eq!(found(&scanned), ["key a.txt:4", "personal a.txt:6"]);
}

#[test]
fn files_that_cannot_be_read_are_always_listed() {
    let repo = Repo::new();
    repo.write(
        "image.bin",
        [&b"\x89PNG\r\n\0\0"[..], key().as_bytes()].concat(),
    );
    repo.write("big.txt", "x\n".repeat(600));
    repo.write(
        "old.txt",
        [&[0x93, 0xFA, 0x96, 0x7B, b'\n'][..], key().as_bytes()].concat(),
    );
    repo.write(
        "movie.mp4",
        "version https://git-lfs.github.com/spec/v1\noid sha256:00\nsize 7340032\n",
    );
    repo.write("data.sqlite3", b"SQLite format 3\0\0\0");
    repo.write("other.db", "text\n");
    let first = repo.commit("files");
    repo.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{first},vendor/lib"),
    ]);
    repo.git(&["commit", "-q", "-m", "submodule"]);

    let limits = Limits {
        file: 1000,
        ..Limits::default()
    };
    let scanned = scan_with(&repo, &["HEAD"], &[], limits);
    assert_eq!(
        missed(&scanned),
        [
            "binary data.sqlite3",
            "binary image.bin",
            "stored_elsewhere movie.mp4",
            "submodule vendor/lib",
            "too_large big.txt",
            "unknown_encoding old.txt",
        ]
    );
    let size = |why| {
        scanned
            .unscanned
            .iter()
            .find(|u| u.why == why)
            .unwrap()
            .size
    };
    assert_eq!(size(Why::TooLarge), Some(1200));
    assert_eq!(size(Why::StoredElsewhere), Some(7_340_032));
    // 文字の種類が分からなくても、英数字の形は見つける。
    assert_eq!(
        found(&scanned),
        [
            "database data.sqlite3",
            "database other.db",
            "key old.txt:2"
        ]
    );
}

/// 二進という指定、UTF-16、改行のない長い行、リンクの行き先も調べる。
#[test]
fn unusual_text_is_still_searched() {
    let repo = Repo::new();
    repo.write(".gitattributes", "*.dat binary -diff\n");
    repo.write("a.dat", format!("x\n{PERSON}\n"));
    let wide: Vec<u8> = format!("\u{feff}一\n{CHANNEL}\n")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    repo.write("wide.csv", wide);
    let long = "v=1;".repeat(200_000);
    repo.write("min.js", format!("{long}k=\"{}\";{long}", key()));
    repo.write(
        "list.json",
        r#"{"t": "\u67b6\u7a7a\u3061\u3083\u3093\u306d\u308b"}"#,
    );
    let link = repo.git(&["hash-object", "-w", "--stdin-paths"]);
    assert!(link.is_empty());
    repo.write("target", home());
    let link = repo.git(&["hash-object", "-w", "target"]);
    std::fs::remove_file(repo.root.join("target")).unwrap();
    repo.git(&["add", "-A"]);
    repo.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("120000,{link},link"),
    ]);
    repo.git(&["commit", "-q", "-m", "x"]);

    let scanned = scan_main(&repo, &[]);
    assert_eq!(
        found(&scanned),
        [
            "absolute_path link:1",
            "key min.js:1",
            "personal a.dat:2",
            "video list.json:1",
            "video wide.csv:2",
        ]
    );
    assert_eq!(missed(&scanned), Vec::<String>::new());
}

/// 合計の上限を超えても、入るものは調べ、残りの数と大きさを示す。
#[test]
fn what_is_over_the_total_is_counted() {
    let repo = Repo::new();
    repo.write("old.txt", "o".repeat(300));
    repo.commit("old");
    repo.write("new.txt", format!("{}\n", key()));
    repo.commit("new");
    let limits = Limits {
        total: 100,
        ..Limits::default()
    };
    let scanned = scan_with(&repo, &["HEAD"], &[], limits);
    assert_eq!(found(&scanned), ["key new.txt:1"]);
    assert_eq!(
        scanned.unscanned,
        [Unscanned {
            why: Why::OverTotal { files: 1 },
            place: Place::Rest,
            at: None,
            size: Some(300),
        }]
    );
}

/// 一覧に入らない分も、数で示す。
#[test]
fn a_long_list_says_how_many_were_left_out() {
    let repo = Repo::new();
    repo.write("a.txt", format!("{PERSON}\n").repeat(9));
    for at in 0..9 {
        repo.write(&format!("b{at}.bin"), [0, 1, 2, at]);
    }
    repo.commit("x");
    let limits = Limits {
        listed: 4,
        total: 20,
        ..Limits::default()
    };
    let scanned = scan_with(&repo, &["HEAD"], &[], limits);
    assert_eq!((scanned.unscanned.len(), scanned.more_unscanned), (5, 5));
    assert_eq!(scanned.unscanned[4].why, Why::OverTotal { files: 1 });
    let limits = Limits {
        listed: 4,
        ..Limits::default()
    };
    let scanned = scan_with(&repo, &["HEAD"], &[], limits);
    assert_eq!((scanned.findings.len(), scanned.more_findings), (4, 5));
}

/// 送り先が持つものは、送り先が示した番号だけで決める。
#[test]
fn what_the_destination_has_decides_the_range() {
    let repo = Repo::new();
    repo.write("a.txt", "1\n");
    let one = repo.commit("1");
    repo.write("a.txt", "2\n");
    let two = repo.commit("2");
    repo.git(&["switch", "-qc", "topic", one.as_str()]);
    repo.write("b.txt", "3\n");
    repo.commit("3");
    let commits =
        |names: &[&str], known: &[Oid]| scan_with(&repo, names, known, Limits::default()).commits;
    // 新しいブランチでも、ほかのブランチで送った分は調べない。
    assert_eq!(commits(&["topic"], std::slice::from_ref(&two)), 1);
    assert_eq!(commits(&["topic", "main"], std::slice::from_ref(&one)), 2);
    // 手元にない番号と、何も分からないときは、多い側に倒す。
    let away = Oid::new(&"ab".repeat(20)).unwrap();
    assert_eq!(commits(&["topic"], &[away]), 2);
    assert_eq!(commits(&["topic"], &[]), 2);
    // 手元の追跡ブランチを書き換えても、範囲は狭まらない。
    repo.git(&["update-ref", "refs/remotes/origin/topic", "topic"]);
    assert_eq!(commits(&["topic"], std::slice::from_ref(&one)), 1);
    assert_eq!(commits(&["topic"], &[repo.oid("topic")]), 0);
}

/// リポジトリの中の設定と細工では、読むものを変えられない。
#[test]
fn the_repository_cannot_change_what_is_read() {
    let repo = Repo::new();
    repo.write("a.txt", format!("{}\n", key()));
    let bad = repo.commit("bad");
    repo.write("a.txt", "clean\n");
    let tip = repo.commit("tip");
    repo.git(&["switch", "-q", "--orphan", "clean"]);
    repo.write("a.txt", "clean\n");
    let clean = repo.commit("clean");
    repo.git(&["replace", bad.as_str(), clean.as_str()]);
    repo.write(".git/info/grafts", format!("{tip}\n"));
    repo.git(&["config", "core.quotePath", "false"]);
    repo.git(&["config", "diff.external", "no-such-program"]);
    repo.git(&["config", "core.fsmonitor", "no-such-program"]);

    let refs = vec![("refs/heads/main".to_string(), tip)];
    let push = Push {
        refs: &refs,
        known: &[],
    };
    let scanned = scan(&repo.reading(), push, &finder(), Limits::default()).unwrap();
    assert_eq!(
        (scanned.commits, found(&scanned)),
        (2, vec!["key a.txt:1".to_string()])
    );
}

#[test]
fn shallow_and_other_object_formats_are_read() {
    let repo = Repo::new();
    for at in 0..3 {
        repo.write("a.txt", format!("{at} {PERSON}\n"));
        repo.commit("x");
    }
    let shallow = repo.root.with_file_name("shallow");
    let from = format!("file://{}", repo.root.to_string_lossy().replace('\\', "/"));
    let to = shallow.to_string_lossy();
    repo.git(&["clone", "-q", "--depth", "2", &from, &to]);
    let refs = refs(&repo, &["main"]);
    let push = Push {
        refs: &refs,
        known: &[],
    };
    let reading = common::reading(&repo.rooms, &shallow);
    let scanned = scan(&reading, push, &finder(), Limits::default()).unwrap();
    assert_eq!((scanned.commits, scanned.findings.len()), (2, 2));

    let wide = repo.root.with_file_name("sha256");
    repo.git(&[
        "init",
        "-q",
        "--object-format=sha256",
        "-b",
        "main",
        &wide.to_string_lossy(),
    ]);
    let at = wide.to_string_lossy();
    repo.git(&["-C", &at, "commit", "-q", "--allow-empty", "-m", PERSON]);
    let tip = Oid::new(&repo.git(&["-C", &at, "rev-parse", "HEAD"])).unwrap();
    let refs = vec![("refs/heads/main".to_string(), tip)];
    let push = Push {
        refs: &refs,
        known: &[],
    };
    let reading = common::reading(&repo.rooms, &wide);
    let scanned = scan(&reading, push, &finder(), Limits::default()).unwrap();
    assert_eq!(found(&scanned), ["personal コミット文の題"]);
}

#[test]
fn tags_and_missing_objects_do_not_pass_silently() {
    let repo = Repo::new();
    repo.write("a.txt", "a\n");
    let commit = repo.commit("x");
    let blob = repo.oid("HEAD:a.txt");
    repo.git(&["tag", "-a", "inner", "-m", PERSON]);
    repo.git(&["tag", "-a", "outer", "-m", "外側", "inner"]);
    let scan_ref = |oid: Oid, known: &[Oid]| {
        let refs = vec![("refs/tags/t".to_string(), oid)];
        scan(
            &repo.reading(),
            Push { refs: &refs, known },
            &finder(),
            Limits::default(),
        )
    };
    // タグが重なっていても、内側まで読む。送り先にあるタグは数えない。
    let scanned = scan_ref(repo.oid("outer"), std::slice::from_ref(&commit)).unwrap();
    assert_eq!((scanned.commits, found(&scanned).len()), (0, 1));
    let known = [commit, repo.oid("inner")];
    assert!(scan_ref(repo.oid("outer"), &known).unwrap().is_clean());
    // コミットではないもの。
    let scanned = scan_ref(blob.clone(), &[]).unwrap();
    assert_eq!(missed(&scanned), ["not_commit 1番目のタグの指す先"]);
    // 送るものがなければ、誤りにする。
    let away = Oid::new(&"cd".repeat(20)).unwrap();
    assert_eq!(scan_ref(away, &[]), Err(ReadError::Missing));
    // 実体だけがないファイル。
    let place = format!(
        ".git/objects/{}/{}",
        &blob.as_str()[..2],
        &blob.as_str()[2..]
    );
    let place = repo.root.join(place);
    let mut permissions = std::fs::metadata(&place).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&place, permissions).unwrap();
    std::fs::remove_file(place).unwrap();
    let scanned = scan_main(&repo, &[]);
    assert_eq!(missed(&scanned), ["not_here a.txt"]);
}

/// 不正な文字の入った名前。索引に直接入れるので、OSの名前の決まりによらない。
#[test]
fn a_name_with_broken_characters_is_listed_and_searched() {
    let repo = Repo::new();
    repo.write("a.txt", "a\n");
    let blob = repo.git(&["hash-object", "-w", "a.txt"]);
    let mut tree = format!("100644 blob {blob}\t").into_bytes();
    tree.extend([0x93, 0xFA, b' ']);
    tree.extend(key().as_bytes());
    tree.push(0);
    let made = repo
        .command(&["mktree", "-z"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child.stdin.take().unwrap().write_all(&tree)?;
            child.wait_with_output()
        })
        .unwrap();
    let tree = String::from_utf8(made.stdout).unwrap();
    let tip = Oid::new(&repo.git(&["commit-tree", tree.trim(), "-m", "x"])).unwrap();
    let refs = vec![("refs/heads/main".to_string(), tip)];
    let push = Push {
        refs: &refs,
        known: &[],
    };
    let scanned = scan(&repo.reading(), push, &finder(), Limits::default()).unwrap();
    assert_eq!(found(&scanned), ["key ファイル名 （名前を伏せた）"]);
    assert_eq!(
        missed(&scanned),
        ["unknown_encoding ファイル名 （名前を伏せた）"]
    );
    holds_no_value(&scanned, &[&key()]);
}

#[test]
fn an_error_names_only_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join(PERSON);
    let error = Reading::open(&dir.path().join("rooms"), &missing).unwrap_err();
    assert!(!format!("{error:?} {error}").contains(PERSON));
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 8,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// 値をどこに何度入れても、その全部の場所が返り、値は返らない。調べられないものは、必ず一覧に出る。
    #[test]
    fn every_planted_value_is_reported_by_place_only(
        plan in proptest::collection::vec((0usize..4, 0usize..5, 0usize..6), 1..7),
    ) {
        let repo = Repo::new();
        let values = [key(), home(), PERSON.to_uppercase(), CHANNEL.to_string()];
        let mut wanted = 0;
        let mut unreadable = 0;
        for (at, (value, place, noise)) in plan.iter().enumerate() {
            let value = &values[*value];
            let before = "ふつうの行\n".repeat(*noise);
            let mut message = "直す".to_string();
            match place {
                0 => repo.write(&format!("f{at}.txt"), format!("{before}{at} {value} end\n")),
                1 => message = format!("題\n\n{at} {value}"),
                2 => repo.write("same.txt", format!("{before}{at} {value}\n")),
                3 => {
                    let wide = format!("\u{feff}{before}{at} {value}\n");
                    let wide: Vec<u8> = wide.encode_utf16().flat_map(u16::to_be_bytes).collect();
                    repo.write(&format!("w{at}.txt"), wide);
                }
                _ => {
                    repo.write(&format!("b{at}.bin"), [&[0, 0, 0, at as u8][..], value.as_bytes()].concat());
                    unreadable += 1;
                }
            }
            wanted += usize::from(*place != 4);
            repo.commit(&message);
        }
        let scanned = scan_main(&repo, &[]);
        prop_assert_eq!(scanned.findings.len(), wanted);
        prop_assert_eq!(scanned.unscanned.len(), unreadable);
        let values: Vec<&str> = values.iter().map(String::as_str).collect();
        holds_no_value(&scanned, &values);
        let kinds = [Kind::Key, Kind::AbsolutePath, Kind::Personal, Kind::Video];
        prop_assert!(scanned.findings.iter().all(|f| kinds.contains(&f.kind)));
    }
}

/// `git fast-import` で、履歴を一度に作る。
#[derive(Default)]
struct History {
    stream: String,
    commits: usize,
}

type Files = std::collections::BTreeMap<String, String>;

impl History {
    /// 親の番号と、その時点の全ファイル。返すのは、このコミットの番号。
    fn commit(&mut self, parents: &[usize], files: &Files) -> usize {
        use std::fmt::Write;
        self.commits += 1;
        let at = self.commits;
        let out = &mut self.stream;
        writeln!(out, "commit refs/heads/main\nmark :{at}").unwrap();
        writeln!(
            out,
            "committer Dev <{ALLOWED}> {} +0000\ndata 1\nx",
            1_700_000_000 + at
        )
        .unwrap();
        for (nth, parent) in parents.iter().enumerate() {
            let word = if nth == 0 { "from" } else { "merge" };
            writeln!(out, "{word} :{parent}").unwrap();
        }
        writeln!(out, "deleteall").unwrap();
        for (path, text) in files {
            writeln!(out, "M 100644 inline {path}\ndata {}\n{text}", text.len()).unwrap();
        }
        at
    }

    /// 番号順の、コミットの一覧。
    fn import(&self, repo: &Repo) -> Vec<Oid> {
        use std::io::Write;
        let marks = repo.root.join("marks");
        let option = format!("--export-marks={}", marks.to_string_lossy());
        let mut child = repo
            .command(&["fast-import", "--quiet", &option])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(self.stream.as_bytes()).unwrap();
        drop(stdin);
        assert!(child.wait().unwrap().success());
        let marks = std::fs::read_to_string(marks).unwrap();
        let mut marks: Vec<(usize, Oid)> = marks
            .lines()
            .map(|line| {
                let (mark, oid) = line[1..].split_once(' ').unwrap();
                (mark.parse().unwrap(), Oid::new(oid).unwrap())
            })
            .collect();
        marks.sort();
        marks.into_iter().map(|(_, oid)| oid).collect()
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 20,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// 移しても、写しても、消しても、前の中身に戻しても、統合しても、値が初めて入ったコミットは必ず挙がる。
    #[test]
    fn the_commit_that_brought_a_value_is_always_named(
        steps in proptest::collection::vec((0usize..8, 0usize..3, 0usize..3, 0usize..12), 3..12),
    ) {
        let name = |at: usize| format!("f{at}.txt");
        let mut history = History::default();
        let mut files: Files = (0..3).map(|at| (name(at), format!("初め{at}\n"))).collect();
        let base = history.commit(&[], &files);
        let (mut head, mut brought) = (base, Vec::new());
        let mut kept: Vec<String> = files.values().cloned().collect();
        for (at, (step, from, to, which)) in steps.into_iter().enumerate() {
            let line = format!("{at} ghp_{}{at:02}\n", &"q7Z".repeat(12)[2..]);
            let old = files.get(&name(to)).cloned().unwrap_or_default();
            let taken = |files: &mut Files| files.remove(&name(from)).unwrap_or_default();
            let text = match step {
                0 => old + &line,
                1 => line + &old,
                2 => taken(&mut files) + &line,
                3 => files.get(&name(from)).cloned().unwrap_or_default(),
                // 前の中身を、ほかのファイルを消しながら戻す。
                4 | 5 => {
                    taken(&mut files);
                    kept[which % kept.len()].clone()
                }
                6 => {
                    files.remove(&name(to));
                    head = history.commit(&[head], &files);
                    continue;
                }
                _ => {
                    let mut side = files.clone();
                    side.insert(name(from), line);
                    let side_head = history.commit(&[head], &side);
                    brought.push(side_head);
                    files.insert(format!("m{at}.txt"), "main\n".into());
                    let main = history.commit(&[head], &files);
                    files.insert(name(from), side[&name(from)].clone());
                    head = history.commit(&[main, side_head], &files);
                    continue;
                }
            };
            kept.push(text.clone());
            files.insert(name(to), text);
            head = history.commit(&[head], &files);
            if step < 3 {
                brought.push(head);
            }
        }
        let repo = Repo::new();
        let commits = history.import(&repo);
        let refs = vec![("refs/heads/main".to_string(), commits[head - 1].clone())];
        let push = Push { refs: &refs, known: &commits[base - 1..base] };
        let scanned = scan(&repo.reading(), push, &finder(), Limits::default()).unwrap();
        for at in brought {
            let commit = &commits[at - 1];
            let named = scanned.findings.iter().any(|f| f.at.as_ref() == Some(commit));
            prop_assert!(named, "{at}番目のコミットを見落とした");
        }
    }
}
