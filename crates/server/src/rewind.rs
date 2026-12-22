//! 会話の巻き戻しと、スレッドの分岐。
//!
//! 記録（`thread_events`）は追記だけなので、巻き戻しでは何も消さない。「ここまで戻した」という
//! 記録を足し、それより後の記録を、取り消したものとして扱う。分岐は、新しいスレッドを作って、
//! 分岐元の記録を写す。
//!
//! どちらも、プロバイダ側のセッションの中身は書き換えない。取り消した範囲を覚えているセッションは
//! 再開せず、指定した完了点までの複製を試す。使えなければ残した記録から引き継ぐ。
//! 取り消した範囲を見ていないセッション（切替の前のプロバイダなど）は、そのまま続きから使える。

use std::collections::BTreeSet;

use acz_core_domain::{AgentRunStatus, ApprovalKind, NewThread, Thread, ThreadEvent, event_kind};
use acz_storage::Store;
use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::driver::{close_session, launch_choice, launch_choice_upto};
use crate::error::ApiError;
use crate::gateway::Delivery;
use crate::providers::LaunchChoice;
use crate::state::{AppState, ServerEvent};
use crate::threads;

/// 分岐で写す記録の種類。会話と、ツールの足跡だけを写す。
const FORKED_KINDS: &[&str] = &[
    event_kind::USER_MESSAGE,
    event_kind::ASSISTANT_MESSAGE,
    event_kind::TOOL_CALL,
    event_kind::TOOL_RESULT,
    event_kind::QUESTION_ANSWERED,
];

/// 巻き戻しで取り消した範囲。それぞれ、両端を含まない（`after < seq < before`）。
pub fn discarded_ranges(store: &Store, thread_id: &str) -> Vec<(i64, i64)> {
    store
        .events_of_kind(thread_id, event_kind::CONVERSATION_REWOUND)
        .unwrap_or_default()
        .iter()
        .filter_map(|marker| Some((marker.payload_json["to_seq"].as_i64()?, marker.seq)))
        .collect()
}

pub fn is_discarded(ranges: &[(i64, i64)], seq: i64) -> bool {
    ranges
        .iter()
        .any(|(after, before)| seq > *after && seq < *before)
}

/// 巻き戻しや分岐のあと、まだ新しいセッションへ状況を渡していなければ、その記録を返す。
pub fn pending_restart(state: &AppState, thread_id: &str) -> Option<ThreadEvent> {
    state
        .store()
        .latest_event_of_kind(
            thread_id,
            &[
                event_kind::CONVERSATION_REWOUND,
                event_kind::THREAD_FORKED,
                event_kind::HANDOFF_INJECTED,
                event_kind::HISTORY_RESTORED,
            ],
        )
        .ok()
        .flatten()
        .filter(|event| {
            matches!(
                event.kind.as_str(),
                event_kind::THREAD_FORKED | event_kind::CONVERSATION_REWOUND
            )
        })
}

/// 最初の入力でだけ、操作時に有効だった履歴の完了点を探す。
pub fn fork_point(
    state: &AppState,
    thread_id: &str,
    provider: &str,
) -> Result<Option<(String, String)>, ApiError> {
    let Some(marker) = pending_restart(state, thread_id) else {
        return Ok(None);
    };
    let payload = &marker.payload_json;
    let (source, at) = if marker.kind == event_kind::THREAD_FORKED {
        (
            payload["from_thread_id"].as_str(),
            payload["at_seq"].as_i64(),
        )
    } else {
        (Some(thread_id), payload["to_seq"].as_i64())
    };
    let (Some(source), Some(at)) = (source, at) else {
        return Ok(None);
    };
    let store = state.store();
    if store
        .latest_event_of_kind(
            thread_id,
            &[event_kind::ASSISTANT_MESSAGE, event_kind::TOOL_CALL],
        )?
        .is_some_and(|e| e.seq > marker.seq)
    {
        return Ok(None);
    }
    // すでに取り消されていた範囲へ戻らない。分岐元の後日の操作は影響させない。
    for e in store.events_of_kind(source, event_kind::CONVERSATION_REWOUND)? {
        if e.seq < marker.seq
            && at < e.seq
            && e.payload_json["to_seq"].as_i64().is_none_or(|n| at > n)
        {
            return Ok(None);
        }
    }
    Ok(store.history_point(source, at, provider)?)
}

/// 取り消す範囲の記録から、その範囲を見たプロバイダを数える。
///
/// `at_start` は、範囲の直前に選ばれていたプロバイダ。入力、発言、ツールの実行があった時点で、
/// そのとき選ばれていたプロバイダを「見た」とする。迷うものは、見た側に倒す。
fn providers_that_saw(at_start: Option<String>, discarded: &[ThreadEvent]) -> Vec<String> {
    let mut current = at_start;
    let mut saw = BTreeSet::new();
    for event in discarded {
        let payload = &event.payload_json;
        match event.kind.as_str() {
            event_kind::PROVIDER_SELECTED | event_kind::THREAD_SPAWNED => {
                if let Some(provider) = payload["provider"].as_str() {
                    current = Some(provider.to_string());
                }
            }
            event_kind::HANDOFF_INJECTED => {
                if let Some(provider) = payload["to_provider"].as_str() {
                    saw.insert(provider.to_string());
                }
            }
            event_kind::USER_MESSAGE
            | event_kind::QUESTION_ANSWERED
            | event_kind::ASSISTANT_MESSAGE
            | event_kind::TOOL_CALL
            | event_kind::TOOL_RESULT => {
                if let Some(provider) = &current {
                    saw.insert(provider.clone());
                }
            }
            _ => {}
        }
    }
    saw.into_iter().collect()
}

fn busy() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "thread_busy",
        "処理中のスレッドは巻き戻せません。止めてから、もう一度試してください",
    )
}

fn selection(choice: &LaunchChoice, reason: &str) -> Value {
    json!({
        "provider": choice.provider,
        "model": choice.model,
        "effort": choice.effort,
        "profile": choice.profile,
        "reason": reason,
        "handoff": false,
    })
}

/// 会話を、`to_seq` の直後まで巻き戻す。`to_seq` より後の記録を、取り消したものとして扱う。
///
/// プロバイダ・モデル・努力度も、その時点のものに戻す。作業フォルダのファイルは戻さない。
pub fn rewind(
    state: &AppState,
    thread: &Thread,
    to_seq: i64,
    actor: &str,
) -> Result<Value, ApiError> {
    let thread_id = &thread.thread_id;
    if !state.runtimes.snapshot(thread_id).is_quiescent() {
        return Err(busy());
    }
    let last = state
        .store()
        .event_seq_range(thread_id)?
        .map(|(_, last)| last)
        .unwrap_or(0);
    if to_seq < 0 || to_seq >= last {
        return Err(ApiError::bad_request(
            "巻き戻す先は、いまより前の番号で指定してください",
        ));
    }
    let discarded = state
        .store()
        .read_events(thread_id, to_seq + 1, i64::MAX, i64::MAX)?;
    let ranges = discarded_ranges(&state.store(), thread_id);
    // 画面は選んだ発言の直前を指定する。自動再開を起点にはできない。
    if discarded
        .first()
        .is_some_and(|e| e.seq == to_seq + 1 && crate::resume::is_auto_resume(e))
    {
        return Err(ApiError::bad_request(
            "自動再開の入力は巻き戻しの起点にできません",
        ));
    }
    // すでに取り消してある記録だけなら、戻すものが無い。
    let turns = discarded
        .iter()
        .filter(|event| !is_discarded(&ranges, event.seq) && !crate::resume::is_auto_resume(event))
        .filter(|event| {
            [event_kind::USER_MESSAGE, event_kind::ASSISTANT_MESSAGE].contains(&event.kind.as_str())
        })
        .count();
    if turns == 0 {
        return Err(ApiError::bad_request("取り消す会話がありません"));
    }

    let before = launch_choice_upto(state, thread_id, to_seq);
    let now = launch_choice(state, thread_id);
    let forget = providers_that_saw(
        before.as_ref().map(|choice| choice.provider.clone()),
        &discarded,
    );

    // 取り消す範囲で出た、回答待ちの問いと許可を取り下げる。
    let since = discarded
        .first()
        .map(|event| event.created_at)
        .unwrap_or(i64::MAX);
    let open = state.store().open_approvals_of(thread_id)?;
    for item in open.iter().filter(|item| item.created_at >= since) {
        if state
            .store()
            .cancel_approval(&item.item_id, item.version, actor)
            .is_err()
        {
            continue;
        }
        if item.kind == ApprovalKind::ToolPermission {
            state.gateway.deliver(
                &item.item_id,
                Delivery::Cancelled {
                    by: actor.to_string(),
                },
            );
        }
        state.publish(ServerEvent::ApprovalResolved {
            item_id: item.item_id.clone(),
            thread_id: thread_id.clone(),
            state: "cancelled".into(),
        });
    }
    state.fallbacks.cancel(thread_id);
    close_session(state, thread_id, AgentRunStatus::Stopped);

    // その時点の指定が、いまの指定と違えば、戻す。
    let restore = before.filter(|before| {
        now.as_ref()
            .is_none_or(|now| !now.same_settings(before) || now.profile != before.profile)
    });
    let follow_up = restore
        .as_ref()
        .map(|choice| (event_kind::PROVIDER_SELECTED, selection(choice, "rewind")));
    let marker = state.store().rewind_thread(
        thread_id,
        &forget,
        json!({
            "to_seq": to_seq,
            "discarded_turns": turns,
            "provider": now.as_ref().map(|choice| choice.provider.clone()),
            "forgotten_providers": forget,
            "rewound_by": actor,
        }),
        follow_up,
    )?;
    state.publish(ServerEvent::ThreadEvent {
        thread_id: thread_id.clone(),
        seq: marker.seq + i64::from(restore.is_some()),
        kind: marker.kind.clone(),
    });
    state.publish_status(thread_id);
    Ok(json!({
        "thread": threads::thread_view(state, thread),
        "to_seq": to_seq,
        "discarded_turns": turns,
        "forgotten_providers": marker.payload_json["forgotten_providers"],
    }))
}

/// 分岐の指定。
#[derive(Debug, Clone, Default)]
pub struct ForkRequest {
    /// この番号までの記録を写す。省略すると、いまの最後まで。
    pub at_seq: Option<i64>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

fn fork_title(title: &str) -> String {
    const SUFFIX: &str = "（分岐）";
    let mut base = title.to_string();
    while base.len() + SUFFIX.len() > threads::MAX_TITLE_BYTES {
        base.pop();
    }
    format!("{base}{SUFFIX}")
}

/// スレッドを分岐する。同じ作業フォルダの新しいスレッドを作り、`at_seq` までの会話を写す。
///
/// 分岐先には、プロバイダ側のセッションが無い。最初の入力のときに、写した記録から組み立てた
/// 引継ぎの文章を渡すか、指定した位置までの履歴を複製する。プロバイダ・モデル・努力度は、指定しなければ分岐元と同じにする。
pub fn fork(state: &AppState, source: &Thread, request: ForkRequest) -> Result<Thread, ApiError> {
    let source_id = &source.thread_id;
    if !std::path::Path::new(&source.cwd).is_dir() {
        return Err(ApiError::bad_request(
            "分岐元の作業フォルダが見つからないので、分岐できません",
        ));
    }
    let last = state
        .store()
        .event_seq_range(source_id)?
        .map(|(_, last)| last)
        .unwrap_or(0);
    let at_seq = request.at_seq.unwrap_or(last);
    if at_seq < 0 || at_seq > last {
        return Err(ApiError::bad_request(
            "分岐する場所は、このスレッドにある番号で指定してください",
        ));
    }
    if let Some(provider) = &request.provider
        && !state.providers.contains(provider)
    {
        return Err(ApiError::bad_request("有効になっていないプロバイダです"));
    }

    let using = launch_choice_upto(state, source_id, at_seq);
    // 指定が無ければ、分岐元と同じにする。別のプロバイダを指定したら、その既定値を使う。
    let choice = match &request.provider {
        Some(provider) => {
            let same = using.as_ref().filter(|using| &using.provider == provider);
            state.providers.complete(
                Some(provider),
                request
                    .model
                    .clone()
                    .or_else(|| same.and_then(|using| using.model.clone())),
                request
                    .effort
                    .clone()
                    .or_else(|| same.and_then(|using| using.effort.clone())),
            )
        }
        None => using.clone().map(|mut using| {
            using.model = request.model.clone().or(using.model);
            using.effort = request.effort.clone().or(using.effort);
            using
        }),
    };

    let mut tail: Vec<(&str, Value)> = Vec::new();
    if let Some(choice) = &choice {
        tail.push((event_kind::PROVIDER_SELECTED, selection(choice, "fork")));
    }
    tail.push((
        event_kind::THREAD_FORKED,
        json!({
            "from_thread_id": source_id,
            "from_title": source.title,
            "at_seq": at_seq,
            "provider": using.map(|using| using.provider),
        }),
    ));
    let thread = {
        let mut store = state.store();
        let skip = discarded_ranges(&store, source_id);
        store.fork_thread(
            source_id,
            at_seq,
            NewThread {
                project_id: source.project_id.clone(),
                parent_thread_id: source.parent_thread_id.clone(),
                role: source.role,
                title: fork_title(&source.title),
                cwd: source.cwd.clone(),
            },
            FORKED_KINDS,
            &skip,
            &tail,
        )?
    };
    state.publish(ServerEvent::ThreadCreated {
        thread_id: thread.thread_id.clone(),
    });
    Ok(thread)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: i64, kind: &str, payload: Value) -> ThreadEvent {
        ThreadEvent {
            seq,
            thread_id: "t".into(),
            run_id: None,
            kind: kind.into(),
            payload_json: payload,
            created_at: seq,
        }
    }

    #[test]
    fn a_range_excludes_both_ends() {
        let ranges = [(5, 9)];
        assert!(!is_discarded(&ranges, 5));
        assert!(is_discarded(&ranges, 6) && is_discarded(&ranges, 8));
        assert!(!is_discarded(&ranges, 9));
        assert!(!is_discarded(&[], 6));
    }

    #[test]
    fn only_providers_that_took_part_in_the_range_are_forgotten() {
        // 切替の直前まで戻すと、切替元のプロバイダは、取り消した範囲を見ていない。
        let after_switch = [
            event(
                51,
                event_kind::PROVIDER_SELECTED,
                json!({ "provider": "codex" }),
            ),
            event(
                52,
                event_kind::HANDOFF_INJECTED,
                json!({ "to_provider": "codex" }),
            ),
            event(
                53,
                event_kind::ASSISTANT_MESSAGE,
                json!({ "speaker": "codex" }),
            ),
        ];
        assert_eq!(
            providers_that_saw(Some("claude".into()), &after_switch),
            vec!["codex".to_string()]
        );

        // 切替より前まで戻すと、どちらも見ている。
        let across = [
            event(41, event_kind::USER_MESSAGE, json!({})),
            event(42, event_kind::ASSISTANT_MESSAGE, json!({})),
            event(
                51,
                event_kind::PROVIDER_SELECTED,
                json!({ "provider": "codex" }),
            ),
            event(
                52,
                event_kind::HANDOFF_INJECTED,
                json!({ "to_provider": "codex" }),
            ),
        ];
        assert_eq!(
            providers_that_saw(Some("claude".into()), &across),
            vec!["claude".to_string(), "codex".to_string()]
        );

        // 会話に関わらない記録だけなら、誰も見ていない。
        let quiet = [event(60, event_kind::SYSTEM_NOTICE, json!({}))];
        assert!(providers_that_saw(Some("claude".into()), &quiet).is_empty());
    }

    #[test]
    fn a_fork_title_stays_within_the_limit() {
        assert_eq!(fork_title("設定画面"), "設定画面（分岐）");
        let long = "あ".repeat(100);
        let title = fork_title(&long);
        assert!(title.len() <= threads::MAX_TITLE_BYTES);
        assert!(title.ends_with("（分岐）"));
    }
}
