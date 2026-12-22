use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use acz_core_domain::ApprovalKind;
use acz_storage::Store;
use acz_workspace_git::EditConflict;
use serde::Serialize;
use tokio::sync::broadcast;

use crate::config::Profile;
use crate::gateway::ApprovalGateway;
use crate::handoff::Fallbacks;
use crate::providers::{ActiveSessions, ProviderRegistry};
use crate::runtime::{ThreadActivity, ThreadRuntimes};
use crate::tokens::TokenRegistry;

/// 画面へ流す知らせ。`/ws` を購読している全員に届く。
/// 知らせには要点だけを載せ、内容は API で読み直す。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type")]
pub enum ServerEvent {
    #[serde(rename = "notification.created")]
    NotificationCreated {
        notification_id: String,
        thread_id: String,
        level: String,
    },
    #[serde(rename = "notification.read")]
    NotificationRead { notification_id: Option<String> },
    /// 承認・問いが登録された。
    #[serde(rename = "approval.created")]
    ApprovalCreated {
        item_id: String,
        thread_id: String,
        kind: ApprovalKind,
    },
    /// コマンド実行の承認モードが変わった。
    #[serde(rename = "approval.mode")]
    ApprovalMode { mode: String },
    /// 承認・問いが確定した（回答、または取り下げ）。
    #[serde(rename = "approval.resolved")]
    ApprovalResolved {
        item_id: String,
        thread_id: String,
        state: String,
    },
    #[serde(rename = "thread.archived")]
    ThreadArchived { thread_id: String, archived: bool },
    #[serde(rename = "thread.deleted")]
    ThreadDeleted { thread_id: String },
    #[serde(rename = "project.deleted")]
    ProjectDeleted {
        project_id: String,
        archived_threads: usize,
    },
    #[serde(rename = "thread.created")]
    ThreadCreated { thread_id: String },
    /// スレッドの題が変わった（手で変えた、または最初の発言から付けた）。
    #[serde(rename = "thread.renamed")]
    ThreadRenamed { thread_id: String, title: String },
    /// スレッドにイベントが追記された。
    #[serde(rename = "thread.event")]
    ThreadEvent {
        thread_id: String,
        seq: i64,
        kind: String,
    },
    /// プロバイダが書いている途中の文章。記録には残さず、画面にだけ流す。
    #[serde(rename = "thread.delta")]
    ThreadDelta {
        thread_id: String,
        generation: u64,
        offset: usize,
        text: String,
    },
    #[serde(rename = "thread.stream_cleared")]
    StreamCleared { thread_id: String, generation: u64 },
    /// プロバイダが利用上限に達した。
    #[serde(rename = "thread.rate_limited")]
    ThreadRateLimited { thread_id: String, provider: String },
    /// スレッドの活動の状態が変わった。
    #[serde(rename = "thread.status")]
    ThreadStatus {
        thread_id: String,
        activity: ThreadActivity,
        generation: u64,
        /// いま使っているプロバイダ、モデル、努力度。
        provider: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        /// 使用量の累計（スレッドの全体と、いま結び付いている実行の分）。
        usage: serde_json::Value,
    },
    /// プロバイダの利用枠の様子が変わった。内容は `/api/quota` で読む。
    #[serde(rename = "quota.updated")]
    QuotaUpdated { provider: String },
    /// 別々の worktree が同じファイルを編集している。内容は、いまの衝突のすべて。
    #[serde(rename = "workspace.conflicts")]
    WorkspaceConflicts { conflicts: Vec<EditConflict> },
}

/// 画面を表示している接続の数。0 の間は、定期的な読み直しをしない。
#[derive(Default)]
pub struct Viewers(AtomicUsize);

impl Viewers {
    pub fn visible(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }

    /// 1 つの接続の表示・非表示を反映する。`current` はその接続のいまの状態。
    pub fn set_visible(&self, current: &mut bool, visible: bool) {
        if *current == visible {
            return;
        }
        *current = visible;
        if visible {
            self.0.fetch_add(1, Ordering::SeqCst);
        } else {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// 2 つの口が共有する状態。
#[derive(Clone)]
pub struct AppState {
    store: Arc<Mutex<Store>>,
    events: broadcast::Sender<ServerEvent>,
    pub tokens: Arc<TokenRegistry>,
    pub viewers: Arc<Viewers>,
    pub gateway: Arc<ApprovalGateway>,
    pub runtimes: Arc<ThreadRuntimes>,
    /// 守るデータ領域。ツールの規則が、この中を直接読むことと書くことを拒否する。
    pub data_roots: Arc<Vec<PathBuf>>,
    /// 役割の名前から、プロバイダ・モデル・努力度を引く表の出どころ。
    pub profiles: Arc<crate::profiles::ProfileSource>,
    /// 設定で有効にしたプロバイダ。
    pub providers: Arc<ProviderRegistry>,
    /// スレッドごとの、動いているプロバイダのセッション。
    pub sessions: Arc<ActiveSessions>,
    /// ローカル口の URL。エージェントに、アプリの制御 CLI の接続先として渡す。
    pub local_url: Arc<OnceLock<String>>,
    /// 自動の切替の予約。
    pub fallbacks: Arc<Fallbacks>,
    /// プロバイダの切替のために、処理中のターンを閉じているスレッド。
    switching: Arc<Mutex<HashSet<String>>>,
    /// 直近に調べた、編集の衝突。
    conflicts: Arc<Mutex<Vec<EditConflict>>>,
    /// 添付の画像の置き場所。設定されていなければ、添付は使えない。
    pub attachments_dir: Arc<Option<PathBuf>>,
    /// 自動再開に使う壁時計（Unix ミリ秒）。
    pub resume_clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// プロバイダの利用枠の様子。
    pub quota: Arc<crate::quota::QuotaHub>,
    /// フォルダを選ぶ画面に見せてよい範囲。
    pub browse: Arc<crate::fs_browse::BrowseSettings>,
    /// コマンド実行の承認モード。
    pub approval_mode: Arc<crate::approval_mode::ApprovalModeHub>,
    /// スレッドごとの一時ファイルの置き場所の親。設定されていなければ、置き場所は作らない。
    pub scratch_dir: Arc<Option<PathBuf>>,
    /// スレッドのプロセスにだけ渡す補完済みの PATH。
    pub agent_path: Option<Arc<str>>,
}

impl AppState {
    pub fn new(store: Store) -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            store: Arc::new(Mutex::new(store)),
            events,
            tokens: Arc::new(TokenRegistry::default()),
            viewers: Arc::new(Viewers::default()),
            gateway: Arc::new(ApprovalGateway::default()),
            runtimes: Arc::new(ThreadRuntimes::default()),
            data_roots: Arc::new(Vec::new()),
            profiles: Arc::new(crate::profiles::ProfileSource::default()),
            providers: Arc::new(ProviderRegistry::default()),
            sessions: Arc::new(ActiveSessions::default()),
            local_url: Arc::new(OnceLock::new()),
            fallbacks: Arc::new(Fallbacks::default()),
            switching: Arc::new(Mutex::new(HashSet::new())),
            conflicts: Arc::new(Mutex::new(Vec::new())),
            attachments_dir: Arc::new(None),
            resume_clock: Arc::new(acz_core_domain::now_ms),
            quota: Arc::new(crate::quota::QuotaHub::default()),
            browse: Arc::new(crate::fs_browse::BrowseSettings::default()),
            approval_mode: Arc::new(crate::approval_mode::ApprovalModeHub::default()),
            scratch_dir: Arc::new(None),
            agent_path: None,
        }
    }

    pub fn with_approval_mode(mut self, hub: crate::approval_mode::ApprovalModeHub) -> Self {
        self.approval_mode = Arc::new(hub);
        self
    }

    /// スレッドごとの一時ファイルの置き場所の親を指定する。
    pub fn with_scratch_dir(mut self, dir: PathBuf) -> Self {
        self.scratch_dir = Arc::new(Some(dir));
        self
    }

    /// スレッドの一時ファイルの置き場所。無ければ作る。エージェントが、作業フォルダを汚さずに
    /// 使い捨てのスクリプトや確認用のデータを置く場所で、セッションをまたいで残る。
    /// 置き場所の親が設定されていないか、作れなければ `None`。
    pub fn scratch_dir_of(&self, thread_id: &str) -> Option<PathBuf> {
        // スレッドの ID は、パスの 1 階層としてそのまま使える形のものだけを受ける。
        let plain = !thread_id.is_empty()
            && thread_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !plain {
            return None;
        }
        let root = std::path::absolute(self.scratch_dir.as_ref().as_ref()?).ok()?;
        // scratch 自体や、その直下のリンクを経由して別の領域に権限を渡さない。
        std::fs::create_dir_all(&root).ok()?;
        let expected = root.parent()?.canonicalize().ok()?.join(root.file_name()?);
        if root.canonicalize().ok()? != expected {
            return None;
        }
        let dir = root.join(thread_id);
        std::fs::create_dir_all(&dir).ok()?;
        if dir.canonicalize().ok()? != expected.join(thread_id) {
            return None;
        }
        Some(dir)
    }

    /// アプリのデータの置き場所を指定する。添付と一時ファイルもこの中に置く。
    /// スレッド自身のその 2 つを除いて、エージェントに直接触らせない。
    pub fn with_data_dir(self, dir: PathBuf) -> Self {
        let mut state = self
            .with_attachments_dir(dir.join("attachments"))
            .with_scratch_dir(dir.join("scratch"));
        let mut roots = state.data_roots.as_ref().clone();
        roots.push(std::path::absolute(&dir).unwrap_or(dir));
        state.data_roots = Arc::new(roots);
        state
    }

    /// 添付の画像の置き場所を指定する。
    pub fn with_attachments_dir(mut self, dir: PathBuf) -> Self {
        self.attachments_dir = Arc::new(Some(dir));
        self
    }

    /// フォルダを選ぶ画面に見せてよい範囲を指定する。
    pub fn with_browse(mut self, browse: crate::fs_browse::BrowseSettings) -> Self {
        self.browse = Arc::new(browse);
        self
    }

    pub fn with_data_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.data_roots = Arc::new(roots);
        self
    }

    pub fn with_profiles(self, profiles: BTreeMap<String, Profile>) -> Self {
        self.with_profile_files(profiles, None)
    }

    /// サーバーの設定の分に、全体の既定のファイルを重ねる。
    pub fn with_profile_files(
        mut self,
        profiles: BTreeMap<String, Profile>,
        global_file: Option<PathBuf>,
    ) -> Self {
        self.profiles = Arc::new(crate::profiles::ProfileSource::new(profiles, global_file));
        self
    }

    pub fn with_providers(mut self, providers: ProviderRegistry) -> Self {
        self.providers = Arc::new(providers);
        self
    }

    pub(crate) fn mark_switching(&self, thread_id: &str) {
        self.switching
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(thread_id.to_string());
    }

    /// 切替のために閉じた印を外す。印があったなら `true`。
    pub(crate) fn take_switching(&self, thread_id: &str) -> bool {
        self.switching
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(thread_id)
    }

    pub fn conflicts(&self) -> Vec<EditConflict> {
        self.conflicts
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// 衝突の一覧を差し替える。前と違っていたら `true`。
    pub(crate) fn replace_conflicts(&self, found: Vec<EditConflict>) -> bool {
        let mut current = self.conflicts.lock().unwrap_or_else(|p| p.into_inner());
        let changed = *current != found;
        *current = found;
        changed
    }

    /// 保存層を使う。処理は短く済ませ、ロックを持ったまま待たないこと。
    /// 1 つの式の中で 2 回呼ぶと、自分のロックを待って止まるので、変数に取って使う。
    pub fn store(&self) -> MutexGuard<'_, Store> {
        // 途中で panic した処理があっても、保存層は 1 文ごとに一貫しているので使い続ける。
        self.store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn publish(&self, event: ServerEvent) {
        // 購読者がいないときの失敗は無視する。
        let _ = self.events.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ServerEvent> {
        self.events.subscribe()
    }

    /// スレッドのいまの活動の状態。
    pub fn activity_of(&self, thread_id: &str) -> ThreadActivity {
        let open = self
            .store()
            .open_approvals_of(thread_id)
            .map(|items| items.len())
            .unwrap_or(0);
        self.runtimes.snapshot(thread_id).activity(open)
    }

    /// スレッドの活動の状態を、画面と待っている側へ知らせる。
    pub fn publish_status(&self, thread_id: &str) {
        let current = crate::threads::current_of(self, thread_id);
        self.publish(ServerEvent::ThreadStatus {
            thread_id: thread_id.to_string(),
            activity: self.activity_of(thread_id),
            generation: self.runtimes.with_draft(thread_id, |d, _| d.generation),
            provider: current.provider,
            model: current.model,
            effort: current.effort,
            usage: current.usage,
        });
        self.runtimes.touch();
    }
}
