//! スレッドへの入力と、画面に返すスレッドの形。画面向けの API と、エージェント向けの API の
//! 両方から使う。

use acz_core_domain::{NewThreadEvent, Thread, ThreadEvent, event_kind};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::state::{AppState, ServerEvent};

pub fn writable(state: &AppState, id: &str) -> Result<Thread, ApiError> {
    let thread = state.store().get_thread(id)?;
    if thread.status == acz_core_domain::ThreadStatus::Archived {
        return Err(ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "thread_archived",
            "閲覧専用のスレッドです",
        ));
    }
    Ok(thread)
}

/// 1 件のメッセージの大きさの上限。
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// ピアからの発言に付ける、話者の印の頭。
pub const PEER_PREFIX: &str = "peer:";

/// 題を指定せずに作ったスレッドの仮の題。最初の発言で、発言から作った題に置き換える。
pub const PROVISIONAL_TITLE: &str = "新しいスレッド";
/// 発言から作る題の長さ（文字数）。
const AUTO_TITLE_CHARS: usize = 30;
/// 題の長さの上限（バイト）。
pub const MAX_TITLE_BYTES: usize = 200;

/// 発言の本文から、題を作る。最初の空でない行の先頭を使う。作れなければ `None`。
pub fn title_from_message(text: &str) -> Option<String> {
    let line = text
        .lines()
        .map(|line| line.trim().trim_start_matches(['#', '>', '-', '*']).trim())
        .find(|line| !line.is_empty())?;
    Some(summarize(line, AUTO_TITLE_CHARS))
}

/// スレッドの題を変えて、画面へ知らせる。`only_if` を指定すると、いまの題がそれと同じ
/// ときだけ変える。変えたときだけ、変えた後のスレッドを返す。
pub fn rename(
    state: &AppState,
    thread_id: &str,
    title: &str,
    only_if: Option<&str>,
) -> Result<Option<Thread>, ApiError> {
    writable(state, thread_id)?;
    let renamed = state.store().rename_thread(thread_id, title, only_if)?;
    if let Some(thread) = &renamed {
        state.publish(ServerEvent::ThreadRenamed {
            thread_id: thread.thread_id.clone(),
            title: thread.title.clone(),
        });
    }
    Ok(renamed)
}

/// 発言の主。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Speaker {
    /// 画面から入力した人。
    User,
    /// 統括のスレッド。
    Coordinator,
    /// ピア。中身は、送ったスレッドの題。
    Peer(String),
    Child(String),
}

impl Speaker {
    /// 記録に残す、話者の印。
    pub fn tag(&self) -> String {
        match self {
            Speaker::User => "user".into(),
            Speaker::Coordinator => "coordinator".into(),
            Speaker::Child(title) => format!("{CHILD_PREFIX}{title}"),
            Speaker::Peer(title) => format!("{PEER_PREFIX}{title}"),
        }
    }
}

/// イベントを追記して、画面へ知らせる。
pub fn append_event(
    state: &AppState,
    thread_id: &str,
    kind: &str,
    payload: Value,
) -> Result<ThreadEvent, ApiError> {
    let event = state.store().append_event(NewThreadEvent {
        thread_id: thread_id.to_string(),
        run_id: None,
        kind: kind.to_string(),
        payload_json: payload,
    })?;
    state.publish(ServerEvent::ThreadEvent {
        thread_id: thread_id.to_string(),
        seq: event.seq,
        kind: event.kind.clone(),
    });
    Ok(event)
}

/// 無音時だけ完了点の候補を保持する。ツールや追加入力を挟んだら破棄する。
#[derive(Clone, Copy)]
pub(crate) enum Boundary {
    Quiet,
    Intermediate,
    End,
}

pub(crate) fn flush_reply(
    state: &AppState,
    id: &str,
    owner: i64,
    boundary: Boundary,
) -> Result<Option<i64>, ApiError> {
    commit_messages(state, id, Some(owner), boundary, None).map(|(seq, _)| seq)
}

// 差分、履歴の取得、追加入力の間に確定処理が割り込まないようにする。
fn commit_messages(
    state: &AppState,
    id: &str,
    owner: Option<i64>,
    boundary: Boundary,
    user: Option<Value>,
) -> Result<(Option<i64>, Option<ThreadEvent>), ApiError> {
    let mut store = state.store();
    state.runtimes.with_draft(id, |draft, active| {
        if owner.is_some() && owner != active {
            return Ok((None, None));
        }
        let row = |kind: &str, payload_json| NewThreadEvent {
            thread_id: id.into(),
            run_id: None,
            kind: kind.into(),
            payload_json,
        };
        let mut rows = Vec::new();
        if !draft.text.trim().is_empty() {
            rows.push(row(
                event_kind::ASSISTANT_MESSAGE,
                json!({"speaker":draft.speaker,"text":draft.text}),
            ));
        }
        if let Some(payload) = user {
            rows.push(row(event_kind::USER_MESSAGE, payload));
        }
        let mut candidate = draft.candidate;
        let mut input = None;
        if !rows.is_empty() {
            for event in store.append_events(rows)? {
                state.publish(ServerEvent::ThreadEvent {
                    thread_id: id.into(),
                    seq: event.seq,
                    kind: event.kind.clone(),
                });
                if event.kind == event_kind::ASSISTANT_MESSAGE {
                    candidate = Some(event.seq);
                } else {
                    input = Some(event);
                }
            }
        }
        if !draft.text.is_empty() {
            draft.clear();
            state.publish(ServerEvent::StreamCleared {
                thread_id: id.into(),
                generation: draft.generation,
            });
        }
        draft.candidate = if matches!(boundary, Boundary::Quiet) {
            candidate
        } else {
            None
        };
        Ok((candidate, input))
    })
}

/// スレッドへ発言を入れる。記録に追記し、処理待ちに積み、画面へ知らせる。
pub fn post_message(
    state: &AppState,
    thread_id: &str,
    speaker: Speaker,
    text: &str,
    from_thread_id: Option<&str>,
) -> Result<ThreadEvent, ApiError> {
    post_message_with(state, thread_id, speaker, text, from_thread_id, Vec::new())
}

/// 画像を添えて、スレッドへ発言を入れる。`attachments` は、確かめ済みの添付の記録。
/// 画像があれば、本文は空でもよい。
pub fn post_message_with(
    state: &AppState,
    thread_id: &str,
    speaker: Speaker,
    text: &str,
    from_thread_id: Option<&str>,
    attachments: Vec<Value>,
) -> Result<ThreadEvent, ApiError> {
    let event = record_message(state, thread_id, speaker, text, from_thread_id, attachments)?;
    state.runtimes.enqueue(thread_id, event.seq);
    state.publish_status(thread_id);
    Ok(event)
}

pub(crate) fn record_message(
    state: &AppState,
    thread_id: &str,
    speaker: Speaker,
    text: &str,
    from_thread_id: Option<&str>,
    attachments: Vec<Value>,
) -> Result<ThreadEvent, ApiError> {
    writable(state, thread_id)?;
    if text.trim().is_empty() && attachments.is_empty() {
        return Err(ApiError::bad_request("本文が空です"));
    }
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(ApiError::bad_request("本文が長すぎます"));
    }
    let mut payload =
        json!({ "speaker": speaker.tag(), "text": text, "from_thread_id": from_thread_id });
    if !attachments.is_empty() {
        payload["attachments"] = Value::Array(attachments);
    }
    let event = commit_messages(
        state,
        thread_id,
        None,
        Boundary::Intermediate,
        Some(payload),
    )?
    .1
    .expect("user row");
    // 仮の題のままなら、人の最初の発言から題を付ける。
    if speaker == Speaker::User
        && let Some(title) = title_from_message(text)
    {
        rename(state, thread_id, &title, Some(PROVISIONAL_TITLE))?;
    }
    Ok(event)
}

/// スレッドがいま使っているプロバイダ・モデル・努力度と、使用量の累計。
#[derive(Debug, Clone, PartialEq)]
pub struct Current {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub usage: Value,
}

/// スレッドのいまの設定と使用量を調べる。
///
/// モデルと努力度は、動いているセッションが知らせてきた値を使う。無ければ、同じプロバイダの
/// 直近の実行の記録、それも無ければ、起動のときの指定を使う。
pub fn current_of(state: &AppState, thread_id: &str) -> Current {
    let choice = crate::driver::launch_choice(state, thread_id);
    let store = state.store();
    let recorded_model = choice
        .as_ref()
        .and_then(|c| {
            store
                .latest_run_of_provider(thread_id, &c.provider)
                .ok()
                .flatten()
        })
        .map(|r| r.model);
    let usage = store.usage_totals(thread_id).ok();
    drop(store);
    current_from(state, thread_id, choice, recorded_model, usage)
}

fn current_from(
    state: &AppState,
    thread_id: &str,
    choice: Option<crate::providers::LaunchChoice>,
    recorded_model: Option<String>,
    usage: Option<acz_core_domain::UsageTotals>,
) -> Current {
    let session = state.sessions.get(thread_id);
    let reported = |slot: &std::sync::Mutex<Option<String>>| {
        slot.lock().unwrap_or_else(|p| p.into_inner()).clone()
    };
    let model = session
        .as_ref()
        .and_then(|session| reported(&session.model))
        .or_else(|| recorded_model.filter(|model| model != "default"))
        .or_else(|| choice.as_ref()?.model.clone());
    let effort = session
        .as_ref()
        .and_then(|session| reported(&session.effort))
        .or_else(|| choice.as_ref()?.effort.clone());
    let usage = json!({
        "context": session.as_ref().and_then(|s| *s.context.lock().unwrap_or_else(|p|p.into_inner())),
        "thread": usage,
    });
    Current {
        provider: choice.map(|choice| choice.provider),
        model,
        effort,
        usage,
    }
}

/// 画面と統括に返す、スレッドの形。
pub fn thread_view(state: &AppState, thread: &Thread) -> Value {
    let summaries = state
        .store()
        .thread_summaries(std::slice::from_ref(thread))
        .unwrap_or_default();
    render_thread(state, thread, summaries.get(&thread.thread_id))
}

/// 一覧はスレッド本体と追加情報を同じロック区間で読む。
pub(crate) fn list_thread_views(
    state: &AppState,
    include_archived: bool,
) -> Result<Vec<Value>, ApiError> {
    let (threads, summaries) = {
        let store = state.store();
        let mut threads = store.list_threads()?;
        if !include_archived {
            threads.retain(|t| t.status != acz_core_domain::ThreadStatus::Archived);
        }
        let summaries = store.thread_summaries(&threads)?;
        (threads, summaries)
    };
    Ok(render_threads(state, &threads, summaries))
}

/// 取得済みのスレッドを入力順に変換する。一覧 API とは集計後の変換を共有する。
pub fn thread_views(state: &AppState, threads: &[Thread]) -> Vec<Value> {
    let summaries = state.store().thread_summaries(threads).unwrap_or_default();
    render_threads(state, threads, summaries)
}

fn render_threads(
    state: &AppState,
    threads: &[Thread],
    summaries: std::collections::HashMap<String, acz_storage::ThreadSummary>,
) -> Vec<Value> {
    threads
        .iter()
        .map(|thread| render_thread(state, thread, summaries.get(&thread.thread_id)))
        .collect()
}

fn render_thread(
    state: &AppState,
    thread: &Thread,
    summary: Option<&acz_storage::ThreadSummary>,
) -> Value {
    let mut view = json!(thread);
    let action = summary
        .and_then(|s| s.rate_limit_action.as_deref())
        .unwrap_or_else(|| {
            if summary.is_some_and(|s| s.project_config["auto_fallback"] == true) {
                "auto_fallback"
            } else {
                "manual"
            }
        });
    view["rate_limit_action"] = json!(action);
    view["auto_resume_weekly_limit_percent"] = json!(summary.map_or(85, |s| s.weekly_limit));
    view["resume_scheduled_at"] = json!(summary.and_then(|s| s.resume_scheduled_at));
    if thread.status == acz_core_domain::ThreadStatus::Archived {
        view.as_object_mut().unwrap().extend(
            json!({
                "template_id":null,"template_name":null,"activity":"stopped","queued":0,"open_approvals":0,
                "provider":null,"model":null,"effort":null,"run_status":"stopped",
                "usage":{"thread":null},
                "rate_limited":false,"fallback_pending":false
            })
            .as_object()
            .unwrap()
            .clone(),
        );
        return view;
    }
    let (open_approvals, current, run_status) = if let Some(summary) = summary {
        let choice = crate::driver::choice_from_selection(state, summary.selection.as_ref());
        let recorded_model = choice
            .as_ref()
            .and_then(|c| summary.models.get(&c.provider))
            .cloned();
        let current = current_from(
            state,
            &thread.thread_id,
            choice,
            recorded_model,
            Some(summary.usage.clone()),
        );
        (
            summary.open_approvals,
            current,
            summary.latest_run.as_ref().map(|r| r.status),
        )
    } else {
        let open_approvals = state
            .store()
            .open_approvals_of(&thread.thread_id)
            .map(|items| items.len())
            .unwrap_or(0);
        let current = current_of(state, &thread.thread_id);
        let run = state
            .store()
            .latest_agent_run(&thread.thread_id)
            .ok()
            .flatten();
        (open_approvals, current, run.map(|r| r.status))
    };
    let runtime = state.runtimes.snapshot(&thread.thread_id);
    let (id, name) = match summary {
        Some(s) => (s.template_id.clone(), s.template_name.clone()),
        None => state
            .store()
            .linked_template(&thread.thread_id)
            .ok()
            .flatten()
            .map(|(t, _)| (Some(t.template_id), Some(t.fields.name)))
            .unwrap_or_default(),
    };
    view["template_id"] = json!(id);
    view["template_name"] = json!(name);
    view["activity"] = json!(runtime.activity(open_approvals));
    view["queued"] = json!(runtime.queued);
    view["open_approvals"] = json!(open_approvals);
    // 使うプロバイダ・モデル・努力度と、使用量の累計。

    view["provider"] = json!(current.provider);
    view["model"] = json!(current.model);
    view["effort"] = json!(current.effort);
    view["usage"] = current.usage;
    view["run_status"] = json!(run_status);
    view["rate_limited"] = json!(run_status == Some(acz_core_domain::AgentRunStatus::RateLimited));
    // 自動で別のプロバイダへ切り替える予約があるか。
    view["fallback_pending"] = json!(state.fallbacks.is_pending(&thread.thread_id));
    view
}

/// 文章を、要約として出せる長さに切り詰める。
pub fn summarize(text: &str, max_chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        return flat;
    }
    let mut out: String = flat.chars().take(max_chars).collect();
    out.push('…');
    out
}

pub(crate) const CHILD_PREFIX: &str = "child:";

/// 承認は作成時だけ通知する。配信の失敗で子の処理や承認の受付を取り消さない。
pub(crate) fn notify_parent(
    state: &AppState,
    id: &str,
    item: Option<&acz_core_domain::ApprovalItem>,
) {
    use acz_core_domain::{ThreadRole, ThreadStatus};
    let store = state.store();
    let Ok(child) = store.get_thread(id) else {
        return;
    };
    let Some(parent) = child.parent_thread_id.as_deref() else {
        return;
    };
    if child.role != ThreadRole::Worker
        || !matches!(
            store.get_thread(parent),
            Ok(p) if p.role == ThreadRole::Coordinator && p.status != ThreadStatus::Archived
        )
    {
        return;
    }
    let detail = if let Some(item) = item {
        format!(
            "回答待ち {} (item_id: {}) {}",
            item.kind.as_str(),
            item.item_id,
            summarize(item.payload_json["title"].as_str().unwrap_or_default(), 200)
        )
    } else {
        if !matches!(store.open_approvals_of(id), Ok(items) if items.is_empty()) {
            return;
        }
        let reply = store
            .latest_event_of_kind(
                id,
                &[event_kind::ASSISTANT_MESSAGE, event_kind::USER_MESSAGE],
            )
            .ok()
            .flatten()
            .filter(|e| e.kind == event_kind::ASSISTANT_MESSAGE)
            .and_then(|e| e.payload_json["text"].as_str().map(|t| summarize(t, 400)))
            .unwrap_or_else(|| "返信なし".into());
        format!("完了・静止\n{reply}")
    };
    drop(store);
    let title = summarize(&child.title, 100);
    let text = format!("子「{title}」({id}) {detail}\n詳細: acz status --thread {id}");
    if let Err(err) = post_message(state, parent, Speaker::Child(title), &text, Some(id)) {
        eprintln!("親スレッドへの通知に失敗: {err:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_are_flattened_and_cut_on_character_boundaries() {
        assert_eq!(summarize("  一行目\n二行目  ", 20), "一行目 二行目");
        assert_eq!(summarize("あいうえお", 3), "あいう…");
    }

    #[test]
    fn titles_come_from_the_first_non_empty_line() {
        assert_eq!(
            title_from_message("\n\n## 性格を選べるようにしたい\n詳しくは次の行"),
            Some("性格を選べるようにしたい".into())
        );
        let long = "あ".repeat(40);
        let title = title_from_message(&long).unwrap();
        assert_eq!(title.chars().count(), 31);
        assert!(title.ends_with('…'));
        assert_eq!(title_from_message("  \n\t\n"), None);
    }
}
