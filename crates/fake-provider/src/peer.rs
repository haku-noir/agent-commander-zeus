//! 試験用の偽の `wmh` と `kbp`。設定のフォルダ（`WMH_CONFIG`、`KBP_CONFIG`）にある台本のとおりに答える。
//!
//! 台本は `fake-wmh.json`、`fake-kbp.json`。操作の名前ごとに、答えか、呼ばれた順の答えの並び（足りなければ、最後のもの）を
//! 書く。`<操作> <参照>`、`<操作> <参照> <読む相手>` と書けば、その参照と相手のときだけの答えになる。`<操作> --after <位置>` なら、
//! その位置から読むときだけの答え。`<操作> --dry-run` なら、見るだけのときの答え。
//!
//! 書いていない `version`、`actor add`、`backup create`、`changes`、`links` は、約束どおりに
//! 答える。後の二つは、何もないと答える。
//!
//! `--limit` が約束の上限（`wmh` は200、`kbp` は50）を超えるか、`history` に版の付いた参照を渡せば、台本に関わらず断る。
//!
//! | 項目 | 動き |
//! |---|---|
//! | `data`、`more`、`warnings` | 成功 |
//! | `error` | `[<記号>, <文>]` で断る |
//! | `next` | 断るときの、次にすること |
//! | `raw` | この文字列を、そのまま出す |
//! | `exit` | 終了コード |
//! | `contract` | 約束の版 |
//! | `wait_ms` | 答える前に待つ |
//! | `hang` | 子を起動し、どちらも終わらない。子の番号は `fake-<名前>.child` に書く |
//! | `reads` | 会話の値のファイルに、1件ずつ書き足す |
//! | `asks` | 答える前に、`argv` を `env` で動かす。断られたら、`else` で答える |
//! | `flood` | このバイト数を出す |
//!
//! 呼ばれたことは、`fake-<名前>.calls` に、一回一つのファイルで残す。鍵は書かない。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

const HANGING: &str = "--hang-as-a-child";

/// 台本を置く。
pub fn script(config: &Path, name: &str, script: &Value) {
    std::fs::write(config.join(format!("fake-{name}.json")), script.to_string()).unwrap();
}

/// 呼ばれた順の、`argv`、`input`、`env`（`WMH_`、`KBP_`、`ACZ_` で始まるもの）。
pub fn calls(config: &Path, name: &str) -> Vec<Value> {
    let Ok(all) = std::fs::read_dir(config.join(format!("fake-{name}.calls"))) else {
        return vec![];
    };
    let mut all: Vec<PathBuf> = all.map(|one| one.unwrap().path()).collect();
    all.sort();
    let read = |path: &PathBuf| serde_json::from_slice(&std::fs::read(path).ok()?).ok();
    all.iter().filter_map(read).collect()
}

/// 操作の名前。初めの `--` までの語。参照は入れない。
fn operation(argv: &[String]) -> String {
    let words = argv.iter().take_while(|word| !word.starts_with("--"));
    let words = words.filter(|word| !word.contains(':'));
    words.cloned().collect::<Vec<_>>().join(" ")
}

/// 台本の、どの項目で答えるか。`<操作> <参照> <読む相手>`、`<操作> <参照>`、`<操作>` の順に探す。参照は、操作の後の初めの語。
fn named(script: &Value, operation: &str, argv: &[String]) -> String {
    let mut words = argv.iter().take_while(|word| !word.starts_with("--"));
    let reference = words.find(|word| word.contains(':'));
    let at = argv.iter().position(|word| word == "--for");
    let reader = at.and_then(|at| argv.get(at + 1));
    let one = reference.map(|reference| format!("{operation} {reference}"));
    let both = one
        .as_ref()
        .zip(reader)
        .map(|(one, reader)| format!("{one} {reader}"));
    let after = argv.iter().position(|word| word == "--after");
    let after = after.and_then(|at| argv.get(at + 1));
    let after = after.map(|after| format!("{operation} --after {after}"));
    let dry = argv.iter().any(|word| word == "--dry-run");
    let dry = dry.then(|| format!("{operation} --dry-run"));
    let all = [after, dry, both, one].into_iter().flatten();
    let mut all = all.filter(|key| !script[key].is_null());
    all.next().unwrap_or_else(|| operation.into())
}

/// ほかの製品に尋ねて、答えがあったか。
fn answered(asks: &Value) -> bool {
    let words = asks["argv"].as_array().unwrap().iter();
    let words: Vec<&str> = words.map(|word| word.as_str().unwrap()).collect();
    let mut command = std::process::Command::new(words[0]);
    command.args(&words[1..]);
    for (name, value) in asks["env"].as_object().into_iter().flatten() {
        command.env(name, value.as_str().unwrap());
    }
    acz_os_platform::configure_background(&mut command);
    command.output().unwrap().status.success()
}

fn hang() -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

pub fn run(name: &str) {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().is_some_and(|word| word == HANGING) {
        hang();
    }
    let ours = format!("{}_CONFIG", name.to_uppercase());
    let config = PathBuf::from(std::env::var_os(ours).expect("設定のフォルダが渡されていない"));
    let mut input = String::new();
    let secret = argv.iter().any(|word| word == "--match");
    if secret || argv.iter().any(|word| word == "--input") {
        std::io::stdin().read_to_string(&mut input).unwrap();
    }
    // 消す文字列は、そのままの文字
    let input = match secret {
        true => json!(input),
        false => serde_json::from_str(&input).unwrap_or(Value::Null),
    };
    let operation = operation(&argv);
    let before = calls(&config, name);
    let same = |call: &&Value| call["operation"] == operation.as_str();
    let count = before.iter().filter(same).count();
    let env: serde_json::Map<_, _> = std::env::vars()
        .filter(|(name, _)| {
            let name = name.to_uppercase();
            ["WMH_", "KBP_", "ACZ_"]
                .iter()
                .any(|own| name.starts_with(own))
        })
        .map(|(name, value)| {
            let hidden = name.contains("TOKEN");
            (name, if hidden { "<hidden>".into() } else { value }.into())
        })
        .collect();
    let folder = config.join(format!("fake-{name}.calls"));
    // 試験が片付けた設定フォルダを、遅れて起動した子が作り直さないようにする。
    if let Err(error) = std::fs::create_dir(&folder)
        && !folder.is_dir()
    {
        eprintln!("呼び出しの記録を置けません: {error}");
        std::process::exit(1);
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let call = json!({ "operation": operation, "argv": argv, "input": input, "env": env });
    // 読む側が、書きかけを読まないように
    let file = folder.join(format!("{:030}-{}", now.as_nanos(), std::process::id()));
    std::fs::write(file.with_extension("new"), call.to_string()).unwrap();
    std::fs::rename(file.with_extension("new"), file.with_extension("json")).unwrap();

    let script = std::fs::read(config.join(format!("fake-{name}.json"))).unwrap_or_default();
    let script: Value = serde_json::from_slice(&script).unwrap_or(Value::Null);
    let limit = argv.iter().position(|word| word == "--limit");
    let limit = limit.and_then(|at| argv.get(at + 1)?.parse::<u32>().ok());
    let most = if name == "kbp" { 50 } else { 200 };
    let key = named(&script, &operation, &argv);
    let say = match &script[&key] {
        // 本物と同じに、約束の上限を超えれば、台本に関わらず断る
        _ if limit.is_some_and(|limit| limit > most) => {
            json!({ "error": ["invalid_input", "指定の値の形が違う: --limit"] })
        }
        _ if operation == "history" && argv.get(1).is_some_and(|one| one.contains('@')) => {
            json!({ "error": ["invalid_input", "履歴は、版ごとには分けられない"] })
        }
        Value::Array(all) => all[count.min(all.len() - 1)].clone(),
        Value::Null => usual(name, &operation, &argv),
        one => one.clone(),
    };
    let say = match say["asks"].is_object() && !answered(&say["asks"]) {
        true => say["asks"]["else"].clone(),
        false => say,
    };
    if let Some(wait) = say["wait_ms"].as_u64() {
        std::thread::sleep(Duration::from_millis(wait));
    }
    // 本物と同じに、返すものの参照と値を、会話の値のファイルに書き足す
    let values = std::env::var(format!("{}_AI", name.to_uppercase())).unwrap_or_default();
    if let (Some(reads), Some(file)) = (say["reads"].as_array(), values.strip_prefix('@')) {
        let mut file = std::fs::File::options().append(true).open(file).unwrap();
        for line in reads {
            file.write_all(format!("{line}\n").as_bytes()).unwrap();
        }
    }
    if say["hang"] == true {
        // 標準出力を持ったままの子が残る
        let own = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(own)
            .arg(HANGING)
            .spawn()
            .unwrap();
        let file = config.join(format!("fake-{name}.child"));
        std::fs::write(file, child.id().to_string()).unwrap();
        let _ = child.wait();
        hang();
    }
    let contract = say["contract"].as_str().unwrap_or("0.9");
    let refused = say["error"].as_array();
    let mut all =
        json!({ "contract": contract, "ok": refused.is_none(), "space": "main", "op": null });
    match refused {
        Some(error) => {
            let next = say["next"].as_array().cloned().unwrap_or_default();
            all["error"] = json!({ "code": error[0], "message": error[1], "rule": null,
            "refs": [], "missing": [], "next": next })
        }
        None => {
            all["data"] = say["data"].clone();
            let warnings = say["warnings"].as_array().cloned();
            all["warnings"] = warnings.unwrap_or_default().into();
            let none = json!({ "limited": 0, "withheld": 0, "next": null });
            all["more"] = if say["more"].is_null() {
                none
            } else {
                say["more"].clone()
            };
        }
    }
    let text = match (&say["raw"], say["flood"].as_u64()) {
        (Value::String(raw), _) => raw.clone(),
        (_, Some(size)) => "x".repeat(size as usize),
        _ => all.to_string(),
    };
    let _ = std::io::stdout().write_all(text.as_bytes());
    let usual = i64::from(refused.is_some());
    std::process::exit(say["exit"].as_i64().unwrap_or(usual) as i32);
}

fn usual(name: &str, operation: &str, argv: &[String]) -> Value {
    let data = match operation {
        "version" => json!({ "product": "0.1.0", "contract": "0.9", "schema": 1 }),
        // 同じ操作IDなら、同じ担当
        "actor add" => {
            let at = argv.iter().position(|word| word == "--op").unwrap();
            json!({ "items": [{ "ref": format!("wmh:actor/{}", argv[at + 1]), "state": "active", "made": true }] })
        }
        // 同じ操作IDなら、同じ控え
        "backup create" => {
            let at = argv.iter().position(|word| word == "--op").unwrap();
            json!({ "backup": { "id": argv[at + 1], "at": "2030-04-01T10:40:00.000Z", "by": null, "place": "backups/x",
                "schema": 1, "position": "01QAP30VM0WSGZ9J9NX2JTGCT9:1", "objects": 1 } })
        }
        "changes" => json!({ "position": "試験:1", "items": [] }),
        "links" => match argv.iter().any(|word| word.starts_with("acz:thread/")) && name == "kbp" {
            true => json!({ "results": [{ "items": [] }] }),
            false => json!({ "items": [] }),
        },
        _ => return json!({ "error": ["unsupported", "台本にない"], "exit": 2 }),
    };
    json!({ "data": data })
}
