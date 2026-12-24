//! 実行係を子プロセスで動かし、決めた所で待たせ、親が強制終了する。
//!
//! 製品には、試験のための入口を置かない。待たせるのは、外から渡す口（接続、準備、知らせ、時計）と、場面の
//! 切れ目だけ。時計は保存のたびに読まれるので、`save:<スレッド>#<何回目>` で、保存と保存の間をもれなく試せる。

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::Place;

const DIR: &str = "ACZ_TEST_CRASH_DIR";
const ACT: &str = "ACZ_TEST_CRASH_ACT";
const POINT: &str = "ACZ_TEST_CRASH_POINT";
pub const BODY: &str = "ACZ_TEST_CRASH_BODY";
/// 子プロセスの中の上限より長くし、先に、子プロセスのわけが出るようにする。
const LIMIT: Duration = Duration::from_secs(240);

/// プロセスが落ちても残る記録。1行に1つのJSON。
#[derive(Clone)]
pub struct Log(PathBuf);

impl Log {
    pub fn of(place: &Place) -> Self {
        Self(place.dir.path().join("crash.log"))
    }

    /// データのフォルダ。
    pub fn dir(&self) -> &Path {
        self.0.parent().unwrap()
    }

    pub fn add(&self, one: &Value) {
        let mut options = std::fs::OpenOptions::new();
        let mut file = options.create(true).append(true).open(&self.0).unwrap();
        file.write_all(format!("{one}\n").as_bytes()).unwrap();
    }

    pub fn read(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(&self.0).unwrap_or_default();
        let whole = text.split_inclusive('\n').filter(|l| l.ends_with('\n'));
        whole.map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// `kind` の欄のある記録。
    pub fn all(&self, kind: &str) -> Vec<Value> {
        let mut all = self.read();
        all.retain(|one| one.get(kind).is_some());
        all
    }
}

/// 待たせる所。
#[derive(Clone)]
pub struct Halt(Arc<Inner>);

struct Inner {
    wanted: Option<String>,
    seen: Mutex<HashMap<String, u32>>,
    log: Log,
}

impl Halt {
    /// どこでも待たせない。
    pub fn never(place: &Place) -> Self {
        Self::on(place, None)
    }

    fn on(place: &Place, wanted: Option<String>) -> Self {
        Self(Arc::new(Inner {
            wanted,
            seen: Mutex::default(),
            log: Log::of(place),
        }))
    }

    pub fn log(&self) -> &Log {
        &self.0.log
    }

    /// ここで落とすよう頼まれていれば、親に知らせ、強制終了されるまで待つ。二度目からは `#2` を付けて呼ぶ。
    pub fn at(&self, point: &str) {
        let Some(wanted) = &self.0.wanted else { return };
        let count = {
            let mut seen = self.0.seen.lock().unwrap();
            let count = seen.entry(point.into()).or_default();
            *count += 1;
            *count
        };
        if *wanted == format!("{point}#{count}") || (count == 1 && wanted == point) {
            self.0.log.add(&json!({ "halted": wanted }));
            loop {
                std::thread::park();
            }
        }
    }

    pub fn at_save(&self) {
        let thread = std::thread::current();
        let name = thread.name().and_then(|name| name.strip_prefix("acz-"));
        self.at(&format!("save:{}", name.unwrap_or("main")));
    }
}

/// 子プロセスの側。`#[test] fn child()` から呼ぶ。頼まれていなければ、何もしない。
pub fn child(act: impl FnOnce(&str, Place, Halt)) {
    let Some(dir) = std::env::var_os(DIR) else {
        return;
    };
    let place = Place::at(Path::new(&dir));
    let halt = Halt::on(&place, std::env::var(POINT).ok());
    let log = Log::of(&place);
    act(&std::env::var(ACT).unwrap(), place, halt);
    log.add(&json!({ "finished": true }));
}

/// `act` を子プロセスで動かし、`point` に着いたら強制終了する。着かないまま終われば偽。
#[track_caller]
pub fn crash_at(place: &Place, act: &str, point: &str) -> bool {
    let log = Log::of(place);
    let before = log.read().len();
    let out = place.dir.path().join(format!("child-{before}.txt"));
    let file = std::fs::File::create(&out).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child", "--nocapture"])
        .env(DIR, place.dir.path())
        .env(ACT, act)
        .env(POINT, point)
        .stdin(Stdio::null())
        .stdout(file.try_clone().unwrap())
        .stderr(file)
        .spawn()
        .unwrap();
    let end = Instant::now() + LIMIT;
    let has = |kind: &str| log.read()[before..].iter().any(|o| o.get(kind).is_some());
    let reached = loop {
        if has("halted") {
            break true;
        }
        let ended = child.try_wait().unwrap();
        if ended.is_some() && has("finished") {
            break false;
        }
        if ended.is_some() || Instant::now() > end {
            let _ = child.kill();
            let said = std::fs::read_to_string(&out).unwrap();
            let log = log.read();
            panic!(
                "{act} {point}: {ended:?}\n{said}\n{log:#?}\n{}",
                place.picture()
            );
        }
        std::thread::sleep(Duration::from_millis(3));
    };
    let _ = child.kill();
    child.wait().unwrap();
    reached
}

/// 強制終了しても残る、CLIの代わりのプロセス。`#[test] fn body()` から呼ぶ。フォルダが消えれば終わる。
pub fn body() {
    let Some(dir) = std::env::var_os(BODY) else {
        return;
    };
    let pid = std::process::id();
    let started = acz_os_platform::process_started_at(pid);
    let ran = json!({ "ran": pid, "started": started });
    Log(Path::new(&dir).join("crash.log")).add(&ran);
    let end = Instant::now() + Duration::from_secs(120);
    while Path::new(&dir).exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn body_command(place: &Path) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "body"])
        .env_remove(DIR)
        .env(BODY, place)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}
