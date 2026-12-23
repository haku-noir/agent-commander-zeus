//! 分岐点を無視した ACP には、利用者の続きの入力を渡さない。
use acz_provider_acp::{AcpAdapter, AcpLaunchConfig};
use acz_provider_traits::{
    NormalizedStreamEvent as Event, ProviderAdapter, SessionConfig, TurnInput,
};
use std::time::Duration;

#[test]
fn agy_requires_a_distinct_fork_and_replayed_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = SessionConfig {
        cwd: dir.path().to_string_lossy().into_owned(),
        ..Default::default()
    };
    let mut launch = AcpLaunchConfig::agy(&acz_fake_provider::binary("fake-acp"));
    let source = "acp-session-1";
    assert!(
        AcpAdapter::new(launch.clone())
            .fork_session(source, "kept", &cfg)
            .is_err()
    );
    launch.args = vec!["fork-test".into()];
    let adapter = AcpAdapter::new(launch);
    for point in ["same", "ignored"] {
        assert!(adapter.fork_session(source, point, &cfg).is_err());
    }
    let handle = adapter.fork_session(source, "kept", &cfg).unwrap();
    let events = adapter.stream_events(&handle).unwrap();
    let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        matches!(next(),Event::SessionStarted{native_session_id,..} if native_session_id=="forked")
    );
    adapter
        .send_turn(&handle, TurnInput::text("continue"))
        .unwrap();
    assert!(matches!(next(),Event::TextDelta{text} if text=="new reply"));
    assert!(matches!(next(), Event::TurnCompleted { .. }));
    assert_eq!(
        adapter.last_completed_turn_id(&handle).as_deref(),
        Some("new")
    );
    adapter.shutdown(&handle).unwrap();
}
