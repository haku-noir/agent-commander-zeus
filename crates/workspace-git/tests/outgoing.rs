//! 送るコミットの範囲と中身を読む口。一時フォルダの架空のリポジトリだけを使う。

use std::path::Path;
use std::process::{Command, Stdio};

use acz_workspace_git::{ObjectKind, Oid, ReadError, Reading};

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .args(["-c", "user.name=Dev", "-c", "user.email=dev@example.test"])
        .args(["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("none"))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "git {}", args[0]);
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn oid(root: &Path, name: &str) -> Oid {
    Oid::new(&git(root, &["rev-parse", name])).unwrap()
}

#[test]
fn a_range_and_its_changes_are_read_without_the_repositorys_settings() {
    let dir = tempfile::tempdir().unwrap();
    // 場所に、区切りの文字と空白と日本語が入っていても読める。
    let root = dir.path().join("架空; repo's");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    let commit = |name: &str, text: &str| {
        std::fs::write(root.join(name), text).unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", name]);
        oid(&root, "HEAD")
    };
    let one = commit("a.txt", "1\n");
    let two = commit("名前 b.txt", "2\n");
    git(&root, &["commit", "-q", "--allow-empty", "-m", "empty"]);
    git(&root, &["tag", "-a", "v1", "-m", "tag"]);
    let tip = oid(&root, "HEAD");

    let reading = Reading::open(&dir.path().join("rooms"), &root).unwrap();
    let mut objects = reading.objects().unwrap();
    let mut range = |known: &[Oid]| {
        let tips = [oid(&root, "v1"), tip.clone()];
        reading.outgoing(&mut objects, &tips, known).unwrap()
    };
    assert_eq!(range(&[]), [tip.clone(), two.clone(), one.clone()]);
    assert_eq!(
        range(std::slice::from_ref(&one)),
        [tip.clone(), two.clone()]
    );
    // 手元にない番号が混じっても、多くても、同じ。
    let mut known: Vec<Oid> = (1..=1500)
        .map(|n| Oid::new(&format!("{n:040x}")).unwrap())
        .collect();
    known.push(one.clone());
    assert_eq!(range(&known), [tip.clone(), two.clone()]);
    assert_eq!(range(&[oid(&root, "v1")]), []);

    let changes = reading.changes(&[tip.clone(), two.clone(), one]).unwrap();
    let changes: Vec<_> = changes.map(Result::unwrap).collect();
    // 変わりのないコミットは出ない。
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].0, two);
    let change = &changes[0].1[0];
    assert_eq!(change.path, "名前 b.txt".as_bytes());
    assert!(change.old.is_empty());
    assert!(!format!("{change:?}").contains("名前"));

    let (_, blob) = change.new.clone().unwrap();
    let away = Oid::new(&"ab".repeat(20)).unwrap();
    // 一度に書く数を超えても、順に返る。
    let many: Vec<&Oid> = (0..100)
        .map(|n| if n % 3 == 0 { &away } else { &blob })
        .collect();
    let infos = objects.infos(&many).unwrap();
    assert_eq!((infos[0], infos[1]), (None, Some((ObjectKind::Blob, 2))));
    let mut read = Vec::new();
    objects.read(&many, |data| read.push(data)).unwrap();
    assert_eq!((read.len(), &read[0], &read[99]), (100, &None, &None));
    assert_eq!(read[98].as_deref(), Some(&b"2\n"[..]));
    assert_eq!(objects.tags(&away), Err(ReadError::Missing));
}

#[test]
fn only_whole_object_names_are_accepted() {
    for text in [
        "",
        "HEAD",
        "--all",
        "^a",
        &"0".repeat(40),
        &"A".repeat(40),
        &"a".repeat(39),
    ] {
        assert_eq!(Oid::new(text), None, "{text}");
    }
    assert!(Oid::new(&"a".repeat(64)).is_some());
}
