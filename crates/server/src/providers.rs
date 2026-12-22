//! 使えるプロバイダの表と、スレッドごとの動いているセッション。

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use acz_provider_acp::{AcpAdapter, AcpLaunchConfig};
use acz_provider_claude::{ClaudeAdapter, ClaudeConfig};
use acz_provider_codex::{CodexAdapter, CodexConfig};
use acz_provider_traits::{NormalizedStreamEvent, ProviderAdapter, SessionHandle};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::config::{Profile, ProviderConfig};

/// 設定に努力度の並びが無いときに、画面に出す候補。
pub const DEFAULT_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// 起動するときに使う、プロバイダ・モデル・努力度の組。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchChoice {
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// 起動に使った役割の名前。
    pub profile: Option<String>,
}

impl LaunchChoice {
    /// プロバイダ・モデル・努力度が同じか。
    pub fn same_settings(&self, other: &LaunchChoice) -> bool {
        self.provider == other.provider && self.model == other.model && self.effort == other.effort
    }
}

struct Registered {
    adapter: Arc<dyn ProviderAdapter>,
    model: Option<String>,
    effort: Option<String>,
    /// 画面で選べるモデルと努力度（設定に書かれた分）。
    models: Vec<String>,
    efforts: Vec<String>,
}

fn push_unique(list: &mut Vec<String>, value: &str) {
    if !value.is_empty() && !list.iter().any(|known| known == value) {
        list.push(value.to_string());
    }
}

/// 設定で有効にしたプロバイダの表。
#[derive(Default)]
pub struct ProviderRegistry {
    providers: BTreeMap<String, Registered>,
    default_provider: Option<String>,
}

impl ProviderRegistry {
    /// 設定から作る。設定に書かれたプロバイダだけが有効になる。
    pub fn from_config(
        providers: &BTreeMap<String, ProviderConfig>,
        default_provider: Option<&str>,
    ) -> Self {
        let mut registry = Self::default();
        for (name, config) in providers {
            let adapter: Arc<dyn ProviderAdapter> = match name.as_str() {
                "claude" => Arc::new(ClaudeAdapter::new(ClaudeConfig {
                    program: config.program.clone().unwrap_or_else(|| "claude".into()),
                    model: config.model.clone(),
                    effort: config.effort.clone(),
                })),
                "codex" => Arc::new(CodexAdapter::new(CodexConfig {
                    program: config.program.clone(),
                    model: config.model.clone(),
                    effort: config.effort.clone(),
                })),
                "agy" => {
                    let mut launch =
                        AcpLaunchConfig::agy(config.program.as_deref().unwrap_or("agy"));
                    if let Some(args) = &config.args {
                        launch.args = args.clone();
                    }
                    Arc::new(AcpAdapter::new(launch))
                }
                // 知らない名前は、設定の検査で弾いている。
                _ => continue,
            };
            registry.register(name, adapter, config.model.clone(), config.effort.clone());
            registry.set_choices(
                name,
                config.models.clone().unwrap_or_default(),
                config.efforts.clone().unwrap_or_default(),
            );
        }
        registry.default_provider = default_provider.map(str::to_string);
        registry
    }

    pub fn register(
        &mut self,
        name: &str,
        adapter: Arc<dyn ProviderAdapter>,
        model: Option<String>,
        effort: Option<String>,
    ) {
        self.providers.insert(
            name.to_string(),
            Registered {
                adapter,
                model,
                effort,
                models: Vec::new(),
                efforts: Vec::new(),
            },
        );
    }

    /// 画面で選べるモデルと努力度を決める。登録していないプロバイダには、何もしない。
    pub fn set_choices(&mut self, name: &str, models: Vec<String>, efforts: Vec<String>) {
        if let Some(registered) = self.providers.get_mut(name) {
            registered.models = models;
            registered.efforts = efforts;
        }
    }

    /// プロバイダごとの、既定のモデルと努力度、画面で選べる候補。
    ///
    /// モデルの候補は、設定に書かれた並びに、既定のモデルと、役割の表にあるモデルを足したもの。
    /// 努力度の候補は、設定に書かれた並び。無ければ、決まった並び。
    pub fn options(&self, profiles: &BTreeMap<String, Profile>) -> serde_json::Value {
        let mut all = serde_json::Map::new();
        for (name, registered) in &self.providers {
            let mut models = registered.models.clone();
            if let Some(model) = &registered.model {
                push_unique(&mut models, model);
            }
            for profile in profiles.values() {
                if profile.provider.as_deref() == Some(name.as_str())
                    && let Some(model) = &profile.model
                {
                    push_unique(&mut models, model);
                }
            }
            let mut efforts = registered.efforts.clone();
            if efforts.is_empty() {
                efforts = DEFAULT_EFFORTS.iter().map(|e| e.to_string()).collect();
            }
            if let Some(effort) = &registered.effort {
                push_unique(&mut efforts, effort);
            }
            all.insert(
                name.clone(),
                serde_json::json!({
                    "model": registered.model,
                    "effort": registered.effort,
                    "models": models,
                    "efforts": efforts,
                }),
            );
        }
        serde_json::Value::Object(all)
    }

    pub fn set_default(&mut self, name: &str) {
        self.default_provider = Some(name.to_string());
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    pub fn names(&self) -> Vec<&str> {
        self.providers.keys().map(String::as_str).collect()
    }

    pub fn default_provider(&self) -> Option<&str> {
        self.default_provider
            .as_deref()
            .filter(|name| self.providers.contains_key(*name))
    }

    pub fn contains(&self, name: &str) -> bool {
        self.providers.contains_key(name)
    }

    pub fn adapter(&self, name: &str) -> Option<Arc<dyn ProviderAdapter>> {
        self.providers.get(name).map(|p| p.adapter.clone())
    }

    /// 指定を、プロバイダの既定値で補う。有効でないプロバイダなら `None`。
    pub fn complete(
        &self,
        provider: Option<&str>,
        model: Option<String>,
        effort: Option<String>,
    ) -> Option<LaunchChoice> {
        let provider = provider.or(self.default_provider())?;
        let registered = self.providers.get(provider)?;
        Some(LaunchChoice {
            provider: provider.to_string(),
            model: model.or_else(|| registered.model.clone()),
            effort: effort.or_else(|| registered.effort.clone()),
            profile: None,
        })
    }
}

/// スレッドにつながっている、動いているプロバイダのセッション。
pub struct ActiveSession {
    pub(crate) shell: Mutex<crate::driver::shell_location::ShellLocation>,
    pub(crate) control_token: String,
    pub provider: String,
    pub adapter: Arc<dyn ProviderAdapter>,
    pub handle: SessionHandle,
    pub run_id: String,
    /// プロバイダが知らせてきたモデル。使用量の記録に使う。
    pub model: Mutex<Option<String>>,
    /// プロバイダが知らせてきた努力度。
    pub effort: Mutex<Option<String>>,
    pub context: Mutex<Option<acz_provider_traits::ContextUsage>>,
    pub events: Arc<tokio::sync::Mutex<UnboundedReceiver<NormalizedStreamEvent>>>,
}

impl ActiveSession {
    /// 制御 API の認証にのみ使い、記録に残さない。
    pub fn control_token(&self) -> &str {
        &self.control_token
    }
}

/// スレッドごとの動いているセッションの表。
#[derive(Default)]
pub struct ActiveSessions {
    sessions: Mutex<HashMap<String, Arc<ActiveSession>>>,
}

impl ActiveSessions {
    pub fn get(&self, thread_id: &str) -> Option<Arc<ActiveSession>> {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(thread_id)
            .cloned()
    }

    pub fn insert(&self, thread_id: &str, session: Arc<ActiveSession>) {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(thread_id.to_string(), session);
    }

    pub fn take(&self, thread_id: &str) -> Option<Arc<ActiveSession>> {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(thread_id)
    }

    /// 同じセッションがまだ表にあるときだけ外す。
    pub fn remove_if_same(&self, thread_id: &str, session: &Arc<ActiveSession>) {
        let mut sessions = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
        if sessions
            .get(thread_id)
            .is_some_and(|current| Arc::ptr_eq(current, session))
        {
            sessions.remove(thread_id);
        }
    }

    pub fn len(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
