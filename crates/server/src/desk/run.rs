//! サーバーの始まりから終わりまで。
//!
//! 始める順：設定 → `sky/lock` とDB → 口の番号 → 仲介役の確かめ → 実行係（残ったプロセス、後始末）→ pushの片付け
//! （裏で）→ `sky/local.key` → 受け付け。口の番号までに断れば、データは変わらず、落ちた回数にも数えない。
//!
//! 保存に失敗すると、実行係の全部が止まる（`News::Fatal`）。前のものが全部終わったのを確かめてから、同じプロセスの
//! 中で始め直す。終わらなければ、プロセスを終える。

use std::ffi::OsString;
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use acz_cli::terminal;
use acz_os_platform::{StopRequest, end_children_with_me, on_stop_request, write_private};
use acz_rules::RestartKind;
use acz_runner::News;
use acz_store::{
    DataRoot, Held, Located, Origin, Places, Settings, Started, StoreError, SystemSource, Writer,
    holds, settings,
};
use tokio::runtime::Runtime;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::actors::Registrar;
use super::first;
use super::http::{self, Hub};
use super::keys::new_key;
use super::materials::FromPeers;
use super::peers::{Peers, Product, Setup, Version};
use super::scene::Shared;
use super::setup::{self, Before};
use super::sources::Sources;
use super::talks::Users;
use super::web::Web;
use super::{Desk, Here};

/// この間に、決めた回数まで実行係が止まったら、始め直さずに終える。
const OFTEN: (Duration, usize) = (Duration::from_secs(10 * 60), 3);
/// 受け付けを閉じるとき、答えの途中のものを待つ上限。
pub(super) const LAST_ANSWERS: Duration = Duration::from_secs(5);
/// 端末が閉じられたときに、片付けを待つ上限。この後は、OSがプロセスを止める。
const ENDING: Duration = Duration::from_secs(3);

/// 実行係と、利用者からの知らせ。
pub(super) enum Event {
    Stop(StopRequest),
    /// 準備の状態で、データを作った。
    Made(DataRoot),
    /// 保存できない。実行係の全部が止まった。
    Fatal(String),
}

#[derive(Default)]
struct Args {
    data: Option<PathBuf>,
    create: bool,
    /// 画面のファイルのフォルダ。開発のとき、組み立てた所を直に使う。
    web: Option<PathBuf>,
}

const USAGE: &str =
    "使い方: acz-server [--data <データの根元>] [--create | --web <画面のファイルのフォルダ>]";

fn parse(args: impl Iterator<Item = OsString>) -> Result<Args, String> {
    let (mut parsed, mut args) = (Args::default(), args);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--create") => parsed.create = true,
            Some(name @ ("--data" | "--web")) => {
                let path = args.next().ok_or(USAGE)?;
                let to = match name {
                    "--data" => &mut parsed.data,
                    _ => &mut parsed.web,
                };
                *to = Some(path.into());
            }
            _ => return Err(USAGE.into()),
        }
    }
    Ok(parsed)
}

pub fn main(args: impl Iterator<Item = OsString>) -> ExitCode {
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: impl Iterator<Item = OsString>) -> Result<(), String> {
    let args = parse(args)?;
    let places = terminal::places(args.data).map_err(|error| error.to_string())?;
    if args.create {
        return create(&places.data);
    }
    let settings = settings(&places.config.at).map_err(|error| error.to_string())?;
    serve(places, &settings, find_web(args.web)?)
}

/// 指定がなければ、実行ファイルの隣の `web`。なくても、画面のほかは動く。
fn find_web(given: Option<PathBuf>) -> Result<Web, String> {
    let beside = || std::env::current_exe().map(|own| own.with_file_name("web"));
    let at = given.clone().map_or_else(beside, Ok);
    let read = at.and_then(|at| {
        Web::read(&at).map_err(|error| {
            let say = format!("画面のファイルを読めない: {}: {error}", at.display());
            std::io::Error::other(say)
        })
    });
    match read {
        Ok(web) => Ok(web),
        Err(why) if given.is_some() => Err(why.to_string()),
        Err(why) => {
            eprintln!("{why}。ブラウザでは開けない");
            Ok(Web::default())
        }
    }
}

/// 新しいデータを作る。もうあれば、何もしない。
fn create(data: &Located<DataRoot>) -> Result<(), String> {
    let from = match data.origin {
        Origin::Argument => "--data",
        Origin::Environment => "環境変数 ACZ_DATA",
        Origin::CosmosFile => "cosmos.toml",
        Origin::Os => "OSごとの決まった場所",
    };
    let sky = data.at.sky();
    println!("データを作る場所: {}（{from}）", sky.display());
    if holds(&data.at).is_ok_and(|held| held == Held::Remains) {
        return Err(format!("作れない: {}", setup::lost(&data.at)));
    }
    let made = Writer::create(&data.at, SystemSource).map_err(|error| error.to_string());
    let made = made.and_then(|mut writer| begin_profiles(&mut writer));
    made.map_err(|why| format!("作れない: {why}"))?;
    println!("作った");
    Ok(())
}

/// 初めの共通の指示とProfile。Profileを一度でも作ってあれば、何もしない。
fn begin_profiles(writer: &mut Writer) -> Result<(), String> {
    let begun = writer.begin_profiles(first::INSTRUCTIONS, &first::profiles());
    let begun = begun.map_err(|error| format!("初めのProfileを入れられない: {error}"));
    begun.map(|_| ())
}

fn unopened(data: &DataRoot, error: &StoreError) -> String {
    let sky = data.sky();
    match error {
        StoreError::Busy => format!("{} は、ほかのACZが使っている", sky.display()),
        error => format!("{} を開けない: {error}", sky.display()),
    }
}

/// 口の番号を取る。まだ受け付けないが、来た接続は待たされる。
fn listen(port: u16, name: &str) -> Result<TcpListener, String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port));
    listener.map_err(|error| {
        format!("127.0.0.1:{port} で待ち受けられない。`acz.toml` の `{name}` で変えられる: {error}")
    })
}

fn serve(mut places: Places, settings: &Settings, web: Web) -> Result<(), String> {
    if let Err(error) = end_children_with_me() {
        eprintln!("サーバーが落ちたときに、起動したプロセスが残ることがある: {error}");
    }
    let not_started = |error: std::io::Error| format!("サーバーを始められない: {error}");
    let runtime = Runtime::new().map_err(not_started)?;
    let (tell, events) = channel();
    let asked = tell.clone();
    let ask = move |request| drop(asked.send(Event::Stop(request)));
    on_stop_request(ask).map_err(not_started)?;
    let web = Arc::new(web);
    let mut listeners = vec![];
    // データがまだなければ、できるまで、準備の口だけを出す。口は、そのまま引き継ぐ
    if setup::before(&places)? == Before::Setup {
        let listener = listen(settings.port, "port")?;
        let copy = listener.try_clone().map_err(not_started)?;
        let (web, tell) = (web.clone(), tell.clone());
        let Some(root) = setup::run(&runtime, &places, copy, web, tell, &events)? else {
            return Ok(());
        };
        places.data.at = root;
        listeners.push(listener);
    }
    setup::forget_key(&places.config.at);
    let data = &places.data.at;
    let mut writer = Writer::open(data, SystemSource).map_err(|error| unopened(data, &error))?;
    if listeners.is_empty() {
        listeners.push(listen(settings.port, "port")?);
    }
    if let Some(remote) = &settings.remote {
        listeners.push(listen(remote.port, "remote.port")?);
    }
    let asked = (tell, events);
    let mut server = Server::prepare(&places, settings, web, listeners, runtime, asked)?;
    // データを作った直後に落ちていれば、まだない。始めるのを断るときは何も変えないので、ここまで待つ
    begin_profiles(&mut writer)?;
    let mut writer = Some(writer);
    let mut failed: Vec<Instant> = vec![];
    while let Some(ready) = writer.take() {
        let desk = server.open(ready)?;
        let why = match server.events.recv() {
            Ok(Event::Stop(asked)) => return server.stop(desk, asked),
            Ok(Event::Fatal(why)) => why,
            // `Made` は、準備の状態を抜けた後には届かない
            Ok(Event::Made(_)) | Err(_) => return Err("利用者の求めを受けられない".into()),
        };
        eprintln!("保存できないので、実行係を止めた: {why}");
        let daily = desk.daily.clone();
        let users = server.close(desk);
        // 控えを写している途中は、鍵が外れない
        daily.wait();
        let (within, most) = OFTEN;
        failed.retain(|at| at.elapsed() < within);
        failed.push(Instant::now());
        if failed.len() >= most {
            return Err("続けて保存に失敗したので、終える".into());
        }
        writer = Some(reopen(data, &users, settings.process.exit_limit)?);
    }
    Ok(())
}

/// 前の実行係が全部終わり、鍵が外れるのを待って、開き直す。残っていれば、始め直さない。
fn reopen(data: &DataRoot, before: &Users, limit: Duration) -> Result<Writer, String> {
    let end = Instant::now() + limit;
    loop {
        let why = match before.are_gone() {
            // 前の接続の写しが残っている間も `Busy` になる
            true => match Writer::open(data, SystemSource) {
                Ok(writer) => return Ok(writer),
                Err(error @ StoreError::Busy) => unopened(data, &error),
                Err(error) => return Err(unopened(data, &error)),
            },
            false => "前のpushの検査か送信が、終わらない".into(),
        };
        if Instant::now() >= end {
            return Err(format!("始め直せないので、終える: {why}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 始め直しても替わらないもの。
struct Server<'a> {
    settings: &'a Settings,
    here: Here,
    shared: Shared,
    hub: Hub,
    web: Arc<Web>,
    tell: Sender<Event>,
    events: Receiver<Event>,
    /// 受け付けを始めるまで、ここに置く。このPCの中の口、あればTailscaleの口の順
    listeners: Vec<TcpListener>,
    accepting: Option<Accepting>,
    // 最後に捨てる。答えの途中のものは待たない
    runtime: Option<Runtime>,
}

/// 受け付けと、その間だけ使える `sky/local.key`。
struct Accepting {
    stop: watch::Sender<bool>,
    serving: Vec<JoinHandle<std::io::Result<()>>>,
    _key: LocalKey,
}

/// 端末から画面を開くときの鍵。起動のたびに作り直し、終えるときに消す（11章）。
struct LocalKey(PathBuf);

impl LocalKey {
    fn make(sky: &Path, hub: &Hub) -> std::io::Result<Self> {
        let path = sky.join("local.key");
        let key = new_key().map_err(std::io::Error::other)?;
        write_private(&path, &key)?;
        hub.trust(&key);
        Ok(Self(path))
    }
}

impl Drop for LocalKey {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl<'a> Server<'a> {
    fn prepare(
        places: &Places,
        settings: &'a Settings,
        web: Arc<Web>,
        listeners: Vec<TcpListener>,
        runtime: Runtime,
        (tell, events): (Sender<Event>, Receiver<Event>),
    ) -> Result<Self, String> {
        let not_started = |error: std::io::Error| format!("サーバーを始められない: {error}");

        let data = places.data.at.clone();
        let own = std::env::current_exe().map_err(not_started)?;
        let helper = format!("git-remote-acz{}", std::env::consts::EXE_SUFFIX);
        let helper = own.with_file_name(helper);
        // どちらも、ほかのプログラムを動かして待つ
        let (equipment, shared) = std::thread::scope(|both| {
            let shared = both.spawn(|| Shared::find(&helper, &settings.programs));
            (acz_broker::check_equipment(&data, &helper), shared.join())
        });
        let shared = shared.map_err(|_| "エージェントに渡す `PATH` を決められない")?;
        if !equipment.helper {
            eprintln!("git-remote-acz が働かないので、エージェントの `git push` は失敗する");
        } else if !equipment.hook {
            eprintln!(
                "Gitが送る直前のフックを動かせないので、`pushurl` のあるリポジトリのpushを受けられない"
            );
        }
        let linked = acz_store::Reader::open(&data).map_err(acz_store::TurnError::from);
        let linked = linked.and_then(|reader| reader.linked_products());
        let linked = linked.map_err(|error| format!("つないだ製品を読めない: {error}"))?;
        let linked: Vec<Product> = linked
            .iter()
            .filter_map(|name| Product::named(name))
            .collect();
        let setup = Setup {
            data: data.clone(),
            config: places.config.at.clone(),
            programs: settings.programs.clone(),
            path: shared.path(),
            limit: settings.intervals.call_timeout,
        };
        let peers = Peers::start(setup, &linked).map_err(not_started)?;
        for product in linked {
            if let Version::Other(why) | Version::Unknown(why) = peers.state(product).version {
                eprintln!("{} を使えない: {why}", product.name());
            }
        }
        let screen = format!("127.0.0.1:{}", settings.port);
        let mut screens = vec![screen.clone()];
        let remote = settings.remote.as_ref().map(|remote| remote.origin.clone());
        if let (Some(origin), Some(listener)) = (&remote, listeners.get(1)) {
            // 外から見た名前でも、このPCの中の番号でも、エージェントには呼ばせない
            screens.extend(origin.strip_prefix("https://").map(String::from));
            screens.push(listener.local_addr().map_err(not_started)?.to_string());
        }
        let here = Here {
            data,
            config: places.config.at.clone(),
            url: format!("http://{screen}"),
            screens,
            remote,
            push_broker: equipment.helper,
            push_hook: equipment.hook,
            push_grant: settings.deadlines.push_grant,
            worktrees: settings.worktrees.root.clone(),
            connected: peers.connected(),
            sources: Sources::new(FromPeers::new(peers.clone(), places.data.at.clone())),
            registrar: Registrar::new(peers.clone()),
            peers: Some(peers),
        };
        Ok(Self {
            settings,
            here,
            shared,
            hub: Hub::default(),
            web,
            tell,
            events,
            listeners,
            accepting: None,
            runtime: Some(runtime),
        })
    }

    /// 実行係を始め、受け付けを開く。
    fn open(&mut self, writer: Writer) -> Result<Arc<Desk>, String> {
        let tell = self.tell.clone();
        let news = move |news: News| {
            if let News::Fatal { why } = news {
                let _ = tell.send(Event::Fatal(why));
            }
        };
        let opened = Desk::open(&self.here, &self.shared, self.settings, writer, news);
        let (desk, started) = opened.map_err(|why| format!("実行係を始められない: {why}"))?;
        let desk = Arc::new(desk);
        self.hub.show(Some(desk.clone()));
        if !self.listeners.is_empty() {
            let listeners = std::mem::take(&mut self.listeners);
            let accepting = self.accept(listeners);
            let accepting = accepting.map_err(|error| format!("受け付けを始められない: {error}"));
            self.accepting = Some(accepting?);
        }
        println!("待ち受け: {}", self.here.url);
        if let Some(remote) = &self.here.remote {
            println!("Tailscaleの口: {remote}");
        }
        self.tell_how(&started);
        Ok(desk)
    }

    fn accept(&self, listeners: Vec<TcpListener>) -> std::io::Result<Accepting> {
        let runtime = self.runtime.as_ref();
        let runtime = runtime.ok_or_else(|| std::io::Error::other("もう終えている"))?;
        let key = LocalKey::make(&self.here.data.sky(), &self.hub)?;
        let _inside = runtime.enter();
        let stop = watch::Sender::new(false);
        let remote = self.settings.remote.as_ref();
        let mut apps = vec![http::local(self.hub.clone(), self.web.clone())];
        let remote = remote.map(|to| http::remote(self.hub.clone(), self.web.clone(), to));
        apps.extend(remote);
        let mut serving = vec![];
        for (listener, app) in listeners.into_iter().zip(apps) {
            listener.set_nonblocking(true)?;
            let listener = tokio::net::TcpListener::from_std(listener)?;
            let mut stopped = stop.subscribe();
            let served = axum::serve(listener, app).with_graceful_shutdown(async move {
                let _ = stopped.wait_for(|stopped| *stopped).await;
            });
            serving.push(runtime.spawn(async move { served.await }));
        }
        Ok(Accepting {
            stop,
            serving,
            _key: key,
        })
    }

    fn tell_how(&self, started: &Started) {
        match started.kind {
            RestartKind::Normal => {}
            RestartKind::CrashedTwice => {
                println!("続けて落ちたので、全部の会話を、利用者が確かめるまで止めている");
            }
            RestartKind::Restored => {
                println!("控えから戻したので、全部の会話を、利用者が確かめるまで止めている");
            }
        }
        if !started.broken.is_empty() {
            let count = started.broken.len();
            println!("記録が食い違っている会話が{count}件あるので、止めている");
        }
    }

    /// 実行係を終える。返すのは、まだ使っているものを確かめる口。
    fn close(&self, desk: Arc<Desk>) -> Users {
        self.hub.show(None);
        desk.changes.close();
        let users = desk.talks.users();
        desk.talks.close();
        users
    }

    /// 計画した停止。新しいpushを断り、応答が終わるのを待ってから、受け付けを閉じる。待つ間に届いた入力は保存し、
    /// 起動した後に送る。
    ///
    /// もう一度求められたら、応答をやめさせる。三度目は、終わるのを待たない。
    fn stop(mut self, desk: Arc<Desk>, asked: StopRequest) -> Result<(), String> {
        desk.pushes
            .close("サーバーを止める準備をしているので、起動した後に、もう一度行う");
        let leave = |limit| {
            let now = Instant::now();
            desk.talks.ask(|runner| runner.leave(limit)).unwrap_or(now)
        };
        let mut hurried = asked == StopRequest::Ending;
        let limit = match hurried {
            true => Duration::ZERO,
            false => self.settings.process.planned_stop,
        };
        let mut end = leave(limit);
        if hurried {
            end = end.min(Instant::now() + ENDING);
        } else {
            println!("応答が終わるのを待って止める。もう一度求めると、応答をやめさせて止める");
        }
        let mut lost = None;
        let left = || {
            let wait = Duration::from_millis(100);
            desk.talks.ask(|runner| runner.left(wait)).unwrap_or(0)
        };
        while left() > 0 && Instant::now() < end {
            match self.events.try_recv() {
                Ok(Event::Stop(StopRequest::Ending)) => {
                    leave(Duration::ZERO);
                    end = end.min(Instant::now() + ENDING);
                }
                Ok(Event::Stop(StopRequest::Asked)) if hurried => break,
                Ok(Event::Stop(StopRequest::Asked)) => {
                    hurried = true;
                    end = leave(Duration::ZERO);
                }
                Ok(Event::Fatal(why)) => {
                    lost = Some(why);
                    break;
                }
                Ok(Event::Made(_)) | Err(_) => {}
            }
        }
        if let (Some(accepting), Some(runtime)) = (self.accepting.take(), &self.runtime) {
            desk.changes.close();
            accepting.stop.send_replace(true);
            let last = async {
                for one in accepting.serving {
                    let _ = one.await;
                }
            };
            let _ = runtime.block_on(async { tokio::time::timeout(LAST_ANSWERS, last).await });
        }
        self.close(desk);
        // 止める間に失敗したものは、ここまでに届いている
        let late = self.events.try_iter().find_map(|event| match event {
            Event::Fatal(why) => Some(why),
            Event::Stop(_) | Event::Made(_) => None,
        });
        match lost.or(late) {
            None => Ok(()),
            Some(why) => Err(format!("止める間に、保存できなくなった: {why}")),
        }
    }
}

impl Drop for Server<'_> {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}
