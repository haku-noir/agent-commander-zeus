//! 会話の開き方と、渡す文章。入力の文章は、そのまま渡す。前の応答が途中で終わっているか、「守ること」が変わって
//! いれば、ACZからの文を前に添える。

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use acz_provider_traits::link::{Aside, EnvVars};
use acz_rules::{Provider, Reader as For, ThreadId, TurnNo, wanted};
use acz_runner::{OpenAs, Opening, PrepareError, Ready, Remind, Reminder, Scene, ToPrepare};
use acz_store::{
    Again, CutTurn, GivenItem, Notice, Programs, Reader, SentLetter, Session, SharedRow, Switching,
    TurnError, Ulid, Writer,
};
use acz_workspace_git::{Reading, Snapshot};
use serde_json::json;

use super::daily::Daily;
use super::env::pick;
use super::handover::{self, Dropped, Work};
use super::peers::Product;
use super::reopen::{Reopened, Reopener};
use super::rules::{self, Now, Opened};
use super::sources::{Ask, LIMIT};
use super::{Here, Keys, asks, held, letters, succeed};

mod remind;

/// 準備で元を開き直すとき、返す前に残す時間。
const MARGIN: Duration = Duration::from_millis(250);
/// 利用上限の自動の切替で、元を開き直すのを待つ上限。
const UNASKED: Duration = Duration::from_secs(5);

/// [`UNASKED`]。混んだPCでは、元を開き直すのが超えて試験が落ちることがあるので、試験だけが、環境変数（秒）で延ばす。
/// 設定ではない。デバッグの組み立てだけが読み、短くはできない
fn unasked() -> Duration {
    #[cfg(debug_assertions)]
    if let Ok(seconds) = std::env::var("ACZ_TEST_UNASKED_SECONDS")
        && let Ok(seconds) = seconds.parse()
    {
        return UNASKED.max(Duration::from_secs(seconds));
    }
    UNASKED
}

/// どの会話でも同じ環境変数。サーバーを始めるときに、一度だけ決める。
#[derive(Clone)]
pub struct Shared {
    /// `PATH`。先頭が、`git-remote-acz` と `acz` のフォルダ
    pub(super) path: String,
    /// pushを仲介役に受けさせる設定
    broker: Vec<(String, String)>,
}

impl Shared {
    /// `helper` は `git-remote-acz` の場所、`programs` は設定した場所。開発の道具を探すので、数秒かかることがある。
    pub fn find(helper: &Path, programs: &Programs) -> Self {
        let path = acz_os_platform::agent_search_path().map(OsString::from);
        let path = path
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        // ACZとエージェントが、同じ `wmh` と `kbp` を使う
        let set = [&programs.wmh, &programs.kbp].into_iter().flatten();
        let set = set.filter_map(|program| program.parent().map(PathBuf::from));
        let all = set.chain(std::env::split_paths(&path));
        let all = std::env::join_paths(all).unwrap_or_else(|_| path.clone());
        Self::of(helper, all)
    }

    /// エージェントに渡す `PATH`。
    pub fn path(&self) -> OsString {
        self.path.clone().into()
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
    /// 日ごとの控え。なければ、作らない
    daily: Option<Daily>,
    /// 元の値を開き直す口
    reopener: Reopener,
    /// 準備で、WMHとKBPを待つ上限
    wait: Duration,
    /// 送る前の作業フォルダの様子。Turnが終わったら、比べて捨てる
    watched: Mutex<HashMap<(ThreadId, TurnNo), (Reading, Snapshot)>>,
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
            daily: None,
            reopener: Reopener::default(),
            wait: LIMIT,
            watched: Mutex::default(),
        }
    }

    pub fn with_daily(mut self, daily: Daily) -> Self {
        self.daily = Some(daily);
        self
    }

    /// `wait` は、準備でWMHとKBPを待つ上限（設定の `prepare_wait_seconds`）
    pub fn with_reopener(mut self, reopener: Reopener, wait: Duration) -> Self {
        (self.reopener, self.wait) = (reopener, wait);
        self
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

    /// 送る前の作業フォルダの様子を控える。Gitで管理していないか、読めなければ、控えない
    fn look(&self, who: ThreadId, turn: TurnNo, place: &Path) {
        let managed = place.ancestors().any(|at| at.join(".git").exists());
        let seen = managed
            .then(|| Reading::open(&self.here.data.sky().join("push"), place).ok())
            .flatten()
            .and_then(|reading| {
                let before = reading.snapshot().ok()?;
                Some((reading, before))
            });
        let mut watched = self.watched.lock().unwrap_or_else(PoisonError::into_inner);
        match seen {
            Some(seen) => watched.insert((who, turn), seen),
            None => watched.remove(&(who, turn)),
        };
    }
}

impl TalkScene {
    /// 変化を読む。厳しくなったものがあれば真。読み終えられなければ、利用者に知らせ、最後に確かめた値で進む。そのことを、
    /// エージェントにも伝える文を返す。送れないものがあると分からないように、対象とその数は書かない
    fn hear(&self, product: Product, until: Instant) -> Result<(bool, Option<String>), String> {
        let until = until.checked_sub(MARGIN).unwrap_or(until);
        let reader = Reader::open(&self.here.data).map_err(|e| e.to_string())?;
        let caught = self
            .reopener
            .catch_up(&reader, product, until)
            .map_err(|e| e.to_string())?;
        let (tightened, late) = (caught.tightened, caught.late);
        let words = late.map(|late| {
            self.reopener.tell_late(product, &late);
            let since = match late.since {
                Some(at) => format!("{at} の後、"),
                None => "まだ一度も、".into(),
            };
            letters::notice(&format!(
                "{}の公開範囲の変化を、{since}確かめ直せていない。",
                product.shown()
            ))
        });
        Ok((tightened, words))
    }

    /// 控えから戻した後に、つないだ製品の値を、すべて読み直し終えたか。終わっていなければ、続きを読んでみる
    fn read_after_restore(&self, who: ThreadId) -> Result<(), String> {
        let failed = |error: TurnError| error.to_string();
        let reader = Reader::open(&self.here.data).map_err(|error| error.to_string())?;
        for product in self.reopener.unread(&reader).map_err(failed)? {
            let until = Instant::now() + self.wait;
            let caught = self.reopener.catch_up(&reader, product, until);
            if caught.is_ok_and(|caught| caught.done) {
                continue;
            }
            self.reopener
                .tell_unread(&reader, product)
                .map_err(failed)?;
            return Err(format!(
                "控えから戻した後の、{}の値をまだ読み直せていない。控えの後に送れなくなったものを、送ってしまうおそれがある",
                product.shown()
            ));
        }
        self.check_sources(&reader, who, true)
    }

    /// 準備の前には残っている印を再確認し、開き直した後はその回の新しい印を見る
    fn check_sources(&self, reader: &Reader, who: ThreadId, retry: bool) -> Result<(), String> {
        let failed = |error: TurnError| error.to_string();
        // 1件だけ確かめられなかったものは、値の元に持つ会話だけを止める
        for product in Product::ALL {
            let held = || {
                let all = reader.unsure_in(who).map_err(failed)?.into_iter();
                let mine = all.filter(|(name, _)| name == product.name());
                Ok::<_, String>(mine.map(|(_, reference)| reference).collect::<Vec<_>>())
            };
            if held()?.is_empty() {
                continue;
            }
            if retry {
                let until = Instant::now() + self.wait;
                self.reopener
                    .catch_up(reader, product, until)
                    .map_err(failed)?;
            }
            let refs = held()?;
            if !refs.is_empty() {
                let changed = reader.pending_change(&refs).map_err(failed)?;
                self.reopener
                    .tell_unsure(reader, who, product, changed)
                    .map_err(failed)?;
                return Err(if changed {
                    "公開範囲の変更を確認中です。確認が終わるまで送信を待ちます"
                } else {
                    "控えから戻した後の公開範囲を確認中です。確認が終わるまで送信を待ちます"
                }
                .into());
            }
        }
        Ok(())
    }

    /// 渡した元が、間に厳しくなっていたら `None`。値はもう保存したので、初めからやり直す。`again` なら、開き直さない。
    /// `late` は、読み終えられなかった製品のことをエージェントに伝える文。やり直しでも使う
    fn prepare_once(
        &self,
        turn: &ToPrepare,
        again: bool,
        late: &mut Vec<String>,
    ) -> Result<Option<Ready>, PrepareError> {
        let is_second = again;
        let who = turn.thread;
        let cannot = |why: &str| PrepareError::CannotStart(why.into());
        let found = self.read(|reader| {
            let row = reader.thread_row(who)?;
            let place = reader.gate_facts(who)?;
            let place = place.map(|facts| (facts.place, facts.actor));
            let cut = reader.cut_turn(who)?;
            let sent = cut.as_ref().map(|cut| reader.letters_of(who, cut.number));
            let cut = cut.zip(sent.transpose()?);
            Ok((row.zip(place), reader.pass_names()?, cut))
        });
        let (found, mut names, cut) = found.map_err(PrepareError::Materials)?;
        let (row, (place, actor)) = found.ok_or_else(|| cannot("この会話は、もうない"))?;
        let provider = row
            .provider
            .ok_or_else(|| cannot("プロバイダが決まっていない"))?;
        let workspace: Ulid = row
            .workspace
            .parse()
            .map_err(|_| cannot("作業場所の番号を読めない"))?;
        // 作業場所を移ったか、抜くと決めたTurnを覚えているなら、前のSessionは続けない
        let known = turn.session(&provider);
        let session = known.filter(|session| session.workspace == workspace);
        let mut dropped = (known.is_some() && session.is_none()).then_some(Dropped::Moved);
        let may = |session: &Session| self.read(|reader| reader.may_continue(who, session.id));
        let may = session.map(may).transpose();
        let session = match may.map_err(PrepareError::Materials)? {
            Some(false) => {
                dropped = Some(Dropped::LeftOut);
                None
            }
            _ => session,
        };
        let was_read = |session: &Session| self.read(|reader| reader.was_read(who, session.id));
        let was_read = session.map(was_read).transpose();
        let was_read = was_read.map_err(PrepareError::Materials)?.unwrap_or(false);
        let again = handover::again(session, was_read);
        // 控えから戻した後は、値を読み直し終えるまで、どの会話も送らない
        self.read_after_restore(who)
            .map_err(PrepareError::Materials)?;
        // 準備の初めに確かめる。送れないか、確かめられない依頼と返信があれば、何も渡さない（ACZ-23、ACZ-24）
        let held = session.map(|session| session.id);
        let before =
            self.read(|reader| reader.before_sending(who, turn.turn, &provider, again, held));
        let mut before = before.map_err(PrepareError::Materials)?;
        let named = self.read(|reader| handover::name_files(reader, &self.here.data, &mut before));
        named.map_err(PrepareError::Materials)?;
        if !before.unsendable.is_empty() || before.denied {
            // 送れないと分かったものと、確かめられないものを、分けて言う
            let talk = before.unsendable.is_empty();
            let known = match talk {
                true => before.denied_known,
                false => before.unsendable_known,
            };
            let why = match before.blocked_from {
                Some(turn) if talk => {
                    let what = match known {
                        true => "送れない",
                        false => "送ってよいか確かめられない",
                    };
                    format!(
                        "この会話の Turn {} から後に、{provider} に{what}内容がある。\
                         送る範囲を選び直すか、ほかのプロバイダに替える",
                        turn.0
                    )
                }
                _ => match (talk, known) {
                    (true, true) => format!("この会話は、{provider} に送れない設定になっている"),
                    (true, false) => format!("この会話を、{provider} に送ってよいか確かめられない"),
                    (false, true) => {
                        format!("届いたものか、問いへの答えに、{provider} に送れないものがある")
                    }
                    (false, false) => format!(
                        "届いたものか、問いへの答えを、{provider} に送ってよいか確かめられない"
                    ),
                },
            };
            let inputs = before.unsendable;
            return Err(PrepareError::ConfirmSend { why, inputs, known });
        }
        // CLIは、道具を使わなくても、作業フォルダの中を読む
        let guarded = self.read(|reader| reader.places_around(who));
        let guarded = guarded.map_err(PrepareError::Materials)?;
        if guarded.iter().any(|place| !place.ai.allows(&provider)) {
            return Err(PrepareError::ConfirmSend {
                why: format!(
                    "作業フォルダが、{provider} に送らない場所の中にある。作業場所を移るか、ほかのプロバイダに替える"
                ),
                inputs: vec![],
                known: true,
            });
        }
        let cwd = PathBuf::from(place);
        if !cwd.is_dir() {
            return Err(cannot("作業フォルダがないか、開けない"));
        }
        let scratch = self.here.scratch(who);
        own_folder(&scratch)
            .map_err(|why| cannot(&format!("一時フォルダを用意できない: {why}")))?;
        let profile = row.profile.parse();
        let profile: Ulid = profile.map_err(|_| cannot("役割の番号を読めない"))?;
        let found = self.read(|reader| {
            let now = reader.profile(profile)?.map(|profile| {
                Ok::<_, TurnError>(Now {
                    shared: reader.instructions(None)?,
                    local: reader.instructions(Some(workspace))?,
                    profile,
                })
            });
            // 続けるSessionがなければ、伝えてあるものもない
            let squeezed = again == Again::Note;
            let told = session.map(|_| reader.told_rules(who, &provider, squeezed));
            let size = (reader.value_now(who)?, reader.unreflected(who)?);
            Ok((now.transpose()?, told.transpose()?.flatten(), size))
        });
        let (now, told, (own, unreflected)) = found.map_err(PrepareError::Materials)?;
        let now = now.ok_or_else(|| cannot("この会話の役割を読めない"))?;
        let run = &now.profile.content.run;
        let (model, effort) = run.on(&provider);
        names.extend(run.env.iter().cloned());

        // 新しい会話なら、指示欄だけで伝わる。続ける会話の欄は替わらないので、変わった部分を入力に添える
        let rules = rules::parts(
            &now,
            Opened {
                provider: &provider,
                connected: &self.here.connected.names(),
                scratch: Some(&scratch),
                permissions: &now.profile.content.permissions,
            },
        );
        let instructions = rules::field(&rules);
        let asks = self.read(|reader| asks::added(reader, who));
        let asks = asks.map_err(PrepareError::Materials)?;
        // 続きをする会話に、引き継いだものを伝える。値の計算は長いので、初めに読まれるまでだけ行う
        let from = self.read(|reader| {
            let Some(from) = reader.inherited(who)? else {
                return Ok(None);
            };
            let to = For::Ai(Provider(provider.clone()));
            // 確かめられなければ、場所を示さない
            let readable = reader.is_readable(ThreadId(from.from.number()), &to);
            Ok(Some(succeed::words(&from, readable.unwrap_or(false))))
        });
        let from = from.map_err(PrepareError::Materials)?;
        // 前の場所の相対の名前を、そのまま使わないように
        let moved = matches!(dropped, Some(Dropped::Moved)).then(|| {
            letters::notice(&format!(
                "作業場所を移った。今の作業フォルダは `{}`。前の会話に出てくる場所は、移る前のもの。",
                cwd.display()
            ))
        });
        let asks = [from, moved, asks]
            .into_iter()
            .flatten()
            .reduce(|a, b| format!("{a}\n\n{b}"));
        let versions = |shared: &SharedRow| (shared.version > 0).then_some(shared.version);
        let local = now.local.origin();
        let local = local.and_then(|(from, version)| Some((from.parse().ok()?, version)));
        let shared = versions(&now.shared);
        let changed = told.map(|told| rules::changed(&now, &rules, &told));
        let mut input = letters::text(&turn.inputs);
        let cut = cut.map(|(cut, sent)| cut_words(&cut, &sent));
        let news = changed.as_deref().and_then(rules::words);
        let why_new = match session {
            Some(_) => None,
            None => handover::why_new(turn, dropped, &before),
        };
        let left_out = before.left_out.clone();
        let context = &now.profile.content.context;
        let scene = handover::scene(&before, again, session.is_some());
        let ask = Ask {
            thread: who,
            provider: &provider,
            wants: wanted(scene).work,
            session: held,
            until: Instant::now() + self.wait,
            task: None,
        };
        let knows = context.knowledge != Some(false);
        // 会話に入っているものの元も、同じ時間の中で開き直す（9章）。間に合わなければ、最後に確かめた値を使う
        let (mut both, reopened, heard) = std::thread::scope(|scope| {
            let reopen = || {
                let until = ask.until.checked_sub(MARGIN).unwrap_or(ask.until);
                self.reopener.reopen(&self.here.data, who, until)
            };
            // どの製品もつないでいなければ、開き直すのは、開いてある送らない場所だけ
            let places = || {
                let tightened = self
                    .reopener
                    .follow_places(&Reader::open(&self.here.data)?)?;
                Ok(Reopened {
                    tightened,
                    ..Reopened::default()
                })
            };
            let reopen = (!is_second).then(|| match self.reopener.is_on() {
                true => scope.spawn(reopen),
                false => scope.spawn(places),
            });
            // ほかの会話に渡したものの値も厳しくし、続けて開き直す分の順を決めるために、変化も読む
            let heard = (!is_second && self.reopener.is_on())
                .then(|| Product::ALL.map(|one| scope.spawn(move || self.hear(one, ask.until))));
            let both = self.here.sources.read(&ask, knows);
            let mut tightened = false;
            for one in heard.into_iter().flatten() {
                let (tight, words) = one
                    .join()
                    .map_err(|_| PrepareError::Materials("公開範囲を確認できません".into()))?
                    .map_err(PrepareError::Materials)?;
                tightened |= tight;
                late.extend(words);
            }
            Ok::<_, PrepareError>((both, reopen.map(|reopen| reopen.join()), tightened))
        })?;
        // ACZ-23 継続、切替、同じプロバイダでの組み直しのすべてで、今知った変更を反映する
        let reader = Reader::open(&self.here.data)
            .map_err(|error| PrepareError::Materials(error.to_string()))?;
        self.check_sources(&reader, who, false)
            .map_err(PrepareError::Materials)?;
        if heard {
            return Ok(None);
        }
        match reopened {
            Some(Ok(Ok(done))) if done.tightened => return Ok(None),
            Some(Ok(Err(_)) | Err(_)) => {
                let why = "会話に入っているものの、今の値を保存できない";
                return Err(PrepareError::Materials(why.into()));
            }
            _ => {}
        }
        // 消したことをまだ読めていない製品の写しは、渡さない
        let mut held = self.reopener.held();
        for name in reader
            .erasing_products()
            .map_err(|error| PrepareError::Materials(error.to_string()))?
        {
            if let Some(product) = Product::named(&name)
                && !held.contains(&product)
            {
                held.push(product);
            }
        }
        let mut omitted = vec![];
        if !held.is_empty() {
            let mut inputs = turn.inputs.clone();
            omitted = held::inputs(&held, &mut inputs);
            input = letters::text(&inputs);
            before
                .talk
                .iter_mut()
                .for_each(|talk| held::talk(&held, talk));
            both.task
                .iter_mut()
                .for_each(|task| held::task(&held, task));
        }
        let work = Work::of(both, &own, &|value| value.allows(&provider));
        if work.denied {
            let why = match work.forbidden {
                true => format!("この会話のTaskは、{provider} に送れない設定になっている"),
                false => format!("この会話のTaskを、{provider} に送ってよいか確かめられない"),
            };
            let (inputs, known) = (vec![], work.forbidden);
            return Err(PrepareError::ConfirmSend { why, inputs, known });
        }
        // 依頼の最初のTurnは、Taskを取得できるまで送らない（8章）
        let first = turn.inputs.iter().any(|input| input.kind == "request");
        if let Some(why) = work.unread.as_ref().filter(|_| first) {
            return Err(PrepareError::Materials(format!(
                "Taskを取得できない：{why}"
            )));
        }
        if let Some(at) = &work.last_checked {
            let (thread, turn) = (Ulid::from_number(who.0), turn.turn.0);
            self.reopener.tell(&Notice {
                kind: "task_unchecked".into(),
                thread: Some(who),
                body: json!({ "turn": turn, "checked_at": at, "why": work.unread }),
                once: Some(format!("task_unchecked:{thread}/{turn}")),
            });
        }
        let asks = asks
            .into_iter()
            .chain(late.drain(..))
            .reduce(|a, b| format!("{a}\n\n{b}"));
        let ask_note = handover::ask_for_note(&rules, unreflected);
        let around = handover::Around {
            who,
            rules: instructions.as_ref().map_or(0, String::len),
            limits: &handover::limits(context),
            cut,
            asks,
            news,
            ask_note,
            scene,
            work,
            request: std::mem::take(&mut input.text),
            rooms: &self.here.data.sky().join("push"),
            place: &cwd,
        };
        let (text, mut given) = handover::text(before, around).map_err(PrepareError::TooLarge)?;
        input.text = text;
        let files =
            self.read(|reader| handover::attachments(reader, &self.here.data, &turn.inputs));
        input.attachments = files.map_err(PrepareError::Materials)?;
        match changed {
            Some(changed) => given.extend(rules::given(changed, true)),
            None => given.extend(rules::given(rules, false)),
        }
        given.extend(guarded.iter().map(GivenItem::place));
        given.extend(omitted);
        self.look(who, turn.turn, &cwd);
        Ok(Some(Ready {
            open: OpenAs {
                env: self.env(&names, self.here.given(who, &provider, actor.as_deref())),
                provider,
                cwd,
                model: row.model.or(model),
                effort: row.effort.or(effort),
                instructions,
                writable: vec![scratch],
                web_search: run.web_search,
                stamp: String::new(),
            },
            session: session.map(|session| session.id),
            why_new,
            input,
            given,
            left_out,
            workspace,
            profile: Some((profile, now.profile.version)),
            shared,
            local,
        }))
    }
}

impl Scene for TalkScene {
    fn before_turn(&self, writer: &mut Writer) {
        if let Some(daily) = &self.daily {
            daily.before_turn(writer);
        }
    }

    fn prepare(&self, turn: &ToPrepare) -> Result<Ready, PrepareError> {
        let mut late = vec![];
        if let Some(ready) = self.prepare_once(turn, false, &mut late)? {
            return Ok(ready);
        }
        let ready = self.prepare_once(turn, true, &mut late)?;
        ready.ok_or_else(|| PrepareError::Materials("元の値が、確かめる間に変わった".into()))
    }

    fn remind(&self, to: Remind<'_>) -> Result<Reminder, String> {
        self.reminder(to)
    }

    fn switch_check(&self, who: ThreadId, to: &str) -> Option<Switching> {
        // 探す係が待つ間、ほかの会話も始まらない。画面の切替より短くする
        let until = Instant::now() + unasked();
        let reopened = self.reopener.reopen(&self.here.data, who, until).ok()?;
        self.read(|reader| reader.switch_unasked(who, to, reopened.unconfirmed))
            .ok()
            .flatten()
    }

    fn changed(&self, who: ThreadId, turn: TurnNo) -> Vec<String> {
        let mut watched = self.watched.lock().unwrap_or_else(PoisonError::into_inner);
        let seen = watched.remove(&(who, turn));
        drop(watched);
        let changed = seen.and_then(|(reading, before)| reading.changed_since(&before).ok());
        changed.unwrap_or_default()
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
