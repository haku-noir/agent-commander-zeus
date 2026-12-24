//! 使い捨ての一時フォルダの中だけで、本当に付けて確かめる。残ったときの外し方は、このクレートの `README.md`。

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Instant;

use super::*;

/// 一時フォルダ。どう終わっても、中の全部から外してから消す。
struct Cage(
    PathBuf,
    #[expect(dead_code, reason = "持っている間だけある")] Option<tempfile::TempDir>,
);

impl Cage {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self::of(dir.path().into(), Some(dir))
    }

    /// 一時フォルダの中でなければ、使わせない。
    fn of(path: PathBuf, dir: Option<tempfile::TempDir>) -> Self {
        let real = |path: &Path| fs::canonicalize(path).unwrap();
        let (inside, temp) = (real(&path), real(&std::env::temp_dir()));
        assert!(
            inside.starts_with(&temp) && inside != temp,
            "一時フォルダの外"
        );
        Self(path, dir)
    }

    fn at(&self, name: &str) -> PathBuf {
        assert!(!name.contains("..") && !Path::new(name).is_absolute());
        self.0.join(name)
    }

    fn git(&self, at: &str, args: &[&str]) -> bool {
        let out = Command::new("git")
            .current_dir(self.at(at))
            .args(["-c", "user.name=Dev", "-c", "user.email=dev@example.test"])
            .args(["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.at("none"))
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        out.status.success()
    }

    /// コミットが一つと、中のフォルダのあるリポジトリ。
    fn repository(&self) {
        fs::create_dir_all(self.at("repo/d/e")).unwrap();
        for name in ["a.txt", "d/b.txt", "d/e/長い名前.txt"] {
            fs::write(self.at("repo").join(name), "x").unwrap();
        }
        assert!(self.git("repo", &["init", "-q", "-b", "main"]));
        assert!(self.git("repo", &["add", "-A"]));
        assert!(self.git("repo", &["commit", "-q", "-m", "x"]));
    }

    fn ban(&self, name: &str) -> BanReport {
        ban_writes(&self.at(name), &[]).unwrap()
    }

    /// 中の全部の、アクセス権の全文。
    fn rights(&self, name: &str) -> Vec<String> {
        let script = "$ErrorActionPreference = 'Stop'; [Console]::OutputEncoding = [Text.Encoding]::UTF8;
            @(Get-Item -Force -LiteralPath $env:ACZ_TEST_AT) + @(Get-ChildItem -Force -Recurse -LiteralPath $env:ACZ_TEST_AT) |
            Sort-Object FullName | ForEach-Object { $_.FullName + ' ' + (Get-Acl -LiteralPath $_.FullName).Sddl }";
        self.powershell(name, script)
    }

    fn powershell(&self, name: &str, script: &str) -> Vec<String> {
        let out = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("ACZ_TEST_AT", self.at(name))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{said}");
        let told = String::from_utf8_lossy(&out.stdout).into_owned();
        told.lines().map(str::to_string).collect()
    }

    fn link(&self, from: &str, to: &str) {
        let status = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([from, to].map(|name| self.at(&name.replace('/', "\\"))))
            .stdout(Stdio::null())
            .status();
        assert!(status.unwrap().success());
    }
}

impl Drop for Cage {
    fn drop(&mut self) {
        // 途中で落ちた試験でも、消せるようにする。
        let _ = lift_write_ban(&self.0);
    }
}

/// 書く、足す、名前を変える、動かす、消すのどれもできない。読むことはできる。
#[track_caller]
fn nothing_can_be_written(cage: &Cage) {
    let at = |name: &str| cage.at("repo").join(name);
    let denied = |what: &str, done: std::io::Result<()>| {
        let error = done.expect_err(what);
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied, "{what}");
    };
    denied("書く", fs::write(at("a.txt"), "y"));
    denied(
        "続きに書く",
        fs::OpenOptions::new()
            .append(true)
            .open(at("d/b.txt"))
            .map(drop),
    );
    denied("ファイルを足す", fs::write(at("new.txt"), "y"));
    denied("深い所に足す", fs::write(at("d/e/new.txt"), "y"));
    denied("フォルダを足す", fs::create_dir(at("d/new")));
    denied("名前を変える", fs::rename(at("a.txt"), at("c.txt")));
    denied("外へ動かす", fs::rename(at("d/b.txt"), cage.at("b.txt")));
    denied("フォルダを外へ動かす", fs::rename(at("d"), cage.at("d")));
    fs::write(cage.at("in.txt"), "y").unwrap();
    denied("中へ動かす", fs::rename(cage.at("in.txt"), at("in.txt")));
    denied("上書きで動かす", fs::rename(cage.at("in.txt"), at("a.txt")));
    denied("消す", fs::remove_file(at("a.txt")));
    denied("中のフォルダを消す", fs::remove_dir_all(at("d/e")));
    denied(
        "別の名前を作る",
        fs::hard_link(at("a.txt"), cage.at("hard.txt")),
    );
    let read_only = fs::metadata(at("a.txt")).map(|data| {
        let mut set = data.permissions();
        set.set_readonly(true);
        set
    });
    denied(
        "属性を変える",
        fs::set_permissions(at("a.txt"), read_only.unwrap()),
    );
    assert!(fs::remove_dir_all(at("")).is_err(), "全部を消した");
    assert_eq!(fs::read_to_string(at("a.txt")).unwrap(), "x");
    assert_eq!(fs::read_to_string(at("d/e/長い名前.txt")).unwrap(), "x");
}

/// ACZ-35：付けた後は、中身、Git、worktreeのどれも変えられない。読むことと複製はでき、外すと元へ戻る
#[test]
fn acz_35_a_banned_repository_can_only_be_read_and_copied() {
    let cage = Cage::new();
    cage.repository();
    let before = cage.rights("repo");
    assert_eq!(write_ban(&cage.at("repo")).unwrap(), WriteBan::None);
    let report = cage.ban("repo");
    assert_eq!(
        (report.unreached, report.seen),
        (vec![], before.len() as u64)
    );
    assert_eq!(write_ban(&cage.at("repo")).unwrap(), WriteBan::Whole);
    assert_eq!(check_write_ban(&cage.at("repo")).unwrap().unreached, []);
    nothing_can_be_written(&cage);
    for args in [
        &["commit", "--allow-empty", "-m", "y"][..],
        &["tag", "t"],
        &["branch", "b"],
        &["worktree", "add", "-q", "../wt"],
        &["config", "a.b", "c"],
        &["gc", "-q"],
    ] {
        assert!(!cage.git("repo", args), "{args:?}");
    }
    for args in [
        &["status"][..],
        &["log", "-1"],
        &["fsck"],
        &["show", "HEAD:a.txt"],
    ] {
        assert!(cage.git("repo", args), "{args:?}");
    }
    // 複製した先には、拒否が付いていかない
    assert!(cage.git("", &["clone", "-q", "repo", "copy"]));
    assert_eq!(
        check_write_ban(&cage.at("copy")).unwrap().unreached.len(),
        BanReport::MOST.min(check_write_ban(&cage.at("copy")).unwrap().seen as usize)
    );
    fs::write(cage.at("copy/a.txt"), "y").unwrap();
    assert!(cage.git("copy", &["commit", "-q", "-a", "-m", "y"]));
    assert!(cage.git("copy", &["gc", "-q"]));

    // もう一度付けても、二重にはならない
    cage.ban("repo");
    assert_eq!(lift_write_ban(&cage.at("repo")).unwrap().unreached, []);
    assert_eq!(write_ban(&cage.at("repo")).unwrap(), WriteBan::None);
    assert_eq!(cage.rights("repo"), before);
    fs::write(cage.at("repo/a.txt"), "y").unwrap();
    assert!(cage.git("repo", &["commit", "-q", "-a", "-m", "y"]));
}

/// 利用者の決めたアクセス権は、外すと、順番も、引き継ぎの設定も、同じ拒否も、元のまま
#[test]
fn the_rights_a_person_set_come_back_as_they_were() {
    let cage = Cage::new();
    cage.repository();
    // 引き継がないフォルダ、同じ中身の拒否、読むことの拒否、前に別の所で受け継いだもの
    fs::create_dir_all(cage.at("elsewhere/moved")).unwrap();
    fs::write(cage.at("elsewhere/moved/m.txt"), "x").unwrap();
    cage.powershell(
        "",
        "$ErrorActionPreference = 'Stop'; $r = $env:ACZ_TEST_AT
         icacls \"$r\\elsewhere\" /grant '*S-1-5-19:(OI)(CI)(RX)' | Out-Null
         icacls \"$r\\repo\\d\" /inheritance:d | Out-Null
         icacls \"$r\\repo\\a.txt\" /deny '*S-1-1-0:(WD,AD,WEA,DC,WA,DE)' | Out-Null
         icacls \"$r\\repo\\d\\b.txt\" /deny '*S-1-5-19:(R)' | Out-Null
         if ($LASTEXITCODE -ne 0) { exit 1 }",
    );
    fs::rename(cage.at("elsewhere/moved"), cage.at("repo/moved")).unwrap();
    let before = cage.rights("repo");
    assert!(
        before.iter().any(|line| line.contains("D:PAI")),
        "{before:?}"
    );
    assert!(
        before
            .iter()
            .any(|line| line.contains("m.txt") && line.contains(";LS)"))
    );
    assert_eq!(cage.ban("repo").unreached, []);
    assert_ne!(cage.rights("repo"), before);
    // 引き継がないフォルダの中も止まる
    assert!(fs::write(cage.at("repo/d/e/new.txt"), "y").is_err());
    assert!(fs::write(cage.at("repo/moved/m.txt"), "y").is_err());
    lift_write_ban(&cage.at("repo")).unwrap();
    assert_eq!(cage.rights("repo"), before);
}

/// リンクの先には、付けない。リンクそのものは消せない
#[test]
fn nothing_beyond_a_link_is_touched() {
    let cage = Cage::new();
    cage.repository();
    fs::create_dir(cage.at("outside")).unwrap();
    fs::write(cage.at("outside/o.txt"), "x").unwrap();
    cage.link("repo/linked", "outside");
    let before = cage.rights("outside");
    assert_eq!(cage.ban("repo").unreached, []);
    assert_eq!(cage.rights("outside"), before);
    fs::write(cage.at("repo/linked/o.txt"), "y").unwrap();
    assert!(fs::remove_dir(cage.at("repo/linked")).is_err());
    lift_write_ban(&cage.at("repo")).unwrap();
    assert_eq!(cage.rights("outside"), before);
    // 実体を共有しているファイルは、別の場所からも書けなくなる。消すことはできる
    fs::hard_link(cage.at("repo/a.txt"), cage.at("shared.txt")).unwrap();
    cage.ban("repo");
    assert!(fs::write(cage.at("shared.txt"), "y").is_err());
    fs::remove_file(cage.at("shared.txt")).unwrap();
    // 根の名前は変えられるが、動かした先でも書けない
    fs::rename(cage.at("repo"), cage.at("moved")).unwrap();
    assert!(fs::write(cage.at("moved/a.txt"), "y").is_err());
    lift_write_ban(&cage.at("moved")).unwrap();
    fs::rename(cage.at("moved"), cage.at("repo")).unwrap();
    // リンクを渡されたら、指す先に付ける
    ban_writes(&cage.at("repo/linked"), &[]).unwrap();
    assert_eq!(write_ban(&cage.at("outside")).unwrap(), WriteBan::Whole);
}

/// 付けている間に、まだ付いていないフォルダに作られたものも、見落とさない
#[test]
fn what_is_made_while_banning_is_not_missed() {
    let cage = Cage::new();
    cage.repository();
    let made = std::cell::Cell::new(false);
    let mut at = |path: &Path| {
        if path.ends_with("d") && !made.replace(true) {
            fs::write(path.join("late.txt"), "x").unwrap();
        }
    };
    ban(&cage.at("repo"), &[], &mut at).unwrap();
    assert!(made.get() && cage.at("repo/d/late.txt").exists());
    assert_eq!(check_write_ban(&cage.at("repo")).unwrap().unreached, []);
}

/// 付けられなかった場所と、後から外された場所を返す。付け直せば、そろう
#[test]
fn places_without_the_ban_are_told() {
    let cage = Cage::new();
    cage.repository();
    fs::write(cage.at("repo/z.txt"), "x").unwrap();
    // 権限を変えられないファイルと、権限を読むこともできないファイル。持ち主の権限も同じにする
    for (name, rights) in [("a.txt", "RX"), ("z.txt", "RD")] {
        let script = format!(
            "icacls (Join-Path $env:ACZ_TEST_AT '{name}') /inheritance:r /grant:r '*S-1-1-0:({rights})' \
             /grant:r '*S-1-3-4:({rights})' | Out-Null; exit $LASTEXITCODE"
        );
        cage.powershell("repo", &script);
    }
    let check = || check_write_ban(&cage.at("repo")).unwrap().unreached.len();
    let report = cage.ban("repo");
    let mut told: Vec<_> = report.unreached.iter().map(|one| &one.path).collect();
    told.sort();
    let root = shown(&fs::canonicalize(cage.at("repo")).unwrap());
    assert_eq!(told, [&root.join("a.txt"), &root.join("z.txt")]);
    assert_eq!(check(), 2);
    // もともと付けていないので、外し終えられる
    assert_eq!(lift_write_ban(&cage.at("repo")).unwrap().unreached, []);
    assert_eq!(write_ban(&cage.at("repo")).unwrap(), WriteBan::None);

    cage.ban("repo");
    imp::set_ban_mark(&cage.at("repo/d/b.txt"), Mark::None).unwrap();
    let state = write_ban(&cage.at("repo")).unwrap();
    assert_eq!(state, WriteBan::Whole, "根だけでは分からない");
    assert_eq!(check(), 3);
    cage.ban("repo");
    assert_eq!(check(), 2);
}

/// 広すぎる場所と、守る場所を含むか中にある場所には、付けない。何も変えない
#[test]
fn a_place_too_wide_is_never_banned() {
    let cage = Cage::new();
    cage.repository();
    let keep = |name: &str| {
        ban(&cage.at("repo"), &[cage.at(name)], &mut |_| {
            panic!("付けた")
        })
    };
    for name in ["repo", "repo/d/e", ""] {
        assert!(matches!(keep(name), Err(BanError::TooWide)), "{name}");
    }
    assert_eq!(write_ban(&cage.at("repo")).unwrap(), WriteBan::None);
    // 本当に広い所は、判断だけを確かめる
    let real = |path: &Path| fs::canonicalize(path).unwrap();
    let home = real(&home_root().unwrap());
    for place in [
        &home,
        home.ancestors().last().unwrap(),
        &real(&std::env::temp_dir()),
    ] {
        assert!(too_wide(place, &[]));
    }
    assert!(!too_wide(&real(&cage.at("repo")), &[cage.at("other")]));
    for name in ["none", "repo/a.txt"] {
        assert!(matches!(
            ban_writes(&cage.at(name), &[]),
            Err(BanError::NotThere)
        ));
    }
}

/// `README.md` に書いた外し方で、外れる
#[test]
fn the_written_way_to_lift_by_hand_works() {
    let cage = Cage::new();
    cage.repository();
    let before = cage.rights("repo");
    cage.ban("repo");
    let written = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md")).unwrap();
    let line = written
        .lines()
        .find(|line| line.starts_with("icacls "))
        .unwrap();
    let line = line.replace("<場所>", &cage.at("repo").to_string_lossy());
    cage.powershell("repo", &format!("{line} | Out-Null; exit $LASTEXITCODE"));
    assert_eq!(
        check_write_ban(&cage.at("repo")).unwrap().unreached.len(),
        before.len()
    );
    assert_eq!(write_ban(&cage.at("repo")).unwrap(), WriteBan::None);
    fs::write(cage.at("repo/a.txt"), "x").unwrap();
    // 働かない印が残っていても、外せば元へ戻り、付け直しもできる
    assert_ne!(cage.rights("repo"), before);
    cage.ban("repo");
    nothing_can_be_written(&cage);
    lift_write_ban(&cage.at("repo")).unwrap();
    assert_eq!(cage.rights("repo"), before);
}

// ── 落ちる ──

const AT: &str = "ACZ_BAN_TEST_PLACE";
const DO: &str = "ACZ_BAN_TEST_DO";
const STOP: &str = "ACZ_BAN_TEST_STOP";
const REACHED: &str = "<<reached>>";

/// 別のプロセスとして動き、決めた数だけ進んだ所で合図を出して、止められるまで待つ
#[test]
#[ignore = "ほかの試験が、子プロセスとして動かす"]
fn child() {
    let Some(place) = std::env::var_os(AT) else {
        return;
    };
    // 片付けは、親が行う
    let cage = std::mem::ManuallyDrop::new(Cage::of(place.into(), None));
    let mut left: u32 = std::env::var(STOP).unwrap().parse().unwrap();
    let mut at = |_: &Path| {
        if left == 0 {
            println!("\n{REACHED}");
            std::io::stdout().flush().unwrap();
            loop {
                std::thread::park();
            }
        }
        left -= 1;
    };
    match std::env::var(DO).unwrap().as_str() {
        "ban" => ban(&cage.at("repo"), &[], &mut at).map(drop),
        _ => lift(&cage.at("repo"), &mut at).map(drop),
    }
    .unwrap();
}

/// `act` の途中で強制終了する。最後まで進んだら偽。
fn killed(cage: &Cage, act: &str, stop: u64) -> bool {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "freeze::tests::child",
            "--nocapture",
            "--include-ignored",
        ])
        .env(AT, &cage.0)
        .env(DO, act)
        .env(STOP, stop.to_string())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out = BufReader::new(child.stdout.take().unwrap());
    let reached = out.lines().any(|line| line.unwrap() == REACHED);
    let _ = child.kill();
    child.wait().unwrap();
    reached
}

/// 付ける途中と、外す途中のどこで落ちても、「途中」と分かり、もう一度行えば終わる
#[test]
fn a_kill_in_the_middle_is_seen_and_finished_later() {
    let cage = Cage::new();
    cage.repository();
    let before = cage.rights("repo");
    let all = before.len() as u64;
    let state = || write_ban(&cage.at("repo")).unwrap();
    for stop in [0, 1, all / 2, all] {
        assert!(killed(&cage, "ban", stop), "{stop}");
        assert_eq!(state(), WriteBan::Partly, "{stop}");
        cage.ban("repo");
        assert_eq!(
            (
                state(),
                check_write_ban(&cage.at("repo")).unwrap().unreached
            ),
            (WriteBan::Whole, vec![])
        );

        assert!(killed(&cage, "lift", stop), "{stop}");
        assert_eq!(state(), WriteBan::Partly, "{stop}");
        // 外す途中で落ちた後は、付け直すことも、外し終えることもできる
        if stop == 1 {
            cage.ban("repo");
            assert_eq!(check_write_ban(&cage.at("repo")).unwrap().unreached, []);
        }
        lift_write_ban(&cage.at("repo")).unwrap();
        assert_eq!(state(), WriteBan::None);
        assert_eq!(cage.rights("repo"), before, "{stop}");
    }
    assert!(!killed(&cage, "ban", all + 1), "数え方が違う");
}

/// 大きなリポジトリで、付ける、確かめる、外す時間（P10）
#[test]
#[ignore = "時間を測るときだけ動かす"]
fn how_long_a_large_folder_takes() {
    let cage = Cage::new();
    let begun = Instant::now();
    for folder in 0..500 {
        let folder = cage.at(&format!("repo/{}/{folder}", folder % 20));
        fs::create_dir_all(&folder).unwrap();
        for file in 0..100 {
            fs::write(folder.join(format!("{file}.txt")), "x").unwrap();
        }
    }
    println!("作る {:?}", begun.elapsed());
    let time = |name: &str, act: &dyn Fn() -> BanReport| {
        let begun = Instant::now();
        let report = act();
        println!("{name} {:?}（{}個）", begun.elapsed(), report.seen);
        assert_eq!(report.unreached, []);
    };
    let root = cage.at("repo");
    time("付ける", &|| cage.ban("repo"));
    time("もう一度付ける", &|| cage.ban("repo"));
    time("確かめる", &|| check_write_ban(&root).unwrap());
    time("外す", &|| lift_write_ban(&root).unwrap());
}
