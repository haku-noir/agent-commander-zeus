//! WMHとKBPの実行ファイルを呼ぶ部品（docs/DETAIL.md 11章「呼び出しと、画面からの操作」）。
//!
//! - 名乗りと読む相手は、引数で渡す。引き継いだ `WMH_*`、`KBP_*`、`ACZ_*` は、すべて外す。残っていると、相手が、名乗りを
//!   替えたとみなして断る。領域、データの根元、設定のフォルダは、ACZの値を渡す。
//! - 呼ぶ前に、版を確かめる。確かめた後に実行ファイルが変わっていれば、確かめ直す。合わなければ、呼ばない（ACZ-49）。
//! - 時間と、返事の大きさに、上限がある。過ぎたら、起動した子孫ごと止める。
//! - 返事を読めなければ、行われたかは分からない（[`Failed::Unknown`]）。「ない」とは言わない。

mod json;
mod link;
mod run;

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use acz_cli::redact::Word;
use acz_store::{DataRoot, Programs, Registration, Secrets, Ulid};
use serde_json::{Value, json};

use super::actors::{Answer, Registry};
pub use link::{Connected, Link};
use link::{Program, Stamp};

/// 実行ファイルが変わっていないかを見る間隔。
const WATCH: Duration = Duration::from_secs(5);
/// 版を確かめられなかったとき、もう一度確かめるまでの間。
const AGAIN: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Product {
    Wmh,
    Kbp,
}

impl Product {
    pub const ALL: [Self; 2] = [Self::Wmh, Self::Kbp];

    pub fn name(self) -> &'static str {
        match self {
            Self::Wmh => "wmh",
            Self::Kbp => "kbp",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|one| one.name() == name)
    }

    pub fn shown(self) -> &'static str {
        match self {
            Self::Wmh => "WMH",
            Self::Kbp => "KBP",
        }
    }

    /// 一覧を読むときに、一回で頼む件数（`--limit`）。相手が受ける上限を超えると、断られる
    pub fn page(self) -> &'static str {
        match self {
            Self::Wmh => "200",
            Self::Kbp => "50",
        }
    }
}

/// 一回の呼び出し。
#[derive(Debug, Clone, Copy)]
pub struct Call<'a> {
    /// 操作の名前と、その後の引数。
    pub words: &'a [&'a str],
    /// 操作する人（`--as`）。
    pub by: Option<&'a str>,
    /// 読む相手（`--for`）。書かなければ、相手は、すべてのプロバイダに送れるものだけを返す。
    pub reader: Option<&'a str>,
    /// 変える操作では、必ず渡す。
    pub op: Option<Ulid>,
    pub input: Option<&'a Value>,
    pub until: Instant,
}

/// 相手の返事。
#[derive(Debug, Clone)]
pub struct Reply {
    pub data: Value,
    pub warnings: Value,
    pub more: Value,
}

/// 呼べなかったか、断られた。わけは、利用者に見せてよい。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failed {
    /// 呼んでいない。相手では、何も起きていない。
    NotCalled(String),
    /// 対応しない版。呼んでいないか、返事の版が違った。呼び直しても通らない。
    OtherVersion(String),
    /// 返事がないか、読めない。行われたかは分からない。
    Unknown(String),
    /// DBがまだない。`init` するまで、通らない。
    NoData(String),
    /// 断られた。約束の記号と、わけ。
    Refused { code: String, message: String },
}

impl Failed {
    pub fn why(&self) -> &str {
        match self {
            Self::NotCalled(why)
            | Self::OtherVersion(why)
            | Self::Unknown(why)
            | Self::NoData(why) => why,
            Self::Refused { message, .. } => message,
        }
    }

    /// わけの中の、消す文字列を伏せる。
    pub(super) fn masked(self, secrets: &Secrets) -> Self {
        let hide = |why: String| secrets.masked(&why);
        match self {
            Self::NotCalled(why) => Self::NotCalled(hide(why)),
            Self::OtherVersion(why) => Self::OtherVersion(hide(why)),
            Self::Unknown(why) => Self::Unknown(hide(why)),
            Self::NoData(why) => Self::NoData(hide(why)),
            Self::Refused { code, message } => Self::Refused {
                code,
                message: hide(message),
            },
        }
    }

    /// 同じ操作IDで、後から呼べば通ることがある。
    pub fn is_for_now(&self) -> bool {
        match self {
            Self::NotCalled(_) | Self::Unknown(_) | Self::NoData(_) => true,
            Self::OtherVersion(_) => false,
            Self::Refused { code, .. } => is_for_now(code),
        }
    }
}

/// 後から呼べば、通ることのある記号
pub fn is_for_now(code: &str) -> bool {
    matches!(code, "busy" | "unavailable" | "internal")
}

/// 版を確かめた結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Version {
    /// 合う。製品の版。
    Fits(String),
    /// 合わない。更新する製品を示す文。
    Other(String),
    /// 見つからないか、確かめられない。わけ。
    Unknown(String),
}

/// 確かめた実行ファイルと、結果。
#[derive(Clone)]
struct Checked {
    stamp: Option<Stamp>,
    version: Version,
    at: Instant,
}

/// 画面に出す様子。
#[derive(Debug, Clone)]
pub struct State {
    pub product: Product,
    pub linked: bool,
    pub program: Option<PathBuf>,
    pub version: Version,
}

/// 呼び出しに要る、動いている間は変わらないもの。
pub struct Setup {
    pub data: DataRoot,
    /// 設定ファイルのフォルダ。
    pub config: PathBuf,
    pub programs: Programs,
    /// エージェントに渡すものと同じ `PATH`。同じ実行ファイルを使うため。
    pub path: OsString,
    /// 一回の呼び出しの上限。
    pub limit: Duration,
}

#[derive(Clone)]
pub struct Peers(Arc<Inner>);

struct Inner {
    setup: Setup,
    connected: Connected,
    checked: [Mutex<Option<Checked>>; 2],
    wake: Sender<()>,
}

/// 実行ファイルが入れ替わったかを見分ける印。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Mark(Program);

impl std::fmt::Debug for Peers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Peers")
    }
}

fn locked<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Peers {
    /// `linked` は、利用者がつないだ製品。つないだものの版を確かめ終えてから返る。確かめ直す係は、捨てると終わる。
    pub fn start(setup: Setup, linked: &[Product]) -> std::io::Result<Self> {
        let (wake, waking) = channel();
        let peers = Self(Arc::new(Inner {
            setup,
            connected: Connected::default(),
            checked: Default::default(),
            wake,
        }));
        std::thread::scope(|all| {
            for product in linked {
                all.spawn(|| peers.link(*product, true));
            }
        });
        let watched = Arc::downgrade(&peers.0);
        std::thread::Builder::new()
            .name("acz-peers".into())
            .spawn(move || watch(&watched, &waking))?;
        Ok(peers)
    }

    /// つないでいる製品。版の合わなくなったものは、外れる。
    pub fn connected(&self) -> Connected {
        self.0.connected.clone()
    }

    /// 利用者がつないだか、外した。
    pub fn link(&self, product: Product, linked: bool) {
        match linked {
            false => self.0.connected.set(product, Link::Off, None),
            true => {
                self.0.connected.set(product, Link::Waiting, None);
                self.version(product, Instant::now() + self.0.setup.limit);
            }
        }
    }

    pub fn state(&self, product: Product) -> State {
        let version = self.version(product, Instant::now() + self.0.setup.limit);
        State {
            product,
            linked: self.0.connected.is_linked(product.name()),
            program: self.0.program(product).map(|program| program.path),
            version,
        }
    }

    /// 版を確かめる。実行ファイルが同じなら、前の答えを返す。
    pub fn version(&self, product: Product, until: Instant) -> Version {
        let Some(program) = self.0.program(product) else {
            let why = format!("{} の実行ファイルが見つからない", product.name());
            return self.keep(product, None, Version::Unknown(why));
        };
        // 確かめる間は、鍵を持たない。待てる時間は、呼ぶ側ごとに違う
        let known = locked(&self.0.checked[product as usize]).clone();
        if let Some(known) = known.filter(|known| {
            let fresh = !matches!(known.version, Version::Unknown(_)) || known.at.elapsed() < AGAIN;
            known.stamp.as_ref() == Some(&program.stamp) && fresh
        }) {
            // つないだ後や、外した後にも、使えるかを合わせる
            return self.keep(product, Some(program), known.version);
        }
        let call = Call {
            words: &["version"],
            by: None,
            reader: None,
            op: None,
            input: None,
            until,
        };
        let version = match run::run(&self.0.setup, product, &program, call, None) {
            Ok(reply) => fits(product, reply.data["contract"].as_str(), &reply.data),
            Err(Failed::OtherVersion(why)) => Version::Other(why),
            Err(failed) => Version::Unknown(failed.why().into()),
        };
        // 時間が足りなかっただけのときは、覚えない。次の呼び出しが、もう一度確かめる
        let cut = matches!(version, Version::Unknown(_)) && Instant::now() >= until;
        *locked(&self.0.checked[product as usize]) = (!cut).then(|| Checked {
            stamp: Some(program.stamp.clone()),
            version: version.clone(),
            at: Instant::now(),
        });
        self.keep(product, Some(program), version)
    }

    fn keep(&self, product: Product, program: Option<Program>, version: Version) -> Version {
        let link = match version {
            Version::Fits(_) => Link::Ready,
            _ => Link::Waiting,
        };
        self.0.connected.settle(product, link, program);
        version
    }

    /// 今の実行ファイルの印。入れ替わると、違うものになる。見つからなければ `None`
    pub(super) fn mark(&self, product: Product) -> Option<Mark> {
        self.0.program(product).map(Mark)
    }

    /// 呼ぶ。つないでいるかは問わない（つなぐ前にも、一覧を読む）。
    pub fn call(&self, product: Product, call: Call<'_>) -> Result<Reply, Failed> {
        let until = call.until.min(Instant::now() + self.0.setup.limit);
        self.call_long(product, Call { until, ..call })
    }

    /// 長くかかり得る操作（`init` など）を呼ぶ。`call.until` まで待つ。つなぐ前にも呼べる。版を確かめる時間の上限は、
    /// ほかの呼び出しと同じ。
    pub fn call_long(&self, product: Product, call: Call<'_>) -> Result<Reply, Failed> {
        self.call_with(product, call, None)
    }

    /// 消す文字列を、標準入力だけで渡して呼ぶ（`redact --match -`）。引数にも、環境変数にも入れない。`call.input` は使えない。
    pub fn call_secret(
        &self,
        product: Product,
        call: Call<'_>,
        secret: &Word,
    ) -> Result<Reply, Failed> {
        self.call_with(product, call, Some(secret))
    }

    fn call_with(
        &self,
        product: Product,
        call: Call<'_>,
        secret: Option<&Word>,
    ) -> Result<Reply, Failed> {
        let soon = call.until.min(Instant::now() + self.0.setup.limit);
        match self.version(product, soon) {
            Version::Fits(_) => {}
            Version::Other(why) => return Err(Failed::OtherVersion(why)),
            Version::Unknown(why) => return Err(Failed::NotCalled(why)),
        }
        let program = self.0.program(product);
        let gone = || Failed::NotCalled(format!("{} の実行ファイルがなくなった", product.name()));
        let done = run::run(
            &self.0.setup,
            product,
            &program.ok_or_else(gone)?,
            call,
            secret,
        );
        if let Err(Failed::OtherVersion(_)) = &done {
            // 確かめた後に、入れ替わった
            *locked(&self.0.checked[product as usize]) = None;
            let _ = self.0.wake.send(());
        }
        done
    }
}

impl Inner {
    fn program(&self, product: Product) -> Option<Program> {
        let set = match product {
            Product::Wmh => &self.setup.programs.wmh,
            Product::Kbp => &self.setup.programs.kbp,
        };
        Program::find(product.name(), set.as_deref(), &self.setup.path)
    }
}

/// つないだ製品の実行ファイルが変わったか、確かめられていなければ、確かめ直す。
fn watch(peers: &Weak<Inner>, waking: &Receiver<()>) {
    loop {
        match waking.recv_timeout(WATCH) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let Some(inner) = peers.upgrade() else {
            return;
        };
        let peers = Peers(inner);
        for product in Product::ALL {
            if peers.0.connected.is_linked(product.name()) {
                peers.version(product, Instant::now() + peers.0.setup.limit);
            }
        }
    }
}

/// 約束の版が合うか。1.0になるまでは、2つ目の数字が違えば、対応しない（製品間の約束1章「版の違い」）。
fn fits(product: Product, contract: Option<&str>, data: &Value) -> Version {
    let own = acz_cli::contract();
    let Some(contract) = contract else {
        return Version::Unknown(format!("{} の版の答えを読めない", product.name()));
    };
    match same_contract(&own, contract) {
        true => Version::Fits(data["product"].as_str().unwrap_or("不明").into()),
        false => Version::Other(other(product, &own, contract)),
    }
}

/// どちらを更新するかを示す。
fn other(product: Product, own: &str, theirs: &str) -> String {
    let older = numbers(theirs) < numbers(own);
    let update = if older { product.shown() } else { "ACZ" };
    format!(
        "{} の約束の版（{theirs}）が、ACZの版（{own}）と合わない。{update} を更新する",
        product.shown()
    )
}

fn numbers(contract: &str) -> Vec<u64> {
    contract
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

fn same_contract(own: &str, theirs: &str) -> bool {
    let (own, theirs) = (numbers(own), numbers(theirs));
    let part = |of: &[u64], at: usize| of.get(at).copied().unwrap_or(0);
    part(&own, 0) == part(&theirs, 0) && (part(&own, 0) > 0 || part(&own, 1) == part(&theirs, 1))
}

/// 担当の登録（7章）。種別は、いつも「エージェント」。
impl Registry for Peers {
    fn add(&self, ask: &Registration) -> Answer {
        let input = json!({ "name": ask.name, "kind": "agent" });
        self.add_actor(&ask.by, ask.op, &input)
    }
}

impl Peers {
    pub(super) fn add_actor(&self, by: &str, op: Ulid, input: &Value) -> Answer {
        if !self.0.connected.is_linked("wmh") {
            return Answer::Unknown("WMHにつないでいない".into());
        }
        self.add_actor_before_linking(by, op, input)
    }

    /// つなぐ前にも、ACZ自身の担当を作る。
    pub(super) fn add_actor_before_linking(&self, by: &str, op: Ulid, input: &Value) -> Answer {
        let done = self.call(
            Product::Wmh,
            Call {
                words: &["actor", "add"],
                by: Some(by),
                reader: None,
                op: Some(op),
                input: Some(input),
                until: Instant::now() + self.0.setup.limit,
            },
        );
        match done {
            Ok(reply) => match reply.data["items"][0]["ref"].as_str() {
                Some(actor) if acz_store::is_actor(actor) => Answer::Made(actor.into()),
                _ => Answer::Unknown("WMHの返事を読めない".into()),
            },
            Err(Failed::OtherVersion(message)) => Answer::Refused {
                code: "unsupported".into(),
                message,
            },
            Err(failed) if failed.is_for_now() => Answer::Unknown(failed.why().into()),
            Err(Failed::Refused { code, message }) => Answer::Refused { code, message },
            Err(failed) => Answer::Unknown(failed.why().into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn before_one_the_second_number_must_be_the_same() {
        for (own, theirs, same) in [
            ("0.9", "0.9", true),
            ("0.9", "0.9.3", true),
            ("0.9", "0.10", false),
            ("0.9", "1.0", false),
            ("1.0", "1.4", true),
            ("1.4", "2.0", false),
            ("0.9", "", false),
            ("0.9", "x", false),
        ] {
            assert_eq!(same_contract(own, theirs), same, "{own} {theirs}");
        }
        assert!(other(Product::Wmh, "0.9", "0.8").ends_with("WMH を更新する"));
        assert!(other(Product::Kbp, "0.9", "0.10").ends_with("ACZ を更新する"));
    }
}
