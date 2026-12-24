//! 送り先を見分け、今の番号を尋ねる（docs/DETAIL.md 10章）。
//!
//! 送り先は、短縮（利用者の `insteadOf`）を広げた後のURLで決める。確認、許し、送信のどれも、広げた後の
//! ものを使う。Gitは、渡したURLをもう一度読み替えるので、別の所へ届かないように固定する。
//!
//! 認証のために、利用者とPC全体のGitの設定を読む。書き換えない。元のリポジトリの設定は、短縮を広げる
//! ときにだけ読む。広げた先は利用者に見せて決めるので、書き換えられていても、黙って別の所へは送らない。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use acz_os_platform::{AgentProcess, spawn_agent};

use crate::outgoing::{Oid, Reading, plain_git};

/// 読む設定の場所。`None` なら、Gitの決まった場所。
#[derive(Debug, Clone, Default)]
pub struct UserConfig {
    pub global: Option<PathBuf>,
    pub system: Option<PathBuf>,
}

/// 使えない送り先。誤りの文に、送り先は入れない。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BadDestination {
    #[error("送り先に、合言葉か鍵が書いてある")]
    HasCredential,
    #[error("送り先に使えるのは、https、ssh、このPCの中のリポジトリだけ")]
    Unsupported,
    #[error("このPCの中の送り先がない")]
    NotThere,
    #[error("送り先を読めない")]
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RemoteError {
    #[error("git を実行できない")]
    Spawn,
    /// 利用者の設定が、同じURLをさらに読み替える。
    #[error("送り先が、Gitの設定で読み替えられる")]
    Rewritten,
    #[error("送り先の返事を、時間の上限まで待った")]
    TooLong,
    #[error("送り先につながらないか、認証できない")]
    Unreachable,
    #[error("送り先の返事を読めない")]
    Unreadable,
    #[error("このPCの中の送り先が、Gitのリポジトリではない")]
    NotRepository,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Destination {
    url: String,
    host: Option<String>,
    ssh: bool,
}

// URLには、送る人やリポジトリの名前が入る。
impl std::fmt::Debug for Destination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let host = self.host.is_some();
        f.debug_struct("Destination")
            .field("outside", &host)
            .finish_non_exhaustive()
    }
}

impl Destination {
    /// 広げた後のURL。このPCの中なら、絶対の場所。
    pub fn url(&self) -> &str {
        &self.url
    }

    /// `名前` か `名前:ポート`。決まったポートなら省く。`ssh` の別名は、別名のまま。
    /// このPCの中なら `None`。
    pub fn host(&self) -> Option<&str> {
        self.host.as_deref()
    }

    /// `https` と `ssh://` の、ホストの前に書いた名前。鍵が書いてあることもある。
    pub fn user(&self) -> Option<&str> {
        let (_, rest) = self.url.split_once("://")?;
        let end = rest.find('/').unwrap_or(rest.len());
        rest[..end].rsplit_once('@').map(|(user, _)| user)
    }

    /// `url` は、広げた後のもの。相対の場所は `base` から決める。
    pub fn read(url: &str, base: &Path) -> Result<Self, BadDestination> {
        use BadDestination::{HasCredential, Unsupported};
        if url.is_empty() || url.starts_with('-') || url.chars().any(char::is_control) {
            return Err(Unsupported);
        }
        if let Some((scheme, rest)) = url.split_once("://") {
            let scheme = scheme.to_ascii_lowercase();
            if scheme == "file" {
                return file_url(rest).and_then(|path| Self::here(Path::new(path)));
            }
            let usual = match scheme.as_str() {
                "https" => 443,
                "ssh" => 22,
                _ => return Err(Unsupported),
            };
            let end = rest.find('/').unwrap_or(rest.len());
            let (authority, path) = rest.split_at(end);
            let (user, host) = match authority.rsplit_once('@') {
                Some((user, host)) => (Some(user), host),
                None => (None, authority),
            };
            if user.is_some_and(|u| u.contains(':') || u.to_ascii_lowercase().contains("%3a")) {
                return Err(HasCredential);
            }
            // 鍵を `?token=` の形で書いたものも、ここで断る。
            if path.contains(['?', '#']) || host.contains(['?', '#']) {
                return Err(Unsupported);
            }
            let ssh = scheme == "ssh";
            // `ssh` の別名は、大文字と小文字を分ける。
            let host = if ssh {
                host.into()
            } else {
                host.to_ascii_lowercase()
            };
            let host = host_and_port(&host, usual).ok_or(Unsupported)?;
            let user = user.map(|user| format!("{user}@")).unwrap_or_default();
            return Ok(Self {
                url: format!("{scheme}://{user}{host}{path}"),
                host: Some(host),
                ssh,
            });
        }
        // `C:/…` は、Windowsでは場所、ほかでは `C` という名前のホストになる。取り違えないよう、断る。
        let colon = url.find(':').filter(|at| !url[..*at].contains('/'));
        let drive = colon == Some(1) && url.as_bytes()[0].is_ascii_alphabetic();
        match colon {
            Some(_) if drive && Path::new(url).is_absolute() => Self::here(Path::new(url)),
            // `ext::…` などの、別のプログラムを動かす書き方も、ここで断る。
            Some(_) if drive || url.contains("::") => Err(Unsupported),
            Some(at) => {
                let (host, path) = (&url[..at], &url[at + 1..]);
                let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
                if path.is_empty() || !is_host(host) {
                    return Err(Unsupported);
                }
                Ok(Self {
                    url: url.into(),
                    host: Some(host.into()),
                    ssh: true,
                })
            }
            None => Self::here(&base.join(url)),
        }
    }

    fn here(path: &Path) -> Result<Self, BadDestination> {
        // ほかのPCの共有フォルダ。場所を確かめるだけでも、通信してしまう。
        let text = path.to_string_lossy().replace('\\', "/");
        if text.starts_with("//") {
            return Err(BadDestination::Unsupported);
        }
        // Gitと同じに、`.git` を省いた書き方も受ける。
        let real = std::fs::canonicalize(path)
            .or_else(|_| std::fs::canonicalize(format!("{text}.git")))
            .map_err(|_| BadDestination::NotThere)?;
        let real = real.to_str().ok_or(BadDestination::Unreadable)?;
        let real = real
            .strip_prefix(r"\\?\")
            .unwrap_or(real)
            .replace('\\', "/");
        if real.starts_with("UNC/") || real.starts_with("//") {
            return Err(BadDestination::Unsupported);
        }
        Ok(Self {
            url: real,
            host: None,
            ssh: false,
        })
    }
}

/// `file://` の後ろの場所。
fn file_url(rest: &str) -> Result<&str, BadDestination> {
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    // Gitは `%` を読み替える。取り違えないよう、断る。
    if !rest.starts_with('/') || rest.contains('%') {
        return Err(BadDestination::Unsupported);
    }
    let drive = rest.as_bytes().get(2) == Some(&b':');
    Ok(if drive { &rest[1..] } else { rest })
}

fn is_host(name: &str) -> bool {
    let plain = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_');
    !name.is_empty() && !name.starts_with(['-', '.']) && name.chars().all(plain)
}

fn host_and_port(text: &str, usual: u16) -> Option<String> {
    let (name, port) = match text.strip_prefix('[') {
        Some(rest) => {
            let (address, port) = rest.split_once(']')?;
            address.parse::<std::net::Ipv6Addr>().ok()?;
            (format!("[{address}]"), port)
        }
        None => {
            let at = text.find(':').unwrap_or(text.len());
            let (name, port) = text.split_at(at);
            (is_host(name).then(|| name.to_string())?, port)
        }
    };
    let port = match port.strip_prefix(':') {
        None if port.is_empty() => usual,
        Some("") => usual,
        Some(port) => port.parse().ok()?,
        None => return None,
    };
    Some(match port == usual {
        true => name,
        false => format!("{name}:{port}"),
    })
}

/// 渡した環境変数で、`event` のときに `hook` という名前のフックが動くか。Gitの版が古いと、動かない。
///
/// `room` は、確かめるためだけのリポジトリの場所。なければ作る。
pub fn has_hook(room: &Path, environment: &[(String, String)], event: &str, hook: &str) -> bool {
    let git = |args: &[&str]| {
        let mut command = plain_git();
        command.args(args);
        command
    };
    let place = room.to_string_lossy();
    if !room.join("HEAD").is_file()
        && run(git(&["init", "-q", "--bare", "--template=", &place]), LOCAL).is_err()
    {
        return false;
    }
    let mut command = git(&["--git-dir", &place, "hook", "list", event]);
    command.envs(environment.iter().map(|(name, value)| (name, value)));
    let told = run(command, LOCAL).unwrap_or_default();
    String::from_utf8_lossy(&told)
        .lines()
        .any(|line| line.trim() == hook)
}

/// 送り先とやり取りする口。
#[derive(Debug, Clone)]
pub struct Outside {
    repository: PathBuf,
    room: PathBuf,
    config: UserConfig,
}

impl Outside {
    pub fn new(reading: &Reading, config: UserConfig) -> Self {
        Self {
            repository: reading.repository.clone(),
            room: reading.room.clone(),
            config,
        }
    }

    fn git(&self) -> Command {
        let mut command = plain_git();
        for (name, place) in [
            ("GIT_CONFIG_GLOBAL", &self.config.global),
            ("GIT_CONFIG_SYSTEM", &self.config.system),
        ] {
            if let Some(place) = place {
                command.env(name, place);
            }
        }
        command
    }

    /// エージェントが書いた送り先を広げて、見分ける。まだ、どこにも通信しない。
    pub fn expand(&self, given: &str, base: &Path) -> Result<Destination, BadDestination> {
        if given.chars().any(char::is_control) {
            return Err(BadDestination::Unsupported);
        }
        let mut command = self.git();
        command.arg("-C").arg(&self.repository);
        command.args(["ls-remote", "--get-url", "--", given]);
        let told = run(command, LOCAL).map_err(|_| BadDestination::Unreadable)?;
        let told = String::from_utf8(told).map_err(|_| BadDestination::Unreadable)?;
        Destination::read(told.trim_end_matches(['\r', '\n']), base)
    }

    /// このPCの中の送り先が、本当に書き込む場所。リンクをたどった後のもの。
    ///
    /// `.git` が、ほかの場所を指すファイルかリンクのことがあるので、フォルダの場所だけでは分からない。
    pub fn places(&self, to: &Destination) -> Result<Vec<PathBuf>, RemoteError> {
        const PARTS: [&str; 3] = ["objects", "refs", "packed-refs"];
        let mut command = self.git();
        command.args(["-C", &to.url, "rev-parse", "--path-format=absolute"]);
        command.args(["--absolute-git-dir", "--git-common-dir"]);
        for part in PARTS {
            command.args(["--git-path", part]);
        }
        let told = run(command, LOCAL).map_err(|error| match error {
            RemoteError::Unreachable => RemoteError::NotRepository,
            other => other,
        })?;
        let told = String::from_utf8(told).map_err(|_| RemoteError::Unreadable)?;
        let mut places = vec![PathBuf::from(&to.url)];
        places.extend(told.lines().map(PathBuf::from));
        let real = places.into_iter().map(|place| {
            // まだないファイルは、入れるフォルダで見る。
            std::fs::canonicalize(&place)
                .or_else(|_| std::fs::canonicalize(place.parent().unwrap_or(&place)))
        });
        real.collect::<Result<_, _>>()
            .map_err(|_| RemoteError::Unreadable)
    }

    /// 送り先とやり取りする `git`。画面を出さず、送り先を固定する。
    fn talk(&self, to: &Destination) -> Result<Command, RemoteError> {
        let mut command = self.git();
        command.arg("--git-dir").arg(&self.room);
        command.current_dir(&self.room);
        let pinned = [
            (format!("url.{}.insteadOf", to.url), to.url.as_str()),
            (format!("url.{}.pushInsteadOf", to.url), &to.url),
            ("core.askPass".into(), ""),
        ];
        command.env("GIT_CONFIG_COUNT", pinned.len().to_string());
        for (at, (name, value)) in pinned.iter().enumerate() {
            command.env(format!("GIT_CONFIG_KEY_{at}"), name);
            command.env(format!("GIT_CONFIG_VALUE_{at}"), value);
        }
        command
            .env("GIT_ALLOW_PROTOCOL", "https:ssh:file")
            .env("GIT_ASKPASS", "")
            .env_remove("SSH_ASKPASS")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env("GCM_INTERACTIVE", "never");
        if to.ssh && !self.has_ssh_command() {
            // 初めてのホストの確かめや、合言葉を、画面のない端末で待ち続けさせない。
            command.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
        }
        Ok(command)
    }

    fn has_ssh_command(&self) -> bool {
        let mut command = self.git();
        command.arg("--git-dir").arg(&self.room);
        command.args(["config", "--get", "core.sshCommand"]);
        run(command, LOCAL).is_ok()
    }

    /// 送り先が今示す、ブランチとタグの番号。
    pub fn refs(
        &self,
        to: &Destination,
        limit: Duration,
    ) -> Result<Vec<(String, Oid)>, RemoteError> {
        // 同じ長さの読み替えが利用者の設定にあると、固定が負ける。
        let mut command = self.talk(to)?;
        command.args(["ls-remote", "--get-url", "--", &to.url]);
        if run(command, LOCAL)?.trim_ascii_end() != to.url.as_bytes() {
            return Err(RemoteError::Rewritten);
        }
        let mut command = self.talk(to)?;
        command.args(["ls-remote", "--quiet", "--refs", "--", &to.url]);
        let told = String::from_utf8(run(command, limit)?);
        let told = told.map_err(|_| RemoteError::Unreadable)?;
        let each = told.lines().map(|line| {
            let (oid, name) = line.split_once('\t')?;
            Some((name.to_string(), Oid::new(oid)?))
        });
        each.collect::<Option<_>>().ok_or(RemoteError::Unreadable)
    }
}

/// 通信しない命令を待つ上限。
const LOCAL: Duration = Duration::from_secs(60);

/// 読む返事の大きさの上限。
const MOST: u64 = 64 << 20;

/// 子孫ごと、`limit` までに終わらせる。
fn run(mut command: Command, limit: Duration) -> Result<Vec<u8>, RemoteError> {
    let end = Instant::now() + limit;
    command.stdin(Stdio::null()).stdout(Stdio::piped());
    let AgentProcess {
        mut child, group, ..
    } = spawn_agent(&mut command).map_err(|_| RemoteError::Spawn)?;
    let output = child.stdout.take().ok_or(RemoteError::Spawn)?;
    let (tell, told) = channel();
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let read = output.take(MOST + 1).read_to_end(&mut all);
        let _ = tell.send(read.map(|_| all));
    });
    let stop = |mut child: std::process::Child, why| {
        let _ = group.stop();
        let _ = child.wait();
        Err(why)
    };
    let all = match told.recv_timeout(limit) {
        Ok(Ok(all)) if all.len() as u64 <= MOST => all,
        Ok(_) => return stop(child, RemoteError::Unreadable),
        Err(_) => return stop(child, RemoteError::TooLong),
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(all),
            Ok(Some(_)) => return Err(RemoteError::Unreachable),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
            Ok(None) => return stop(child, RemoteError::TooLong),
            Err(_) => return stop(child, RemoteError::Spawn),
        }
    }
}
