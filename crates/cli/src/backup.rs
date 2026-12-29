//! `acz backup` と `acz export`（docs/DETAIL.md 11章「控え、復元、書き出し」）。
//!
//! 組に入っているWMHとKBPの控えを確かめて戻すのは、[`together`]。
//!
//! 控え、確かめ、書き出しは、サーバーが止まっていれば鍵を取って直に行い、動いていれば頼む。**断りの文と知らせは、
//! どちらも [`carry_out`] で作る。** 戻すのは、サーバーを止めてから、この端末で行う。一覧は、読むだけなので、鍵を取らない。
//!
//! どれも、利用者本人の操作。エージェントの環境からは `needs_person` で断る。

use std::io::{BufRead, IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use acz_os_platform::is_process_alive;
use acz_store::{
    BackupAsked, BackupFault, BackupInfo, Backups, DataRoot, Database, EXPORT_NOTICE, ExportError,
    Exported, Places, Previous, Reader, Reapplied, RestoreDone, RestoreFrom, RestoreHold, Restored,
    Restoring, StoreError, SystemSource, Ulid, Writer, backup_record, backups, backups_apart,
    data_form,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::args::Args;
use crate::ask::{Warning, knows_space, symbol, tell_op};
use crate::peers::{Peers, Product};
use crate::reply::{SPACE, contract, done, no_more};
use crate::sets::{self, Lack};
use crate::terminal::{Refused, Unanswered, person_only, places, post};

mod together;

use together::{Callers, Chosen, Part, chosen};

/// 控えと書き出しを頼む口。`sky/local.key` の鍵で呼ぶ。
pub const DATA_PATH: &str = "/terminal/v1/data";
/// 大きなDBでも、写し終えるまで待つ。
const LIMIT: Duration = Duration::from_secs(60 * 60);
/// `--input` で受け取る大きさ。
const LONGEST: u64 = 64 * 1024;

const USAGE: &str = "使い方:
  acz backup create [--as <担当の参照>] [--op <操作ID>]
  acz backup list
  acz backup verify <控えの番号>
  acz backup restore <控えの番号> [--as <担当の参照>] [--dry-run] [--accept-loss] [--op <操作ID>] [--only wmh,kbp,acz]
  acz backup restore --place <控えの本体のファイル> …   ほかの場所へ写した控えから戻す
  acz export --to <まだないフォルダ> [--as <担当の参照>] [--op <操作ID>]
`--as` を省けるのは、利用者の担当が決まっていないACZ（WMHにつないでいない）だけ。
どれにも [--space main] [--data <データの根元>] [--json] を付けられる。
`--input <ファイル>` か `--input -` で、`to`、`backup`、`place`、`accept_loss` をJSONで渡すこともできる。
  --dry-run       戻さずに、何が起きるかを見る。`verify` は、控えが壊れていないかだけを見て、戻せるかまでは試さない
  --accept-loss   控えの後に消したものと、送れなくしたものが、すべては分からないまま戻す
  --only          戻す製品。WMHかKBPの控えも入っている組では、省けない。ほかの場所の控えからは、ACZだけ
戻すのは、サーバーを止めてから行う。";

/// サーバーに頼む中身。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "what", rename_all = "snake_case", deny_unknown_fields)]
pub enum Ask {
    Create {
        operation: String,
        by: Option<String>,
    },
    Verify {
        backup: String,
    },
    Export {
        operation: String,
        by: Option<String>,
        to: PathBuf,
    },
}

/// 答え。断るときも、この形で返す。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Done {
        data: Value,
        warnings: Vec<Warning>,
    },
    Refused {
        code: String,
        message: String,
        /// 足りないか、直す項目。
        missing: Vec<Missing>,
        /// 続けて行うとよい操作。
        next: Vec<String>,
    },
}

/// 足りないか、直す項目の名前と説明（共通の約束の1章）。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Missing {
    pub field: String,
    pub message: String,
}

/// 項目が足りないときの断り。
fn lacking(field: &str, message: &str) -> Reply {
    Reply::Refused {
        code: "invalid_input".into(),
        message: format!("{message}\n{USAGE}"),
        missing: vec![Missing {
            field: field.into(),
            message: message.into(),
        }],
        next: vec![],
    }
}

/// `--as` がない。
fn no_actor() -> Reply {
    lacking("as", "`--as` で、操作する人の担当を書く")
}

fn refused(code: &str, message: impl Into<String>) -> Reply {
    Reply::Refused {
        code: code.into(),
        message: message.into(),
        missing: vec![],
        next: vec![],
    }
}

fn told(data: Value) -> Reply {
    Reply::Done {
        data,
        warnings: vec![],
    }
}

/// 書き込みの口を使う所。サーバーでは実行係、止まっていれば自分で開いた口。
pub trait Holder {
    /// `None` なら、サーバーを始めているか、止めている途中。
    fn writer<T>(&mut self, work: impl FnOnce(&mut Writer) -> T) -> Option<T>;

    /// 作った控えに、つないだ製品の控えを足して組にする。欠けた製品を返す。欠けても、ACZの控えは使える
    fn join(&mut self, info: BackupInfo) -> (BackupInfo, Vec<Lack>);
}

/// 自分で開いた口と、WMHとKBPを呼ぶ部品。つないでいなければ `None`
struct Direct(Writer, Option<Peers>, DataRoot);

impl Holder for Direct {
    fn writer<T>(&mut self, work: impl FnOnce(&mut Writer) -> T) -> Option<T> {
        Some(work(&mut self.0))
    }

    fn join(&mut self, info: BackupInfo) -> (BackupInfo, Vec<Lack>) {
        let Some(peers) = &self.1 else {
            return (info, vec![]);
        };
        let backups = self.0.backups();
        let by = |product: Product| {
            let reader = Reader::open(&self.2).ok()?;
            reader.acting_automation(product.name()).ok().flatten()
        };
        let linked: Vec<Product> = Product::ALL
            .into_iter()
            .filter(|one| peers.connected().is_linked(one.name()))
            .collect();
        sets::join(peers, &backups, info.clone(), &linked, &by).unwrap_or((info, vec![]))
    }
}

/// サーバーがないときに、つないだ製品を呼ぶ部品。
fn peers_of(config: &Path, root: &DataRoot) -> Option<Peers> {
    let linked = Reader::open(root).ok()?.linked_products().ok()?;
    let linked: Vec<Product> = linked
        .iter()
        .filter_map(|name| Product::named(name))
        .collect();
    Peers::alone(config, root, &linked)
}

/// 頼まれたことを行う。`user` は、設定に結んである利用者の担当。`fault` は、保存の失敗を記録する口。
/// 写すのは、書き込みの口を放してから行うので、その間も会話は続けられる。
pub fn carry_out(
    ask: Ask,
    user: Option<&str>,
    holder: &mut impl Holder,
    fault: &dyn Fn(&StoreError),
) -> Reply {
    let done = match ask {
        Ask::Create { operation, by } => create(&operation, by.as_deref(), user, holder),
        Ask::Verify { backup } => verify(&backup, holder),
        Ask::Export { operation, by, to } => export(&operation, by.as_deref(), &to, user, holder),
    };
    answered(done, fault)
}

fn answered(done: Result<Reply, Why>, fault: &dyn Fn(&StoreError)) -> Reply {
    done.unwrap_or_else(|why| match why {
        Why::Say(reply) => reply,
        Why::Store(error) => {
            fault(&error);
            refused(error.code(), stored(&error))
        }
        Why::Stopping => refused("unavailable", "サーバーを始めているか、止めている途中"),
    })
}

enum Why {
    Say(Reply),
    Store(StoreError),
    Stopping,
}

impl From<StoreError> for Why {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// 操作IDと、操作する人。
fn who(operation: &str, by: Option<&str>, user: Option<&str>) -> Result<Ulid, Why> {
    let op = operation
        .parse()
        .map_err(|_| Why::Say(refused("invalid_input", "`--op` は、26文字のULIDで書く")))?;
    actor(by, user).map_err(Why::Say)?;
    Ok(op)
}

/// `user` は、設定に結んである利用者の担当。決まっていないときだけ、`by` を省ける。
fn actor(by: Option<&str>, user: Option<&str>) -> Result<(), Reply> {
    let Some(by) = by else {
        return match user {
            Some(_) => Err(no_actor()),
            None => Ok(()),
        };
    };
    let named = by.strip_prefix("wmh:actor/");
    if named.and_then(|id| id.parse::<Ulid>().ok()).is_none() {
        let say = "`--as` は、`wmh:actor/<26文字のULID>` の形で書く";
        return Err(refused("invalid_input", say));
    }
    if user.is_some_and(|user| user != by) {
        let say = "行えるのは、設定に結んである利用者だけ。`--as` に、その担当を書く";
        return Err(refused("not_permitted", say));
    }
    Ok(())
}

fn create(
    operation: &str,
    by: Option<&str>,
    user: Option<&str>,
    holder: &mut impl Holder,
) -> Result<Reply, Why> {
    let op = who(operation, by, user)?;
    let asked = holder.writer(|writer| writer.backup_asked(op, by));
    let info = match asked.ok_or(Why::Stopping)?? {
        BackupAsked::New(backup) => backup.finish()?,
        BackupAsked::Before(info) => *info,
    };
    let (info, lacks) = holder.join(info);
    let lack = |one: &Lack| Warning {
        code: "backup_failed".into(),
        message: together::lack(one),
        reference: None,
    };
    Ok(Reply::Done {
        data: json!({ "backup": shown(&info) }),
        warnings: lacks.iter().map(lack).collect(),
    })
}

fn verify(id: &str, holder: &mut impl Holder) -> Result<Reply, Why> {
    let checker = holder.writer(|writer| writer.backups());
    check(id, &checker.ok_or(Why::Stopping)?)
}

fn check(id: &str, checker: &Backups) -> Result<Reply, Why> {
    let number = id
        .parse::<Ulid>()
        .map_err(|_| Why::Say(refused("invalid_input", "控えの番号は、26文字のULIDで書く")))?;
    let problems = match checker.verify(number) {
        Ok(0) => Ok(vec![]),
        // 欠けている結果があっても、控えからは戻せる
        Ok(lost) => Ok(vec![format!(
            "大きなツールの結果の全文が{lost}件、欠けているか壊れている"
        )]),
        Err(StoreError::BackupUnusable(fault)) => Err(fault),
        Err(StoreError::NoBackup) => {
            return Err(Why::Say(refused("not_found", "この番号の控えはない")));
        }
        Err(error) => return Err(error.into()),
    };
    let listed = checker.list()?.into_iter().find(|one| one.id == number);
    let backup = match listed.map(|one| one.info) {
        Some(Ok(info)) => shown(&info),
        _ => json!({ "id": id, "place": place_of(id) }),
    };
    let good = problems.is_ok();
    let problems = problems.unwrap_or_else(|fault: BackupFault| vec![fault.to_string()]);
    Ok(told(
        json!({ "backup": backup, "good": good, "problems": problems }),
    ))
}

fn export(
    operation: &str,
    by: Option<&str>,
    to: &Path,
    user: Option<&str>,
    holder: &mut impl Holder,
) -> Result<Reply, Why> {
    let op = who(operation, by, user)?;
    let refuse = |error: ExportError| match error {
        ExportError::Store(error) => Why::Store(error),
        error => Why::Say(Reply::Refused {
            code: error.code().into(),
            message: error.to_string(),
            missing: vec![Missing {
                field: "to".into(),
                message: error.to_string(),
            }],
            next: vec![],
        }),
    };
    let started = holder.writer(|writer| {
        if let Some(before) = writer.exported_before(op, to, by)? {
            return Ok(Err(before));
        }
        writer.start_export(to).map(Ok)
    });
    let done = match started.ok_or(Why::Stopping)?.map_err(refuse)? {
        Ok(exporting) => exporting.for_op(op, by).finish().map_err(refuse)?,
        Err(before) => before,
    };
    Ok(told(written(&done)))
}

fn written(done: &Exported) -> Value {
    json!({
        "place": done.place,
        "at": done.at,
        "schema": data_form(),
        "objects": done.counts.values().sum::<u64>(),
        // ACZの書き出しはフォルダなので、大きさと照合値は、中の `acz.jsonl` のもの
        "bytes": done.bytes,
        "sha256": done.sha256,
        "counts": done.counts,
        "results": done.results,
        "attachments": done.attachments,
        "lost": done.lost,
        "notice": EXPORT_NOTICE,
    })
}

fn place_of(id: &str) -> String {
    format!("backup/{id}.sqlite3.gz")
}

/// 控えの一件。場所は、データの根元の `sky/` から見たもの。
fn shown(info: &BackupInfo) -> Value {
    let count = |table: &str| info.counts.get(table).copied().unwrap_or(0);
    let mut shown = json!({
        "id": info.id,
        "at": info.at,
        "by": info.by,
        "place": place_of(&info.id),
        "schema": info.form,
        "position": format!("{}:{}", info.generation, info.position),
        "objects": info.counts.values().sum::<u64>(),
        "reason": info.reason,
        "threads": count("threads"),
        "turns": count("turns"),
    });
    let theirs = together::listed(info);
    if !theirs.is_empty() {
        shown["products"] = theirs.into();
    }
    shown
}

/// 控えの一覧。新しい順。
fn list(root: &DataRoot) -> Result<Value, StoreError> {
    let (mut good, mut unusable) = (vec![], vec![]);
    for one in backups(root)?.into_iter().rev() {
        match one.info {
            Ok(info) => good.push(shown(&info)),
            Err(fault) => {
                let id = one.id.to_string();
                let place = place_of(&id);
                unusable.push(json!({ "id": id, "place": place, "problem": fault.to_string() }));
            }
        }
    }
    Ok(json!({ "backups": good, "unusable": unusable }))
}

/// DBの誤りの文には、場所や中身が入り得るので、決まった文の誤りのほかは、記号ごとの文にする。
fn stored(error: &StoreError) -> String {
    use StoreError as E;
    match error {
        E::Busy => "ほかの操作がデータを使っている。時間を置いて、もう一度行う".into(),
        E::Restoring
        | E::Missing
        | E::Damaged
        | E::NotAcz
        | E::TooNew { .. }
        | E::OldForm
        | E::OpMismatch
        | E::NumbersUsedUp
        | E::ClockBehind
        | E::BackupRunning
        | E::NoBackup
        | E::BackupUnusable(_)
        | E::InUse
        | E::LossNotAccepted(_)
        | E::NotRestored(_)
        | E::Contradicted(_) => error.to_string(),
        _ => match error.code() {
            "unavailable" => "データを開けない。データの根元の指定を確かめる".into(),
            _ => "終えられなかった。データの置き場所の空きと権限を確かめる".into(),
        },
    }
}

/// `acz backup` か `acz export` の呼び出しなら、行う。
pub fn run(args: &[String]) -> Option<ExitCode> {
    let args = Args::split(args);
    let operation = match args.words.first() {
        Some(&"backup") => args.words.get(1).copied().unwrap_or_default(),
        Some(&"export") => "export",
        _ => return None,
    };
    if args.has("--help") || args.has("-h") {
        println!("{USAGE}");
        return Some(ExitCode::SUCCESS);
    }
    let mut op = None;
    let answer = asked(&args, operation, &mut op).unwrap_or_else(|why| refused(why.0, why.1));
    Some(show(&args, operation, op, answer))
}

fn invalid(say: &str) -> Refused {
    Refused("invalid_input", format!("{say}\n{USAGE}"))
}

/// `op` には、変える操作の操作IDを告げたら入れる。断るときにも返すため。
fn asked(args: &Args<'_>, operation: &str, op: &mut Option<Ulid>) -> Result<Reply, Refused> {
    let changes = matches!(operation, "create" | "restore" | "export");
    if changes && args.value("--op").is_some() {
        tell_op(args, op)?;
    }
    if !knows_space(args) {
        return Err(Refused("unsupported", "領域は `main` だけを扱う".into()));
    }
    person_only("控え、復元、書き出しは、利用者だけが行えます。自分の端末から行ってください")?;
    let (own, words): (&[&str], usize) = match operation {
        "create" => (&["--as", "--op", "--input"], 2),
        "list" => (&[], 2),
        "verify" => (&[], 3),
        "restore" => (
            &[
                "--as",
                "--op",
                "--input",
                "--dry-run",
                "--accept-loss",
                "--place",
                "--only",
            ],
            3,
        ),
        "export" => (&["--as", "--op", "--input", "--to"], 1),
        _ => return Err(invalid("`backup` の後は、create、list、verify、restore")),
    };
    if args.has("--dry-run") && operation != "restore" {
        let say = "`--dry-run` は、`backup restore` だけで使える";
        return Err(Refused("unsupported", say.into()));
    }
    let known = [own, &["--space", "--data", "--json"]].concat();
    args.check(&known, USAGE)?;
    if args.words.len() > words {
        return Err(invalid("余分な語がある"));
    }
    let input = input(args)?;
    let data = args.value("--data").map(PathBuf::from);
    match operation {
        "list" => {
            let root = places(data)?.data.at;
            let listed = list(&root).map_err(|error| Refused(error.code(), stored(&error)))?;
            Ok(told(listed))
        }
        "verify" => {
            let Some(backup) = args.words.get(2) else {
                return Ok(lacking("backup", "控えの番号を書く"));
            };
            let ask = Ask::Verify {
                backup: (*backup).into(),
            };
            let reply = carry(data.clone(), ask)?;
            Ok(with_theirs(&places(data)?, backup, reply))
        }
        "create" => {
            let by = args.value("--as").map(str::to_owned);
            let operation = tell_op(args, op)?.to_string();
            carry(data, Ask::Create { operation, by })
        }
        "export" => {
            let Some(to) = args.value("--to").map(str::to_owned).or(input.to) else {
                return Ok(lacking("to", "`--to` で、書き出し先を書く"));
            };
            // 頼む先は、別のフォルダで動いている
            let to = std::path::absolute(to).map_err(|_| invalid("`--to` を読めない"))?;
            let by = args.value("--as").map(str::to_owned);
            let operation = tell_op(args, op)?.to_string();
            carry(data, Ask::Export { operation, by, to })
        }
        _ => {
            let place = args.value("--place").map(str::to_owned).or(input.place);
            let number = args
                .words
                .get(2)
                .map(|id| (*id).to_owned())
                .or(input.backup);
            if number.is_none() && place.is_none() {
                return Ok(lacking("backup", "控えの番号か `--place` を書く"));
            }
            let from = from(number, place)?;
            let by = args.value("--as");
            let dry = args.has("--dry-run");
            let loss = args.has("--accept-loss") || input.accept_loss;
            let wish = Restoring {
                op: tell_op(args, op)?,
                from: &from,
                by,
                accept_loss: loss,
            };
            let only = args.value("--only");
            let resent = args.value("--op").is_some();
            let screen = !args.has("--json") && std::io::stdin().is_terminal();
            restore(&places(data)?, &wish, only, resent, (dry, screen))
        }
    }
}

/// `--input` の中身。
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Input {
    to: Option<String>,
    backup: Option<String>,
    place: Option<String>,
    accept_loss: bool,
}

fn input(args: &Args<'_>) -> Result<Input, Refused> {
    let Some(from) = args.value("--input") else {
        return Ok(Input::default());
    };
    let mut text = String::new();
    let read = match from {
        "-" => std::io::stdin()
            .lock()
            .take(LONGEST)
            .read_to_string(&mut text),
        file => {
            std::fs::File::open(file).and_then(|file| file.take(LONGEST).read_to_string(&mut text))
        }
    };
    read.map_err(|_| invalid("`--input` を読めない"))?;
    let text = text.trim_start_matches('\u{feff}');
    serde_json::from_str(text).map_err(|_| invalid("`--input` の形が違う"))
}

/// どの控えから戻すか。番号か、ほかの場所の本体のファイルの、どちらか一方。
fn from(number: Option<String>, place: Option<String>) -> Result<RestoreFrom, Refused> {
    let id = |text: &str| {
        text.parse::<Ulid>()
            .map_err(|_| invalid("控えの番号は、26文字のULIDで書く"))
    };
    match (number, place) {
        (Some(number), None) => Ok(RestoreFrom::Here(id(&number)?)),
        (None, Some(place)) => {
            let place = std::path::absolute(place).map_err(|_| invalid("`--place` を読めない"))?;
            let name = place.file_name().and_then(|name| name.to_str());
            let number = name.and_then(|name| name.strip_suffix(".sqlite3.gz"));
            let number = number.ok_or_else(|| {
                invalid("`--place` には、控えの本体（`<番号>.sqlite3.gz`）を書く")
            })?;
            let folder = place.parent().map(Path::to_owned).unwrap_or_default();
            Ok(RestoreFrom::Folder(folder, id(number)?))
        }
        _ => Err(invalid("控えの番号か `--place` の、どちらか一方を書く")),
    }
}

/// 鍵が取れれば直に行い、取れなければ、動いているサーバーに頼む。
fn carry(data: Option<PathBuf>, ask: Ask) -> Result<Reply, Refused> {
    let places = places(data)?;
    let root = &places.data.at;
    let here = match &ask {
        // 控えの確かめは、DBを開かない。DBが壊れているときにこそ要る
        Ask::Verify { backup } => {
            backups_apart(root).map(|checker| answered(check(backup, &checker), &|_| {}))
        }
        _ => match Writer::open(root, SystemSource) {
            Ok(writer) => {
                let user = user(root).map_err(|error| Refused(error.code(), stored(&error)))?;
                let ask = ask.clone();
                let peers = match &ask {
                    Ask::Create { .. } => peers_of(&places.config.at, root),
                    _ => None,
                };
                let mut holder = Direct(writer, peers, root.clone());
                Ok(carry_out(ask, user.as_deref(), &mut holder, &|_| {}))
            }
            Err(error) => Err(error),
        },
    };
    match here {
        Ok(reply) => Ok(reply),
        // サーバーか、ほかの操作が、鍵を持っている
        Err(StoreError::Busy) => post(&places, DATA_PATH, Some(&ask), LIMIT).map_err(|why| {
            let say = match why {
                Unanswered::Said(why) => return why,
                Unanswered::NotRunning => return Refused("busy", stored(&StoreError::Busy)),
                Unanswered::Silent => "サーバーの返事が届かない。行われたか分からない",
            };
            let say = format!("{say}。同じ指定と同じ `--op` で、もう一度行う");
            Refused("unavailable", say)
        }),
        Err(error) => Err(Refused(error.code(), stored(&error))),
    }
}

/// 設定に結んである、利用者の担当。
fn user(root: &DataRoot) -> Result<Option<String>, StoreError> {
    let read = Reader::open(root).map_err(acz_store::OpenError::from);
    match read.and_then(|reader| reader.user_actor()) {
        Ok(user) => Ok(user),
        Err(acz_store::OpenError::Store(error)) => Err(error),
        Err(_) => Err(StoreError::Damaged),
    }
}

/// 控えを確かめた結果に、組の中の、WMHとKBPの分を足す。
fn with_theirs(places: &Places, id: &str, mut reply: Reply) -> Reply {
    let root = &places.data.at;
    let set = id.parse().ok().map(RestoreFrom::Here);
    let set = set.and_then(|from| backup_record(root, &from).ok());
    let all = set.as_ref().map_or(vec![], products_of);
    if let (Reply::Done { data, .. }, Some(set), false) = (&mut reply, &set, all.is_empty())
        && let Some(peers) = Peers::alone(&places.config.at, root, &all)
    {
        let by = |product: Product| acting(root, product);
        let callers = Callers {
            root,
            peers: &peers,
            by: &by,
        };
        data["products"] = callers.check(set).into();
    }
    reply
}

fn products_of(set: &BackupInfo) -> Vec<Product> {
    let all = set.together.iter();
    all.filter_map(|one| Product::named(&one.product)).collect()
}

/// `product` を、利用者として呼ぶときの名乗り。
fn acting(root: &DataRoot, product: Product) -> Option<String> {
    let reader = Reader::open(root).ok()?;
    reader.acting_user(product.name()).ok().flatten()
}

/// `resent` は、操作IDを渡されたか。渡されたら、前の回の続きかもしれない。`asks` なら、見せて確かめてから戻す。
fn restore(
    places: &Places,
    wish: &Restoring<'_>,
    only: Option<&str>,
    resent: bool,
    (dry, asks): (bool, bool),
) -> Result<Reply, Refused> {
    let root = &places.data.at;
    // DBが壊れていても戻せるように、`--as` があれば、読めないときは確かめない。省けるのは、決まっていないと
    // 読めたときだけ
    let checked = match user(root) {
        Ok(user) => actor(wish.by, user.as_deref()),
        Err(_) if wish.by.is_some() => actor(wish.by, None),
        Err(_) => Err(lacking(
            "as",
            "DBを読めず、利用者の担当が決まっているかを確かめられないので、`--as` を省けない",
        )),
    };
    if let Err(reply) = checked {
        return Ok(reply);
    }
    let placed = matches!(wish.from, RestoreFrom::Folder(..));
    let set = match backup_record(root, wish.from) {
        Ok(set) => set,
        // 使えない控えは、ACZの分を戻す所で、わけを付けて断る
        Err(StoreError::BackupUnusable(_)) if matches!(only, None | Some("acz")) => {
            return Ok(match RestoreHold::take(root) {
                Ok(hold) => hold
                    .rehearse(SystemSource, wish)
                    .map_or_else(unable, |done| answer(&done, true)),
                Err(error) => unable(error),
            });
        }
        Err(error) => return Ok(unable(error)),
    };
    let by = |product: Product| acting(root, product).or_else(|| wish.by.map(str::to_owned));
    // 断る文に、取れていない製品の、代わりの控えを書くため
    let nearest = |product: Product| {
        let Some(peers) = Peers::alone(&places.config.at, root, &[product]) else {
            return together::Choice::Unknown;
        };
        let callers = Callers {
            root,
            peers: &peers,
            by: &by,
        };
        callers.alternative(product, &set)
    };
    let nothing = match resent {
        true => "この回では、何も戻していない",
        false => "何も戻していない",
    };
    let chosen = match chosen(only, &set, placed, &nearest, nothing) {
        Ok(chosen) => chosen,
        Err(reply) => return Ok(reply),
    };
    let hold = match RestoreHold::take(root) {
        Ok(hold) => hold,
        Err(error) => return Ok(unable(error)),
    };
    let peers = Peers::alone(&places.config.at, root, &chosen.theirs);
    let callers = peers.as_ref().map(|peers| Callers {
        root,
        peers,
        by: &by,
    });
    let restoring = Work {
        hold: &hold,
        callers: callers.as_ref(),
        wish,
        chosen: &chosen,
        named: only.is_some(),
        resent,
        set: &set,
    };
    Ok(restoring.go(root, dry, asks).unwrap_or_else(|reply| reply))
}

fn unable(error: StoreError) -> Reply {
    match error {
        StoreError::Busy => refused(
            "busy",
            "サーバーが動いているか、ほかの操作がデータを使っているので、戻せない。サーバーを起動した端末で Ctrl+C を押して止めてから、もう一度行う",
        ),
        // 選んだ控えが使えないのは、内部の異常ではない
        StoreError::BackupUnusable(_) => refused("blocked", stored(&error)),
        error => refused(error.code(), stored(&error)),
    }
}

fn answer(done: &RestoreDone, dry: bool) -> Reply {
    match done {
        RestoreDone::First(found) => restored(found, dry),
        RestoreDone::Again(before) => match &before.result {
            Some(found) => restored(found, false),
            None => told(json!({
                "backup": { "id": before.backup },
                "position": format!("{}:{}", before.generation, before.position),
            })),
        },
    }
}

/// 前の回までのこと。
struct SoFar {
    say: String,
    /// 戻し終えていると分かった製品がある。
    known: bool,
}

/// 戻す仕事。選んだ製品のすべてで試してから、WMH、KBP、ACZの順に戻す。
struct Work<'a> {
    hold: &'a RestoreHold,
    callers: Option<&'a Callers<'a>>,
    wish: &'a Restoring<'a>,
    chosen: &'a Chosen,
    /// `--only` を書いて渡されたか。
    named: bool,
    /// 前の回の続きかもしれない。
    resent: bool,
    set: &'a BackupInfo,
}

impl Work<'_> {
    /// 前の回で戻し終えているか、そうかもしれない製品。どれもまだと言えれば `None`。
    ///
    /// 戻す順は決まっているので、一つがまだなら、後もまだ。ACZが済んでいれば、前も済んでいる
    fn so_far(&self, own: Option<&RestoreDone>, parts: &[Part]) -> Option<SoFar> {
        if matches!(own, Some(RestoreDone::Again(_))) {
            let say = "選んだ製品は、前の回で、すべて戻し終えている".into();
            return Some(SoFar { say, known: true });
        }
        // ACZだけなら、済んだ操作には、最初の結果を返している
        if !self.resent
            || self.chosen.theirs.is_empty()
            || parts.first().is_some_and(Part::is_untouched)
        {
            return None;
        }
        let known = parts.iter().filter(|part| part.was_done()).count();
        let names = |all: &[Product]| {
            let all: Vec<_> = all.iter().map(|one| one.shown()).collect();
            all.join("と")
        };
        // 試すのも、戻すのも、選んだ順
        let (done, rest) = self.chosen.theirs.split_at(known);
        let mut says = vec![];
        if !done.is_empty() {
            says.push(format!("{}は、前の回で戻し終えている", names(done)));
        }
        if !rest.is_empty() {
            let say = match parts.get(known).is_some_and(Part::is_untouched) {
                true => "まだ戻していない",
                false => "前の回で戻し終えていても、ここでは分からない",
            };
            says.push(format!("{}は、{say}", names(rest)));
        }
        Some(SoFar {
            say: says.join("。"),
            known: known > 0,
        })
    }

    /// `message` のわけで、この回では何も戻さなかった。`own` と `parts` は、断られるまでに試したもの
    fn not_tried(
        &self,
        code: String,
        message: &str,
        own: Option<&RestoreDone>,
        parts: &[Part],
    ) -> Reply {
        const ONLY_ACZ: &str = "backup restore --only acz";
        let (message, next) = match self.so_far(own, parts) {
            None => (
                format!("{message}。何も戻していない。ACZだけなら `--only acz` で戻せる"),
                vec![ONLY_ACZ.into()],
            ),
            Some(so_far) => {
                let mut next = vec![together::again(
                    self.chosen,
                    self.wish.op,
                    self.wish.accept_loss,
                )];
                let mut say = format!(
                    "{message}。この回では、まだ何も戻していない。{}。同じ指定と同じ `--op` で、もう一度行うと、続きから戻す",
                    so_far.say
                );
                // 済んだ製品があるのにACZだけを戻すと、3製品の時点がずれたまま終わる
                if !so_far.known {
                    say += "。初めての回なら、ACZだけを `--only acz` で戻せる";
                    next.push(ONLY_ACZ.into());
                }
                (say, next)
            }
        };
        Reply::Refused {
            code,
            message,
            missing: vec![],
            next,
        }
    }

    /// 承知して始める指定。選んだ製品を落とすと、組では、次の一回が断られる
    fn accepting(&self) -> String {
        let only = self
            .named
            .then(|| format!(" --only {}", self.chosen.text()));
        format!("backup restore{} --accept-loss", only.unwrap_or_default())
    }

    fn not_accepted(&self, doubts: &str, own: Option<&RestoreDone>, parts: &[Part]) -> Reply {
        let (nothing, next) = match self.so_far(own, parts) {
            Some(so_far) => (
                format!("この回では、まだ何も戻していない。{}", so_far.say),
                together::again(self.chosen, self.wish.op, true),
            ),
            None => ("何も戻していない".into(), self.accepting()),
        };
        Reply::Refused {
            code: "blocked".into(),
            message: format!("{doubts}。{nothing}。承知の上なら続けられる"),
            missing: vec![],
            next: vec![next],
        }
    }

    fn unable(&self, error: StoreError) -> Reply {
        match error {
            StoreError::LossNotAccepted(_) => Reply::Refused {
                code: "blocked".into(),
                message: stored(&error),
                missing: vec![],
                next: vec![self.accepting()],
            },
            StoreError::Contradicted(_) => refused(
                error.code(),
                format!(
                    "{}。ACZのデータは変えていない。操作の番号 {} と、かっこの中を添えて知らせてほしい",
                    stored(&error),
                    self.wish.op
                ),
            ),
            error => unable(error),
        }
    }

    /// `asks` なら、何が起きるかを見せて、確かめてから戻す。
    fn go(&self, root: &DataRoot, dry: bool, asks: bool) -> Result<Reply, Reply> {
        let theirs = !self.chosen.theirs.is_empty();
        let own = match self.chosen.acz && (dry || asks || theirs) {
            true => Some(
                self.hold
                    .rehearse(SystemSource, self.wish)
                    .map_err(|error| self.unable(error))?,
            ),
            false => None,
        };
        let mut parts = self.rehearse(root, own.as_ref())?;
        if dry {
            return Ok(self.reply(own.as_ref(), &parts, true));
        }
        let again = matches!(own, Some(RestoreDone::Again(_)));
        if theirs && !again && !self.wish.accept_loss {
            let mut doubts: Vec<String> = parts.iter().filter_map(Part::doubts).collect();
            if let Some(RestoreDone::First(found)) = &own
                && let Some(unsure) = found.unsure
            {
                doubts.push(format!("ACZ：{unsure}"));
            }
            if !doubts.is_empty() {
                return Err(self.not_accepted(&doubts.join("。"), own.as_ref(), &parts));
            }
        }
        // 済んだ操作の送り直しには、聞かない
        if asks && again && !theirs {
            return Ok(self.reply(own.as_ref(), &parts, true));
        }
        if asks && !again {
            if let Reply::Done { data, warnings } = self.reply(own.as_ref(), &parts, true) {
                for warning in warnings {
                    eprintln!("{}", warning.message);
                }
                eprintln!("{}", about_restore(&data, true));
            }
            eprint!("戻すなら yes と入れる: ");
            if !confirmed(&mut std::io::stdin().lock()) {
                let say = match self.so_far(own.as_ref(), &parts) {
                    Some(so_far) => format!("この回では、何も変えていない。{}", so_far.say),
                    None => "何も変えていない".into(),
                };
                return Err(refused("blocked", format!("戻さなかった。{say}")));
            }
        }
        for at in 0..parts.len() {
            let callers = self.callers.expect("試したので、呼べる");
            if let Err(stop) = callers.restore(self.hold, &mut parts[at], self.wish.op) {
                return Err(together::stopped(stop, &parts, self.chosen, self.wish));
            }
        }
        let own = match self.chosen.acz {
            true => Some(
                self.hold
                    .restore(SystemSource, self.wish)
                    .map_err(|error| {
                        let reply = self.unable(error);
                        match (theirs, reply) {
                            (true, Reply::Refused { code, message, .. }) => {
                                let stop = together::Stop { code, message };
                                together::stopped(stop, &parts, self.chosen, self.wish)
                            }
                            (_, reply) => reply,
                        }
                    })?,
            ),
            false => None,
        };
        Ok(self.reply(own.as_ref(), &parts, false))
    }

    fn rehearse(&self, root: &DataRoot, own: Option<&RestoreDone>) -> Result<Vec<Part>, Reply> {
        if self.chosen.theirs.is_empty() {
            return Ok(vec![]);
        }
        let Some(callers) = self.callers else {
            let say = "WMHとKBPを呼ぶ部品を始められない";
            return Err(self.not_tried("unavailable".into(), say, own, &[]));
        };
        let reader = Reader::open(root).ok();
        let automation = reader.and_then(|reader| reader.acting_automation("wmh").ok().flatten());
        let actors: Vec<String> = (callers.by)(Product::Wmh)
            .into_iter()
            .chain(automation)
            .collect();
        let mut parts = vec![];
        for product in &self.chosen.theirs {
            if (callers.by)(*product).is_none() {
                let say = format!(
                    "{0}で名乗る利用者が分からない。{0}の分は、`{1} backup restore` で戻す",
                    product.shown(),
                    product.name()
                );
                return Err(self.not_tried("invalid_input".into(), &say, own, &parts));
            }
            let part = callers.rehearse(*product, self.set, &actors, self.wish.op);
            match part {
                Ok(part) => parts.push(part),
                Err(stop) => return Err(self.not_tried(stop.code, &stop.message, own, &parts)),
            }
        }
        Ok(parts)
    }

    fn reply(&self, own: Option<&RestoreDone>, parts: &[Part], dry: bool) -> Reply {
        // ACZを戻さないとき。約束で必ず要る項目だけを、空で返す
        let nothing = json!({
            "backup": shown(self.set), "position": null, "numbers": null, "reapplied": null,
            "previous_place": null, "complete": null, "lost_threads": null, "lost_turns": null,
            "lost_results": null, "changed": null, "repositories": null, "unsure": null,
        });
        let mut reply = own.map_or_else(|| told(nothing), |own| answer(own, dry));
        if let Reply::Done { data, warnings } = &mut reply
            && !parts.is_empty()
        {
            if dry {
                warnings.extend(parts.iter().filter_map(Part::generation_warning));
            }
            let all = parts.iter().map(|part| part.shown(self.set));
            data["products"] = all.collect::<Vec<_>>().into();
        }
        reply
    }
}

/// `yes` と入れたときだけ進める。
fn confirmed(input: &mut impl BufRead) -> bool {
    let mut line = String::new();
    input.read_line(&mut line).is_ok() && line.trim() == "yes"
}

/// 戻した結果。`dry` なら、戻すと起きること。
fn restored(found: &Restored, dry: bool) -> Reply {
    let thread = |id: &String| format!("acz:thread/{id}");
    let count = |of: fn(&Reapplied) -> u64| found.reapplied.iter().map(of).sum::<u64>();
    let reapplied = json!({
        "visibility": count(|one| u64::from(matches!(one, Reapplied::Value { .. }))),
        "redacted": count(|one| {
            u64::from(matches!(one, Reapplied::Erased { .. } | Reapplied::Talk { .. }))
        }),
        "frozen": count(|one| u64::from(matches!(one, Reapplied::Frozen { .. }))),
        "push_denied": count(|one| u64::from(matches!(one, Reapplied::PushDenied { .. }))),
        "browsers": count(|one| u64::from(matches!(one, Reapplied::Browser { .. }))),
        "settings": count(|one| match one {
            Reapplied::Settings { count, .. } => *count,
            _ => 0,
        }),
        "actors": count(|one| u64::from(matches!(one, Reapplied::Actor { .. }))),
        "rewound": count(|one| match one {
            Reapplied::Rewound { turns, .. } => turns.len() as u64,
            _ => 0,
        }),
    });
    let previous = match &found.previous {
        Previous::Backup(id) => Some(place_of(id)),
        Previous::Broken(id) => Some(format!("broken-{id}")),
        Previous::None => None,
    };
    let position = (!dry).then(|| format!("{}:{}", found.generation, found.position));
    let turns = found
        .lost_turns
        .iter()
        .map(|one| json!({ "thread": thread(&one.thread), "first": one.first, "last": one.last }));
    let mut data = json!({
        "backup": shown(&found.backup),
        "position": position,
        "numbers": if found.skipped { "skipped" } else { "carried" },
        "reapplied": reapplied,
        "previous_place": previous,
        "complete": found.unsure.is_none(),
        "lost_threads": found.lost_threads.iter().map(thread).collect::<Vec<_>>(),
        "lost_turns": turns.collect::<Vec<_>>(),
        "lost_results": found.lost_results.len(),
        "changed": found.changed,
        "repositories": found.repositories,
        "unsure": found.unsure.map(|one| one.to_string()),
    });
    if dry {
        data["database"] = json!(found.database);
        data["resync"] = json!(true);
    } else {
        // 戻したDBには残らないので、ここで示す。番号は、別のプロセスに使い回されていることもある
        let alive = found.processes.iter().map(|one| one.0);
        let alive = alive.filter(|pid| is_process_alive(*pid));
        data["processes_left"] = json!(alive.collect::<Vec<_>>());
    }
    let mut warnings = vec![];
    if found.database != Database::Readable {
        warnings.push(Warning {
            code: "restore_may_miss".into(),
            message: "今のDBが読めない。控えの場所の記録に書けなかったことがあれば、当て直せない"
                .into(),
            reference: None,
        });
    }
    Reply::Done { data, warnings }
}

/// 端末に出す、戻すときの説明。
fn about_restore(data: &Value, dry: bool) -> String {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let list = |key: &str| data[key].as_array().cloned().unwrap_or_default();
    let backup = &data["backup"];
    let head = match dry {
        true => "次の控えから戻すと、こうなる（まだ何も変えていない）",
        false => "次の控えから戻した",
    };
    let mut lines = vec![format!(
        "{head}: {}（{} に作成）",
        text(&backup["id"]),
        text(&backup["at"])
    )];
    let threads = list("lost_threads");
    if !threads.is_empty() {
        lines.push(format!(
            "残らない会話（控えの後に作った）: {}件",
            threads.len()
        ));
        lines.extend(threads.iter().map(|one| format!("  {}", text(one))));
    }
    let turns = list("lost_turns");
    if !turns.is_empty() {
        lines.push("失われる応答の番号:".into());
        lines.extend(turns.iter().map(|one| {
            format!(
                "  {} の {}番から{}番",
                text(&one["thread"]),
                one["first"],
                one["last"]
            )
        }));
    }
    let count = |key: &str| data["reapplied"][key].as_u64().unwrap_or(0);
    let again: Vec<String> = [
        ("visibility", "送れる先を厳しくしたもの"),
        ("redacted", "消した会話と文"),
        ("frozen", "凍結"),
        ("push_denied", "pushの禁止"),
        ("browsers", "外したブラウザ"),
        ("settings", "守りの設定"),
        ("actors", "担当"),
        ("rewound", "巻き戻しで取り消した応答"),
    ]
    .into_iter()
    .filter(|(key, _)| count(key) > 0)
    .map(|(key, name)| format!("{name} {}件", count(key)))
    .collect();
    if !again.is_empty() {
        lines.push(format!(
            "当て直す記録の数（一つの会話でも、会話、応答、入力を別に数える）: {}",
            again.join("、")
        ));
    }
    let changed: Vec<String> = list("changed")
        .iter()
        .map(|one| table_name(&text(one)).to_owned())
        .collect();
    if !changed.is_empty() {
        lines.push(format!(
            "控えの後に変わっていた設定（控えの時点に戻るので、見直す）: {}",
            changed.join("、")
        ));
        if list("changed").iter().any(|one| one == "path_rules") {
            lines.push(
                "送らない場所の、控えの後に厳しくしたものが失われる。会話を続ける前に登録し直す。登録し直せば、\
                 前に読んだ会話にも効く"
                    .into(),
            );
        }
    }
    let repositories = list("repositories").len();
    if repositories > 0 {
        lines.push(format!(
            "公開の区分とpushの方針を、選び直すリポジトリ: {repositories}件"
        ));
    }
    if let Some(results) = data["lost_results"].as_u64().filter(|n| *n > 0) {
        lines.push(format!("全文が欠けている、ツールの結果: {results}件"));
    }
    match data["numbers"].as_str() {
        Some("skipped") => lines.push("番号: 使い回さないように、先へ飛ぶ".into()),
        Some(_) => lines.push("番号: 今の続きになる".into()),
        None => lines.push("ACZは戻さない".into()),
    }
    if let Some(unsure) = data["unsure"].as_str() {
        lines.push(format!(
            "控えの後に消したものと、送れなくしたものは、すべては分からない（{unsure}）"
        ));
        if dry {
            lines.push("承知の上で戻すなら、`--accept-loss` を付ける".into());
        }
    }
    let left = list("processes_left");
    if !left.is_empty() {
        let numbers: Vec<_> = left.iter().map(Value::to_string).collect();
        lines.push(format!(
            "戻す前に動いていたプロセスが、残っているかもしれない（番号 {}）。終わっているか確かめる",
            numbers.join("、")
        ));
    }
    if let Some(previous) = data["previous_place"].as_str() {
        lines.push(format!("戻す前の内容: {previous}"));
    }
    let theirs = list("products");
    lines.extend(theirs.iter().flat_map(|one| together::about(one, dry)));
    if dry && theirs.iter().any(|one| one["accept_loss"] == true) {
        lines.push("承知の上でWMHかKBPも戻すなら、`--accept-loss` を付ける".into());
    }
    if !dry && !data["position"].is_null() {
        lines.push("会話はすべて止めてある。サーバーを起動して、画面で確かめて続ける".into());
    }
    lines.join("\n")
}

fn product_name(one: &Value) -> &'static str {
    let name = one["product"].as_str().and_then(Product::named);
    name.map_or("", Product::shown)
}

/// 表の名前を、利用者の言葉にする。
fn table_name(table: &str) -> &'static str {
    match table {
        "scan_words" => "検査で探す語",
        "tool_classes" => "道具の分類",
        "path_rules" => "送らない場所",
        "profile_versions" => "役割の権限",
        "settings" => "全体の設定",
        "thread_actors" => "担当の結び付き",
        _ => "そのほかの設定",
    }
}

/// `--json` を付けないときの、人向けの出力。
fn words(operation: &str, data: &Value, dry: bool) -> String {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let list = |key: &str| data[key].as_array().cloned().unwrap_or_default();
    let line = |one: &Value| {
        let own = format!(
            "{}  {}  会話{}  応答{}",
            text(&one["id"]),
            text(&one["at"]),
            one["threads"],
            one["turns"]
        );
        let theirs = one["products"].as_array().cloned().unwrap_or_default();
        let mut lines = vec![own];
        lines.extend(theirs.iter().map(|one| match one["missing"].as_str() {
            Some(why) => format!(
                "  {}：取れていない（{}）",
                product_name(one),
                sets::why(why)
            ),
            None => {
                let apart = one["minutes_apart"].as_i64().unwrap_or(0);
                format!("  {}：{}", product_name(one), together::distance(apart))
            }
        }));
        lines
    };
    match operation {
        "create" => format!("控えを作った: {}", line(&data["backup"]).join("\n")),
        "list" => {
            let mut lines: Vec<String> = list("backups").iter().flat_map(line).collect();
            lines.extend(
                list("unusable").iter().map(|one| {
                    format!("{}  使えない: {}", text(&one["id"]), text(&one["problem"]))
                }),
            );
            match lines.is_empty() {
                true => "控えはない".into(),
                false => lines.join("\n"),
            }
        }
        "verify" => {
            let head = match data["good"].as_bool() {
                Some(true) => {
                    "この控えは壊れていない。戻せるかと、何が起きるかは、`acz backup restore <番号> --dry-run` で確かめる"
                }
                _ => "この控えは使えない",
            };
            let problems = list("problems").iter().map(&text).collect::<Vec<_>>();
            let theirs = list("products");
            let theirs = theirs.iter().map(|one| {
                let good = match one["good"].as_bool() {
                    Some(true) => "使える",
                    Some(false) => "使えない",
                    None => "確かめられない",
                };
                let mut said = one["problems"].as_array().cloned().unwrap_or_default();
                if let Some(nearest) = one["nearest"].as_object() {
                    let apart = nearest["minutes_apart"].as_i64().unwrap_or(0);
                    let say = format!("代わりに使える控えがある（{}）", together::distance(apart));
                    said.push(say.into());
                }
                let said: Vec<_> = said.iter().map(&text).collect();
                format!("{}：{good} {}", product_name(one), said.join("、"))
            });
            [vec![head.to_owned()], problems, theirs.collect()]
                .concat()
                .join("\n")
        }
        "export" => {
            let mut lines = vec![
                format!(
                    "書き出した: {}（{}件）",
                    text(&data["place"]),
                    data["objects"]
                ),
                text(&data["notice"]),
            ];
            let lost = list("lost").len();
            if lost > 0 {
                lines.push(format!("失われたか壊れていて、写せなかったもの: {lost}件"));
            }
            lines.join("\n")
        }
        _ => about_restore(data, dry),
    }
}

fn show(args: &Args<'_>, operation: &str, op: Option<Ulid>, reply: Reply) -> ExitCode {
    let json = args.has("--json");
    match reply {
        Reply::Done { data, warnings } => {
            if json {
                println!("{}", done(op, &data, &warnings, &no_more()));
                return ExitCode::SUCCESS;
            }
            println!("{}", words(operation, &data, args.has("--dry-run")));
            for one in &warnings {
                eprintln!("{}: {}", one.code, one.message);
            }
            ExitCode::SUCCESS
        }
        Reply::Refused {
            code,
            message,
            missing,
            next,
        } => {
            let why = Refused(symbol(&code), message);
            if json {
                let answer = json!({
                    "contract": contract(), "ok": false,
                    "space": knows_space(args).then_some(SPACE),
                    "op": op.map(|op| op.to_string()),
                    "error": {
                        "code": why.0, "message": why.1, "rule": Value::Null,
                        "refs": [], "missing": missing, "next": next,
                    },
                });
                println!("{answer}");
            } else {
                eprintln!("{}: {}", why.0, why.1);
            }
            why.exit().into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_yes_goes_on() {
        for (typed, goes) in [
            ("yes\n", true),
            (" yes \r\n", true),
            ("y\n", false),
            ("", false),
        ] {
            assert_eq!(confirmed(&mut typed.as_bytes()), goes, "{typed:?}");
        }
    }
}
