//! `acz setup`（docs/DETAIL.md 12章「初めの設定」）。画面と同じ順を、端末で進める。動いているサーバーの、端末の口を呼ぶ。
//!
//! 済んだかは、残した印ではなく、今の様子から決める。途中でやめても、もう一度実行すれば、続きから行える。
//! 引数で渡さなかったものは、尋ねる。製品をつなぐのは利用者が決めることなので、尋ねてから行う。

use std::io::{BufRead, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use acz_store::{Source as _, SystemSource, Ulid, settings};
use serde_json::{Value, json};

use crate::terminal::{Refused, person_only, places};

/// 端末の口の初め。`sky/local.key`（データがまだない間は `setup.key`）の鍵で呼ぶ。
pub const SETUP_PATH: &str = "/terminal/v1/setup";

const USAGE: &str = "使い方: acz setup [--data <データの根元>] [--path <データを置く場所>] [--accept-synced] \
                     [--name <あなたの名前>] [--person <wmh:actor/…>] [--provider claude|codex|agy]";

/// データの作成、担当の登録、CLIの確かめが終わるまで待つ時間
const LIMIT: Duration = Duration::from_secs(300);
/// データを作った後、サーバーがふつうの状態に移るまで待つ時間
const MOVING: Duration = Duration::from_secs(90);

const PRODUCTS: [(&str, &str); 2] = [("wmh", "WMH"), ("kbp", "KBP")];
const PROVIDERS: [(&str, &str, &str); 3] = [
    ("claude", "Claude", "claude auth login"),
    ("codex", "Codex", "codex login"),
    ("agy", "agy", "agy login"),
];

#[derive(Default)]
struct Wish {
    data: Option<PathBuf>,
    path: Option<PathBuf>,
    accept_synced: bool,
    name: Option<String>,
    person: Option<String>,
    provider: Option<String>,
}

fn wish(args: &[String]) -> Option<Wish> {
    let mut wish = Wish::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--accept-synced" {
            wish.accept_synced = true;
            continue;
        }
        let value = args.next().filter(|value| !value.is_empty())?;
        let twice = match arg.as_str() {
            "--data" => wish.data.replace(value.into()).is_some(),
            "--path" => wish.path.replace(value.into()).is_some(),
            "--name" => wish.name.replace(value.clone()).is_some(),
            "--person" => wish.person.replace(value.clone()).is_some(),
            "--provider" if PROVIDERS.iter().any(|one| one.0 == value) => {
                wish.provider.replace(value.clone()).is_some()
            }
            _ => return None,
        };
        if twice {
            return None;
        }
    }
    Some(wish)
}

pub fn run(args: &[String]) -> ExitCode {
    let done = setup(args, &mut std::io::stdin().lock());
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{}: {}", why.0, why.1);
            why.exit().into()
        }
    }
}

fn setup(args: &[String], input: &mut dyn BufRead) -> Result<(), Refused> {
    person_only("初めの設定は、利用者だけ。利用者が、自分の端末で `acz setup` を実行する")?;
    let wish = wish(args).ok_or_else(|| Refused("invalid_input", USAGE.into()))?;
    let server = Server {
        data: wish.data.clone(),
    };
    let mut flow = Flow {
        server,
        wish,
        input,
        typed: None,
    };
    flow.data()?;
    flow.wmh()?;
    flow.kbp()?;
    flow.providers()?;
    flow.rest()
}

/// サーバーが断ったわけ
struct Said {
    code: String,
    message: String,
    needs: Vec<String>,
}

enum Failed {
    /// 呼べなかった。サーバーがないか、移る途中
    Unreached,
    Said(Said),
}

impl From<Failed> for Refused {
    fn from(failed: Failed) -> Self {
        match failed {
            Failed::Unreached => {
                let say = "サーバーが動いていない。先に `acz-server` を起動する";
                Self("unavailable", say.into())
            }
            Failed::Said(said) => {
                let code = [
                    "invalid_input",
                    "unsupported",
                    "busy",
                    "unavailable",
                    "internal",
                    "not_found",
                    "conflict",
                    "needs_person",
                ];
                let code = code.into_iter().find(|one| *one == said.code);
                Self(code.unwrap_or("blocked"), said.message)
            }
        }
    }
}

struct Server {
    /// `--data` で渡されたもの
    data: Option<PathBuf>,
}

impl Server {
    /// `path` は、[`SETUP_PATH`] の後ろ。鍵は毎回読む。データができると、`setup.key` から `local.key` に替わる
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Failed> {
        let refused = |why: Refused| {
            Failed::Said(Said {
                code: why.0.into(),
                message: why.1,
                needs: vec![],
            })
        };
        // 場所は毎回決め直す。初めは `cosmos.toml` がなく、データを作ると決まる
        let places = places(self.data.clone()).map_err(|error| refused(error.into()))?;
        let port = settings(&places.config.at);
        let port = port.map_err(|error| refused(error.into()))?.port;
        let key = std::fs::read_to_string(places.config.at.join("setup.key"))
            .or_else(|_| std::fs::read_to_string(places.data.at.sky().join("local.key")));
        let key = key.map_err(|_| Failed::Unreached)?;
        // 鍵を、別の所へ回させない
        let agent = ureq::AgentBuilder::new().redirects(0).build();
        let url = format!("http://127.0.0.1:{port}{SETUP_PATH}{path}");
        let request = agent
            .request(method, &url)
            .timeout(LIMIT)
            .set("Authorization", &format!("Bearer {}", key.trim()));
        let answer = match body {
            None => request.call(),
            Some(body) => request
                .set("Content-Type", "application/json")
                .send_string(&body.to_string()),
        };
        match answer {
            Ok(answer) => {
                let unread = |_| refused(Refused("internal", "サーバーの返事を読めない".into()));
                answer.into_json().map_err(unread)
            }
            Err(ureq::Error::Status(status, answer)) => {
                let body: Value = answer.into_json().unwrap_or_default();
                let text = |name: &str| body[name].as_str().map(str::to_owned);
                let needs = body["needs"].as_array().into_iter().flatten();
                Err(Failed::Said(Said {
                    code: text("error").unwrap_or_default(),
                    message: text("message")
                        .unwrap_or_else(|| format!("サーバーが断った（HTTP {status}）")),
                    needs: needs
                        .filter_map(|one| one.as_str().map(str::to_owned))
                        .collect(),
                }))
            }
            Err(ureq::Error::Transport(_)) => Err(Failed::Unreached),
        }
    }

    fn get(&self, path: &str) -> Result<Value, Failed> {
        self.call("GET", path, None)
    }

    /// [`Self::send`] と同じ。行われたか分からない返事なら、同じ操作IDと内容で送り直す
    fn resend(&self, path: &str, mut body: Value) -> Result<Value, Failed> {
        body["operation"] = json!(operation()?);
        for wait in [1, 2, 4] {
            match self.call("POST", path, Some(&body)) {
                Err(Failed::Said(said)) if said.code == "unavailable" || said.code == "busy" => {
                    std::thread::sleep(Duration::from_secs(wait));
                }
                done => return done,
            }
        }
        self.call("POST", path, Some(&body))
    }

    /// 変更の口。操作IDを足して送る
    fn send(&self, method: &str, path: &str, mut body: Value) -> Result<Value, Failed> {
        body["operation"] = json!(operation()?);
        self.call(method, path, Some(&body))
    }
}

fn operation() -> Result<String, Failed> {
    let mut source = SystemSource;
    let mut low = [0u8; 16];
    let random = source.random().map_err(|_| {
        Failed::Said(Said {
            code: "internal".into(),
            message: "乱数を取れない".into(),
            needs: vec![],
        })
    })?;
    low[6..].copy_from_slice(&random);
    let number = u128::from(source.now_ms()) << 80 | u128::from_be_bytes(low);
    Ok(Ulid::from_number(number).to_string())
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

/// 役割の、初めのプロバイダ
fn role_provider(role: &Value) -> &str {
    match text(&role["run"]["provider"]) {
        "" => "プロバイダは決めていない",
        provider => provider,
    }
}

/// 製品一つの様子
fn product<'a>(found: &'a Value, name: &str) -> &'a Value {
    list(&found["products"])
        .find(|one| one["name"] == name)
        .unwrap_or(&Value::Null)
}

struct Flow<'a> {
    server: Server,
    wish: Wish,
    input: &'a mut dyn BufRead,
    /// KBPのデータを作るときに書いた名前。つなぐときに使う
    typed: Option<String>,
}

impl Flow<'_> {
    /// 一行尋ねる。空か、入力の終わりなら `None`
    fn ask(&mut self, question: &str) -> Option<String> {
        self.line(question).filter(|line| !line.is_empty())
    }

    /// 一行尋ねる。入力の終わりなら `None`
    fn line(&mut self, question: &str) -> Option<String> {
        print!("{question}：");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        let read = self.input.read_line(&mut line).ok()?;
        if read == 0 {
            println!();
            return None;
        }
        Some(line.trim().to_owned())
    }

    /// `yes` は、何も書かずに改行したときの答え。入力の終わりは、いつも「いいえ」
    fn confirm(&mut self, question: &str, yes: bool) -> bool {
        print!("{question} [{}]：", if yes { "Y/n" } else { "y/N" });
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if !matches!(self.input.read_line(&mut line), Ok(read) if read > 0) {
            println!();
            return false;
        }
        match line.trim() {
            "" => yes,
            said => matches!(said, "y" | "Y" | "yes"),
        }
    }

    /// 順1
    fn data(&mut self) -> Result<(), Refused> {
        let state = self.server.get("")?;
        if state["ready"] == true {
            println!("データ：{}", text(&state["path"]));
            return Ok(());
        }
        let at = text(&state["path"]).to_owned();
        println!("データがまだない。");
        let given = match self.wish.path.take() {
            Some(path) => Some(path),
            None if state["fixed"] == true => None,
            None => {
                // 答えがないまま、決まった場所に作らない
                let Some(line) = self.line(&format!("データを置く場所（空なら {at}）"))
                else {
                    let say = "置く場所を `--path` で渡すか、端末で答える";
                    return Err(Refused("invalid_input", say.into()));
                };
                (!line.is_empty()).then(|| PathBuf::from(line))
            }
        };
        let given = given.map(|path| std::path::absolute(&path).unwrap_or(path));
        let mut accept = self.wish.accept_synced;
        loop {
            let body = json!({ "path": given, "accept_synced": accept });
            match self.server.call("POST", "/data", Some(&body)) {
                Ok(made) => {
                    println!("データを作った：{}", text(&made["path"]));
                    break;
                }
                Err(Failed::Said(said))
                    if !accept && said.needs.iter().any(|one| one == "accept_synced") =>
                {
                    println!("{}", said.message);
                    if !self.confirm("このまま、そこに置きますか", false) {
                        return Err(Failed::Said(said).into());
                    }
                    accept = true;
                }
                Err(why) => return Err(why.into()),
            }
        }
        // サーバーが、同じ口の番号で、ふつうの状態に移るのを待つ
        let end = Instant::now() + MOVING;
        loop {
            match self.server.get("") {
                Ok(state) if state["ready"] == true => return Ok(()),
                Err(why) if Instant::now() >= end => return Err(why.into()),
                _ if Instant::now() >= end => {
                    let say = "サーバーが、ふつうの状態に移らない";
                    return Err(Refused("unavailable", say.into()));
                }
                _ => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    }

    /// 製品の様子を示して、使えるかを返す
    fn show(found: &Value, name: &str, shown: &str) -> bool {
        let one = product(found, name);
        let linked = if one["linked"] == true {
            "つないでいる"
        } else {
            "つないでいない"
        };
        println!("{shown} {}：{linked}", text(&one["version"]));
        if one["state"] != "fits" {
            let left = match one["linked"] == true {
                true => {
                    "つないだままでは、判断を読めず、毎日の控えにもこの製品の分が欠ける。使わないなら、設定の画面で外す"
                }
                false => "使わないなら、このままでよい",
            };
            println!(
                "  使えない（{}）。{left}。場所が違うときは、acz.toml の [programs] の {name} に書いて、ACZを始め直す",
                text(&one["why"])
            );
            return false;
        }
        if one["data"] == "unknown" {
            println!("  データの様子を確かめられない。少し待って、もう一度実行する");
            return false;
        }
        true
    }

    /// 順2から4の、WMH
    fn wmh(&mut self) -> Result<(), Refused> {
        let found = self.server.get("/products")?;
        let (name, shown) = PRODUCTS[0];
        if !Self::show(&found, name, shown) {
            return Ok(());
        }
        let wmh = product(&found, name);
        if wmh["data"] == "missing" {
            let name = self.wish.name.clone().or_else(|| {
                self.ask("WMHのデータがまだない。WMHで使う、あなたの名前（作らないなら空）")
            });
            let Some(name) = name else {
                return Ok(());
            };
            let body = json!({ "user_name": name });
            self.server.send("POST", "/products/wmh/init", body)?;
            println!("  WMHのデータを作った");
        }
        let linked = wmh["linked"] == true;
        let now = found["user_actor"].as_str();
        let wanted = self.wish.person.as_deref();
        if wmh["automation_lost"] == true && wanted.is_none() {
            println!(
                "  WMHに、ACZの自動処理の担当がいない（WMHを、担当ができる前の控えに戻すと起きる）。このため、WMHの判断を読めない"
            );
            if let Some(user) = now
                && self.confirm("  つなぎ直して、担当を作り直しますか", true)
            {
                let body = json!({ "user_actor": user });
                self.server.send("POST", "/products/wmh/link", body)?;
                println!("  WMHをつなぎ直した");
            }
            return Ok(());
        }
        if linked && wanted.is_none_or(|one| now == Some(one)) {
            return Ok(());
        }
        let people = self.server.get("/products/wmh/people")?;
        let people: Vec<(String, String)> = list(&people["people"])
            .map(|one| (text(&one["ref"]).into(), text(&one["name"]).into()))
            .collect();
        let chosen = match self.wish.person.clone() {
            Some(person) => Some(person),
            None => match &people[..] {
                [] => {
                    println!("  WMHに、活動中の人がいない");
                    None
                }
                [(reference, name)] => {
                    let question = format!("  「{name}」として、WMHをつなぎますか");
                    self.confirm(&question, true).then(|| reference.clone())
                }
                all => {
                    for (at, (reference, name)) in all.iter().enumerate() {
                        println!("  {} {name}（{reference}）", at + 1);
                    }
                    let picked = self.ask("  あなたは、何番ですか（つながないなら空）");
                    let at = picked.and_then(|picked| picked.parse::<usize>().ok());
                    at.and_then(|at| all.get(at.checked_sub(1)?))
                        .map(|one| one.0.clone())
                }
            },
        };
        if let Some(user) = chosen {
            let body = json!({ "user_actor": user });
            self.server.send("POST", "/products/wmh/link", body)?;
            println!("  WMHをつないだ");
        }
        Ok(())
    }

    /// 順2から4の、KBP
    fn kbp(&mut self) -> Result<(), Refused> {
        let found = self.server.get("/products")?;
        let (name, shown) = PRODUCTS[1];
        if !Self::show(&found, name, shown) {
            return Ok(());
        }
        let kbp = product(&found, name);
        let user = found["user_actor"].as_str().map(str::to_owned);
        if kbp["data"] == "missing" {
            let wmh = product(&found, "wmh");
            let shared = wmh["state"] == "fits" && wmh["data"] == "ready";
            let body = match &user {
                Some(user) if shared => Some(json!({ "user_actor": user })),
                None if shared => {
                    println!("  先にWMHをつなぐと、KBPのデータを作れる");
                    None
                }
                _ => {
                    let question =
                        "KBPのデータがまだない。KBPで使う、あなたの名前（作らないなら空）";
                    self.typed = self.wish.name.clone().or_else(|| self.ask(question));
                    self.typed.as_ref().map(|name| json!({ "user_name": name }))
                }
            };
            let Some(body) = body else {
                return Ok(());
            };
            self.server.send("POST", "/products/kbp/init", body)?;
            println!("  KBPのデータを作った");
        }
        let kept = found["kbp_user"].as_str().map(str::to_owned);
        if kbp["automation_lost"] == true {
            println!(
                "  KBPがWMHを読むときに使う、自動処理の担当がWMHにいないので、KBPの判断を読めない（WMHを、担当ができる前の控えに戻すと起きる）"
            );
            self.replace(&found, user.as_deref())?;
        } else if kbp["unsearched"] == true {
            println!("  WMHの報告と文書の読み直しが残っているので、KBPの検索に出ないものがある");
            self.replace(&found, user.as_deref())?;
        }
        if kbp["linked"] == true {
            // KBPだけで使っていた名前が、まだWMHの担当につながっていない
            if user.is_some() && kept.is_some() {
                self.server.send("POST", "/products/kbp/link", json!({}))?;
                println!("  KBPを、WMHの担当でつなぎ直した");
            }
            return Ok(());
        }
        if !self.confirm("  KBPをつなぎますか", true) {
            return Ok(());
        }
        let name = match &user {
            Some(_) => None,
            None => kept
                .or_else(|| self.typed.clone())
                .or_else(|| self.wish.name.clone())
                .or_else(|| self.ask("  KBPで使っている、あなたの名前")),
        };
        let body = match &name {
            Some(name) => json!({ "user_name": name }),
            None => json!({}),
        };
        match self.server.send("POST", "/products/kbp/link", body) {
            Ok(_) => {}
            // WMHの担当があっても、KBPだけで作った領域では、名前が要る
            Err(Failed::Said(said)) if said.needs.iter().any(|one| one == "user_name") => {
                println!("  {}", said.message);
                let asked = self.wish.name.clone();
                let Some(name) = asked.or_else(|| self.ask("  KBPで使っている、あなたの名前"))
                else {
                    return Err(Failed::Said(said).into());
                };
                let body = json!({ "user_name": name });
                self.server.send("POST", "/products/kbp/link", body)?;
            }
            Err(why) => return Err(why.into()),
        }
        println!("  KBPをつないだ");
        Ok(())
    }

    /// KBPがWMHを読むときに使う担当を、付け替える。できなくても、残りの設定は続ける
    fn replace(&mut self, found: &Value, user: Option<&str>) -> Result<(), Refused> {
        // KBPは新しい担当を名乗ってWMHに尋ねるので、WMHの側が先
        if product(found, "wmh")["automation_lost"] == true {
            println!("  先に、WMHをつなぎ直す。その後で、もう一度実行する");
            return Ok(());
        }
        let Some(user) = user else {
            println!("  先にWMHをつなぐ");
            return Ok(());
        };
        let question = match product(found, "kbp")["automation_lost"] == true {
            true => "  つなぎ直して、担当を付け替えますか",
            false => "  もう一度つなぎ直して、読み直しを続けますか",
        };
        if !self.confirm(question, true) {
            return Ok(());
        }
        let body = json!({ "user_actor": user });
        match self.server.resend("/products/kbp/automation", body) {
            Ok(told) if told["unsearched"] == true => println!(
                "  KBPはつなぎ直せた。WMHの報告と文書が検索に出るまで、もう少しかかる。`acz setup` をもう一度実行すると、続ける"
            ),
            Ok(_) => println!("  KBPをつなぎ直した"),
            Err(Failed::Said(said)) => {
                println!("  付け替えられなかった：{}", said.message);
                if said.needs.iter().any(|one| one == "user_actor") {
                    println!(
                        "  端末では、`--person <WMHの担当>` を付けて実行すると、利用者を選び直せる"
                    );
                }
            }
            Err(why) => return Err(why.into()),
        }
        Ok(())
    }

    /// 順5
    fn providers(&mut self) -> Result<(), Refused> {
        println!("プロバイダのCLIを確かめる（AIは呼ばない。数十秒かかることがある）");
        let all = self.server.get("/providers")?;
        let mut usable = vec![];
        for (name, shown, login) in PROVIDERS {
            let one = list(&all["providers"]).find(|one| one["name"] == name);
            let one = one.unwrap_or(&Value::Null);
            if one["found"] != true {
                println!("  {shown}：見つからない");
                continue;
            }
            usable.push(name);
            let state = match text(&one["login"]) {
                "done" => "ログインしている".into(),
                "missing" => format!("ログインしていない。`{login}` を実行する"),
                _ => format!("ログインしているか分からない（{}）", text(&one["why"])),
            };
            println!("  {shown} {}：{state}", text(&one["version"]));
        }
        let profiles = self.server.get("/profiles")?;
        let roles: Vec<&Value> = list(&profiles["profiles"])
            .filter(|one| one["archived"] != true)
            .collect();
        let Some(current) = roles.first().map(|one| role_provider(one)) else {
            return Ok(());
        };
        let chosen = match self.wish.provider.clone() {
            Some(chosen) => Some(chosen),
            None if usable.is_empty() => None,
            None => self.ask(&format!(
                "役割の初めのプロバイダ（{}。空なら今のまま {current}）",
                usable.join("、")
            )),
        };
        let Some(chosen) = chosen else {
            return Ok(());
        };
        if !PROVIDERS.iter().any(|one| one.0 == chosen) {
            let say = "プロバイダは、claude、codex、agy のどれか";
            return Err(Refused("invalid_input", say.into()));
        }
        let state = self.server.get("/state")?;
        let mut changed = 0;
        for role in roles {
            if role["run"]["provider"] == chosen.as_str() {
                continue;
            }
            let mut run = role["run"].clone();
            run["provider"] = json!(chosen);
            // モデルと努力度は、プロバイダごとのもの
            run["model"] = Value::Null;
            run["effort"] = Value::Null;
            let body = json!({
                "name": role["name"], "instructions": role["instructions"], "with_kbp": role["with_kbp"],
                "permissions": role["permissions"], "run": run, "rev": role["rev"], "generation": state["generation"],
            });
            let path = format!("/profiles/{}", text(&role["id"]));
            self.server.send("PATCH", &path, body)?;
            changed += 1;
        }
        if changed > 0 {
            println!("  {changed}件の役割の、初めのプロバイダを {chosen} にした");
        }
        Ok(())
    }

    /// 順6と7は、今の値を示して、直す所を案内する
    fn rest(&mut self) -> Result<(), Refused> {
        let state = self.server.get("/state")?;
        let mode = match text(&state["approval_mode"]) {
            "request_review" => "すべて確認",
            "default" => "危険な操作を確認",
            "auto" => "このPCの中は確認しない",
            "turbo" => "通信も確認しない",
            "full_access" => "必ず確認するもののほかは通す",
            other => other,
        };
        println!("承認モード：{mode}");
        let profiles = self.server.get("/profiles")?;
        println!("役割：");
        for one in list(&profiles["profiles"]).filter(|one| one["archived"] != true) {
            println!("  {}（{}）", text(&one["name"]), role_provider(one));
        }
        println!("  直すのは、画面の「設定」（`acz open`）");
        let workspaces = self.server.get("/workspaces")?;
        let count = list(&workspaces["workspaces"]).count();
        match count {
            0 => println!("作業場所：まだない。`acz open` で画面を開いて、登録する"),
            count => println!("作業場所：{count}件"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arguments_are_read_once_each() {
        let words = |text: &str| -> Vec<String> { text.split(' ').map(Into::into).collect() };
        let read = wish(&words("--name 架空 --accept-synced --provider codex")).unwrap();
        assert_eq!(
            (
                read.name.as_deref(),
                read.accept_synced,
                read.provider.as_deref()
            ),
            (Some("架空"), true, Some("codex"))
        );
        for wrong in ["--name", "--name a --name b", "--provider other", "--yes x"] {
            assert!(wish(&words(wrong)).is_none(), "{wrong}");
        }
    }
}
