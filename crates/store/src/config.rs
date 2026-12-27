//! データの根元と、設定ファイル（docs/DETAIL.md 3章「データの場所と設定」）。
//!
//! 環境変数、コマンドの値、OSごとの場所は、呼ぶ側が読んで渡す。ここでは読まない。

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Deserializer};

/// 3製品に共通の設定ファイルと、そこに書くデータの根元
const COSMOS: &str = "cosmos.toml";
const ACZ: &str = "acz.toml";
/// 領域の名前。今は一つだけ
const SPACE: &str = "main";

/// 場所を決めるために、呼ぶ側が集めた値。ないものは `None`
#[derive(Debug, Clone, Default)]
pub struct Given {
    /// `--data`
    pub data_argument: Option<PathBuf>,
    /// `ACZ_DATA`
    pub data_environment: Option<PathBuf>,
    /// `ACZ_CONFIG`
    pub config_environment: Option<PathBuf>,
    pub os: OsPlaces,
}

/// OSごとの決まった場所。`cosmos` フォルダまでを含む
#[derive(Debug, Clone, Default)]
pub struct OsPlaces {
    pub data: Option<PathBuf>,
    pub config: Option<PathBuf>,
}

/// 場所が、どこから決まったか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Argument,
    Environment,
    CosmosFile,
    Os,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located<T> {
    pub at: T,
    pub origin: Origin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    pub data: Located<DataRoot>,
    pub config: Located<PathBuf>,
}

/// データの根元。絶対パスであることを確かめたもの
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataRoot(PathBuf);

impl DataRoot {
    pub fn new(path: PathBuf) -> Result<Self, ConfigError> {
        absolute(path, "データの根元").map(Self)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// ACZのデータのフォルダ
    pub fn sky(&self) -> PathBuf {
        self.0.join(SPACE).join("sky")
    }

    pub(crate) fn db(&self) -> PathBuf {
        self.sky().join("acz.sqlite3")
    }

    pub(crate) fn results(&self) -> PathBuf {
        self.sky().join("results")
    }

    pub(crate) fn attachments(&self) -> PathBuf {
        self.sky().join("attachments")
    }

    /// 秘密を消している途中の印
    pub(crate) fn erasing(&self) -> PathBuf {
        self.sky().join("erasing.json")
    }

    /// 書き出した場所の一覧
    pub(crate) fn exports(&self) -> PathBuf {
        self.sky().join("exports.json")
    }

    /// 控え、使ってよい番号の上限、印
    pub(crate) fn backup(&self) -> PathBuf {
        self.sky().join("backup")
    }

    /// 済ませた戻す操作の記録
    pub(crate) fn restores(&self) -> PathBuf {
        self.backup().join("restores.json")
    }

    pub(crate) fn lock(&self) -> PathBuf {
        self.sky().join("lock")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}を決められない。OSの決まった場所が分からないので、指定してください")]
    NoPlace(&'static str),
    #[error("{0}は、絶対パスで書く")]
    NotAbsolute(&'static str),
    #[error("{0} を読めない: {1}")]
    Unreadable(&'static str, std::io::Error),
    #[error("{0} の内容が正しくない: {1}")]
    Invalid(&'static str, toml::de::Error),
    #[error("{0} を書けない: {1}")]
    Unwritable(&'static str, std::io::Error),
    #[error("cosmos.toml は、別の場所を指している: {}", .0.display())]
    OtherPlace(PathBuf),
}

impl ConfigError {
    /// 製品間の約束の、断る記号
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unreadable(..) | Self::Unwritable(..) => "unavailable",
            _ => "invalid_input",
        }
    }
}

/// データの根元と、設定のフォルダを決める
pub fn locate(given: &Given) -> Result<Places, ConfigError> {
    use Origin::{Argument, CosmosFile, Environment, Os};
    let pick = |found: &Option<PathBuf>, origin| found.clone().map(|path| (path, origin));

    let name = "設定のフォルダ";
    let (path, origin) = pick(&given.config_environment, Environment)
        .or_else(|| pick(&given.os.config, Os))
        .ok_or(ConfigError::NoPlace(name))?;
    let config = Located {
        at: absolute(path, name)?,
        origin,
    };

    let direct =
        pick(&given.data_argument, Argument).or_else(|| pick(&given.data_environment, Environment));
    let (path, origin) = match direct {
        Some(found) => found,
        None => match cosmos_root(&config.at)? {
            Some(root) => (root, CosmosFile),
            None => pick(&given.os.data, Os).ok_or(ConfigError::NoPlace("データの根元"))?,
        },
    };
    let data = Located {
        at: DataRoot::new(path)?,
        origin,
    };
    Ok(Places { data, config })
}

fn absolute(path: PathBuf, name: &'static str) -> Result<PathBuf, ConfigError> {
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(ConfigError::NotAbsolute(name))
    }
}

/// `cosmos.toml` に書かれた根元。ファイルがなければ `None`。
///
/// ほかの製品も使うファイルなので、知らない項目は無視する。ファイルがあるのに `data_root` が
/// なければ、補わずに断る。補うと、3製品のデータが別の場所に分かれ得るため
fn cosmos_root(config: &Path) -> Result<Option<PathBuf>, ConfigError> {
    #[derive(Deserialize)]
    struct Cosmos {
        data_root: PathBuf,
    }
    let Some(text) = read(config, COSMOS)? else {
        return Ok(None);
    };
    let cosmos: Cosmos =
        toml::from_str(&text).map_err(|error| ConfigError::Invalid(COSMOS, error))?;
    Ok(Some(cosmos.data_root))
}

/// `cosmos.toml` がなければ、データの根元を書いて作る。今あるファイルは、変えない（ほかの製品も使う）。
///
/// 書き終えてから、一回の操作（ハードリンク）で名前を付ける。書きかけは、誰からも見えない
pub fn claim_cosmos(config: &Path, root: &DataRoot) -> Result<(), ConfigError> {
    let unwritable = |error| ConfigError::Unwritable(COSMOS, error);
    if cosmos_root(config)?.is_none() {
        let Some(path) = root.path().to_str() else {
            let why = std::io::Error::other("場所の名前を、文字にできない");
            return Err(unwritable(why));
        };
        let text = format!("data_root = {}\n", toml::Value::String(path.into()));
        std::fs::create_dir_all(config).map_err(unwritable)?;
        let unfinished = config.join(format!("{COSMOS}.{}.new", std::process::id()));
        std::fs::write(&unfinished, text).map_err(unwritable)?;
        let made = std::fs::hard_link(&unfinished, config.join(COSMOS));
        let _ = std::fs::remove_file(&unfinished);
        match made {
            // 同時に、ほかの製品が作った。下で、その場所と照らす
            Err(error) if error.kind() != ErrorKind::AlreadyExists => {
                return Err(unwritable(error));
            }
            _ => {}
        }
    }
    match cosmos_root(config)? {
        Some(written) if written == root.path() => Ok(()),
        Some(written) => Err(ConfigError::OtherPlace(written)),
        None => Err(ConfigError::Unreadable(COSMOS, ErrorKind::NotFound.into())),
    }
}

/// データの根元にあるもの
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// DBがある（開けるかは、見ていない）
    Database,
    /// まだ何もない
    Nothing,
    /// DBはないが、DBがあったときのものが残っている。新しく作ると、控えや添付の番号が食い違う
    Remains,
}

/// データの根元を、何も作らずに見る
pub fn holds(root: &DataRoot) -> std::io::Result<Held> {
    let db = root.db();
    let beside = |suffix: &str| {
        let mut name = db.clone().into_os_string();
        name.push(suffix);
        PathBuf::from(name)
    };
    for file in [db.clone(), beside("-wal"), beside("-journal")] {
        if file.try_exists()? {
            return Ok(Held::Database);
        }
    }
    let filled = |folder: PathBuf| match std::fs::read_dir(folder) {
        Ok(mut all) => Ok(all.next().is_some()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    };
    for folder in [root.backup(), root.attachments(), root.results()] {
        if filled(folder)? {
            return Ok(Held::Remains);
        }
    }
    Ok(Held::Nothing)
}

/// ファイルの中身。なければ `None`。先頭のBOMは除く
fn read(config: &Path, name: &'static str) -> Result<Option<String>, ConfigError> {
    match std::fs::read_to_string(config.join(name)) {
        Ok(text) => Ok(Some(text.trim_start_matches('\u{feff}').to_owned())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ConfigError::Unreadable(name, error)),
    }
}

/// `acz.toml`。知らない項目は断り、書いていない項目は初めの値にする
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// 待ち受けの番号
    #[serde(deserialize_with = "port")]
    pub port: u16,
    pub programs: Programs,
    pub intervals: Intervals,
    pub deadlines: Deadlines,
    pub process: Process,
    pub push: Push,
    pub worktrees: Worktrees,
    /// Tailscaleの口。書いていなければ開かない
    pub remote: Option<Remote>,
}

/// 会話が作る作業場所
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Worktrees {
    /// 置く先の根元。書いていなければ、元のリポジトリの隣
    #[serde(deserialize_with = "folder")]
    pub root: Option<PathBuf>,
}

/// Tailscale Serve から転送されてくる要求だけを受ける口
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remote {
    /// 待ち受けの番号。0なら、空いている番号をOSが選ぶ
    pub port: u16,
    /// ブラウザから見た起点。例：`https://<ホスト名>:8443`
    #[serde(deserialize_with = "origin")]
    pub origin: String,
    /// 受け入れるTailscaleのログイン名
    #[serde(deserialize_with = "logins")]
    pub allowed_logins: Vec<String>,
}

/// 実行ファイル。`None` なら `PATH` から探す
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Programs {
    #[serde(deserialize_with = "program")]
    pub wmh: Option<PathBuf>,
    #[serde(deserialize_with = "program")]
    pub kbp: Option<PathBuf>,
    #[serde(deserialize_with = "program")]
    pub claude: Option<PathBuf>,
    #[serde(deserialize_with = "program")]
    pub codex: Option<PathBuf>,
    #[serde(deserialize_with = "program")]
    pub agy: Option<PathBuf>,
}

/// 間隔と、待つ上限。ファイルには秒で書く
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Intervals {
    /// 画面を表示している間に、WMHとKBPの変化を見る間隔
    #[serde(rename = "changes_viewing_seconds", deserialize_with = "interval")]
    pub changes_viewing: Duration,
    /// 返事を待つThreadがある間に、WMHとKBPの変化を見る間隔
    #[serde(rename = "changes_waiting_seconds", deserialize_with = "interval")]
    pub changes_waiting: Duration,
    /// WMHとKBPの呼び出しを打ち切るまで
    #[serde(rename = "call_timeout_seconds", deserialize_with = "interval")]
    pub call_timeout: Duration,
    /// Turnの準備で、WMHとKBPを待つ上限
    #[serde(rename = "prepare_wait_seconds", deserialize_with = "interval")]
    pub prepare_wait: Duration,
    /// 実行係が、始めてよいThreadを探し直す間隔
    #[serde(rename = "rescan_seconds", deserialize_with = "interval")]
    pub rescan: Duration,
}

/// プロバイダのプロセスを、待つ時間と閉じる時期。ファイルには秒で書く
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Process {
    /// ためた出力を保存するまで。落ちると、この間の文章が欠ける
    #[serde(rename = "save_output_seconds", deserialize_with = "save_output")]
    pub save_output: Duration,
    /// Turnの準備の上限。文章の組み立てと、CLIを開くことの、それぞれに使う
    #[serde(rename = "prepare_limit_seconds", deserialize_with = "minutes")]
    pub prepare_limit: Duration,
    /// 停止を求めてから、応答が終わるのを待つ上限。過ぎたら、CLIごと止める
    #[serde(rename = "stop_limit_seconds", deserialize_with = "stop_limit")]
    pub stop_limit: Duration,
    /// 止めたCLIの終わりを待つ上限
    #[serde(rename = "exit_limit_seconds", deserialize_with = "minutes")]
    pub exit_limit: Duration,
    /// 応答が終わってから、CLIを閉じるまでの最短。早いと、最後の発言をCLIが保存していないことがある
    #[serde(rename = "keep_after_answer_seconds", deserialize_with = "minutes")]
    pub keep_after_answer: Duration,
    /// 使わないCLIを閉じるまで
    #[serde(rename = "close_unused_seconds", deserialize_with = "close_unused")]
    pub close_unused: Duration,
    /// 裏の処理が残っているか分からないCLIを、使わないまま閉じるまで
    #[serde(rename = "close_unknown_seconds", deserialize_with = "close_unused")]
    pub close_unknown: Duration,
    /// 計画した停止で、応答が終わるのを待つ上限
    #[serde(rename = "planned_stop_seconds", deserialize_with = "planned_stop")]
    pub planned_stop: Duration,
}

/// pushを受けて、差分を調べるときの上限
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Push {
    /// 送り先に、今の番号を尋ねて待つ上限
    #[serde(rename = "ask_remote_seconds", deserialize_with = "push_wait")]
    pub ask_remote: Duration,
    /// `git push` を、検査が終わるまで待たせる上限。過ぎたら断り、裏で続ける
    #[serde(rename = "wait_scan_seconds", deserialize_with = "push_wait")]
    pub wait_scan: Duration,
    /// まとめての許しで送るとき、`git push` を、送り終えるまで待たせる上限。過ぎたら「まだ分からない」と答え、
    /// 裏で続ける
    #[serde(rename = "wait_send_seconds", deserialize_with = "push_wait")]
    pub wait_send: Duration,
    /// 許可の後に、送り終えるのを待つ上限。過ぎたら止め、送り先を見て決める
    #[serde(rename = "send_limit_seconds", deserialize_with = "send_limit")]
    pub send_limit: Duration,
    /// 同時に行う検査の数
    #[serde(deserialize_with = "scans")]
    pub scans_at_once: u64,
    /// 調べるファイル一つの大きさ
    #[serde(deserialize_with = "file_mb")]
    pub file_mb: u64,
    /// 調べる、加わった行の合計
    #[serde(deserialize_with = "total_mb")]
    pub total_mb: u64,
    /// 加わった行を求めるために読む、ファイルの合計
    #[serde(deserialize_with = "read_mb")]
    pub read_mb: u64,
}

/// 期限。ファイルには秒で書く
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Deadlines {
    /// pushをまとめて許す時間の、初めの値
    #[serde(rename = "push_grant_seconds", deserialize_with = "push_grant")]
    pub push_grant: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            port: 4420,
            programs: Programs::default(),
            intervals: Intervals::default(),
            deadlines: Deadlines::default(),
            process: Process::default(),
            push: Push::default(),
            worktrees: Worktrees::default(),
            remote: None,
        }
    }
}

impl Default for Intervals {
    fn default() -> Self {
        Self {
            changes_viewing: Duration::from_secs(20),
            changes_waiting: Duration::from_secs(60),
            call_timeout: Duration::from_secs(10),
            prepare_wait: Duration::from_secs(2),
            rescan: Duration::from_secs(5),
        }
    }
}

impl Default for Process {
    fn default() -> Self {
        Self {
            save_output: Duration::from_secs(1),
            prepare_limit: Duration::from_secs(5 * 60),
            stop_limit: Duration::from_secs(15),
            exit_limit: Duration::from_secs(30),
            keep_after_answer: Duration::from_secs(10),
            close_unused: Duration::from_secs(10 * 60),
            close_unknown: Duration::from_secs(24 * 3600),
            planned_stop: Duration::from_secs(10 * 60),
        }
    }
}

impl Default for Push {
    fn default() -> Self {
        Self {
            ask_remote: Duration::from_secs(10),
            wait_scan: Duration::from_secs(20),
            wait_send: Duration::from_secs(60),
            send_limit: Duration::from_secs(600),
            scans_at_once: 2,
            file_mb: 5,
            total_mb: 50,
            read_mb: 2048,
        }
    }
}

impl Default for Deadlines {
    fn default() -> Self {
        Self {
            push_grant: Duration::from_secs(4 * 3600),
        }
    }
}

/// `acz.toml` を読む。ファイルがなければ初めの値
pub fn settings(config: &Path) -> Result<Settings, ConfigError> {
    let text = read(config, ACZ)?.unwrap_or_default();
    let settings: Settings =
        toml::from_str(&text).map_err(|error| ConfigError::Invalid(ACZ, error))?;
    let wrong = |text: String| Err(ConfigError::Invalid(ACZ, serde::de::Error::custom(text)));
    let process = &settings.process;
    let (keep, close) = (process.keep_after_answer, process.close_unused);
    let unknown = process.close_unknown;
    match &settings.remote {
        Some(remote) if remote.port == settings.port => {
            wrong("remote.port は、port と別の番号にする".into())
        }
        _ if close < keep => wrong(format!(
            "process.close_unused_seconds（{}）は、process.keep_after_answer_seconds（{}）以上にする",
            close.as_secs_f64(),
            keep.as_secs_f64()
        )),
        _ if unknown < close => wrong(format!(
            "process.close_unknown_seconds（{}）は、process.close_unused_seconds（{}）以上にする",
            unknown.as_secs_f64(),
            close.as_secs_f64()
        )),
        _ => Ok(settings),
    }
}

/// 呼び出し元の `Origin` と、そのまま比べられる形だけを受け入れる
fn origin<'de, D: Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let origin = String::deserialize(input)?;
    let wrong = match origin.strip_prefix("https://") {
        None => "remote.origin は、https:// で始める",
        Some(host) if host.is_empty() || host.contains(['/', '?', '#', '@', ' ']) => {
            "remote.origin は、https://、ホスト名、番号だけにする"
        }
        Some(_) if origin != origin.to_ascii_lowercase() => "remote.origin は、小文字で書く",
        Some(_) => return Ok(origin),
    };
    Err(serde::de::Error::custom(wrong))
}

fn logins<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<String>, D::Error> {
    let logins = Vec::<String>::deserialize(input)?;
    let repeated = |(at, login): (usize, &String)| {
        let mut before = logins[..at].iter();
        before.any(|other| other.eq_ignore_ascii_case(login))
    };
    let wrong = if logins.is_empty() {
        "remote.allowed_logins が空になっている"
    } else if logins.iter().any(|l| l.is_empty() || l.trim() != l) {
        "remote.allowed_logins に、空の名前か、前後の空白がある"
    } else if logins.iter().enumerate().any(repeated) {
        "remote.allowed_logins に、同じ名前が2回ある"
    } else {
        return Ok(logins);
    };
    Err(serde::de::Error::custom(wrong))
}

fn port<'de, D: Deserializer<'de>>(input: D) -> Result<u16, D::Error> {
    std::num::NonZeroU16::deserialize(input).map(Into::into)
}

/// 相対パスは、動かす場所によって別のプログラムを指すので断る
fn program<'de, D: Deserializer<'de>>(input: D) -> Result<Option<PathBuf>, D::Error> {
    let path = PathBuf::deserialize(input)?;
    if path.is_absolute() {
        Ok(Some(path))
    } else {
        Err(serde::de::Error::custom("実行ファイルは、絶対パスで書く"))
    }
}

fn folder<'de, D: Deserializer<'de>>(input: D) -> Result<Option<PathBuf>, D::Error> {
    let path = PathBuf::deserialize(input)?;
    if path.is_absolute() {
        Ok(Some(path))
    } else {
        Err(serde::de::Error::custom("フォルダは、絶対パスで書く"))
    }
}

/// 0にすると休まずに見続けるので、下限を置く
fn interval<'de, D: Deserializer<'de>>(input: D) -> Result<Duration, D::Error> {
    seconds(input, 0.05, 3600.0)
}

/// 長くすると、落ちたときに欠ける文章が増える
fn save_output<'de, D: Deserializer<'de>>(input: D) -> Result<Duration, D::Error> {
    seconds(input, 0.05, 60.0)
}

fn minutes<'de, D: Deserializer<'de>>(input: D) -> Result<Duration, D::Error> {
    seconds(input, 1.0, 3600.0)
}

/// 接続は、10秒で自分からCLIを止める。それより長くする
fn stop_limit<'de, D: Deserializer<'de>>(input: D) -> Result<Duration, D::Error> {
    seconds(input, 11.0, 600.0)
}

fn close_unused<'de, D: Deserializer<'de>>(input: D) -> Result<Duration, D::Error> {
    seconds(input, 1.0, 7.0 * 24.0 * 3600.0)
}

/// 0なら、待たずに止める
fn planned_stop<'de, D: Deserializer<'de>>(input: D) -> Result<Duration, D::Error> {
    seconds(input, 0.0, 24.0 * 3600.0)
}

/// 画面で選べる長さの、最も長い8時間まで
fn push_grant<'de, D: Deserializer<'de>>(input: D) -> Result<Duration, D::Error> {
    seconds(input, 1.0, 8.0 * 3600.0)
}

/// 長くすると、エージェントのコマンドが先に時間切れになる
fn push_wait<'de, D: Deserializer<'de>>(input: D) -> Result<Duration, D::Error> {
    seconds(input, 0.05, 60.0)
}

fn send_limit<'de, D: Deserializer<'de>>(input: D) -> Result<Duration, D::Error> {
    seconds(input, 10.0, 7200.0)
}

fn scans<'de, D: Deserializer<'de>>(input: D) -> Result<u64, D::Error> {
    whole(input, 1, 16)
}

fn file_mb<'de, D: Deserializer<'de>>(input: D) -> Result<u64, D::Error> {
    whole(input, 1, 100)
}

fn total_mb<'de, D: Deserializer<'de>>(input: D) -> Result<u64, D::Error> {
    whole(input, 1, 1000)
}

fn read_mb<'de, D: Deserializer<'de>>(input: D) -> Result<u64, D::Error> {
    whole(input, 10, 100_000)
}

fn whole<'de, D: Deserializer<'de>>(input: D, least: u64, most: u64) -> Result<u64, D::Error> {
    let value = u64::deserialize(input)?;
    if (least..=most).contains(&value) {
        Ok(value)
    } else {
        Err(serde::de::Error::custom(format!(
            "数は、{least}から{most}までで書く"
        )))
    }
}

fn seconds<'de, D: Deserializer<'de>>(
    input: D,
    least: f64,
    most: f64,
) -> Result<Duration, D::Error> {
    let value = f64::deserialize(input)?;
    if (least..=most).contains(&value) {
        Ok(Duration::from_secs_f64(value))
    } else {
        Err(serde::de::Error::custom(format!(
            "秒数は、{least}から{most}までで書く"
        )))
    }
}
