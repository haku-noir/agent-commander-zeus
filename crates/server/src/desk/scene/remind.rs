//! 圧縮の後に、応答の途中で渡し直す文章（8章「場面」）。今の仕事のTaskと現在地と知識、今のTurnの依頼、指示欄より
//! 新しい「守ること」。
//!
//! 準備（`prepare`）と同じ確かめを通す。渡せないものは入れず、そのことは利用者への記録にだけ残す。渡す文には書かない。

use std::time::Instant;

use acz_provider_traits::TurnInput;
use acz_rules::{Materials, Scene, compose, wanted};
use acz_runner::{Remind, Reminder};
use acz_store::{Again, GivenItem, TurnError, Ulid};

use super::super::handover::{self, Work};
use super::super::letters;
use super::super::rules::{self, Now, Opened};
use super::super::sources::Ask;
use super::TalkScene;

const SAY: &str = "会話が圧縮されたので、今の仕事を渡し直す。新しい依頼ではない。";
/// 依頼がないときに、末尾に残る見出し。
const NO_REQUEST: &str = "## 今回の依頼（指示）\n";

impl TalkScene {
    pub(super) fn reminder(&self, to: Remind<'_>) -> Result<Reminder, String> {
        let Remind {
            thread: who,
            turn,
            provider,
            session,
        } = to;
        let found = self.read(|reader| {
            let row = reader.thread_row(who)?;
            let before = reader.before_sending(who, turn, provider, Again::Note, Some(session))?;
            let inputs = reader.current_request(who, turn)?;
            Ok((row, before, inputs, reader.value_now(who)?))
        })?;
        let (row, before, inputs, own) = found;
        let row = row.ok_or("この会話は、もうない")?;
        // 準備と同じく、送れないものがあるときは、何も渡さない
        if before.denied || !before.unsendable.is_empty() {
            let note = format!(
                "圧縮の後の差し込みはしていない。この会話を、{provider} に送ってよいか確かめられない"
            );
            return Ok(Reminder {
                note: Some(note),
                ..Reminder::default()
            });
        }
        let mut held = Vec::new();
        if before.note_withheld {
            held.push("現在地");
        }

        let workspace: Ulid = row
            .workspace
            .parse()
            .map_err(|_| "作業場所の番号を読めない")?;
        let profile = row.profile.parse::<Ulid>();
        let profile = profile.map_err(|_| "Profileの番号を読めない")?;
        let found = self.read(|reader| {
            let Some(profile) = reader.profile(profile)? else {
                return Ok(None);
            };
            let now = Now {
                shared: reader.instructions(None)?,
                local: reader.instructions(Some(workspace))?,
                profile,
            };
            let told = reader.told_rules(who, provider, true)?;
            Ok::<_, TurnError>(Some((now, told)))
        })?;
        let (now, told) = found.ok_or("この会話のProfileを読めない")?;
        let scratch = self.here.scratch(who);
        let rules = rules::parts(
            &now,
            Opened {
                provider,
                connected: &self.here.connected.names(),
                scratch: Some(&scratch),
                permissions: &now.profile.content.permissions,
            },
        );
        let changed = told.map(|told| rules::changed(&now, &rules, &told));
        let changed = changed.unwrap_or_default();

        let context = &now.profile.content.context;
        let ask = Ask {
            thread: who,
            provider,
            wants: wanted(Scene::Compacted).work,
            session: Some(session),
            until: Instant::now() + self.wait,
            task: None,
        };
        let knows = context.knowledge != Some(false);
        let both = self.here.sources.read(&ask, knows);
        let work = Work::of(both, &own, &|value| value.allows(provider));

        let mut from = Materials {
            rules_in_field: rules::field(&rules).map_or(0, |field| field.len()),
            note: before.note.as_ref().map(|n| (n.note.clone(), n.version)),
            again: true,
            ..Materials::default()
        };
        work.put(&mut from);
        if work.denied {
            // 送れないことを、渡す文に書かない
            from.task = None;
            held.push("Task");
        }
        let mut request = match inputs.is_empty() {
            true => String::new(),
            false => letters::text(&inputs).text,
        };
        // 差し込みには、ファイルを載せない。名前と場所を書く
        let files = self.read(|reader| handover::attachments(reader, &self.here.data, &inputs))?;
        for file in files {
            file.append_hint(&mut request);
        }
        let news = rules::words(&changed);
        let gives = from.note.is_some()
            || from.task.is_some()
            || from.knowledge.is_some()
            || news.is_some()
            || !request.is_empty();
        let mut note = match gives {
            true => "圧縮の後、今の仕事を渡し直した".to_string(),
            false => "圧縮の後に渡し直すものはなかった".to_string(),
        };
        if !held.is_empty() {
            let held = held.join("、");
            note.push_str(&format!(
                "。{held}は、送ってよいか確かめられないので、入れていない"
            ));
        }
        if !gives {
            return Ok(Reminder {
                note: Some(note),
                ..Reminder::default()
            });
        }
        let say = letters::notice(SAY);
        from.notices = [Some(say.clone()), news].into_iter().flatten().collect();
        from.request = request;
        let made = compose(&from, &handover::limits(context))
            .map_err(|over| handover::too_large(&over))?;
        let text = made.text.strip_suffix(NO_REQUEST).unwrap_or(&made.text);
        let mut given = vec![GivenItem::from_acz(say)];
        given.extend(work.given(&made));
        given.extend(before.note.map(|note| note.given(who)));
        given.extend(rules::given(changed, true));
        Ok(Reminder {
            input: Some(TurnInput::text(text.trim_end().to_string())),
            given,
            note: Some(note),
        })
    }
}
