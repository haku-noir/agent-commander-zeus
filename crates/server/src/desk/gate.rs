//! 道具の許可の判断。10章の規則を、問い合わせのたびに、DBの今の設定で聞く。
//!
//! **分からないときは、許さずに尋ねる。** 設定を読めない、規則のファイルを読めない、判断が終わらない、のどれでも
//! 同じ。DBは読むだけの接続で見るので、保存を待たせない。

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use acz_provider_traits::ShellOrigin;
use acz_provider_traits::link::{Ask, ToolAct};
use acz_rules::{OriginRefusal, ThreadId, TurnNo, proxy_origin};
use acz_runner::{Gate, Heard, OpenAs, Ruling, Starts};
use acz_store::{ApprovalKind, GateFacts, Opens, Reader, TurnError, Ulid};
use acz_tool_rules::{
    ApprovalMode, AskKind, Cwds, EvalContext, Facts, Given, Judged, McpClass, NoPushList, Origin,
    RuleOverrides, ToolRuleEngine, Verdict, judge_ask, start_of, touched,
};
use serde_json::Value;

use super::Here;
use super::shell::ShellLocation;

/// 判断を待つ上限。応答のない場所を調べて、会話の持ち主を止めないため。
const JUDGING: Duration = Duration::from_secs(5);

pub struct RuleGate(Arc<Inner>);

struct Inner {
    here: Here,
    reader: Mutex<Reader>,
    shells: Mutex<HashMap<ThreadId, ShellLocation>>,
    /// 動いているCLIに、実際に渡したもの
    opened: Mutex<HashMap<ThreadId, OpenAs>>,
}

fn locked<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    // 途中で異常に終わった判断があっても、読むだけの接続と、控えめに倒した現在地は使い続けられる
    of.lock().unwrap_or_else(|broken| broken.into_inner())
}

fn ask_person(kind: ApprovalKind, reason: &str) -> Ruling {
    Ruling::AskPerson {
        kind,
        reasons: vec![reason.into()],
    }
}

/// 別のスレッドで行い、[`JUDGING`] まで待つ
fn in_time<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tell, told) = channel();
    let run = move || drop(tell.send(work()));
    let made = std::thread::Builder::new().name("acz-judge".into());
    let made = made.spawn(run);
    made.ok().and_then(|_| told.recv_timeout(JUDGING).ok())
}

impl RuleGate {
    pub fn new(here: Here, reader: Reader) -> Self {
        Self(Arc::new(Inner {
            here,
            reader: Mutex::new(reader),
            shells: Mutex::default(),
            opened: Mutex::default(),
        }))
    }
}

impl Gate for RuleGate {
    fn rule(&self, who: ThreadId, ask: &Ask) -> Ruling {
        self.judge(who, ask).0
    }

    fn judge(&self, who: ThreadId, ask: &Ask) -> (Ruling, Opens, Option<Starts>) {
        let cwd = self.0.origin(who, ask);
        let (inner, asked) = (self.0.clone(), ask.clone());
        let judged = in_time(move || {
            let (ruling, opens) = inner.rule(who, &asked, cwd.as_ref());
            let starts = match ruling {
                Ruling::AskPerson { .. } => inner.starts(who, &asked.act, cwd.as_ref()),
                _ => None,
            };
            (ruling, opens, starts)
        });
        judged.unwrap_or_else(|| {
            let why = "規則で判断できなかった";
            let unknown = !shells(&ask.act).is_empty();
            let starts = unknown.then(|| Starts {
                unknown,
                ..Starts::default()
            });
            (ask_person(ApprovalKind::Run, why), Opens::Unclear, starts)
        })
    }

    fn unasked(&self, who: ThreadId, act: &ToolAct, input: &Value) -> Opens {
        let (inner, act, raw) = (self.0.clone(), act.clone(), input.to_string());
        in_time(move || match inner.facts(who) {
            Ok(Some(facts)) => inner.opens(who, &facts, None, &act, &raw),
            Ok(None) => Opens::default(),
            Err(_) => Opens::Unclear,
        })
        .unwrap_or(Opens::Unclear)
    }

    fn hear(&self, who: ThreadId, heard: Heard<'_>) {
        let mut shells = locked(&self.0.shells);
        match heard {
            Heard::Opened { resumed, open } => {
                drop(shells);
                locked(&self.0.opened).insert(who, open.clone());
                let facts = self.0.facts(who);
                // 読めなければ追わない。現在地の分からないコマンドとして判断する
                if let Ok(Some(facts)) = facts {
                    let ctx = self.0.context(who, &facts);
                    let shell = ShellLocation::new(ctx, resumed);
                    locked(&self.0.shells).insert(who, shell);
                }
            }
            Heard::Tool(item) => {
                // 移動先を調べる間、ほかの会話を待たせない
                let Some(mut shell) = shells.remove(&who) else {
                    return;
                };
                drop(shells);
                shell.heard(item);
                locked(&self.0.shells).insert(who, shell);
            }
            Heard::AnswerEnded => {
                if let Some(shell) = shells.get_mut(&who) {
                    shell.answer_ended();
                }
            }
            Heard::Closed => {
                shells.remove(&who);
                locked(&self.0.opened).remove(&who);
            }
        }
    }
}

/// 問い合わせの中の、コマンドの起点。
fn shells(act: &ToolAct) -> Vec<&ShellOrigin> {
    match act {
        ToolAct::Shell { cwd, .. } => vec![cwd],
        ToolAct::Many(all) => all.iter().flat_map(shells).collect(),
        _ => vec![],
    }
}

/// 同じフォルダと確かめられる。確かめられなければ、違うものとして場所を出す
fn same_place(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

impl Inner {
    /// 今の設定。作業フォルダだけは、動いているCLIのもの。応答の途中で作業場所を移っても、動いているCLIは、閉じる
    /// まで前の場所にいる。相対の場所を、新しい場所から読まないため
    fn facts(&self, who: ThreadId) -> Result<Option<GateFacts>, TurnError> {
        let opened = locked(&self.opened).get(&who).map(|open| open.cwd.clone());
        let facts = locked(&self.reader).gate_facts(who)?;
        Ok(facts.map(|facts| match opened {
            Some(cwd) => GateFacts {
                place: cwd.to_string_lossy().into_owned(),
                ..facts
            },
            None => facts,
        }))
    }

    /// 追っている現在地。プロバイダが場所を伝えたか、コマンドでなければ `None`。
    fn origin(&self, who: ThreadId, ask: &Ask) -> Option<Cwds> {
        let ToolAct::Shell { command, cwd, .. } = &ask.act else {
            return None;
        };
        match cwd {
            ShellOrigin::Tracked { .. } | ShellOrigin::Unknown => {
                let mut shells = locked(&self.shells);
                Some(shells.get_mut(&who)?.origin(&ask.call_id, command))
            }
            ShellOrigin::Session | ShellOrigin::Directory(_) => None,
        }
    }

    /// コマンドが始まる場所を、画面に出すために求める。判断と同じ起点（`tracked` は [`Inner::origin`]）を使う。
    /// 会話の今の作業場所だけなら `None`
    fn starts(&self, who: ThreadId, act: &ToolAct, tracked: Option<&Cwds>) -> Option<Starts> {
        let from = shells(act);
        if from.is_empty() {
            return None;
        }
        let here = locked(&self.reader).gate_facts(who).ok().flatten();
        let (Some(here), Ok(Some(facts))) = (here, self.facts(who)) else {
            return Some(Starts {
                unknown: true,
                ..Starts::default()
            });
        };
        let ctx = self.context(who, &facts);
        let mut all = Cwds::default();
        for from in from {
            all.merge(start_of(&ctx, tracked, from));
        }
        let (places, unknown) = all.shown();
        let here = Path::new(&here.place);
        let usual = !unknown && places.iter().all(|place| same_place(place, here));
        (!usual).then(|| Starts {
            places: places
                .iter()
                .map(|place| place.to_string_lossy().into_owned())
                .collect(),
            unknown,
        })
    }

    fn context(&self, who: ThreadId, facts: &GateFacts) -> EvalContext {
        let here = &self.here;
        let provider = facts.provider.as_deref().unwrap_or_default();
        // 担当は、応答の途中で付くことがある。動いているCLIは、開いたときの名乗りのまま
        let opened = locked(&self.opened).get(&who).map(|open| {
            let all = open.env.iter();
            all.map(|(name, value)| (name.into(), value.into()))
                .collect()
        });
        let mut given: Vec<(String, String)> =
            opened.unwrap_or_else(|| here.given(who, provider, facts.actor.as_deref()));
        given.push((acz_cli::ENV_TOKEN.into(), String::new()));
        let given = given.iter().map(|(n, v)| (n.as_str(), v.as_str()));
        let names = ["cosmos.toml", "acz.toml", "wmh.toml", "kbp.toml"];
        let mut ctx = EvalContext::new(&facts.place).with_scratch_root(here.scratch(who));
        ctx.home_root = acz_os_platform::home_root();
        ctx.data_roots = vec![here.data.path().into()];
        ctx.data_roots.extend(facts.guarded.iter().map(Into::into));
        ctx.no_push = NoPushList::Listed(facts.no_push.iter().map(Into::into).collect());
        ctx.push_broker = here.push_broker;
        ctx.given = Some(
            Given::new(given, here.screens.iter().cloned()).connected_to(here.connected.names()),
        );
        ctx.settings = names.map(|name| here.config.join(name)).into();
        ctx.with_frozen(facts.frozen.iter().map(Into::into))
    }

    /// 答えと、許したときに中を読む、送らない場所
    fn rule(&self, who: ThreadId, ask: &Ask, cwd: Option<&Cwds>) -> (Ruling, Opens) {
        let facts = match self.facts(who) {
            Ok(Some(facts)) => facts,
            Ok(None) => {
                let reason = "この会話は、もうない".into();
                return (Ruling::Deny { reason }, Opens::default());
            }
            Err(_) => {
                let why = "許可の設定を読めない";
                return (ask_person(ApprovalKind::Run, why), Opens::Unclear);
            }
        };
        let mut ruling = self.rule_by(who, ask, cwd, &facts);
        if matches!(ruling, Ruling::Deny { .. }) {
            return (ruling, Opens::default());
        }
        let opens = self.opens(who, &facts, cwd, &ask.act, &ask.raw.to_string());
        if let (Ruling::AskPerson { reasons, .. }, Opens::Places(places)) = (&mut ruling, &opens)
            && let Some(provider) = &facts.provider
            && places.iter().any(|place| !place.ai.allows(provider))
        {
            reasons.push(format!(
                "許すと、{provider} に送らない場所の中を読んだものとして、次の応答の前に、送ってよいかの確認で止まる"
            ));
        }
        (ruling, opens)
    }

    /// 道具が中を読む、送らない場所。許可の判断と、同じ規則で見る
    fn opens(
        &self,
        who: ThreadId,
        facts: &GateFacts,
        cwd: Option<&Cwds>,
        act: &ToolAct,
        raw: &str,
    ) -> Opens {
        if facts.places.is_empty() {
            return Opens::default();
        }
        let ctx = self.context(who, facts);
        let paths = facts.places.iter().map(|place| place.path.clone().into());
        let paths: Vec<PathBuf> = paths.collect();
        let found = touched(&ctx, cwd, act, raw, &paths).into_iter();
        Opens::Places(found.map(|at| facts.places[at].clone()).collect())
    }

    fn rule_by(&self, who: ThreadId, ask: &Ask, cwd: Option<&Cwds>, facts: &GateFacts) -> Ruling {
        let (overrides, unread) = match overrides(Path::new(&facts.place)) {
            Some(overrides) => (overrides, false),
            None => (RuleOverrides::default(), true),
        };
        let mut ctx = self.context(who, facts);
        // 中身の分からない道具は、書くかもしれないので、添付を許さない
        if !holds_unknown(&ask.act) {
            ctx.read_only_files = self.attachments(who, facts, ask);
        }
        // 中身の分からない道具でも、守っている場所が引数に書いてあれば拒否する
        if holds_unknown(&ask.act) {
            let engine = ToolRuleEngine::default().with_overrides(overrides.clone());
            if let Some(found) = engine.evaluate_text(&ctx, &ask.raw.to_string()) {
                let reasons: Vec<String> = found.hits.into_iter().map(|hit| hit.detail).collect();
                let reason = reasons.join(" / ");
                return Ruling::Deny { reason };
            }
        }
        let judged = judge_ask(
            &Facts {
                ctx: &ctx,
                overrides: &overrides,
                cwd,
                mcp: &|tool| self.class(tool),
                origin: &|origin| self.proxy_origin(who, origin),
            },
            ask,
        );
        let mode = ApprovalMode::in_use(facts.approval_mode.as_deref());
        match rule_under(judged, mode) {
            Ruling::Allow if unread => ask_person(
                ApprovalKind::Run,
                "作業フォルダの規則（`.acz/rules.toml`）を読めない",
            ),
            ruling => ruling,
        }
    }

    /// 読むことを許す添付の、ファイル（10章）。判断のたびに、DBから作る。読めなければ、何も許さない。
    /// 値の計算は全部の会話を読むので、番号が道具の要求に出てくるものだけを確かめる。出てこない添付は、許しても
    /// 許さなくても、答えが変わらない。
    fn attachments(&self, who: ThreadId, facts: &GateFacts, ask: &Ask) -> Vec<PathBuf> {
        let opened = locked(&self.opened)
            .get(&who)
            .map(|open| open.provider.clone());
        let Some(provider) = opened.or_else(|| facts.provider.clone()) else {
            return vec![];
        };
        let asked = format!("{:?}{}", ask.act, ask.raw).to_ascii_lowercase();
        let named = |id: Ulid| asked.contains(&id.to_string().to_ascii_lowercase());
        let reader = locked(&self.reader);
        let ids = reader.readable_attachments(who, &provider, &named);
        let file = |id| reader.attachment(&self.here.data, id).ok().flatten();
        let files = ids.unwrap_or_default().into_iter().filter_map(file);
        files.map(|file| file.path).collect()
    }

    fn class(&self, tool: &str) -> Option<McpClass> {
        // 読めなければ、分類していないものとして尋ねる
        let external = locked(&self.reader).tool_is_external(tool).ok()??;
        Some(match external {
            true => McpClass::External,
            false => McpClass::Read,
        })
    }

    fn proxy_origin(&self, who: ThreadId, origin: Origin<'_>) -> Result<(), OriginRefusal> {
        let (who, no) = match origin {
            Origin::Current => (who, None),
            Origin::Turn { thread, turn } => {
                let thread: Ulid = thread.parse().map_err(|_| OriginRefusal::NoSuchTurn)?;
                (ThreadId(thread.number()), Some(TurnNo(turn)))
            }
        };
        let turn = locked(&self.reader).origin_turn(who, no);
        proxy_origin(turn.ok().flatten().as_ref())
    }
}

/// どの場所に触れるかを、読み取れていないものがあるか。
fn holds_unknown(act: &ToolAct) -> bool {
    match act {
        ToolAct::Unknown | ToolAct::Mcp { .. } => true,
        ToolAct::Many(acts) => acts.iter().any(holds_unknown),
        _ => false,
    }
}

/// 作業フォルダの規則。なければ空、読めなければ `None`。厳しくする方向だけに効く（7章）。
fn overrides(place: &Path) -> Option<RuleOverrides> {
    match std::fs::read_to_string(place.join(".acz").join("rules.toml")) {
        Ok(text) => RuleOverrides::from_toml(&text).ok(),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(RuleOverrides::default()),
        Err(_) => None,
    }
}

fn rule_under(judged: Judged, mode: ApprovalMode) -> Ruling {
    match (judged.under(mode), judged) {
        (Verdict::Allow, _) => Ruling::Allow,
        (_, Judged::Deny { reasons }) => Ruling::Deny {
            reason: reasons.join(" / "),
        },
        (_, Judged::Always { kind, reasons }) => Ruling::AskPerson {
            kind: match kind {
                AskKind::Run => ApprovalKind::Run,
                AskKind::Tool => ApprovalKind::Tool,
                AskKind::External => ApprovalKind::External,
            },
            reasons,
        },
        (_, Judged::ByMode(decision)) => {
            let asking = decision.hits.into_iter();
            let asking = asking.filter(|hit| hit.verdict == Verdict::RequireApproval);
            let mut reasons: Vec<String> = asking.map(|hit| hit.detail).collect();
            if reasons.is_empty() {
                reasons.push("承認モードが「すべて確認する」になっている".into());
            }
            Ruling::AskPerson {
                kind: ApprovalKind::Run,
                reasons,
            }
        }
        // `Judged::Allow` は、どのモードでも許す
        (_, Judged::Allow) => Ruling::Allow,
    }
}
