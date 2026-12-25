//! 渡す文章の材料をそろえ、規則（`acz_rules::compose`）に渡す（8章）。選び方と減らし方は、規則が決める。

use std::path::Path;

use acz_rules::{
    Composed, ContextLimits, Handling, Listed, Materials, Section, ThreadId, TooLarge, TurnNo,
    TurnSet, compose,
};
use acz_runner::ToPrepare;
use acz_store::{Again, Before, ContextPolicy, GivenItem, How, Session, Ulid};
use acz_workspace_git::Reading;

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

/// これまでの会話があるのに、新しいSessionで始めるわけ。
pub fn why_new(turn: &ToPrepare, moved: bool, before: &Before) -> Option<String> {
    before.talk.as_ref()?;
    let moved = moved.then(|| "作業場所を移った".into());
    let why = turn.lost.clone().or(moved).or(before.last_end.clone());
    Some(why.unwrap_or_else(|| "続けられるSessionがない".into()))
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
    /// 変わった「守ること」。
    pub news: Option<String>,
    pub request: String,
    pub rooms: &'a Path,
    pub place: &'a Path,
}

/// 渡す文と、渡したものの一覧。「守ること」の行は入らない。
pub fn text(before: Before, around: Around<'_>) -> Result<(String, Vec<GivenItem>), String> {
    let Around { who, request, .. } = around;
    let from = Materials {
        rules_in_field: around.rules,
        note: before.note.as_ref().map(|n| (n.note.clone(), n.version)),
        note_withheld: before.note_withheld,
        folder: before
            .talk
            .is_some()
            .then(|| folder(around.rooms, around.place)),
        again: before.talk.is_none(),
        talk: before.talk,
        notices: around.cut.iter().chain(&around.news).cloned().collect(),
        request,
        ..Materials::default()
    };
    let made = compose(&from, around.limits).map_err(|over| too_large(&over))?;
    let mut given = vec![];
    // これまでの会話を渡すときは、文の全体を残す。ほかに原本がない
    let added = made.text.strip_suffix(&from.request).unwrap_or_default();
    match from.talk {
        Some(_) => given.push(GivenItem::from_acz(added.trim_end().into())),
        None => given.extend(around.cut.map(GivenItem::from_acz)),
    }
    given.extend(before.note.map(|note| note.given(who)));
    given.extend(talk(who, &made, &before.left_out));
    Ok((made.text, given))
}

fn too_large(over: &TooLarge) -> String {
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
