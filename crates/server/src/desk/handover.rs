//! 渡す文章の材料をそろえ、規則（`acz_rules::compose`）に渡す（8章）。選び方と減らし方は、規則が決める。

use std::path::Path;

use acz_provider_traits::TurnAttachment;
use acz_rules::{
    Composed, ContextLimits, Got, Handling, Knowledge, Listed, Materials, Scene, Section, Speaker,
    Task, ThreadId, TooLarge, TurnNo, TurnSet, Utterance, compose, turn_words,
};
use acz_runner::ToPrepare;
use acz_store::{
    Again, AiValue, Before, Checked, ContextPolicy, DataRoot, GivenItem, How, InputText, Reader,
    Session, TurnError, Ulid,
};
use acz_workspace_git::Reading;

use super::PROVIDERS;
use super::rules::Part;
use super::sources::{Both, Read, Unread};

/// 会話に、何を渡し直すか。`session` は、続けるSession。
pub fn again(session: Option<&Session>, was_read: bool) -> Again {
    match session {
        None => Again::All,
        Some(session) if !session.needs_context => Again::Changed,
        // 圧縮された
        Some(_) if was_read => Again::Note,
        // 開いただけで、まだ何も読んでいない
        Some(_) => Again::All,
    }
}

/// 続けられるSessionがあるのに、続けないわけ。
pub enum Dropped {
    /// 作業場所を移った
    Moved,
    /// 抜くと決めたTurnを覚えている
    LeftOut,
}

/// これまでの会話があるのに、新しいSessionで始めるわけ。
/// 送れないTurnを抜いたなら、そのことも書く。利用者に見せるもので、プロバイダには渡さない。
pub fn why_new(turn: &ToPrepare, dropped: Option<Dropped>, before: &Before) -> Option<String> {
    before.talk.as_ref()?;
    let dropped = dropped.map(|dropped| match dropped {
        Dropped::Moved => "作業場所を移った".into(),
        Dropped::LeftOut => "渡さないと決めたやり取りを、AIの側の前の会話が覚えている".into(),
    });
    let why = turn.lost.clone().or(dropped).or(before.last_end.clone());
    let mut why = why.unwrap_or_else(|| "続けられる、AIの側の会話がない".into());
    if !before.left_out.is_empty() {
        let turns = turn_words(&before.left_out);
        why.push_str(&format!(
            "。{turns} は、送ってよいか確かめられないので、渡していない"
        ));
    }
    Some(why)
}

/// どの場面か。集める材料は、規則（[`wanted`]）が決める。
pub fn scene(before: &Before, again: Again, goes_on: bool) -> Scene {
    if before.back {
        return Scene::Back;
    }
    match (before.talk.is_some(), again) {
        (true, _) => Scene::Fresh,
        (false, Again::Note) => Scene::Compacted,
        (false, Again::Changed) if goes_on => Scene::Continue,
        // 開いただけの会話も、まだ何も渡していない
        (false, _) => Scene::New,
    }
}

/// 反映していない会話が、これを超えたら、現在地の更新を頼む（バイト）。
const UNREFLECTED: usize = 18 * 1024;

/// 現在地の更新を頼む文。`rules` に `acz note` の案内がなければ、直し方を知らないので、頼まない。
pub fn ask_for_note(rules: &[Part], unreflected: usize) -> Option<String> {
    let knows = rules.iter().any(|part| part.text.contains("`acz note"));
    (knows && unreflected > UNREFLECTED).then(|| {
        format!(
            "[ACZからの知らせ。利用者の文ではない]\n現在地に反映していない会話が、約{}KBたまった。区切りのよいところで、\
             `acz note show` で現在地を読み、`acz note add`・`change`・`done` で、目的、決まったこと、未決、次の一手、\
             触れてはいけないことを直す。圧縮や引き継ぎの後には、現在地に書いていないことが失われ得る。\n[知らせの終わり]",
            unreflected / 1024
        )
    })
}

/// WMHとKBPから読んだもの。送ってよいかを確かめてある。
#[derive(Default)]
pub struct Work {
    task: Option<Got<Task>>,
    task_value: Checked,
    knowledge: Option<Got<Vec<Knowledge>>>,
    more: usize,
    /// 知識の参照と、題、値。
    known: Vec<(String, String, Checked)>,
    /// 送れない知識の参照。
    withheld: Vec<String>,
    /// Taskを、このプロバイダに送れない。
    pub denied: bool,
    /// `denied` のうち、送れないと分かっている。偽なら、確かめられない
    pub forbidden: bool,
    /// Taskを取得できなかったわけ。
    pub unread: Option<String>,
    /// 前に渡したTaskを渡すとき、その値を最後に確かめた時刻。
    pub last_checked: Option<String>,
}

/// 使う値。相手の値を初めて読んだときは、そのまま使う。
fn settled(value: Checked) -> Checked {
    let read = value.source.as_ref().map(|(value, _)| value.clone());
    Checked {
        enforced: value.enforced.or(read),
        ..value
    }
}

impl Work {
    /// `own` は会話の今の値、`may` は渡してよい値か。確かめたことのない値は、渡さない（ACZ-23）。
    pub fn of(both: Both, own: &AiValue, may: &dyn Fn(&AiValue) -> bool) -> Self {
        let mut work = Self::default();
        let fine = |value: &Checked| value.enforced.as_ref().is_some_and(may);
        let put = |work: &mut Self, read: Read<Task>, unchecked: Option<String>| {
            let value = settled(read.value);
            work.denied = !fine(&value);
            work.forbidden = work.denied && value.enforced.is_some();
            let what = Task {
                unchecked,
                ..read.what
            };
            work.task = Some(match work.denied {
                true => Err("送ってよいか確かめられない".into()),
                false => Ok(what),
            });
            work.task_value = value;
        };
        match both.task {
            None => {}
            Some(Ok(read)) => put(&mut work, read, None),
            Some(Err(Unread { why, last })) => {
                work.unread = Some(why.clone());
                match last {
                    Some(last) => {
                        let at = last
                            .value
                            .source
                            .as_ref()
                            .map(|(_, at)| acz_store::time_text(at.0));
                        let words = match &at {
                            Some(at) => format!("{why}。最後に確かめたのは {at}"),
                            None => why,
                        };
                        put(&mut work, *last, Some(words));
                        work.last_checked = at.filter(|_| !work.denied);
                    }
                    None => work.task = Some(Err(why)),
                }
            }
        }
        work.knowledge = both.known.map(|found| {
            let found = found?;
            work.more = found.more;
            let mut all = vec![];
            for read in found.all {
                let value = settled(read.value);
                let mut one = read.what;
                if !fine(&value) {
                    work.withheld.push(one.reference);
                    continue;
                }
                // 渡すと、この会話が新しく送れなくなるプロバイダ
                let closes = |to: &&&str| {
                    own.allows(to)
                        && !value
                            .enforced
                            .as_ref()
                            .is_some_and(|value| value.allows(to))
                };
                let closes = PROVIDERS.iter().filter(closes);
                one.closes = closes.map(ToString::to_string).collect();
                let title = one.title.clone();
                work.known.push((one.reference.clone(), title, value));
                all.push(one);
            }
            Ok(all)
        });
        work
    }

    pub fn put(&self, from: &mut Materials) {
        from.task = self.task.clone();
        from.knowledge = self.knowledge.clone();
        from.more_knowledge = self.more;
    }

    /// 渡したものの一覧に残す行。題を隠した知識は、読んだものに数えない（ACZ-47）。
    pub fn given(&self, made: &Composed) -> Vec<GivenItem> {
        let mut all = vec![];
        let item = |how, section: &str, reference: &str| {
            let mut item = GivenItem::new(how);
            item.section = Some(section.into());
            item.reference = Some(reference.into());
            item
        };
        let omitted = |reference: &str, why: &str| {
            let mut item = item(How::Omitted, "knowledge", reference);
            item.reason = Some(why.into());
            item
        };
        if let Some(Ok(task)) = &self.task {
            let mut item = item(How::Given, "task", &task.reference);
            item.title = Some(task.title.clone());
            item.value = self.task_value.clone();
            all.push(item);
        }
        let hidden = |reference: &str| {
            let mut known = self.knowledge.iter().flatten().flatten();
            known.any(|one| one.reference == reference && !one.is_told())
        };
        for (reference, title, value) in &self.known {
            let given = made.listed.iter().any(|one| {
                one.section == Section::Knowledge
                    && one.how == Handling::Given
                    && one.what.as_ref() == Some(reference)
            });
            all.push(match (given, hidden(reference)) {
                (true, false) => {
                    let mut item = item(How::Given, "knowledge", reference);
                    item.title = Some(title.clone());
                    item.value = value.clone();
                    item
                }
                (true, true) => omitted(reference, "closes"),
                (false, _) => omitted(reference, "limit"),
            });
        }
        all.extend(self.withheld.iter().map(|one| omitted(one, "unsendable")));
        all
    }
}

/// Profileの上書きを当てた上限。
pub fn limits(policy: &ContextPolicy) -> ContextLimits {
    let mut limits = ContextLimits::default();
    for (name, value) in [
        ("rules", &mut limits.rules),
        ("work", &mut limits.work),
        ("knowledge", &mut limits.knowledge),
        ("history", &mut limits.history),
        ("references", &mut limits.references),
        ("total", &mut limits.total),
    ] {
        if let Some(set) = policy.limits.get(name) {
            *value = usize::try_from(*set).unwrap_or(usize::MAX);
        }
    }
    limits
}

/// 作業フォルダの状態。読めなければ、そのわけ。
fn folder(rooms: &Path, place: &Path) -> Result<String, String> {
    let mut above = place.ancestors();
    if !above.any(|at| at.join(".git").exists()) {
        return Ok("Gitで管理していない".into());
    }
    let read = Reading::open(rooms, place).and_then(|reading| reading.state());
    read.map_err(|why| why.to_string())
}

/// 組み立てに要る、会話の外のもの。
pub struct Around<'a> {
    pub who: ThreadId,
    /// 指示欄に入れる「守ること」の大きさ。
    pub rules: usize,
    pub limits: &'a ContextLimits,
    /// 前の応答が途中で終わったことの知らせ。
    pub cut: Option<String>,
    /// 尋ねたことの取り下げと、断ったときの言葉の知らせ。
    pub asks: Option<String>,
    /// 変わった「守ること」。
    pub news: Option<String>,
    /// 現在地の更新を頼む文。
    pub ask_note: Option<String>,
    pub scene: Scene,
    pub work: Work,
    pub request: String,
    pub rooms: &'a Path,
    pub place: &'a Path,
}

/// 渡す文と、渡したものの一覧。「守ること」の行は入らない。
pub fn text(before: Before, around: Around<'_>) -> Result<(String, Vec<GivenItem>), String> {
    let Around { who, request, .. } = around;
    let (scene, work) = (around.scene, around.work);
    let notices = [&around.cut, &around.asks, &around.news, &around.ask_note];
    let mut from = Materials {
        rules_in_field: around.rules,
        note: before.note.as_ref().map(|n| (n.note.clone(), n.version)),
        note_withheld: before.note_withheld,
        folder: before
            .talk
            .is_some()
            .then(|| folder(around.rooms, around.place)),
        again: matches!(scene, Scene::Continue | Scene::Compacted | Scene::Back),
        talk: before.talk,
        notices: notices.into_iter().flatten().cloned().collect(),
        request,
        ..Materials::default()
    };
    work.put(&mut from);
    let made = compose(&from, around.limits).map_err(|over| too_large(&over))?;
    let mut given = vec![];
    // これまでの会話を渡すときは、文の全体を残す。ほかに原本がない
    let added = made.text.strip_suffix(&from.request).unwrap_or_default();
    match from.talk {
        Some(_) => {
            let whole = GivenItem::from_acz(added.trim_end().into());
            given.push(match around.ask_note {
                Some(_) => whole.asks_for_note(),
                None => whole,
            });
        }
        None => {
            let told = [around.cut, around.asks];
            given.extend(told.into_iter().flatten().map(GivenItem::from_acz));
            let asked = around.ask_note.map(GivenItem::from_acz);
            given.extend(asked.map(GivenItem::asks_for_note));
        }
    }
    given.extend(work.given(&made));
    given.extend(before.note.map(|note| note.given(who)));
    given.extend(talk(who, &made, &before.left_out));
    Ok((made.text, given))
}

/// 入力の添付。中身のファイルがないものは、渡さない。
pub fn attachments(
    reader: &Reader,
    root: &DataRoot,
    inputs: &[InputText],
) -> Result<Vec<TurnAttachment>, TurnError> {
    let ids = inputs.iter().flat_map(|input| &input.attachments);
    files(reader, root, ids.copied())
}

fn files(
    reader: &Reader,
    root: &DataRoot,
    ids: impl Iterator<Item = Ulid>,
) -> Result<Vec<TurnAttachment>, TurnError> {
    let mut all = vec![];
    for id in ids {
        if let Some(file) = reader.attachment(root, id)? {
            all.push(TurnAttachment {
                id: id.to_string(),
                mime: file.media_type,
                filename: file.name,
                path: file.path.to_string_lossy().into_owned(),
            });
        }
    }
    Ok(all)
}

const NOT_SENT_AGAIN: &str = "中身は送り直していない。要るものは、パスから読む。";

/// 引き継ぐTurnの添付を、会話に足す。中身は送り直さず、名前と場所を書く。渡さないTurnのものは、`before` にない。
pub fn name_files(reader: &Reader, root: &DataRoot, before: &mut Before) -> Result<(), TurnError> {
    let Some(talk) = &mut before.talk else {
        return Ok(());
    };
    for turn in &mut talk.turns {
        let ids = before.files.iter().filter(|(no, _)| *no == turn.no);
        let found = files(reader, root, ids.map(|(_, id)| *id))?;
        if found.is_empty() {
            continue;
        }
        let mut text = NOT_SENT_AGAIN.to_owned();
        for file in found {
            file.append_hint(&mut text);
        }
        // 返答より前に置く
        let agent = |said: &Utterance| matches!(said.by, Speaker::Agent(_));
        let at = turn.said.iter().position(agent).unwrap_or(turn.said.len());
        let said = Utterance {
            by: Speaker::Other("利用者が添えたファイル".into()),
            text,
            seq: None,
        };
        turn.said.insert(at, said);
    }
    Ok(())
}

pub fn too_large(over: &TooLarge) -> String {
    let TooLarge {
        section,
        bytes,
        limit,
    } = over;
    let what = match section {
        Some(Section::Rules) => "守ること",
        Some(Section::Task) => "Taskの、削らない項目",
        Some(Section::Note) => "現在地の、削らない項目",
        _ => "渡すものの合計",
    };
    format!("{what}が、上限を超えた（{bytes}バイト。上限は{limit}バイト）")
}

/// 会話の行。渡さなかったわけは、ここにだけ残す（9章）。
fn talk(who: ThreadId, made: &Composed, withheld: &TurnSet) -> Vec<GivenItem> {
    let thread = Ulid::from_number(who.0);
    let mut all = vec![];
    for one in made
        .listed
        .iter()
        .filter(|one| one.section == Section::Talk)
    {
        let Listed { turns, how, .. } = one;
        // 範囲が広すぎると、値をたどれない
        let ranges = turns.ranges().iter().flat_map(|(first, last)| {
            let starts = (first.0..=last.0).step_by(1000);
            starts.map(|at| (at, last.0.min(at + 999)))
        });
        for (at, (from, to)) in ranges.enumerate() {
            let mut item = GivenItem::new(How::Given);
            item.section = Some("talk".into());
            item.reference = Some(format!("acz:thread/{thread}#turn={from}-{to}"));
            if *how == Handling::Omitted {
                item.how = How::Omitted;
                let held = withheld.contains(TurnNo(from));
                item.reason = Some(if held { "unsendable" } else { "limit" }.into());
            }
            // 件数と分量は、まとめて数えてあるので、初めの行にだけ書く
            if at == 0 {
                item.bytes = Some(one.bytes as u64);
                if *how == Handling::Omitted {
                    item.count = one.count.max(1) as u64;
                }
            }
            all.push(item);
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_overrides_the_limits_by_name() {
        let mut policy = ContextPolicy::default();
        assert_eq!(limits(&policy), ContextLimits::default());
        policy.limits.insert("history".into(), 4096);
        policy.limits.insert("rules".into(), 2048);
        let limits = limits(&policy);
        assert_eq!((limits.history, limits.rules), (4096, 2048));
        assert_eq!(limits.total, ContextLimits::default().total);
    }

    /// 直し方の案内がない会話と、まだ少ない会話には、現在地の更新を頼まない
    #[test]
    fn a_note_is_asked_for_only_when_it_can_be_written_and_much_was_said() {
        let part = |text: &str| Part {
            name: "operations",
            title: "使える操作",
            version: None,
            from: None,
            text: text.into(),
        };
        let knows = [part("- `acz note add` で足す。")];
        assert_eq!(
            ask_for_note(&[part("- `acz now` で取り直せる。")], 40_000),
            None
        );
        assert_eq!(ask_for_note(&knows, 18 * 1024), None);
        let asked = ask_for_note(&knows, 40_000).unwrap();
        assert!(asked.contains("約39KB") && asked.starts_with("[ACZからの知らせ"));
    }

    #[test]
    fn the_folder_is_told_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let rooms = dir.path().join("rooms");
        let place = dir.path().join("place");
        std::fs::create_dir_all(&place).unwrap();
        assert_eq!(folder(&rooms, &place).unwrap(), "Gitで管理していない");
        // 壊れているときは、ないことにしない
        std::fs::write(place.join(".git"), "gitdir: nowhere").unwrap();
        assert!(folder(&rooms, &place).is_err());
    }
}
