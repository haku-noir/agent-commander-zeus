use std::collections::HashMap;
use std::sync::Mutex;

use acz_core_domain::{ThreadRole, TimestampMs};

/// エージェント用トークンに結び付いた権限。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenGrant {
    pub thread_id: String,
    pub role: ThreadRole,
    pub expires_at: TimestampMs,
}

/// エージェント用トークンの台帳。
///
/// トークンはセッションごとに発行する。メモリの中だけに持ち、サーバーを
/// 止めるとすべて無効になる。
pub struct TokenRegistry {
    clock: Box<dyn Fn() -> TimestampMs + Send + Sync>,
    grants: Mutex<HashMap<String, TokenGrant>>,
}

impl Default for TokenRegistry {
    fn default() -> Self {
        Self::with_clock(acz_core_domain::now_ms)
    }
}

impl TokenRegistry {
    pub fn with_clock(clock: impl Fn() -> TimestampMs + Send + Sync + 'static) -> Self {
        Self {
            clock: Box::new(clock),
            grants: Mutex::default(),
        }
    }

    pub(crate) fn now(&self) -> TimestampMs {
        (self.clock)()
    }

    /// 期限を変更せずに残り時間を調べる。
    pub fn has_remaining(&self, token: &str, now: TimestampMs, min_remaining_ms: i64) -> bool {
        self.grants.lock().unwrap().get(token).is_some_and(|grant| {
            grant.expires_at > now && grant.expires_at.saturating_sub(now) >= min_remaining_ms
        })
    }

    pub(crate) fn revoke(&self, token: &str) {
        self.grants.lock().unwrap().remove(token);
    }

    /// トークンを発行する。エージェントの子プロセスを起動するときに呼ぶ。
    pub fn issue(
        &self,
        thread_id: &str,
        role: ThreadRole,
        now: TimestampMs,
        ttl_ms: i64,
    ) -> String {
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        self.grants.lock().unwrap().insert(
            token.clone(),
            TokenGrant {
                thread_id: thread_id.to_string(),
                role,
                expires_at: now.saturating_add(ttl_ms),
            },
        );
        token
    }

    /// トークンの権限を引く。期限が切れていれば捨てて `None`。
    pub fn resolve(&self, token: &str, now: TimestampMs) -> Option<TokenGrant> {
        let mut grants = self.grants.lock().unwrap();
        match grants.get(token) {
            Some(grant) if grant.expires_at > now => Some(grant.clone()),
            Some(_) => {
                grants.remove(token);
                None
            }
            None => None,
        }
    }

    /// 現在のセッションの有効なトークンだけを更新する。有効期限は延ばさない。
    pub(crate) fn promote_current(&self, thread_id: &str, token: &str, now: TimestampMs) {
        let mut grants = self.grants.lock().unwrap();
        if let Some(grant) = grants.get_mut(token)
            && grant.thread_id == thread_id
            && grant.role == ThreadRole::Free
            && grant.expires_at > now
        {
            grant.role = ThreadRole::Coordinator;
        }
    }

    /// スレッドのトークンをすべて無効にする。
    pub fn revoke_thread(&self, thread_id: &str) {
        self.grants
            .lock()
            .unwrap()
            .retain(|_, grant| grant.thread_id != thread_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaining_time_includes_margin_but_excludes_expiry_and_revocation() {
        let registry = TokenRegistry::default();
        let issued = registry.issue("t", ThreadRole::Worker, 0, 100);
        assert!(registry.has_remaining(&issued, 0, 10));
        assert!(registry.has_remaining(&issued, 90, 10));
        assert!(!registry.has_remaining(&issued, 91, 10));
        assert!(!registry.has_remaining(&issued, 100, 0));
        assert_eq!(registry.resolve(&issued, 99).unwrap().expires_at, 100);
        registry.revoke_thread("t");
        assert!(!registry.has_remaining(&issued, 0, 10));
    }

    #[test]
    fn only_the_live_session_grant_changes_without_extending_its_lifetime() {
        let registry = TokenRegistry::default();
        let old = registry.issue("t", ThreadRole::Free, 0, 100);
        let current = registry.issue("t", ThreadRole::Free, 0, 100);
        registry.promote_current("other", &current, 40);
        assert_eq!(
            registry.resolve(&current, 40).unwrap().role,
            ThreadRole::Free
        );
        registry.promote_current("t", &current, 50);
        assert_eq!(
            registry.resolve(&current, 50).unwrap().role,
            ThreadRole::Coordinator
        );
        assert_eq!(registry.resolve(&old, 50).unwrap().role, ThreadRole::Free);
        assert!(registry.resolve(&current, 100).is_none());
        registry.revoke_thread("t");
        registry.promote_current("t", &old, 60);
        assert!(registry.resolve(&old, 60).is_none());
    }

    #[test]
    fn tokens_resolve_until_they_expire_or_are_revoked() {
        let registry = TokenRegistry::default();
        let a = registry.issue("t1", ThreadRole::Worker, 1_000, 500);
        let b = registry.issue("t2", ThreadRole::Coordinator, 1_000, 500);
        assert_ne!(a, b);
        assert_eq!(a.len(), 64);

        assert_eq!(
            registry.resolve(&a, 1_499).unwrap().role,
            ThreadRole::Worker
        );
        assert!(registry.resolve(&a, 1_500).is_none());
        assert!(
            registry.resolve(&a, 1_000).is_none(),
            "期限切れで捨てたものは戻らない"
        );
        assert!(registry.resolve("unknown", 1_000).is_none());

        registry.revoke_thread("t2");
        assert!(registry.resolve(&b, 1_000).is_none());
    }
}
