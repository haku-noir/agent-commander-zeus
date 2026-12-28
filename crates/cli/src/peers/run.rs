//! 一回の呼び出し。起動して、入力を渡し、返事を読み、終わらなければ止める。

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use acz_os_platform::spawn_helper;
use serde_json::Value;

use super::link::Program;
use super::{Call, Failed, Product, Reply, Setup, json, same_contract};
use crate::redact::Word;

/// 読む返事の大きさの上限（バイト）。
const MOST: u64 = 16 << 20;
/// 返事を閉じた相手が、終わるまで待つ時間。`until` を、これだけ過ぎることがある。
const CLOSING: Duration = Duration::from_millis(200);
/// 使う領域。
const SPACE: &str = "main";
/// 引き継がない環境変数の始まり。名乗り、読む相手、値のファイル、発端、鍵が入っている。
const OURS: [&str; 3] = ["WMH_", "KBP_", "ACZ_"];

fn command(setup: &Setup, program: &Program, call: Call<'_>) -> Command {
    let mut command = Command::new(&program.path);
    command.args(call.words);
    for (name, value) in [("--as", call.by), ("--for", call.reader)] {
        if let Some(value) = value {
            command.args([name, value]);
        }
    }
    if let Some(op) = call.op {
        command.args(["--op", &op.to_string()]);
    }
    if call.input.is_some() {
        command.args(["--input", "-"]);
    }
    command.args(["--space", SPACE, "--json"]);
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if OURS.iter().any(|ours| upper.starts_with(ours)) {
            command.env_remove(&name);
        }
    }
    // KBPは、WMHとACZを自分で呼ぶ。三つとも、同じ場所を見せる
    for ours in OURS {
        command.env(format!("{ours}DATA"), setup.data.path());
        command.env(format!("{ours}CONFIG"), &setup.config);
        command.env(format!("{ours}SPACE"), SPACE);
    }
    command
        .env("PATH", &setup.path)
        // 作業フォルダにある設定やプログラムに、影響されないようにする
        .current_dir(setup.data.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

pub(super) fn run(
    setup: &Setup,
    product: Product,
    program: &Program,
    call: Call<'_>,
    secret: Option<&Word>,
) -> Result<Reply, Failed> {
    let name = product.name();
    let input = call.input.map(Value::to_string);
    // 渡し終えたら、写しも上書きされる
    let secret = secret.cloned();
    if Instant::now() >= call.until {
        return Err(Failed::NotCalled(format!(
            "{name} を呼ぶ時間が残っていない"
        )));
    }
    let started = spawn_helper(&mut command(setup, program, call));
    // わけに場所が入るので、種類だけを出す
    let started = started.map_err(|_| Failed::NotCalled(format!("{name} を起動できない")))?;
    let (mut child, group) = started;
    let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
    // 読まずに終わる相手に書くと、待たされることがある
    std::thread::spawn(move || {
        let Some(mut stdin) = stdin else {
            return;
        };
        let given = input.as_deref().or(secret.as_ref().map(Word::text));
        let _ = stdin.write_all(given.unwrap_or_default().as_bytes());
    });
    let (tell, told) = channel();
    std::thread::spawn(move || {
        let mut all = vec![];
        let read = stdout.map(|out| out.take(MOST + 1).read_to_end(&mut all));
        let _ = tell.send(matches!(read, Some(Ok(_))).then_some(all));
    });
    let left = call.until.saturating_duration_since(Instant::now());
    let heard = told.recv_timeout(left);
    let mut exit = None;
    if heard.is_ok() {
        // 返事を閉じてから、終わるまで。返事の途中で止まったものと、見分ける
        let until = call.until.max(Instant::now() + CLOSING);
        while exit.is_none() && Instant::now() < until {
            exit = child.try_wait().ok().flatten();
            if exit.is_none() {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
    if let Some(group) = group {
        let _ = group.stop();
    }
    if exit.is_none() {
        // 止めたものが消えるまでは、混んでいると時間がかかる。待つ人を、上限より長く待たせない
        std::thread::spawn(move || child.wait());
    }
    let unknown = |why: &str| Failed::Unknown(format!("{name} の返事{why}"));
    let all = heard.map_err(|_| unknown("が、決めた時間に届かない"))?;
    let all = all.filter(|all| all.len() as u64 <= MOST);
    let all = all.ok_or_else(|| unknown("が、大きすぎるか、途中で切れた"))?;
    let exit = exit.and_then(|exit| exit.code());
    parse(product, call, &all, exit).ok_or_else(|| unknown("を読めない"))?
}

/// 同じ操作を、端末で打つ形と、そのときの中身の書き方。画面で入れた値は写さない（断った文字列を、残さない）。
fn by_terminal(product: Product, call: Call<'_>) -> String {
    let quoted = |word: &str| match word.contains(char::is_whitespace) {
        true => format!("\"{word}\""),
        false => word.to_owned(),
    };
    let mut line = vec![product.name().to_owned()];
    let mut words = call.words.iter();
    while let Some(word) = words.next() {
        match *word {
            // 画面から送ったことと、試すだけの指定は、端末で行うものではない
            "--channel" => drop(words.next()),
            "--dry-run" => {}
            word => line.push(quoted(word)),
        }
    }
    line.extend(call.by.map(|by| format!("--as {}", quoted(by))));
    let input = call.input.and_then(Value::as_object);
    let keys: Vec<String> = input
        .into_iter()
        .flat_map(|input| input.keys().map(|key| format!("\"{key}\": …")))
        .collect();
    if !keys.is_empty() {
        line.push("--input input.json".into());
    }
    line.push("--secret-checked".into());
    let mut said = format!("端末で `{}` として行う", line.join(" "));
    if !keys.is_empty() {
        let keys = keys.join(", ");
        said = format!("{said}。input.json は {{{keys}}} の形で、画面で入れた内容を書く");
    }
    said
}

/// 約束の形でなければ `None`。
fn parse(
    product: Product,
    call: Call<'_>,
    text: &[u8],
    exit: Option<i32>,
) -> Option<Result<Reply, Failed>> {
    let mut all = json::read(text)?;
    let contract = all["contract"].as_str()?;
    let own = crate::contract();
    if !same_contract(&own, contract) {
        let why = super::other(product, &own, contract);
        return Some(Err(Failed::OtherVersion(why)));
    }
    // 領域が決まる前に断ったときは `null`
    if !all["space"].is_null() && all["space"] != SPACE {
        return None;
    }
    match (all["ok"].as_bool()?, exit?) {
        (true, 0) => Some(Ok(Reply {
            data: all["data"].take(),
            warnings: all["warnings"].take(),
            more: all["more"].take(),
        })),
        (false, 1..) => {
            let error = &all["error"];
            let code = error["code"].as_str()?.into();
            let mut message = error["message"].as_str()?.to_owned();
            // 次にすることが `init` なら、DBがまだない
            let next = error["next"].as_array();
            if next.is_some_and(|all| all.iter().any(|one| one == "init")) {
                return Some(Err(Failed::NoData(message)));
            }
            // 画面には、確かめたと伝える所がない。端末での行い方を足す
            let mut all = next.into_iter().flatten().filter_map(Value::as_str);
            if all.any(|one| one.ends_with("--secret-checked")) {
                let how = by_terminal(product, call);
                message = format!("{message}（秘密でなければ、{how}）");
            }
            Some(Err(Failed::Refused { code, message }))
        }
        // 答えと終わり方が合わない
        _ => None,
    }
}
