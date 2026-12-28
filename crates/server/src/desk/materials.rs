//! 会話に渡す材料を、本物の `wmh` と `kbp` から読む（docs/DETAIL.md 8章）。約束は `sources.rs`。
//!
//! 読めなかったわけは、いつも残す。「ない」と言うのは、依頼にTaskが付いていないときと、つないでいないときだけ（ACZ-20）。

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use acz_rules::{Impact, Knowledge, Task, TaskPart, ThreadId, Time, Wants};
use acz_store::{
    AiValue, Checked, DataRoot, GivenTask, LetterTask, OpenTask, Reader, TurnError, Ulid,
};
use serde_json::{Value, json};

use super::http::Refused;
use super::peers::{Call, Failed, Peers, Product, Reply};
use super::sources::{Ask, Found, Read, Source, Unread};

/// 返す前に残す時間。返事を閉じた相手が終わるのを待つ時間（0.2秒）と、読み取りに使う。
const MARGIN: Duration = Duration::from_millis(250);
/// 知識を探すときに渡す文の上限（バイト）。
const WORDS: usize = 4 * 1024;
/// 一度に受け取る知識の数。渡すのは、この中から（8章）。
const MOST: &str = "20";
/// `acz send --task` と返信で、WMHを待つ上限。`acz` が返事を待つ40秒より、短くする。
const LONG: Duration = Duration::from_secs(20);

pub struct FromPeers {
    peers: Peers,
    data: DataRoot,
}

impl FromPeers {
    pub fn new(peers: Peers, data: DataRoot) -> Self {
        Self { peers, data }
    }

    fn read<T>(&self, read: impl FnOnce(&Reader) -> Result<T, TurnError>) -> Result<T, String> {
        let reader = Reader::open(&self.data).map_err(TurnError::from);
        let found = reader.and_then(|reader| read(&reader));
        found.map_err(|_| "ACZの記録を読めない".into())
    }

    /// 会話の担当。担当がなければ、会話そのもの（KBPだけが受ける）
    fn actor(&self, who: ThreadId) -> Result<Option<String>, String> {
        self.read(|reader| reader.thread_actor(who))
    }
}

fn now() -> Time {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    Time(now.map_or(0, |now| i64::try_from(now.as_millis()).unwrap_or(i64::MAX)))
}

/// 相手の返した値。形が違うか、なければ、空のまま。空の値は、どこにも送れない
fn value(ai: &Value) -> Checked {
    let read = ai.to_string().parse::<AiValue>().ok();
    Checked {
        source: read.map(|read| (read, now())),
        enforced: None,
    }
}

/// 送れない相手に、Taskの中身と、送れないことのほかを言わない。どのプロバイダに送れるかは分からないので、どこにも送れない
/// ものとする
fn withheld(task: &OpenTask) -> Read<Task> {
    Read {
        what: Task {
            reference: at_version(&task.reference, task.asked),
            title: String::new(),
            parts: vec![],
            unchecked: None,
        },
        value: Checked {
            source: None,
            enforced: json!({ "all": "deny" }).to_string().parse().ok(),
        },
    }
}

impl Source for FromPeers {
    fn task(&self, ask: &Ask<'_>) -> Option<Result<Read<Task>, Unread<Task>>> {
        if !self.peers.connected().is_linked("wmh") {
            return None;
        }
        let nothing = |why: String| Some(Err(Unread { why, last: None }));
        let open = match self.read(|reader| reader.open_task(ask.thread)) {
            Ok(open) => open?,
            Err(why) => return nothing(why),
        };
        let found = self.read(|reader| {
            let given = |session| reader.given_task(ask.thread, &open.reference, session);
            // 続けるSessionが覚えているのは、そこへ渡したものだけ
            let here = match ask.session {
                Some(session) if ask.wants == Wants::Changed => given(Some(session))?,
                _ => None,
            };
            Ok((given(None)?, here, reader.thread_actor(ask.thread)?))
        });
        let (given, here, actor) = match found {
            Ok(found) => found,
            Err(why) => return nothing(why),
        };
        let unread = |why: String| {
            let last = given.clone().map(|given| Box::new(remembered(given)));
            Some(Err(Unread { why, last }))
        };
        let Some(actor) = actor else {
            return unread("この会話に担当がないので、WMHのTaskを読めない".into());
        };
        let reader = format!("ai:{}", ask.provider);
        let call = |words: &[&str]| {
            self.peers.call(
                Product::Wmh,
                Call {
                    words,
                    by: Some(&actor),
                    reader: Some(&reader),
                    op: None,
                    input: None,
                    until: ask.until - MARGIN,
                },
            )
        };
        let reply = match call(&["brief", &open.reference]) {
            Ok(reply) => reply,
            Err(Failed::Refused { code, .. }) if code == "withheld" => {
                return Some(Ok(withheld(&open)));
            }
            Err(failed) => return unread(failed.why().into()),
        };
        let Some(mut read) = brief(&reply.data, &open.reference) else {
            return unread("WMHのTaskの答えを読めない".into());
        };
        let is_same = |given: &GivenTask| given.reference == read.what.reference;
        if here.as_ref().is_some_and(is_same) {
            return None;
        }
        let lacking = call(&["task", "check", &open.reference]);
        read.what.parts.extend(lacking_part(lacking));
        if let Some(version) = version_of(&read.what.reference).filter(|now| *now != open.asked) {
            let (asked, now) = (version_name(open.asked), version_name(version));
            let text = format!("依頼したときは{asked}、今は{now}");
            read.what.parts.insert(0, part("版", text, true));
        }
        Some(Ok(read))
    }

    fn knowledge(&self, ask: &Ask<'_>) -> Option<Result<Found, String>> {
        if !self.peers.connected().is_linked("kbp") {
            return None;
        }
        Some(self.look_for(ask))
    }
}

impl FromPeers {
    fn look_for(&self, ask: &Ask<'_>) -> Result<Found, String> {
        // Taskを待つのは、残りの半分まで。遅いWMHのために、知識まで取れなくしない
        let left = ask.until.saturating_duration_since(Instant::now());
        let task = ask.task.and_then(|task| task.wait(ask.until - left / 2));
        let (title, words) = self.read(|reader| reader.words_of_work(ask.thread))?;
        let mut input = json!({});
        let put = |input: &mut Value, name: &str, text: Option<&str>| {
            let text = text.map(str::trim).filter(|text| !text.is_empty());
            if let Some(text) = text {
                input[name] = json!(&text[..text.floor_char_boundary(WORDS)]);
            }
        };
        match &task {
            Some(task) => {
                let of = |title: &str| {
                    let mut parts = task.parts.iter();
                    parts
                        .find(|part| part.title == title)
                        .map(|part| part.text.as_str())
                };
                put(&mut input, "title", Some(&task.title));
                put(&mut input, "purpose", of(PURPOSE));
                put(&mut input, "scope", of(SCOPE));
            }
            None => put(&mut input, "title", title.as_deref()),
        }
        put(&mut input, "text", Some(&words));
        if input == json!({}) {
            return Err("探す手がかりの文がない。`kbp search` で探せる".into());
        }
        let actor = self.actor(ask.thread)?;
        let own = format!("acz:thread/{}", Ulid::from_number(ask.thread.0));
        let reply = self.peers.call(
            Product::Kbp,
            Call {
                words: &["match", "--limit", MOST],
                by: Some(actor.as_deref().unwrap_or(&own)),
                reader: Some(&format!("ai:{}", ask.provider)),
                op: None,
                input: Some(&input),
                until: ask.until - MARGIN,
            },
        );
        let reply = reply.map_err(|failed| failed.why().to_owned())?;
        let known = match ask.session {
            Some(session) if ask.wants == Wants::Changed => {
                self.read(|reader| reader.given_knowledge(ask.thread, session))?
            }
            _ => vec![],
        };
        matched(&reply, &known)
    }
}

/// 前に渡したもの。中身は残していないので、題だけになる
fn remembered(given: GivenTask) -> Read<Task> {
    Read {
        what: Task {
            reference: given.reference,
            title: given.title,
            parts: vec![part(
                "中身",
                "前に渡したもの。読み直すには `wmh brief`".into(),
                false,
            )],
            unchecked: None,
        },
        value: given.value,
    }
}

const PURPOSE: &str = "目的";
const SCOPE: &str = "範囲";

fn part(title: &str, text: String, keep: bool) -> TaskPart {
    TaskPart {
        title: title.into(),
        text,
        keep,
    }
}

/// 依頼に残した版の名前。下書きには、まだ版がない
pub(super) fn version_name(version: i64) -> String {
    match version {
        0 => "下書き".into(),
        version => format!("{version}版"),
    }
}

/// 版を付けた参照。下書きなら、付けない
pub(super) fn at_version(reference: &str, version: i64) -> String {
    match version {
        0 => reference.into(),
        version => format!("{reference}@{version}"),
    }
}

fn version_of(reference: &str) -> Option<i64> {
    reference.rsplit_once('@')?.1.parse().ok()
}

/// `wmh brief` の節の名前、見出し、削らないか。大事な順
const SECTIONS: [(&str, &str, bool); 13] = [
    ("out_of_scope", "対象外", true),
    ("conditions", "受入条件", true),
    ("open_questions", "未決の問い", true),
    ("purpose", PURPOSE, false),
    ("scope", SCOPE, false),
    ("summary", "要点", false),
    ("waits", "待つ理由", false),
    ("integrate_into", "取り込み先", false),
    ("inputs", "参照する資料", false),
    ("related", "関係する対象", false),
    ("my_rights", "任された範囲", false),
    ("acceptors", "受入を判断する人", false),
    ("assignee", "担当", false),
];

/// 約束の形でないか、別のTaskの答えなら `None`
fn brief(data: &Value, wanted: &str) -> Option<Read<Task>> {
    let reference = data["ref"].as_str()?;
    let (base, _) = reference.rsplit_once('@').unwrap_or((reference, ""));
    let sections = data["sections"].as_object()?;
    if base != wanted {
        return None;
    }
    let hidden: Vec<&str> = data["hidden"]
        .as_array()
        .map(|all| all.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut parts = vec![];
    for (name, title, keep) in SECTIONS {
        let text = sections.get(name).and_then(section);
        // 伏せたものを、ないと受け取られないように
        let text = match hidden.contains(&name) {
            true => Some("（伏せられている）".into()),
            false => text,
        };
        parts.extend(text.map(|text| part(title, text, keep)));
    }
    let title = sections.get("title").and_then(|one| one["text"].as_str());
    Some(Read {
        what: Task {
            reference: reference.into(),
            title: title.unwrap_or("（題は伏せられている）").into(),
            parts,
            unchecked: None,
        },
        value: value(&data["ai"]),
    })
}

/// 節の文。空なら `None`
fn section(section: &Value) -> Option<String> {
    if let Some(items) = section["items"].as_array() {
        let lines: Vec<String> = items
            .iter()
            .map(|one| format!("\n- {}", line(one)))
            .collect();
        return (!lines.is_empty()).then(|| lines.concat());
    }
    let text = section["text"].as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// 並びの1件。文か題と、参照、状態、答え
fn line(one: &Value) -> String {
    let word = |name: &str| one[name].as_str().filter(|text| !text.is_empty());
    let hides = |name: &str| {
        let hidden = one["hidden"].as_array();
        hidden.is_some_and(|all| all.iter().any(|one| one == name))
    };
    let head = ["text", "message", "title", "name"]
        .into_iter()
        .find_map(word);
    let mut line = head.map_or_else(|| "（題は伏せられている）".into(), str::to_owned);
    let mut more: Vec<String> = ["ref", "state", "role", "to"]
        .into_iter()
        .filter_map(word)
        .map(str::to_owned)
        .collect();
    if one["changed"] == true {
        more.push("新しい版がある".into());
    }
    if !more.is_empty() {
        line.push_str(&format!("（{}）", more.join("。")));
    }
    let answer = [one["choice"]["label"].as_str(), word("answer")];
    let answer: Vec<&str> = answer.into_iter().flatten().collect();
    if !answer.is_empty() {
        line.push_str(&format!("。答え：{}", answer.join("。")));
    } else if hides("answer") || hides("choice") {
        line.push_str("。答えは伏せられている");
    }
    line
}

const LACKING: &str = "足りない項目";

/// 足りない項目があれば、相談として渡す（5章）。確かめられなければ、そう書く
fn lacking_part(check: Result<Reply, Failed>) -> Option<TaskPart> {
    let text = match check
        .map_err(|failed| failed.why().to_owned())
        .and_then(|reply| missing(&reply))
    {
        Ok(all) if all.is_empty() => return None,
        Ok(all) => format!(
            "{}\nこの依頼は、相談として届いている。補われるまで、引き受けの返信はできない。`acz reply --as question` で相談する",
            all.iter()
                .map(|one| format!("\n- {one}"))
                .collect::<String>()
        ),
        Err(why) => format!("あるかを確かめられなかった（{why}）"),
    };
    Some(part(LACKING, text, true))
}

fn missing(reply: &Reply) -> Result<Vec<String>, String> {
    let all = reply.data["missing"].as_array();
    let all = all.ok_or_else(|| "WMHの答えを読めない".to_owned())?;
    let said = |one: &Value| {
        let text = one["message"].as_str().or(one["field"].as_str());
        text.unwrap_or("（わけは分からない）").to_owned()
    };
    Ok(all.iter().map(said).collect())
}

/// `kbp match` の答え。`known` は、もう渡してある参照
fn matched(reply: &Reply, known: &[String]) -> Result<Found, String> {
    let unread = || "KBPの答えを読めない".to_owned();
    let items = reply.data["items"].as_array().ok_or_else(unread)?;
    let warned = |code: &str| {
        let all = reply.warnings.as_array();
        all.is_some_and(|all| all.iter().any(|one| one["code"] == code))
    };
    if items.is_empty() && warned("no_words") {
        return Err(
            "手がかりの語を拾えなかった。当てはまる知識がないとは限らない。`kbp search` で探せる"
                .into(),
        );
    }
    let mut found = Found {
        more: reply.more["limited"]
            .as_u64()
            .map_or(0, |more| usize::try_from(more).unwrap_or(usize::MAX)),
        ..Found::default()
    };
    for one in items {
        let reference = one["ref"].as_str().ok_or_else(unread)?;
        if known.iter().any(|known| known == reference) {
            continue;
        }
        let text = |name: &str| {
            one[name]
                .as_str()
                .unwrap_or("（伏せられている）")
                .to_owned()
        };
        found.all.push(Read {
            what: Knowledge {
                reference: reference.into(),
                impact: match one["impact"].as_str() {
                    Some("low") => Impact::Low,
                    Some("normal") => Impact::Middle,
                    // 知らない値は、見落とさない方に倒す
                    _ => Impact::High,
                },
                title: text("title"),
                gist: text("summary"),
                closes: vec![],
            },
            value: match warned("stale_source") {
                // KBPが、元の値を確かめ直せなかった。今、確かめたことにはしない
                true => super::feed::value(&one["ai"], true),
                false => value(&one["ai"]),
            },
        });
    }
    Ok(found)
}

// ── 依頼と返信に付けるTask ──

/// 送る前に見たTask。
pub(super) struct SeenTask {
    /// 今の版と、値
    pub task: LetterTask,
    /// 足りない項目
    pub lacking: Vec<String>,
}

/// `wmh:task/<ID>` と、書いてあれば版。
pub(super) fn task_reference(text: &str) -> Option<(String, Option<i64>)> {
    let (base, version) = match text.split_once('@') {
        Some((base, version)) => (base, Some(version.parse().ok().filter(|no| *no > 0)?)),
        None => (text, None),
    };
    let id: Ulid = base.strip_prefix("wmh:task/")?.parse().ok()?;
    Some((format!("wmh:task/{id}"), version))
}

/// ないTaskと、読めないTaskは、分けずに断る。わけから、送れないものがあると分からないように
pub(super) fn look_at_task(
    peers: Option<&Peers>,
    reference: &str,
    actor: Option<&str>,
    provider: Option<&str>,
) -> Result<SeenTask, Refused> {
    let peers = peers.filter(|peers| peers.connected().is_linked("wmh"));
    let peers = peers
        .ok_or_else(|| Refused::unsupported("WMHにつないでいないので、Taskの参照は付けられない"))?;
    let actor = actor.ok_or_else(|| Refused::blocked("担当なしの会話は、WMHのTaskを扱えない"))?;
    let reader = provider.map_or_else(|| "ai".into(), |provider| format!("ai:{provider}"));
    let until = Instant::now() + LONG;
    let call = |words: &[&str]| {
        let (by, reader) = (Some(actor), Some(reader.as_str()));
        let (op, input) = (None, None);
        let call = Call {
            words,
            by,
            reader,
            op,
            input,
            until,
        };
        peers.call(Product::Wmh, call)
    };
    let gone = || Refused::not_found("そのTaskはないか、この会話では読めない");
    let refused = |failed: Failed| match &failed {
        Failed::Refused { code, .. } if matches!(code.as_str(), "withheld" | "not_found") => gone(),
        failed => Refused::by_peer(failed),
    };
    let found = call(&["resolve", reference]).map_err(refused)?;
    let one = &found.data["items"][0];
    let unread = || Refused::unavailable_because("WMHの答えを読めない");
    match one["status"].as_str() {
        Some("ok") => {}
        Some("unavailable") | None => return Err(unread()),
        Some(_) => return Err(gone()),
    }
    let version = one["current_version"].as_i64().or(one["version"].as_i64());
    let check = call(&["task", "check", reference]).map_err(refused)?;
    Ok(SeenTask {
        task: LetterTask {
            reference: reference.into(),
            // 下書きには、まだ版がない
            version: version.unwrap_or(0),
            value: settled(value(&one["ai"])),
        },
        lacking: missing(&check).map_err(|_| unread())?,
    })
}

/// 初めて読んだ値は、そのまま使う
fn settled(value: Checked) -> Checked {
    let read = value.source.as_ref().map(|(read, _)| read.clone());
    Checked {
        enforced: read,
        ..value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ACZ-17：Taskのうち、上限を超えても削らないのは、対象外、受入条件、未決の問い（8章）
    #[test]
    fn acz_17_only_these_parts_of_a_task_are_never_cut() {
        let sections: serde_json::Map<String, Value> = SECTIONS
            .iter()
            .map(|(name, _, _)| ((*name).into(), json!({ "text": "架空の文" })))
            .collect();
        let data = json!({ "ref": "wmh:task/T-1@1", "sections": sections });
        let read = brief(&data, "wmh:task/T-1").unwrap();
        let kept: Vec<&str> = read
            .what
            .parts
            .iter()
            .filter(|part| part.keep)
            .map(|part| part.title.as_str())
            .collect();
        assert_eq!(kept, ["対象外", "受入条件", "未決の問い"]);
        assert_eq!(read.what.parts.len(), SECTIONS.len());
    }
}
