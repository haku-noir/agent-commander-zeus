//! 会話の開き方と、渡す文章。入力の文章は、そのまま渡す。前の応答が途中で終わっているか、「守ること」が変わって
//! いれば、ACZからの文を前に添える。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use acz_provider_traits::link::{Aside, EnvVars};
use acz_rules::{ThreadId, TurnSet};
use acz_runner::{OpenAs, Opening, PrepareError, Ready, Scene, ToPrepare};
use acz_store::{CutTurn, GivenItem, Reader, SentLetter, SharedRow, TurnError, Ulid};

use super::env::pick;
use super::rules::{self, Now, Opened};
use super::{Here, Keys, asks, letters};

/// どの会話でも同じ環境変数。サーバーを始めるときに、一度だけ決める。
#[derive(Clone)]
pub struct Shared {
    /// `PATH`。先頭が、`git-remote-acz` と `acz` のフォルダ
    path: String,
    /// pushを仲介役に受けさせる設定
    broker: Vec<(String, String)>,
}

impl Shared {
    /// `helper` は `git-remote-acz` の場所。開発の道具を探すので、数秒かかることがある。
    pub fn find(helper: &Path) -> Self {
        let path = acz_os_platform::agent_search_path().map(OsString::from);
        let path = path
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        Self::of(helper, path)
    }

    /// `path` は、`PATH` の元にするもの。
    pub fn of(helper: &Path, path: impl Into<OsString>) -> Self {
        let path = path.into();
        let mut places: Vec<PathBuf> = helper.parent().map(Into::into).into_iter().collect();
        places.extend(std::env::split_paths(&path));
        let path = std::env::join_paths(places).unwrap_or(path);
        Self {
            path: path.to_string_lossy().into_owned(),
            broker: acz_broker::agent_environment(helper),
        }
    }
}

pub struct TalkScene {
    here: Here,
    shared: Shared,
    reader: Mutex<Reader>,
    keys: Keys,
}

/// `all` に重ねる。Windowsでは `Path` のように書かれているので、大文字と小文字は区別しない。
fn put(all: &mut Vec<(String, String)>, name: &str, value: String) {
    all.retain(|(known, _)| !known.eq_ignore_ascii_case(name));
    all.push((name.into(), value));
}

impl TalkScene {
    pub fn new(here: Here, shared: Shared, reader: Reader, keys: Keys) -> Self {
        Self {
            here,
            shared,
            reader: Mutex::new(reader),
            keys,
        }
    }

    fn read<T>(&self, read: impl FnOnce(&Reader) -> Result<T, TurnError>) -> Result<T, String> {
        let reader = self.reader.lock().unwrap_or_else(PoisonError::into_inner);
        read(&reader).map_err(|error| format!("会話の設定を読めない: {error}"))
    }

    /// 並びも値も、設定が同じなら、いつも同じ。違うと、会話を開き直すことになる。
    fn env(&self, names: &[String], given: Vec<(String, String)>) -> EnvVars {
        let mut all = pick(std::env::vars_os(), names).vars;
        put(&mut all, "PATH", self.shared.path.clone());
        for (name, value) in given.into_iter().chain(self.shared.broker.clone()) {
            put(&mut all, &name, value);
        }
        EnvVars::new(all)
    }
}

impl Scene for TalkScene {
    fn prepare(&self, turn: &ToPrepare) -> Result<Ready, PrepareError> {
        let who = turn.thread;
        let cannot = |why: &str| PrepareError::CannotStart(why.into());
        let found = self.read(|reader| {
            let row = reader.thread_row(who)?;
            let place = reader.gate_facts(who)?.map(|facts| facts.place);
            let cut = reader.cut_turn(who)?;
            let sent = cut.as_ref().map(|cut| reader.letters_of(who, cut.number));
            let cut = cut.zip(sent.transpose()?);
            Ok((row.zip(place), reader.pass_names()?, cut))
        });
        let (found, mut names, cut) = found.map_err(PrepareError::Materials)?;
        let (row, place) = found.ok_or_else(|| cannot("この会話は、もうない"))?;
        let provider = row
            .provider
            .ok_or_else(|| cannot("プロバイダが決まっていない"))?;
        // 準備の初めに確かめる。送れないか、確かめられない依頼と返信があれば、何も渡さない（ACZ-23、ACZ-24）
        let unsendable = |reader: &Reader| reader.unsendable(who, turn.turn, &provider);
        let inputs = self.read(unsendable).map_err(PrepareError::Materials)?;
        if !inputs.is_empty() {
            let why =
                format!("届いたものか、問いへの答えを、{provider} に送ってよいか確かめられない");
            return Err(PrepareError::ConfirmSend { why, inputs });
        }
        let cwd = PathBuf::from(place);
        if !cwd.is_dir() {
            return Err(cannot("作業フォルダがないか、開けない"));
        }
        let scratch = self.here.scratch(who);
        own_folder(&scratch)
            .map_err(|why| cannot(&format!("一時フォルダを用意できない: {why}")))?;
        let workspace = row.workspace.parse();
        let workspace = workspace.map_err(|_| cannot("作業場所の番号を読めない"))?;
        let profile = row.profile.parse();
        let profile: Ulid = profile.map_err(|_| cannot("Profileの番号を読めない"))?;
        let found = self.read(|reader| {
            let now = reader.profile(profile)?.map(|profile| {
                Ok::<_, TurnError>(Now {
                    shared: reader.instructions(None)?,
                    local: reader.instructions(Some(workspace))?,
                    profile,
                })
            });
            Ok((now.transpose()?, reader.told_rules(who, &provider)?))
        });
        let (now, told) = found.map_err(PrepareError::Materials)?;
        let now = now.ok_or_else(|| cannot("この会話のProfileを読めない"))?;
        let run = &now.profile.content.run;
        let (model, effort) = run.on(&provider);
        names.extend(run.env.iter().cloned());

        // 新しい会話なら、指示欄だけで伝わる。続ける会話の欄は替わらないので、変わった部分を入力に添える
        let rules = rules::parts(
            &now,
            Opened {
                provider: &provider,
                connected: &self.here.connected,
                scratch: Some(&scratch),
                permissions: &now.profile.content.permissions,
            },
        );
        let instructions = rules::field(&rules);
        let extra = self.read(|reader| asks::added(reader, who));
        let extra = extra.map_err(PrepareError::Materials)?;
        let versions = |shared: &SharedRow| (shared.version > 0).then_some(shared.version);
        let (shared, local) = (versions(&now.shared), versions(&now.local));
        let changed = told.map(|told| rules::changed(&now, &rules, &told));
        let mut input = letters::text(&turn.inputs);
        let cut = cut.map(|(cut, sent)| cut_words(&cut, &sent));
        let news = changed.as_deref().and_then(rules::words);
        for added in [&news, &extra, &cut].into_iter().flatten() {
            input.text = format!("{added}\n\n{}", input.text);
        }
        let mut given: Vec<GivenItem> = (cut.into_iter().chain(extra))
            .map(GivenItem::from_acz)
            .collect();
        match changed {
            Some(changed) => given.extend(rules::given(changed, true)),
            None => given.extend(rules::given(rules, false)),
        }
        Ok(Ready {
            open: OpenAs {
                env: self.env(&names, self.here.given(who, &provider)),
                provider,
                cwd,
                model: row.model.or(model),
                effort: row.effort.or(effort),
                instructions,
                writable: vec![scratch],
                web_search: run.web_search,
                stamp: String::new(),
            },
            input,
            given,
            left_out: TurnSet::default(),
            workspace,
            profile: Some((profile, now.profile.version)),
            shared,
            local,
        })
    }

    fn opening(&self, who: ThreadId) -> Opening {
        // 鍵を作れなければ、渡さない。その会話からは、ACZを呼べないだけになる
        let Ok((key, held)) = self.keys.give(who) else {
            return Opening::default();
        };
        Opening {
            env: vec![(acz_cli::ENV_TOKEN.into(), key)],
            keep: Some(Box::new(held)),
        }
    }

    fn aside(&self, _provider: &str) -> Option<Aside> {
        let names = self.read(Reader::pass_names).ok()?;
        let cwd = self.here.data.sky().join("run").join("aside");
        own_folder(&cwd).ok()?;
        let env = self.env(&names, vec![]);
        Some(Aside { cwd, env })
    }
}

/// 前の応答が途中で終わったことを、エージェントに伝える文。どのプロバイダも、CLIごと止まったときのことは覚えて
/// いない。利用者が止めたときも、道具の途中だったかもしれないので、同じに伝える。
fn cut_words(cut: &CutTurn, sent: &[SentLetter]) -> String {
    let why = match (cut.why.as_str(), &cut.by) {
        ("stopped", None) => "利用者が止めた",
        ("stopped", Some(_)) => "別の会話から止められた",
        ("usage_limit", _) => "利用上限になった",
        ("safety", _) => "プロバイダの安全の仕組みで打ち切られた",
        ("planned_stop", _) => "ACZを止めた",
        ("server_crash", _) => "ACZが落ちた",
        ("process_exit", _) => "CLIのプロセスが終わった",
        _ => "失敗した",
    };
    let sent = letters::sent_words(sent).map(|sent| format!("\n{sent}"));
    let sent = sent.unwrap_or_default();
    format!(
        "[ACZからの知らせ。利用者の文ではない]\n前の応答は、{why}ので、途中で終わっている。最後に行っていた操作は、\
         済んだか分からない。もう一度行う前に、済んでいるかを確かめる。{sent}\n[知らせの終わり]"
    )
}

/// `<データ>/<種類>/<名前>` を用意する。リンクを経由して、別の場所に書く権利を渡さない。
fn own_folder(place: &Path) -> std::io::Result<()> {
    let other = || std::io::Error::other("リンクを経由している");
    let (kind, sky) = (place.parent(), place.ancestors().nth(2));
    let (Some(kind), Some(sky)) = (kind, sky) else {
        return Err(other());
    };
    std::fs::create_dir_all(place)?;
    let real = sky.canonicalize()?;
    for folder in [kind, place] {
        let below = folder.strip_prefix(sky).map_err(|_| other())?;
        if folder.canonicalize()? != real.join(below) {
            return Err(other());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ours_replace_what_was_there_in_any_case() {
        let mut all = vec![("Path".to_string(), "a".to_string())];
        put(&mut all, "PATH", "b".into());
        put(&mut all, "ACZ_URL", "u".into());
        let all: Vec<_> = all.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
        assert_eq!(all, [("PATH", "b"), ("ACZ_URL", "u")]);
    }

    #[test]
    fn a_folder_of_a_talk_is_made_inside_the_data() {
        let dir = tempfile::tempdir().unwrap();
        let place = dir.path().join("scratch").join("01");
        own_folder(&place).unwrap();
        own_folder(&place).unwrap();
        assert!(place.is_dir());
        // フォルダの代わりに、ファイルがある
        std::fs::write(dir.path().join("scratch").join("02"), "").unwrap();
        assert!(own_folder(&dir.path().join("scratch").join("02")).is_err());
    }
}
