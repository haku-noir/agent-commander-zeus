//! 画面のないEdgeで、画面を動かす。DevToolsの口につなぎ、見えているボタンを押し、見えている文を読む。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use acz_fake_provider::harness::{Folder, LIMIT};
use acz_os_platform::{AgentProcess, spawn_agent};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::stream::MaybeTlsStream;
use tokio_tungstenite::tungstenite::{Message, WebSocket, connect};

pub struct Edge {
    line: WebSocket<MaybeTlsStream<std::net::TcpStream>>,
    asked: u64,
    /// 画面が呼んだ場所の全部。
    pub called: Vec<String>,
    /// 画面の中で起きた誤り。
    pub wrong: Vec<String>,
    // 捨てると、子孫ごと止まる。フォルダは、その後に消す
    process: AgentProcess,
    _dir: Folder,
}

fn program() -> Option<PathBuf> {
    let windows = ["ProgramFiles(x86)", "ProgramFiles"].map(|name| {
        let at = std::env::var_os(name).unwrap_or_default();
        Path::new(&at).join("Microsoft/Edge/Application/msedge.exe")
    });
    let others = [
        "/usr/bin/microsoft-edge",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ];
    let mut all = windows.into_iter().chain(others.map(PathBuf::from));
    all.find(|at| at.is_absolute() && at.is_file())
}

/// 組み立てた画面の場所。画面かEdgeがなければ、わけを出して `None`。古ければ落とす。
pub fn web() -> Option<PathBuf> {
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/web");
    let changed = |at: &Path| at.metadata().and_then(|file| file.modified()).ok();
    let built = changed(&web.join("dist/index.html"));
    if built.is_none() || program().is_none() {
        eprintln!("飛ばす: `apps/web` で `npm run build` をしていないか、Edgeがない");
        return None;
    }
    let sources = std::fs::read_dir(web.join("src/desk")).unwrap();
    let newest = sources
        .filter_map(|one| changed(&one.unwrap().path()))
        .max();
    assert!(
        newest <= built,
        "画面が古い。`apps/web` で `npm run build` を行う"
    );
    Some(web.join("dist"))
}

/// 見えているボタンを、書いてある言葉か読み上げの名前で探して押す。ぴったりのボタンがあれば、押せるまで待つ。
/// ぴったりのものがないときだけ、初めが同じものを押す。
const PRESS: &str = "((name) => { const all = [...document.querySelectorAll('button')];
    const words = (one) => one.textContent.trim();
    let same = all.filter((one) => words(one) === name);
    if (!same.length) same = all.filter((one) => one.ariaLabel === name);
    if (!same.length) same = all.filter((one) => !one.disabled && words(one).startsWith(name));
    const found = same.find((one) => !one.disabled);
    found?.click(); return !!found; })";
/// 欄に書くか、選ぶ。選ぶ欄は、その値が現れるまで待つ。
const FILL: &str = "((label, value) => { const found = document.querySelector(`[aria-label='${label}']`);
    if (!found || found.readOnly) return false;
    if (found.tagName === 'SELECT' && ![...found.options].some((one) => one.value === value)) return false;
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(found), 'value').set.call(found, value);
    found.dispatchEvent(new Event(found.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true })); return true; })";

impl Edge {
    pub fn open() -> Self {
        let dir = Folder::new();
        let mut command = Command::new(program().unwrap());
        command
            .args([
                "--headless=new",
                "--remote-debugging-port=0",
                "--no-first-run",
            ])
            .args([
                "--disable-background-networking",
                "--disable-component-update",
            ])
            .args(["--disable-sync", "--disable-extensions", "--disable-gpu"])
            // ブラウザが自分から行うものも含めて、外へは何も送らせない
            .arg("--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1")
            .arg(format!("--user-data-dir={}", dir.path().display()))
            .arg("about:blank")
            // Edgeが作る一時ファイルも、一緒に消す
            .envs(["TEMP", "TMP", "TMPDIR"].map(|name| (name, dir.path())))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let process = spawn_agent(&mut command).unwrap();
        let end = Instant::now() + LIMIT;
        let page = loop {
            assert!(Instant::now() < end, "Edgeが始まらない");
            std::thread::sleep(Duration::from_millis(50));
            let told = std::fs::read_to_string(dir.path().join("DevToolsActivePort"));
            let Some(port) = told
                .ok()
                .and_then(|told| Some(told.lines().next()?.to_string()))
            else {
                continue;
            };
            let all = ureq::get(&format!("http://127.0.0.1:{port}/json/list")).call();
            let all: Option<Vec<Value>> = all.ok().and_then(|all| all.into_json().ok());
            let mut all = all.into_iter().flatten();
            if let Some(page) = all.find(|one| one["type"] == "page") {
                break page["webSocketDebuggerUrl"].as_str().unwrap().to_string();
            }
        };
        let (line, _) = connect(page).unwrap();
        if let MaybeTlsStream::Plain(stream) = line.get_ref() {
            stream.set_read_timeout(Some(LIMIT)).unwrap();
        }
        let mut edge = Self {
            line,
            asked: 0,
            called: vec![],
            wrong: vec![],
            process,
            _dir: dir,
        };
        for what in [
            "Runtime.enable",
            "Log.enable",
            "Network.enable",
            "Page.enable",
        ] {
            edge.ask(what, json!({}));
        }
        edge
    }

    fn ask(&mut self, what: &str, with: Value) -> Value {
        self.asked += 1;
        let ask = json!({ "id": self.asked, "method": what, "params": with });
        self.line.send(Message::text(ask.to_string())).unwrap();
        loop {
            let Message::Text(said) = self.line.read().unwrap() else {
                continue;
            };
            let mut said: Value = serde_json::from_str(&said).unwrap();
            if said["id"] == json!(self.asked) {
                return said["result"].take();
            }
            let (params, text) = (&said["params"], said["params"].to_string());
            match said["method"].as_str().unwrap_or_default() {
                "Network.requestWillBeSent" => {
                    self.called.push(params["request"]["url"].to_string())
                }
                "Network.webSocketCreated" => self.called.push(params["url"].to_string()),
                "Runtime.exceptionThrown" => self.wrong.push(text),
                "Log.entryAdded" if text.contains("Security Policy") => self.wrong.push(text),
                _ => {}
            }
        }
    }

    pub fn go(&mut self, to: &str) {
        self.ask("Page.navigate", json!({ "url": to }));
    }

    pub fn eval(&mut self, script: &str) -> Value {
        let ask = json!({ "expression": script, "returnByValue": true, "awaitPromise": true });
        self.ask("Runtime.evaluate", ask)["result"]["value"].take()
    }

    /// キーを一つ押す。`ctrl` は、Ctrlを押しながら。
    pub fn key(&mut self, key: &str, ctrl: bool) {
        let code = match key {
            "Tab" => 9,
            "Enter" => 13,
            "Escape" => 27,
            _ => panic!("知らないキー: {key}"),
        };
        let held = if ctrl { 2 } else { 0 };
        let mut down = json!({ "type": "keyDown", "key": key, "code": key,
                               "windowsVirtualKeyCode": code, "modifiers": held });
        // ボタンは、文字の入るEnterで押される
        if key == "Enter" && !ctrl {
            down["text"] = json!("\r");
        }
        self.ask("Input.dispatchKeyEvent", down);
        let up = json!({ "type": "keyUp", "key": key, "code": key,
                         "windowsVirtualKeyCode": code, "modifiers": held });
        self.ask("Input.dispatchKeyEvent", up);
    }

    /// 焦点のある欄に、打つ。
    pub fn typing(&mut self, words: &str) {
        self.ask("Input.insertText", json!({ "text": words }));
    }

    /// Tabだけで、`found` が真になる所まで進む。
    #[track_caller]
    pub fn tab_to(&mut self, found: &str) {
        let script = format!("!!(({found}))");
        for _ in 0..100 {
            if self.eval(&script) == json!(true) {
                return;
            }
            self.key("Tab", false);
        }
        panic!("Tabで届かない: {found}\n{}", self.shown());
    }

    /// 画面の幅を変える。
    pub fn width(&mut self, width: u32) {
        let size =
            json!({ "width": width, "height": 800, "deviceScaleFactor": 1, "mobile": false });
        self.ask("Emulation.setDeviceMetricsOverride", size);
    }

    /// `script` が真になるまで待つ。
    #[track_caller]
    pub fn wait(&mut self, script: &str) {
        self.until(script, &format!("!!(({script}))"));
    }

    /// 画面に見えている文の全部。
    pub fn shown(&mut self) -> String {
        let text = self.eval("document.body?.innerText ?? ''");
        text.as_str().unwrap_or_default().into()
    }

    #[track_caller]
    fn until(&mut self, what: &str, script: &str) {
        let end = Instant::now() + LIMIT;
        while self.eval(script) != json!(true) {
            let late = Instant::now() >= end;
            assert!(!late, "{what}\n{}\n{:?}", self.shown(), self.wrong);
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    #[track_caller]
    pub fn press(&mut self, name: &str) {
        self.until(
            &format!("「{name}」を押せない"),
            &format!("{PRESS}({})", json!(name)),
        );
    }

    #[track_caller]
    pub fn fill(&mut self, label: &str, value: &str) {
        let script = format!("{FILL}({}, {})", json!(label), json!(value));
        self.until(&format!("「{label}」に書けない"), &script);
    }

    #[track_caller]
    pub fn see(&mut self, words: &str) {
        let script = format!("document.body.innerText.includes({})", json!(words));
        self.until(&format!("「{words}」が出ない"), &script);
    }

    #[track_caller]
    pub fn miss(&mut self, words: &str) {
        let script = format!("!document.body.innerText.includes({})", json!(words));
        self.until(&format!("「{words}」が消えない"), &script);
    }
}

/// 自分から閉じさせ、終わるのを待つ。いきなり止めると、混んだPCでは、OSの片付けの間、長くファイルをつかむ。
impl Drop for Edge {
    fn drop(&mut self) {
        let close = json!({ "id": 0, "method": "Browser.close" });
        let _ = self.line.send(Message::text(close.to_string()));
        let end = Instant::now() + Duration::from_secs(60);
        while matches!(self.process.child.try_wait(), Ok(None)) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
