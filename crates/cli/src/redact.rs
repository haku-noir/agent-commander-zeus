//! `acz redact`（`contracts/ACZ-IO.md` の `redact`、docs/DETAIL.md 11章「秘密を消す」）。
//!
//! サーバーが動いていれば頼み、止まっていれば、鍵を取って直に行う。**断りの文と知らせは、どちらも [`carry_out`] で
//! 作る。** 同じ答えになるように。
//!
//! 消す文字列は、標準入力からだけ受ける。引数、環境変数、誤りの文、標準エラーに出さない。

use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use acz_store::{
    BeyondKind, Erased, Look, OpenError, Reader, RedactError, Redacted, Searched, Secrets,
    StoreError, SystemSource, Told, Ulid, Wish, Workspaces, Writer,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::args::Args;
use crate::ask::{Warning, knows_space, symbol, tell_op};
use crate::backup::Missing;
use crate::everywhere::{self, Alone, Wanted};
use crate::reply::{Denied, SPACE, denied, done, no_more};
use crate::terminal::{Refused, Unanswered, person_only, places, post};

mod words;

/// 消すことを頼む口。`sky/local.key` の鍵で呼ぶ。
pub const REDACT_PATH: &str = "/terminal/v1/redact";
/// 控えの全部を直し終えるまで待つ。
const LIMIT: Duration = Duration::from_secs(60 * 60);
/// 受け取る文字列の大きさ。
const LONGEST: usize = 64 * 1024;
/// 一つの種類の知らせに並べる数。
const LISTED: usize = 20;

const USAGE: &str = "使い方:
  acz redact --match - [--as <担当の参照>] [--reason <わけ>] [--dry-run] [--count <件数>] [--op <操作ID>]
             [--accept-unreachable] [--continues <操作ID>] [--space main] [--data <データの根元>] [--json]
  acz redact --everywhere --match - --reason <わけ> [--dry-run] [--count wmh=3,kbp=1,acz=5] [--op <操作ID>]
             [--accept-unreachable] [--accept-unread wmh,kbp] …   つないだWMHとKBPからも消す
消す文字列は、標準入力で渡す。引数に書くと、端末の履歴と、プロセスの一覧に残る。
`--as` を省けるのは、利用者の担当が決まっていないACZ（WMHにつないでいない）だけ。
  --dry-run             消さずに、ある所と件数を見る
  --count               短い文字列で要る。--dry-run で見た件数の合計
  --accept-unreachable  使えない控えと、壊れて移したDBに残ることを承知で続ける
  --continues           途中で止まった消去を、同じ文字列で終える
  --everywhere          WMH、KBP、ACZの順に消す。途中で止まったら、同じ文字列と、同じ --op で続ける
  --accept-unread       読めない製品を残して、ほかを先に消す（--everywhere のとき）";

/// 出してはいけない文章。捨てるときに、中身を上書きする。
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub struct Word(String);

impl Word {
    /// 標準入力で渡す形。終わりの改行は、探すときと同じに取り除く。
    pub fn text(&self) -> &str {
        self.0.trim_end_matches(['\r', '\n'])
    }

    /// 探す形。使えないなら、そのわけ。文字列は入れない。
    pub fn secrets(&self) -> Result<Secrets, String> {
        if self.0.len() > LONGEST {
            return Err("消す文字列が長すぎる".into());
        }
        Secrets::new([self.0.clone()]).map_err(|plain| plain.to_string())
    }

    /// 中身を渡す。受け取った側が、後の始末をする。
    fn take(mut self) -> String {
        std::mem::take(&mut self.0)
    }
}

impl Drop for Word {
    fn drop(&mut self) {
        wipe(std::mem::take(&mut self.0).into_bytes());
    }
}

impl std::fmt::Debug for Word {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("（出さない）")
    }
}

fn wipe(mut bytes: Vec<u8>) {
    bytes.fill(0);
    std::hint::black_box(bytes.as_slice());
}

/// 頼む中身。
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    pub operation: String,
    pub word: Word,
    pub by: Option<String>,
    /// わけにも、消す文字列が書かれていることがある。
    pub reason: Option<Word>,
    pub dry_run: bool,
    pub count: Option<u64>,
    pub accept_unreachable: bool,
    pub continues: Option<String>,
    /// 3製品から消す。
    #[serde(default)]
    pub everywhere: Option<Wanted>,
}

/// 会話の持ち主が、メモリに持つ分の様子。どれも会話の参照。直に行うときは、持ち主がいないので空。
#[derive(Debug, Clone, Default)]
pub struct Memory {
    /// 決めた時間に答えなかった。
    pub silent: Vec<String>,
    /// 鍵の途中に見える終わりを、保存せずに持っている。
    pub held: Vec<String>,
    /// 応答している。
    pub answering: Vec<String>,
}

impl Memory {
    fn is_settled(&self) -> bool {
        self.silent.is_empty() && self.held.is_empty()
    }
}

/// 探して消すもの。サーバーでは実行係、止まっていれば保存の口。
pub trait Eraser {
    fn look(&mut self, secrets: &Secrets) -> Result<(Look, Memory), RedactError>;
    /// `None` なら、見つからなかったが、見切れてもいない。
    fn redact(&mut self, wish: Wish) -> Result<(Option<Redacted>, Memory), RedactError>;
}

impl Eraser for Writer {
    fn look(&mut self, secrets: &Secrets) -> Result<(Look, Memory), RedactError> {
        Ok((self.redactor().look(secrets)?, Memory::default()))
    }

    fn redact(&mut self, wish: Wish) -> Result<(Option<Redacted>, Memory), RedactError> {
        let done = Writer::redact(self, wish)?;
        Ok((Some(done), Memory::default()))
    }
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
        rule: Option<String>,
        /// 先に、件数を見る。
        look_first: bool,
        /// 足りないか、直す項目。
        missing: Vec<Missing>,
    },
}

pub(crate) fn refused(code: &str, message: impl Into<String>, rule: Option<&str>) -> Reply {
    Reply::Refused {
        code: code.into(),
        message: message.into(),
        rule: rule.map(Into::into),
        look_first: false,
        missing: vec![],
    }
}

/// `--as` がないので断る。
fn no_actor(message: &str) -> Reply {
    Reply::Refused {
        code: "invalid_input".into(),
        message: message.into(),
        rule: None,
        look_first: false,
        missing: vec![Missing {
            field: "as".into(),
            message: message.into(),
        }],
    }
}

const NO_ACTOR: &str = "`--as` で、消す人の担当を書く";

fn number(text: &str) -> Option<Ulid> {
    text.parse().ok()
}

/// 操作IDと、消す人を確かめる。`user` は、設定に結んである利用者の担当。決まっていないときだけ、`Ask::by` を省ける。
pub(crate) fn person(ask: &Ask, user: Option<&str>) -> Result<Ulid, Reply> {
    let invalid = |say: &str| Err(refused("invalid_input", say, None));
    let Some(op) = number(&ask.operation) else {
        return invalid("`--op` は、26文字のULIDで書く");
    };
    if let Some(by) = ask.by.as_deref() {
        if by.strip_prefix("wmh:actor/").and_then(number).is_none() {
            return invalid("`--as` は、`wmh:actor/<26文字のULID>` の形で書く");
        }
        if user.is_some_and(|user| user != by) {
            let say = "消せるのは、設定に結んである利用者だけ。`--as` に、その担当を書く";
            return Err(refused("not_permitted", say, None));
        }
    } else if user.is_some() {
        return Err(no_actor(NO_ACTOR));
    }
    Ok(op)
}

/// 頼まれたことを行う。
pub fn carry_out(ask: Ask, user: Option<&str>, eraser: &mut dyn Eraser) -> Reply {
    let invalid = |say: &str| refused("invalid_input", say, None);
    let op = match person(&ask, user) {
        Ok(op) => op,
        Err(reply) => return reply,
    };
    let continues = ask.continues.as_deref().map(number);
    if continues == Some(None) {
        return invalid("`--continues` は、26文字のULIDで書く");
    }
    let secrets = match Secrets::new([ask.word.take()]) {
        Ok(secrets) => secrets,
        Err(plain) => return invalid(&plain.to_string()),
    };
    if ask.dry_run {
        return match eraser.look(&secrets) {
            Ok((look, memory)) => looked(&look, &memory),
            Err(why) => refusal(&why, false),
        };
    }
    let wish = Wish {
        op,
        secrets,
        reason: ask.reason.map(Word::take),
        by: ask.by,
        continues: continues.flatten(),
        accept_unreachable: ask.accept_unreachable,
        shown: ask.count,
        attachments: vec![],
    };
    match eraser.redact(wish) {
        Ok((done, memory)) => erased(done, &memory),
        Err(why) => refusal(&why, ask.count.is_some()),
    }
}

/// 3製品から消すときの、ACZの分。ほかの製品の中を「調べていない」とは言わない。
pub fn erase_own(wish: Wish, eraser: &mut dyn Eraser) -> Reply {
    let counted = wish.shown.is_some();
    let alone = |mut done: Redacted| {
        let searched = match &mut done {
            Redacted::Done(done) => Some(&mut done.searched),
            Redacted::Nothing(searched) => Some(searched),
            Redacted::Before(_) => None,
        };
        if let Some(searched) = searched {
            (searched.wmh, searched.kbp) = (false, false);
        }
        done
    };
    match eraser.redact(wish) {
        Ok((done, memory)) => erased(done.map(alone), &memory),
        Err(why) => refusal(&why, counted),
    }
}

/// 断った文。`counted` は、件数を渡してきた。
fn refusal(why: &RedactError, counted: bool) -> Reply {
    let code = why.code();
    match why {
        RedactError::Many(now) => {
            let say = match counted {
                true => format!(
                    "渡された件数と違う。今は{now}件に当たる。--dry-run で見直して、--count で渡す"
                ),
                false => format!(
                    "短い文字列なので、消す前に件数を確かめる。今は{now}件に当たる。--dry-run で見て、--count で渡す"
                ),
            };
            Reply::Refused {
                code: code.into(),
                message: say,
                rule: Some("ACZ-9".into()),
                look_first: true,
                missing: vec![],
            }
        }
        RedactError::SentAgain { ended: true } => {
            let say = "この操作IDの消去は終わっている。同じ文字列が、その後にまた書かれている。消すなら、新しい操作IDで行う";
            refused(code, say, Some("ACZ-9"))
        }
        RedactError::SentAgain { ended: false } => {
            let say = "この操作IDの消去は、途中で止まっている。前と同じ文字列かを確かめられないので、何も消さない。終えるなら、新しい操作IDに `--continues <この操作ID>` を付けて行う";
            refused(code, say, Some("ACZ-9"))
        }
        RedactError::NotTheSame => refused(code, why.to_string(), Some("ACZ-46")),
        RedactError::Unreachable { unusable, broken } => {
            let say = format!(
                "使えない控えが{}個、壊れて移したDBが{}個あり、その中は消せない。承知の上で続けるなら、`--accept-unreachable` を付ける",
                unusable.len(),
                broken.len()
            );
            refused(code, say, Some("ACZ-46"))
        }
        RedactError::Store(StoreError::OpMismatch) => {
            refused(code, StoreError::OpMismatch.to_string(), None)
        }
        RedactError::Store(error) => refused(code, stored(error), None),
    }
}

/// DBの誤りの文には、場所や中身が入り得るので、記号ごとの決まった文にする。
pub(crate) fn stored(error: &StoreError) -> &'static str {
    match error.code() {
        "busy" => "ほかの操作がデータを使っている。時間を置いて、同じ操作IDで、もう一度行う",
        "unavailable" => {
            "データを開けない。データの根元の指定を確かめ、時間を置いて、同じ操作IDで、もう一度行う"
        }
        "unsupported" => "この版では、データを開けない。ACZを新しくする",
        _ => "消し終えられなかった。同じ操作IDで、もう一度行うと、続きを行う",
    }
}

/// 知らせ。同じ種類のものは、決めた数まで並べる。
#[derive(Default)]
struct Warnings(Vec<Warning>);

impl Warnings {
    fn say(&mut self, code: &str, message: impl Into<String>) {
        self.about(code, message, None);
    }

    fn about(&mut self, code: &str, message: impl Into<String>, reference: Option<&str>) {
        self.0.push(Warning {
            code: code.into(),
            message: message.into(),
            reference: reference.map(Into::into),
        });
    }

    fn each<'a>(&mut self, code: &str, message: &str, refs: impl IntoIterator<Item = &'a String>) {
        for one in refs.into_iter().take(LISTED) {
            self.about(code, message, Some(one));
        }
    }

    /// 名前を並べる。なければ、何も言わない。
    fn names<'a>(&mut self, code: &str, say: &str, all: impl IntoIterator<Item = &'a String>) {
        let all: Vec<&str> = all.into_iter().map(String::as_str).collect();
        if all.is_empty() {
            return;
        }
        let rest = match all.len().saturating_sub(LISTED) {
            0 => String::new(),
            rest => format!("、ほか{rest}件"),
        };
        let some = all[..all.len().min(LISTED)].join("、");
        self.say(code, format!("{say}：{some}{rest}"));
    }

    fn memory(&mut self, memory: &Memory) {
        let say = "この会話が答えないので、まだ保存していない文章を確かめられない。もう一度行う";
        self.each("not_checked", say, &memory.silent);
        let say = "この会話は、鍵の途中に見える文章を持っている。応答が進んでから、もう一度行う";
        self.each("not_checked", say, &memory.held);
        let say = "この会話は応答中で、この後にも、同じ文字列を書くことがある";
        self.each("still_answering", say, &memory.answering);
    }

    /// つないだ製品の中は、ここからは消えない。前にも後にも示す。
    fn products(&mut self, how: Searched) {
        for (linked, name, command) in [(how.wmh, "WMH", "wmh"), (how.kbp, "KBP", "kbp")] {
            if linked {
                let say = format!(
                    "{name}の中は、調べも消しもしていない。同じ文字列があり得るので、`{command} redact` でも消す"
                );
                self.say("not_checked", say);
            }
        }
    }

    /// 作業フォルダの調べ残し。前にも後にも示す。
    fn workspaces(&mut self, how: Workspaces) {
        match how {
            Workspaces {
                looked: 0,
                skipped: 0,
            } => {
                let say = "作業フォルダは調べていない。調べるファイルの記録がないため。残っていないかは、自分で確かめる";
                self.say("not_checked", say);
            }
            Workspaces { skipped: 0, .. } => {}
            Workspaces { skipped, .. } => {
                let say = format!(
                    "会話が変えた作業フォルダのファイルのうち、{skipped}件は調べていない。大きいか、読ませない場所か、作業場所の外にある"
                );
                self.say("not_checked", say);
            }
        }
    }

    /// 消していない所。前にも後にも示す。
    fn beyond_columns(&mut self, fixed: &[(String, u64)], others: Vec<&String>, trimmed: bool) {
        if trimmed {
            let say = "渡された文字列の、終わりの改行を取り除いた";
            self.say("newline_trimmed", say);
        }
        let say = "ACZの決めた言葉と重なるので、消さない所";
        self.names("not_erased", say, fixed.iter().map(|(name, _)| name));
        let say = "文字列が入っている、文章ではない添付。画面で選ぶと消せる";
        self.names("not_erased", say, others);
    }
}

/// 見つけた所。消す前に示す。
pub fn looked(look: &Look, memory: &Memory) -> Reply {
    let mut warnings = Warnings::default();
    warnings.memory(memory);
    let others = look.other_attachments.iter().filter(|one| one.found);
    let others = others.map(|one| &one.id).collect();
    warnings.beyond_columns(&look.fixed, others, look.searched.trimmed);
    let say = "使えないので、中を調べられない控え";
    let unusable = look.unusable.iter().map(|one| &one.id);
    warnings.names("unusable_backup", say, unusable);
    warnings.workspaces(look.workspaces);
    warnings.products(look.searched);
    let say = "DBと控えのほかにもある所。消せないことがある";
    let elsewhere = look.elsewhere.iter().map(|one| &one.place);
    warnings.names("not_erased", say, elsewhere);
    warnings.names("not_checked", "確かめられなかったファイル", &look.unread);
    let changed = look.guards.iter().any(|one| one.loosens);
    if changed {
        let say = "消すと、探す語か、送らない場所の守りがなくなる";
        warnings.say("guard_removed", say);
    }
    let told = Told {
        pending: !memory.is_settled(),
        ..look.into()
    };
    Reply::Done {
        data: json!(told),
        warnings: warnings.0,
    }
}

fn erased(done: Option<Redacted>, memory: &Memory) -> Reply {
    let mut warnings = Warnings::default();
    let told = match done {
        // 見つからなかったが、見切れてもいない。操作IDは覚えていない
        None => {
            warnings.workspaces(Workspaces::default());
            Told {
                pending: true,
                ..Told::default()
            }
        }
        Some(Redacted::Nothing(searched)) => {
            warnings.workspaces(Workspaces::default());
            warnings.beyond_columns(&[], vec![], searched.trimmed);
            warnings.products(searched);
            Told::default()
        }
        Some(Redacted::Before(past)) => past.told.unwrap_or_else(|| {
            let say = "控えから戻したので、最初の結果は残っていない。消した会話だけが分かる";
            match past.items.is_empty() {
                true => warnings.say("result_lost", say),
                false => {
                    let items = past.items.iter().map(|one| &one.reference);
                    warnings.each("result_lost", say, items);
                }
            }
            Told {
                erased: true,
                ..Told::default()
            }
        }),
        Some(Redacted::Done(done)) => {
            finished(&done, &mut warnings);
            done.told
        }
    };
    warnings.memory(memory);
    if told.erased {
        let sent = |kind| kind == BeyondKind::ProviderHistory;
        if told.outside.iter().any(|one| sent(one.kind)) {
            let say = "AIに送った分は消せない。鍵は、発行した側で無効にする";
            warnings.0.insert(0, warning("revoke_secret", say));
        }
    }
    Reply::Done {
        data: json!(told),
        warnings: warnings.0,
    }
}

fn warning(code: &str, message: &str) -> Warning {
    Warning {
        code: code.into(),
        message: message.into(),
        reference: None,
    }
}

/// 消した回だけに言えること。
fn finished(done: &Erased, warnings: &mut Warnings) {
    let others = done.other_attachments.iter().filter(|one| one.found);
    let others = others.map(|one| &one.id).collect();
    warnings.beyond_columns(&done.fixed, others, done.searched.trimmed);
    warnings.workspaces(done.workspaces);
    warnings.products(done.searched);
    let names = |again: bool| {
        let left = done.left.iter().filter(move |one| one.again == again);
        left.map(|one| &one.place)
    };
    warnings.names("not_erased", "消した後にも残っている所", names(false));
    let say = "消した後に、また書かれた所";
    warnings.names("not_erased", say, names(true));
    warnings.names("not_checked", "確かめられなかったファイル", &done.unread);
    let say = "使えないので、中を消せない控え。なくなるまで、消し終えたことにしない";
    let unusable = done.unusable.iter().map(|one| &one.id);
    warnings.names("unusable_backup", say, unusable);
    if done.guards.iter().any(|one| one.loosens) {
        let say = "探す語か、送らない場所の守りがなくなった。設定を見直す";
        warnings.say("guard_removed", say);
    }
    if done.unsure {
        let say = "前の消去と同じ文字列かは、確かめられなかった。もうどこにもなかったため";
        warnings.say("not_checked", say);
    }
}

/// `acz redact` の呼び出しなら、行う。
pub fn run(args: &[String]) -> Option<ExitCode> {
    let args = Args::split(args);
    if args.words.first() != Some(&"redact") {
        return None;
    }
    if args.has("--help") || args.has("-h") {
        println!("{USAGE}");
        return Some(ExitCode::SUCCESS);
    }
    let mut op = None;
    let answer = asked(&args, &mut op).unwrap_or_else(|why| Reply::Refused {
        code: why.0.into(),
        message: why.1,
        rule: None,
        look_first: false,
        missing: vec![],
    });
    Some(show(&args, op, answer))
}

/// `op` には、操作IDを告げたら入れる。断るときにも返すため。
fn asked(args: &Args<'_>, op: &mut Option<Ulid>) -> Result<Reply, Refused> {
    if args.value("--op").is_some() {
        tell_op(args, op)?;
    }
    if !knows_space(args) {
        let say = "領域は `main` だけを扱う";
        return Err(Refused("unsupported", say.into()));
    }
    person_only("消せるのは、利用者だけです。画面か、自分の端末から行ってください")?;
    let known = [
        "--match",
        "--as",
        "--reason",
        "--dry-run",
        "--count",
        "--op",
        "--accept-unreachable",
        "--continues",
        "--everywhere",
        "--accept-unread",
        "--space",
        "--data",
        "--json",
    ];
    args.check(&known, USAGE)?;
    let invalid = |say: &str| Refused("invalid_input", format!("{say}\n{USAGE}"));
    if args.value("--match") != Some("-") || args.words.len() > 1 {
        let say = "`--match` には `-` だけを書き、消す文字列は標準入力で渡す。引数に書いた文字列は、端末の履歴に残っていることがある";
        return Err(invalid(say));
    }
    let by = args.value("--as");
    let data = args.value("--data").map(PathBuf::from);
    // 消す文字列を打ち込んでもらう前に、省けるかを確かめる
    if by.is_none() {
        match user(&places(data.clone())?.data.at) {
            Ok(None) => {}
            Ok(Some(_)) => return Ok(no_actor(NO_ACTOR)),
            Err(_) => {
                let say = "DBを読めず、利用者の担当が決まっているかを確かめられないので、`--as` を省けない";
                return Ok(no_actor(say));
            }
        }
    }
    let (count, unread) = (args.value("--count"), args.value("--accept-unread"));
    let everywhere = args.has("--everywhere");
    if unread.is_some() && !everywhere {
        return Err(invalid(
            "`--accept-unread` は、`--everywhere` のときだけ使える",
        ));
    }
    let everywhere = everywhere.then(|| Wanted::read(count, unread)).transpose();
    let everywhere = everywhere.map_err(invalid)?;
    let count = count.filter(|_| everywhere.is_none());
    let count = count.map(str::parse).transpose();
    let count = count.map_err(|_| invalid("`--count` は、数字で書く"))?;
    let word = read_word()?;
    let op = tell_op(args, op)?;
    let ask = Ask {
        operation: op.to_string(),
        word,
        by: by.map(Into::into),
        reason: args.value("--reason").map(|reason| Word(reason.into())),
        dry_run: args.has("--dry-run"),
        count,
        accept_unreachable: args.has("--accept-unreachable"),
        continues: args.value("--continues").map(Into::into),
        everywhere,
    };
    carry(data, ask)
}

/// 標準入力の全部。
fn read_word() -> Result<Word, Refused> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        eprintln!("消す文字列を入れて、改行し、入力を閉じる（WindowsではCtrl+Z、ほかではCtrl+D）");
    }
    // 途中で広げると、前の置き場所に中身が残る
    let mut all = Vec::with_capacity(LONGEST + 1);
    let read = stdin
        .lock()
        .take(LONGEST as u64 + 1)
        .read_to_end(&mut all)
        .is_ok();
    let why = match (read, all.len() > LONGEST) {
        (false, _) => "標準入力を読めない",
        (_, true) => "消す文字列が長すぎる",
        _ => match String::from_utf8(all) {
            Ok(mut text) => {
                // 端末によっては、初めに印が付く。付けたまま探すと、どこにもないことになる
                if text.starts_with('\u{feff}') {
                    text.drain(..'\u{feff}'.len_utf8());
                }
                return Ok(Word(text));
            }
            Err(wrong) => {
                wipe(wrong.into_bytes());
                let say = "標準入力が、UTF-8の文字ではない";
                return Err(Refused("invalid_input", say.into()));
            }
        },
    };
    wipe(all);
    Err(Refused("invalid_input", why.into()))
}

/// 鍵が取れれば直に行い、取れなければ、動いているサーバーに頼む。
fn carry(data: Option<PathBuf>, mut ask: Ask) -> Result<Reply, Refused> {
    let places = places(data)?;
    let root = &places.data.at;
    let fault = |error: StoreError| Refused(error.code(), stored(&error).into());
    match Writer::open(root, SystemSource) {
        Ok(mut writer) => {
            let user = user(root)?;
            let Some(wanted) = ask.everywhere.take() else {
                return Ok(carry_out(ask, user.as_deref(), &mut writer));
            };
            let home = Alone::new(writer, root, &places.config.at)?;
            everywhere::carry_out(ask, &wanted, user.as_deref(), &home)
        }
        // サーバーか、ほかの操作が、鍵を持っている
        Err(StoreError::Busy) => post(&places, REDACT_PATH, Some(&ask), LIMIT).map_err(|why| {
            let say = match why {
                Unanswered::Said(why) => return why,
                Unanswered::NotRunning => return Refused("busy", stored(&StoreError::Busy).into()),
                Unanswered::Silent => "サーバーの返事が届かない。行われたか分からない",
            };
            let op = &ask.operation;
            let say = format!("{say}。同じ文字列と `--op {op}` で、もう一度行う");
            Refused("unavailable", say)
        }),
        Err(error) => Err(fault(error)),
    }
}

/// 設定に結んである、利用者の担当。
fn user(root: &acz_store::DataRoot) -> Result<Option<String>, Refused> {
    let reader = Reader::open(root).map_err(OpenError::from);
    let user = reader.and_then(|reader| reader.user_actor());
    user.map_err(|error| {
        let say = "設定を読めない。時間を置いて、もう一度行う";
        Refused(error.code(), say.into())
    })
}

fn show(args: &Args<'_>, op: Option<Ulid>, reply: Reply) -> ExitCode {
    let json = args.has("--json");
    match reply {
        Reply::Done { data, warnings } => {
            if json {
                println!("{}", done(op, &data, &warnings, &no_more()));
                return ExitCode::SUCCESS;
            }
            println!("{}", words::words(&data, args.has("--dry-run")));
            for one in &warnings {
                let of = one.reference.as_deref().unwrap_or_default();
                eprintln!("{}: {} {of}", one.code, one.message);
            }
            ExitCode::SUCCESS
        }
        Reply::Refused {
            code,
            message,
            rule,
            look_first,
            missing,
        } => {
            let next: &[_] = match look_first {
                true => &["redact --dry-run"],
                false => &[],
            };
            let why = Denied {
                why: Refused(symbol(&code), message),
                rule,
                op,
                next,
            };
            match json {
                true => {
                    let mut all = denied(knows_space(args).then_some(SPACE), &why);
                    all["error"]["missing"] = json!(missing);
                    println!("{all}");
                }
                false => eprintln!("{}: {}", why.why.0, why.why.1),
            }
            why.why.exit().into()
        }
    }
}
