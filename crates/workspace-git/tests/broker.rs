//! 送る元の見分けと、送り先とのやり取り。一時フォルダの架空のリポジトリの間だけで行い、通信しない。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::slice::from_ref;
use std::time::{Duration, Instant};

use acz_workspace_git::{
    BadDestination, Destination, Oid, Outside, ReadError, Reading, RemoteError, Roots, UserConfig,
};

const LIMIT: Duration = Duration::from_secs(60);

struct Place(tempfile::TempDir);

impl Place {
    fn new() -> Self {
        let place = Self(tempfile::tempdir().unwrap());
        std::fs::write(place.at("user"), "").unwrap();
        place
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn git(&self, at: &str, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(self.at(at))
            .args(["-c", "user.name=Dev", "-c", "user.email=dev@example.test"])
            .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.at("none"))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn repository(&self, name: &str) {
        std::fs::create_dir_all(self.at(name)).unwrap();
        self.git(name, &["init", "-q", "-b", "main"]);
    }

    fn commit(&self, at: &str, text: &str) -> Oid {
        self.git(at, &["commit", "-q", "--allow-empty", "-m", text]);
        self.oid(at, "HEAD")
    }

    fn oid(&self, at: &str, name: &str) -> Oid {
        Oid::new(&self.git(at, &["rev-parse", name])).unwrap()
    }

    fn reading(&self, name: &str) -> Reading {
        Reading::open(&self.at("rooms"), &self.at(name)).unwrap()
    }

    /// 利用者の設定を、架空のファイルに替えた口。
    fn outside(&self, name: &str) -> Outside {
        let config = UserConfig {
            global: Some(self.at("user")),
            system: Some(self.at("none")),
        };
        Outside::new(&self.reading(name), config)
    }

    fn user_config(&self, text: &str) {
        std::fs::write(self.at("user"), text).unwrap();
    }
}

fn slashes(path: &Path) -> String {
    let real = std::fs::canonicalize(path).unwrap();
    let real = real.to_str().unwrap();
    real.strip_prefix(r"\\?\")
        .unwrap_or(real)
        .replace('\\', "/")
}

fn roots(found: &[&Oid], cut: bool) -> Roots {
    let found = found.iter().map(|oid| (*oid).clone()).collect();
    Roots { found, cut }
}

/// ACZ-25：複製、worktree、履歴を混ぜたもの、別の根だけのブランチのどれでも、元のリポジトリの根が見つかる
#[test]
fn acz_25_the_first_commits_are_found_wherever_the_history_goes() {
    let place = Place::new();
    place.repository("a");
    let first = place.commit("a", "1");
    let tip = place.commit("a", "2");
    place.repository("b");
    let other = place.commit("b", "別の最初");

    let reading = place.reading("a");
    assert_eq!(
        reading.roots(from_ref(&tip)).unwrap(),
        roots(&[&first], false)
    );
    assert_eq!(reading.roots(&[]).unwrap(), Roots::default());
    place.git("a", &["worktree", "add", "-q", "../wt", "-b", "side"]);
    let worktree = place.reading("wt");
    let tips = worktree.local_tips().unwrap();
    assert_eq!(worktree.roots(&tips).unwrap(), roots(&[&first], false));

    // Aの履歴を、Bに混ぜる
    place.git("b", &["fetch", "-q", "../a", "main"]);
    let merge = [
        "merge",
        "-q",
        "--allow-unrelated-histories",
        "-m",
        "m",
        "FETCH_HEAD",
    ];
    place.git("b", &merge);
    let merged = place.oid("b", "HEAD");
    let both = roots(&[&first, &other], false);
    assert_eq!(place.reading("b").roots(&[merged]).unwrap(), both);

    // 根の違うブランチ。送るものだけを見ると、元のリポジトリが分からない
    place.git("a", &["checkout", "-q", "--orphan", "pages"]);
    let pages = place.commit("a", "3");
    let reading = place.reading("a");
    assert_eq!(
        reading.roots(from_ref(&pages)).unwrap(),
        roots(&[&pages], false)
    );
    let tips = reading.local_tips().unwrap();
    assert_eq!(
        reading.roots(&tips).unwrap(),
        roots(&[&first, &pages], false)
    );

    // コミットを指さないタグは飛ばし、二重のタグはたどる
    std::fs::write(place.at("a/blob"), "x").unwrap();
    let blob = place.git("a", &["hash-object", "-w", "blob"]);
    place.git("a", &["tag", "blob", &blob]);
    place.git("a", &["tag", "-a", "v1", "-m", "t", "main"]);
    place.git("a", &["tag", "-a", "v2", "-m", "t", "v1"]);
    let (tag, blob) = (place.oid("a", "v2"), Oid::new(&blob).unwrap());
    assert_eq!(
        reading.roots(&[tag, blob]).unwrap(),
        roots(&[&first], false)
    );
    assert_eq!(reading.local_tips().unwrap().len(), 2);
}

#[test]
fn the_end_of_a_shallow_history_is_not_a_first_commit() {
    let place = Place::new();
    place.repository("a");
    place.commit("a", "1");
    place.commit("a", "2");
    let from = format!("file://{}", slashes(&place.at("a")).trim_start_matches('/'));
    let from = from.replacen("file://", "file:///", 1);
    std::fs::create_dir(place.at("s")).unwrap();
    place.git("s", &["clone", "-q", "--depth", "1", &from, "."]);
    let reading = place.reading("s");
    let tips = reading.local_tips().unwrap();
    assert_eq!(reading.roots(&tips).unwrap(), roots(&[], true));
    // 切れ目に着かない履歴には、影響しない
    place.git("s", &["checkout", "-q", "--orphan", "own"]);
    let own = place.commit("s", "3");
    assert_eq!(
        reading.roots(from_ref(&own)).unwrap(),
        roots(&[&own], false)
    );
}

#[test]
fn a_name_becomes_one_number_that_is_here() {
    let place = Place::new();
    place.repository("a");
    assert_eq!(place.reading("a").local_tips().unwrap(), []);
    let one = place.commit("a", "1");
    place.git("a", &["tag", "-a", "v1", "-m", "t"]);
    let reading = place.reading("a");
    for name in ["HEAD", "main", "refs/heads/main", one.as_str()] {
        assert_eq!(reading.resolve(name).unwrap(), one, "{name}");
    }
    let tag = place.oid("a", "v1");
    assert_ne!(tag, one);
    assert_eq!(reading.resolve("refs/tags/v1").unwrap(), tag);
    let away = "ab".repeat(20);
    for name in [
        "none",
        "",
        "--all",
        "-q",
        "main main",
        "^main",
        "main..HEAD",
        &away,
    ] {
        assert_eq!(reading.resolve(name), Err(ReadError::Missing), "{name}");
    }
}

/// まとめて尋ねても、一つずつGitに尋ねたのと同じ番号になる。今いる所が、ブランチでも、切り離されていても
#[test]
fn many_names_become_the_same_numbers_as_one_by_one() {
    let place = Place::new();
    place.repository("a");
    let one = place.commit("a", "1");
    std::fs::write(place.at("a/架空 b.txt"), "x").unwrap();
    place.git("a", &["add", "."]);
    let two = place.commit("a", "2");
    place.git("a", &["tag", "-a", "v1", "-m", "t"]);
    place.git("a", &["branch", "架空"]);
    // 短い名前では、タグの方になる
    place.git("a", &["tag", "both", one.as_str()]);
    place.git("a", &["branch", "both"]);
    place.git(
        "a",
        &["worktree", "add", "-q", "--detach", "../wt", one.as_str()],
    );
    // どのブランチとタグからも見えない所
    place.commit("wt", "3");
    let away = "ab".repeat(20);
    let names = [
        "HEAD",
        "none",
        "@",
        "HEAD~1",
        "HEAD@{0}",
        "main",
        "refs/heads/main",
        "heads/main",
        "refs/heads/架空",
        "refs/tags/v1",
        "v1",
        "v1^{commit}",
        "main:架空 b.txt",
        "main:none",
        "both",
        "refs/heads/both",
        "refs/heads/both missing",
        &away[..8],
        &one.as_str()[..12],
        two.as_str(),
        &two.as_str()[..39],
        &format!("{two} commit"),
        "main main",
        "-q",
        "--batch-check",
        "refs/heads/none",
        "main~9",
    ];
    // 切り離した所では、今いる所によるものだけを見る
    for (at, names) in [("a", &names[..]), ("wt", &names[..5])] {
        let reading = place.reading(at);
        let found = reading.resolve_all(names).unwrap();
        for (name, found) in names.iter().zip(found) {
            let mut git = Command::new("git");
            git.current_dir(place.at(at));
            git.args(["rev-parse", "--verify", "--end-of-options", name]);
            let out = git.stderr(Stdio::null()).output().unwrap();
            let told = String::from_utf8(out.stdout).unwrap();
            assert_eq!(found, Oid::new(told.trim()), "{at} {name}");
        }
        assert_eq!(found_head(&reading), place.oid(at, "HEAD"));
    }
    // 行を分ける文字で、答えをずらせない
    let odd = ["main\ninfo main", "main\r", "main\0", "", "main"];
    let found = place.reading("a").resolve_all(&odd).unwrap();
    assert_eq!(found, [None, None, None, None, Some(two)]);
}

/// 今いる所。ブランチの一覧に入らない、切り離した所も含む。
fn found_head(reading: &Reading) -> Oid {
    let tips = reading.local_tips().unwrap();
    let head = reading.resolve("HEAD").unwrap();
    assert!(tips.contains(&head));
    head
}

/// 送るものと手元を一度に調べても、別々に調べたのと同じになる
#[test]
fn both_histories_are_told_apart() {
    let place = Place::new();
    place.repository("a");
    let first = place.commit("a", "1");
    let tip = place.commit("a", "2");
    place.git("a", &["checkout", "-q", "--orphan", "pages"]);
    let pages = place.commit("a", "3");
    place.git("a", &["checkout", "-q", "--orphan", "own"]);
    let own = place.commit("a", "4");
    let from = format!(
        "file:///{}",
        slashes(&place.at("a")).trim_start_matches('/')
    );
    std::fs::create_dir(place.at("s")).unwrap();
    let clone = [
        "clone",
        "-q",
        "--depth",
        "1",
        "--no-single-branch",
        &from,
        ".",
    ];
    place.git("s", &clone);
    for (at, sets) in [
        (
            "a",
            vec![
                vec![],
                vec![tip.clone()],
                vec![pages.clone(), first.clone()],
                vec![own.clone()],
            ],
        ),
        (
            "s",
            vec![vec![], vec![tip.clone()], vec![pages], vec![tip, own]],
        ),
    ] {
        let reading = place.reading(at);
        let alone = sets.iter().map(|tips| reading.roots(tips).unwrap());
        let alone: Vec<Roots> = alone.collect();
        for (at_one, sending) in sets.iter().enumerate() {
            let at_two = (at_one + 1) % sets.len();
            for at_two in [0, at_two] {
                let (one, all) = reading.roots_of_both(sending, &sets[at_two]).unwrap();
                assert_eq!(one, alone[at_one], "{at}");
                let found = alone[at_one].found.union(&alone[at_two].found);
                let cut = alone[at_one].cut || alone[at_two].cut;
                assert_eq!(all, roots(&found.collect::<Vec<_>>(), cut), "{at}");
            }
        }
    }
}

/// 近くで分かるものも、遠くてGitに任せるものも、統合の先も、同じに答える
#[test]
fn a_far_or_merged_history_is_followed_to_the_same_answer() {
    let place = Place::new();
    place.repository("a");
    let side = place.commit("a", "別の道");
    place.git("a", &["checkout", "-q", "--orphan", "long"]);
    let commits: String = (0..600)
        .map(|at| {
            let who = format!("Dev <dev@example.test> {} +0000", 1_700_000_000 + at);
            format!("commit refs/heads/line\ncommitter {who}\ndata 1\nx\n")
        })
        .collect();
    let mut import = Command::new("git")
        .current_dir(place.at("a"))
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = import.stdin.take().unwrap();
    std::io::Write::write_all(&mut input, commits.as_bytes()).unwrap();
    drop(input);
    assert!(import.wait().unwrap().success());
    let line = |back: usize| place.oid("a", &format!("line~{back}"));
    let tree = place.git("a", &["rev-parse", "line^{tree}"]);
    let parents = ["-p", side.as_str(), "-p", "line"];
    let merged = place.git(
        "a",
        &[&["commit-tree", &tree, "-m", "m"], &parents[..]].concat(),
    );
    let merged = Oid::new(&merged).unwrap();
    let reading = place.reading("a");
    for (from, to, wanted) in [
        (&line(0), &line(0), true),
        (&line(3), &line(0), true),
        (&line(0), &line(3), false),
        (&line(590), &line(0), true),
        (&line(0), &line(590), false),
        (&side, &line(0), false),
        (&side, &line(590), false),
        (&side, &merged, true),
        (&line(2), &merged, true),
        (&line(599), &merged, true),
        (&merged, &line(0), false),
    ] {
        assert_eq!(reading.is_forward(from, to), Ok(Some(wanted)));
    }
}

/// 親子の索引（`commit-graph`）が、コミットそのものと食い違っていても、送るコミットは抜けず、親も取り違えない
#[test]
fn a_wrong_index_of_parents_hides_nothing() {
    let place = Place::new();
    place.repository("a");
    let old = place.commit("a", "1");
    let hidden = place.commit("a", "2");
    let next = place.commit("a", "3");
    // 先端だけは、Gitも本体から読む
    let tip = place.commit("a", "4");
    place.git("a", &["commit-graph", "write", "--reachable"]);

    // `next` の親を、`old` に書き換える。索引の中では、コミットは番号の順に並ぶ
    let index = place.at("a/.git/objects/info/commit-graph");
    let mut raw = std::fs::read(&index).unwrap();
    let entry = raw.windows(4).position(|four| four == b"CDAT").unwrap() + 4;
    let start = u64::from_be_bytes(raw[entry..entry + 8].try_into().unwrap());
    let mut order = [&old, &hidden, &next, &tip];
    order.sort_by_key(|oid| oid.as_str());
    let at = |oid: &Oid| order.iter().position(|one| *one == oid).unwrap();
    // 一つ分は、木の番号、二つの親の位置、日時
    let parent = usize::try_from(start).unwrap() + at(&next) * (20 + 4 + 4 + 8) + 20;
    let known = |oid| u32::try_from(at(oid)).unwrap().to_be_bytes();
    assert_eq!(raw[parent..parent + 4], known(&hidden));
    raw[parent..parent + 4].copy_from_slice(&known(&old));
    std::fs::remove_file(&index).unwrap();
    std::fs::write(&index, raw).unwrap();
    let range = format!("{old}..{tip}");
    let told = place.git("a", &["-c", "core.commitGraph=true", "rev-list", &range]);
    assert_eq!(
        told,
        format!("{tip}\n{next}"),
        "索引を使うと、間のコミットが抜ける"
    );

    let reading = place.reading("a");
    let mut objects = reading.objects().unwrap();
    let found = reading.outgoing(&mut objects, from_ref(&tip), from_ref(&old));
    assert_eq!(found, Ok(vec![tip.clone(), next, hidden.clone()]));
    drop(objects);
    assert_eq!(reading.is_forward(&hidden, &tip), Ok(Some(true)));
}

#[test]
fn a_forward_push_is_told_from_the_others() {
    let place = Place::new();
    place.repository("a");
    let one = place.commit("a", "1");
    let two = place.commit("a", "2");
    place.git("a", &["reset", "-q", "--hard", one.as_str()]);
    let side = place.commit("a", "3");
    place.git("a", &["tag", "-a", "v2", "-m", "t", two.as_str()]);
    let reading = place.reading("a");
    let forward = |from: &Oid, to: &Oid| reading.is_forward(from, to).unwrap();
    assert_eq!(forward(&one, &two), Some(true));
    assert_eq!(forward(&two, &two), Some(true));
    assert_eq!(forward(&one, &place.oid("a", "v2")), Some(true));
    assert_eq!(forward(&two, &one), Some(false));
    assert_eq!(forward(&two, &side), Some(false));
    // 送り先の番号が、手元にない
    let away = Oid::new(&"ab".repeat(20)).unwrap();
    assert_eq!(forward(&away, &two), None);
}

#[test]
fn a_destination_is_read_into_its_host() {
    let base = Path::new("base");
    let read = |url: &str| Destination::read(url, base);
    for (url, host, sent) in [
        (
            "https://Example.TEST/a/b.git",
            "example.test",
            "https://example.test/a/b.git",
        ),
        (
            "HTTPS://example.test:443/a",
            "example.test",
            "https://example.test/a",
        ),
        (
            "https://org@example.test:8443/a",
            "example.test:8443",
            "https://org@example.test:8443/a",
        ),
        (
            "ssh://git@example.test:22/a",
            "example.test",
            "ssh://git@example.test/a",
        ),
        (
            "ssh://example.test:443/a",
            "example.test:443",
            "ssh://example.test:443/a",
        ),
        ("ssh://[::1]:2222/a", "[::1]:2222", "ssh://[::1]:2222/a"),
        (
            "git@example.test:a/b.git",
            "example.test",
            "git@example.test:a/b.git",
        ),
        // `~/.ssh/config` の別名は、別名のまま
        ("Work:a/b.git", "Work", "Work:a/b.git"),
    ] {
        let found = read(url).unwrap();
        assert_eq!((found.host(), found.url()), (Some(host), sent), "{url}");
        assert!(!format!("{found:?}").contains("example"), "{found:?}");
    }
    let user = |url: &str| read(url).unwrap().user().map(str::to_string);
    assert_eq!(
        user("https://a%40b@example.test/x@y").as_deref(),
        Some("a%40b")
    );
    assert_eq!(user("https://example.test/x@y"), None);
    for url in [
        "https://dev:secret@example.test/a",
        "https://dev%3Asecret@example.test/a",
        "ssh://dev:secret@example.test/a",
    ] {
        assert_eq!(read(url), Err(BadDestination::HasCredential), "{url}");
    }
    for url in [
        "",
        "http://example.test/a",
        "git://example.test/a",
        "ftp://example.test/a",
        "ext::sh -c true",
        "acz::https://example.test/a",
        "https://example.test/a?token=x",
        "https:///a",
        "https://-x/a",
        "https://example.test:x/a",
        "ssh://-oProxyCommand=x/a",
        "-oProxyCommand=x:a",
        "a b:c",
        "host:",
        "c:a",
        "--upload-pack=x",
        "//server/share/a.git",
        r"\\server\share\a.git",
        "file://server/share/a.git",
        "file:///a%20b",
        "https://example.test/a\nb",
    ] {
        assert_eq!(read(url), Err(BadDestination::Unsupported), "{url}");
    }
    assert_eq!(read("none"), Err(BadDestination::NotThere));
}

/// 相対の場所、`.`、`.git` を省いた書き方、`file://` は、どれも同じ絶対の場所になる
#[test]
fn a_place_on_this_pc_has_one_spelling() {
    let place = Place::new();
    std::fs::create_dir_all(place.at("work/deep")).unwrap();
    std::fs::create_dir(place.at("架空 dst.git")).unwrap();
    let real = slashes(&place.at("架空 dst.git"));
    let whole = format!("file:///{}", real.trim_start_matches('/'));
    let base = place.at("work");
    for url in [
        "../架空 dst.git",
        "../架空 dst",
        "deep/../../架空 dst.git",
        &real,
        &whole,
    ] {
        let found = Destination::read(url, &base).unwrap();
        assert_eq!((found.url(), found.host()), (real.as_str(), None), "{url}");
    }
    let here = Destination::read(".", &base).unwrap();
    assert_eq!(here.url(), slashes(&base));
}

/// 利用者と元のリポジトリの短縮を広げる。広げた後のものは、もう読み替えない
#[test]
fn a_destination_is_widened_once_and_then_pinned() {
    let place = Place::new();
    for name in ["src", "real", "other"] {
        place.repository(name);
        place.commit(name, name);
    }
    let [real, other] = ["real", "other"].map(|name| slashes(&place.at(name)));
    let rule = |to: &str, from: &str| {
        format!("[url \"{to}\"]\n\tinsteadOf = \"{from}\"\n\tpushInsteadOf = \"{from}\"\n")
    };
    // 短縮の行き先の途中までを、さらに別の所へ読み替える設定。Gitに任せると `other` に届く
    let start = &real[..real.len() - 1];
    let crossed = rule(&other[..other.len() - 1], start);
    place.user_config(&(rule(&real, "short:it") + &crossed));
    let outside = place.outside("src");
    let to = outside.expand("short:it", &place.at("src")).unwrap();
    assert_eq!(to.url(), real);
    let refs = outside.refs(&to, LIMIT).unwrap();
    assert_eq!(
        refs,
        [("refs/heads/main".into(), place.oid("real", "main"))]
    );

    // 同じ長さの読み替えには、固定が負ける。別の所に尋ねずに断る
    place.user_config(&rule(&other, &real));
    assert_eq!(outside.refs(&to, LIMIT), Err(RemoteError::Rewritten));

    // 元のリポジトリの短縮も、Gitと同じに広げる
    place.user_config("");
    let name = format!("url.{real}.insteadOf");
    place.git("src", &["config", &name, "own:it"]);
    let to = outside.expand("own:it", &place.at("src")).unwrap();
    assert_eq!(to.url(), real);
    let bad = outside.expand("ext::sh -c true", &place.at("src"));
    assert_eq!(bad, Err(BadDestination::Unsupported));
}

/// 本当に書き込む場所は、`.git` がファイルでも、リンクでも、別のworktreeでも分かる
#[test]
fn where_a_push_would_write_is_seen_through_pointers() {
    let place = Place::new();
    place.repository("src");
    std::fs::create_dir(place.at("hidden")).unwrap();
    place.git("hidden", &["init", "-q", "--bare", "in.git"]);
    let hidden = std::fs::canonicalize(place.at("hidden/in.git")).unwrap();
    std::fs::create_dir(place.at("shown")).unwrap();
    let point = format!("gitdir: {}\n", slashes(&place.at("hidden/in.git")));
    std::fs::write(place.at("shown/.git"), point).unwrap();
    let outside = place.outside("src");
    let places = |url: &str| {
        let to = outside.expand(url, &place.at("src")).unwrap();
        outside.places(&to)
    };
    assert!(places("../shown").unwrap().contains(&hidden));
    assert!(
        places("../hidden/in.git")
            .unwrap()
            .contains(&hidden.join("objects"))
    );
    let own = std::fs::canonicalize(place.0.path()).unwrap();
    let far = |all: Vec<PathBuf>| all.iter().any(|p| !p.starts_with(own.join("src")));
    assert!(!far(places(".").unwrap()));
    place.commit("src", "1");
    place.git("src", &["worktree", "add", "-q", "../wt", "-b", "w"]);
    assert!(
        places("../wt")
            .unwrap()
            .contains(&own.join("src").join(".git"))
    );
    assert_eq!(place.reading("wt").homes().unwrap().len(), 2);
    std::fs::create_dir(place.at("empty")).unwrap();
    let deep = Err(RemoteError::NotRepository);
    // 上のフォルダに別のリポジトリがなければ
    assert_eq!(places("../empty"), deep);
}

#[test]
fn names_on_the_other_side_follow_gits_rules() {
    for name in [
        "refs/heads/main",
        "refs/tags/v1.0",
        "refs/for/a/b",
        "refs/heads/架空",
    ] {
        assert!(acz_workspace_git::is_ref_name(name), "{name}");
    }
    for name in [
        "main",
        "refs/main",
        "HEAD",
        "refs/heads/",
        "refs/heads//a",
        "refs/heads/.a",
        "refs/heads/a.lock",
        "refs/heads/a b",
        "refs/heads/a:b",
        "refs/heads/a..b",
        "refs/heads/a@{1}",
        "refs/heads/a\nb",
        "",
    ] {
        assert!(!acz_workspace_git::is_ref_name(name), "{name}");
    }
}

#[test]
fn the_other_side_tells_its_branches_and_tags() {
    let place = Place::new();
    place.repository("src");
    place.repository("dst");
    let outside = place.outside("src");
    let to = outside.expand("../dst", &place.at("src")).unwrap();
    assert_eq!(outside.refs(&to, LIMIT).unwrap(), []);
    let one = place.commit("dst", "1");
    place.git("dst", &["tag", "-a", "v1", "-m", "t"]);
    // 指す先の番号と、`HEAD` は入らない
    let tag = place.oid("dst", "v1");
    let want = [
        ("refs/heads/main".to_string(), one),
        ("refs/tags/v1".into(), tag),
    ];
    assert_eq!(outside.refs(&to, LIMIT).unwrap(), want);

    std::fs::remove_dir_all(place.at("dst/.git")).unwrap();
    assert_eq!(outside.refs(&to, LIMIT), Err(RemoteError::Unreachable));
    let begun = Instant::now();
    assert_eq!(outside.refs(&to, Duration::ZERO), Err(RemoteError::TooLong));
    assert!(begun.elapsed() < LIMIT);
}
