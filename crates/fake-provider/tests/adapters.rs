//! 今のプロバイダの接続が、偽物の合図を、誤りなく読み飛ばすか読めること。

mod common;

use std::sync::mpsc;
use std::time::Duration;

use acz_provider_acp::{AcpAdapter, AcpLaunchConfig};
use acz_provider_claude::{ClaudeAdapter, ClaudeConfig};
use acz_provider_codex::{CodexAdapter, CodexConfig};
use acz_provider_traits::{
    ApprovalResponse, NormalizedStreamEvent as Event, ProviderAdapter, SessionConfig, TurnInput,
    TurnStopReason,
};
use common::*;
use serde_json::{Value, json};

/// 1 回の応答を最後まで進め、出来事を返す。許可は通す。
fn drive(adapter: &dyn ProviderAdapter, script: &[Value]) -> Vec<Event> {
    let dir = tempfile::tempdir().unwrap();
    let config = SessionConfig {
        cwd: dir.path().to_str().unwrap().into(),
        env: script_env(dir.path(), script),
        ..SessionConfig::default()
    };
    let session = adapter.start_session(&config).unwrap();
    let events = adapter.stream_events(&session).unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for event in events {
            let _ = sender.send(event);
        }
    });
    adapter.send_turn(&session, TurnInput::text("one")).unwrap();
    let mut seen = Vec::new();
    loop {
        let event = receiver
            .recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|e| panic!("{e}: {seen:#?}"));
        if let Event::ApprovalRequest { request_id, .. } = &event {
            adapter
                .respond_approval(&session, request_id, ApprovalResponse::Allow)
                .unwrap();
        }
        let done = matches!(event, Event::TurnCompleted { .. });
        seen.push(event);
        if done {
            adapter.shutdown(&session).unwrap();
            return seen;
        }
    }
}

fn check(events: &[Event]) {
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            Event::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "こんにちは", "{events:#?}");
    let has = |wanted: fn(&Event) -> bool| events.iter().any(wanted);
    assert!(has(|e| matches!(e, Event::ApprovalRequest { .. })));
    assert!(has(|e| matches!(e, Event::ToolResult { .. })));
    assert!(!has(|e| matches!(
        e,
        Event::StreamGap | Event::SessionClosed { .. }
    )));
    assert_eq!(
        events.last(),
        Some(&Event::TurnCompleted {
            stop_reason: TurnStopReason::EndTurn
        })
    );
}

fn script(extra: &[Value], with_ack: bool) -> Vec<Value> {
    let mut lines = vec![act("await_input")];
    if with_ack {
        lines.push(act("ack"));
    }
    lines.extend_from_slice(extra);
    lines.extend([
        json!({"do":"say","chunks":["こん","にちは"]}),
        json!({"do":"ask","command":"git status"}),
        act("complete"),
    ]);
    lines
}

#[test]
fn the_claude_adapter_reads_the_new_signals() {
    let adapter = ClaudeAdapter::new(ClaudeConfig {
        program: CLAUDE.into(),
        ..ClaudeConfig::default()
    });
    let extra = [
        json!({"do":"quota","used_percent":50,"resets_at":1000}),
        json!({"do":"usage","input_tokens":10,"output_tokens":2,"context_window":100}),
        act("compact_begin"),
        act("compact_end"),
    ];
    let events = drive(&adapter, &script(&extra, true));
    check(&events);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::QuotaUpdate { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::UsageUpdate { .. }))
    );
}

#[test]
fn the_codex_adapter_reads_the_new_signals() {
    let adapter = CodexAdapter::new(CodexConfig {
        program: Some(CODEX.into()),
        ..CodexConfig::default()
    });
    let extra = [
        json!({"do":"usage","input_tokens":10,"output_tokens":2,"context_window":100}),
        act("compact_begin"),
        act("compact_end"),
    ];
    let events = drive(&adapter, &script(&extra, true));
    check(&events);
    assert!(events.iter().any(|e| matches!(e, Event::Compaction { .. })));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::UsageUpdate { .. }))
    );
}

#[test]
fn the_acp_adapter_reads_the_new_signals() {
    let adapter = AcpAdapter::new(AcpLaunchConfig::agy(ACP));
    let extra = [json!({"do":"usage","input_tokens":10,"output_tokens":2})];
    check(&drive(&adapter, &script(&extra, false)));
}
