use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("設定ファイルを読めません（{path}）: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("設定ファイルを解釈できません: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("設定が正しくありません: {0}")]
    Invalid(String),
}

pub const DEFAULT_LOCAL_PORT: u16 = 4420;

/// サーバーの設定。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    /// ローカル口のポート。`127.0.0.1` だけで待ち受ける。
    #[serde(default = "default_local_port")]
    pub local_port: u16,
    /// DB などを置くディレクトリ。省略すると OS ごとの既定の場所。
    #[serde(default)]
    pub data_dir: Option<PathBuf>,
    /// ビルド済みの Web UI のディレクトリ。省略すると UI を配らない。
    #[serde(default)]
    pub web_dist: Option<PathBuf>,
    /// 画面を表示している間に、プロバイダの利用枠を読みに行く間隔（秒）。
    #[serde(default = "default_quota_poll_seconds")]
    pub quota_poll_seconds: u64,
    /// 有効にするプロバイダ。書かれたものだけが使える。
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfig>,
    /// プロバイダを指定していないスレッドが使うプロバイダ。
    #[serde(default)]
    pub default_provider: Option<String>,
    /// 役割の名前から、プロバイダ・モデル・努力度を引く表。
    /// 統括が `acz spawn --profile <名前>` で使う。
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    /// 全体の既定の役割プロファイル（`model-profiles.toml`）の場所。
    /// プロジェクトの `.acz/profiles.toml` が、その上に重なる。
    #[serde(default)]
    pub profiles_file: Option<PathBuf>,
    /// コマンド実行の承認モードの、起動したときの値（`request_review`、`default`、`auto`、
    /// `turbo`、`full_access`）。画面から切り替えた値は、データ領域に残り、そちらが優先される。
    #[serde(default)]
    pub approval_mode: acz_tool_rules::ApprovalMode,
    /// フォルダを選ぶ画面に見せてよい場所。書くと、その中だけを見せる。
    /// 書かなければ、登録済みのプロジェクトの親、ホームの `dev` を使う。
    #[serde(default)]
    pub browse_roots: Option<Vec<PathBuf>>,
    /// Tailscale Serve 専用の口。書かれているときだけ開く。
    #[serde(default)]
    pub remote: Option<RemoteConfig>,
}

/// このアプリが起動できるプロバイダの名前。
pub const PROVIDERS: &[&str] = &["claude", "codex", "agy"];

/// プロバイダ 1 つの設定。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    /// 実行ファイル。省略すると、プロバイダごとの既定の探し方を使う。
    #[serde(default)]
    pub program: Option<String>,
    /// 起動の引数。ACP のエージェントだけが使う。
    #[serde(default)]
    pub args: Option<Vec<String>>,
    /// 既定のモデル。
    #[serde(default)]
    pub model: Option<String>,
    /// 既定の努力度。
    #[serde(default)]
    pub effort: Option<String>,
    /// 画面の切替の欄で選べるモデル。既定のモデルと、役割の表にあるモデルは、書かなくても選べる。
    #[serde(default)]
    pub models: Option<Vec<String>>,
    /// 画面の切替の欄で選べる努力度。書かなければ、`low`〜`max` の決まった並びを出す。
    #[serde(default)]
    pub efforts: Option<Vec<String>>,
}

/// 役割ごとの起動の既定値。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// 使えないときの代わり。`プロバイダ:モデル` の形の並び。
    #[serde(default)]
    pub fallback: Option<Vec<String>>,
}

/// 起動するときに使う、決まった指定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub profile: Option<String>,
}

/// 起動の指定を決める。明示した値を優先し、無い分を役割の既定値で埋める。
///
/// 表に無い役割の名前は、黙って無視せずに失敗にする。失敗のときはエラーの識別子を返す。
pub fn resolve_launch(
    profiles: &BTreeMap<String, Profile>,
    profile: Option<&str>,
    provider: Option<&str>,
    model: Option<&str>,
) -> Result<Launch, &'static str> {
    let defaults = match profile {
        Some(name) => profiles.get(name).ok_or("profile_not_found")?.clone(),
        None => Profile::default(),
    };
    let provider = provider
        .map(str::to_string)
        .or(defaults.provider)
        .ok_or("provider_required")?;
    if !PROVIDERS.contains(&provider.as_str()) {
        return Err("provider_unknown");
    }
    Ok(Launch {
        provider,
        model: model.map(str::to_string).or(defaults.model),
        effort: defaults.effort,
        profile: profile.map(str::to_string),
    })
}

fn default_local_port() -> u16 {
    DEFAULT_LOCAL_PORT
}

fn default_quota_poll_seconds() -> u64 {
    crate::quota::DEFAULT_QUOTA_POLL_SECONDS
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            local_port: DEFAULT_LOCAL_PORT,
            data_dir: None,
            web_dist: None,
            quota_poll_seconds: crate::quota::DEFAULT_QUOTA_POLL_SECONDS,
            providers: BTreeMap::new(),
            default_provider: None,
            profiles: BTreeMap::new(),
            profiles_file: None,
            approval_mode: acz_tool_rules::ApprovalMode::Default,
            browse_roots: None,
            remote: None,
        }
    }
}

/// Tailscale Serve から転送されてくる要求だけを受ける口の設定。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteConfig {
    /// 待ち受けるポート。ローカル口と同じく `127.0.0.1` だけで待ち受ける。
    pub port: u16,
    /// ブラウザから見た URL の起点。例: `https://<ホスト名>:8443`
    pub origin: String,
    /// 受け入れる Tailscale のログイン名。
    pub allowed_logins: Vec<String>,
}

impl RemoteConfig {
    /// `origin` のうち、`Host` ヘッダと比べる部分（ホスト名と、あればポート）。
    pub fn authority(&self) -> &str {
        self.origin.strip_prefix("https://").unwrap_or(&self.origin)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        let invalid = |message: &str| Err(ConfigError::Invalid(message.to_string()));
        let Some(authority) = self.origin.strip_prefix("https://") else {
            return invalid("remote.origin は https:// で始めてください");
        };
        if authority.is_empty() || authority.contains(['/', '?', '#', '@', ' ']) {
            return invalid("remote.origin はスキーム、ホスト名、ポートだけにしてください");
        }
        if self.origin != self.origin.to_ascii_lowercase() {
            return invalid("remote.origin は小文字で書いてください");
        }
        if self.allowed_logins.is_empty() {
            return invalid("remote.allowed_logins が空です");
        }
        for (index, login) in self.allowed_logins.iter().enumerate() {
            if login.trim().is_empty() || login.trim() != login {
                return invalid("remote.allowed_logins に空の値や前後の空白があります");
            }
            let duplicated = self.allowed_logins[..index]
                .iter()
                .any(|other| other.eq_ignore_ascii_case(login));
            if duplicated {
                return invalid("remote.allowed_logins に同じログイン名が 2 回あります");
            }
        }
        Ok(())
    }
}

impl ServerConfig {
    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        let config: ServerConfig = toml::from_str(text)?;
        config.validate()?;
        Ok(config)
    }

    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.display().to_string(),
            source,
        })?;
        Self::from_toml(&text)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if !(60..=3600).contains(&self.quota_poll_seconds) {
            return Err(ConfigError::Invalid(
                "quota_poll_seconds は 60 から 3600 の間にしてください".into(),
            ));
        }
        for name in self.providers.keys() {
            if !PROVIDERS.contains(&name.as_str()) {
                return Err(ConfigError::Invalid(format!(
                    "providers.{name} は使えません。使えるのは {} です",
                    PROVIDERS.join("、")
                )));
            }
        }
        if let Some(name) = &self.default_provider
            && !self.providers.contains_key(name)
        {
            return Err(ConfigError::Invalid(
                "default_provider は、providers に書いたプロバイダにしてください".into(),
            ));
        }
        for (name, profile) in &self.profiles {
            let known = profile
                .provider
                .as_deref()
                .is_none_or(|provider| PROVIDERS.contains(&provider));
            if name.is_empty() || !known {
                return Err(ConfigError::Invalid(format!(
                    "profiles.{name} の provider は {} のどれかにしてください",
                    PROVIDERS.join("、")
                )));
            }
        }
        if let Some(remote) = &self.remote {
            remote.validate()?;
            if remote.port == self.local_port && remote.port != 0 {
                return Err(ConfigError::Invalid(
                    "remote.port は local_port と別のポートにしてください".into(),
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_mode_defaults_only_when_omitted() {
        use acz_tool_rules::ApprovalMode;

        assert_eq!(
            ServerConfig::from_toml("").unwrap().approval_mode,
            ApprovalMode::Default
        );
        for mode in ApprovalMode::ALL {
            let text = format!(r#"approval_mode = "{}""#, mode.as_str());
            assert_eq!(ServerConfig::from_toml(&text).unwrap().approval_mode, mode);
        }
        assert!(ServerConfig::from_toml(r#"approval_mode = "unknown""#).is_err());
    }

    #[test]
    fn providers_are_enabled_only_when_listed() {
        let config = ServerConfig::from_toml(
            r#"
            default_provider = "claude"
            [providers.claude]
            model = "model-a"
            effort = "high"
            [providers.agy]
            program = "agy"
            args = ["acp", "--stdio"]
            "#,
        )
        .unwrap();
        assert_eq!(config.providers.len(), 2);
        assert_eq!(config.providers["claude"].effort.as_deref(), Some("high"));
        assert!(ServerConfig::from_toml("").unwrap().providers.is_empty());
        assert!(ServerConfig::from_toml("[providers.other]\n").is_err());
        assert!(
            ServerConfig::from_toml("default_provider = \"codex\"\n[providers.claude]\n").is_err()
        );
    }

    #[test]
    fn profiles_fill_in_what_was_not_given() {
        let config = ServerConfig::from_toml(
            r#"
            [profiles.implementer]
            provider = "codex"
            model = "model-a"
            effort = "high"
            [profiles.reviewer]
            model = "model-b"
            "#,
        )
        .unwrap();
        let resolve =
            |profile, provider, model| resolve_launch(&config.profiles, profile, provider, model);

        let launch = resolve(Some("implementer"), None, None).unwrap();
        assert_eq!(launch.provider, "codex");
        assert_eq!(launch.model.as_deref(), Some("model-a"));
        assert_eq!(launch.effort.as_deref(), Some("high"));

        // 明示した値が、役割の既定値より優先される。
        let launch = resolve(Some("implementer"), Some("claude"), Some("model-x")).unwrap();
        assert_eq!(
            (launch.provider.as_str(), launch.model.as_deref()),
            ("claude", Some("model-x"))
        );
        assert_eq!(launch.effort.as_deref(), Some("high"));

        assert_eq!(resolve(None, Some("agy"), None).unwrap().effort, None);
        assert_eq!(
            resolve(Some("missing"), Some("claude"), None),
            Err("profile_not_found")
        );
        assert_eq!(
            resolve(Some("reviewer"), None, None),
            Err("provider_required")
        );
        assert_eq!(resolve(None, None, None), Err("provider_required"));
        assert_eq!(resolve(None, Some("other"), None), Err("provider_unknown"));
        assert!(ServerConfig::from_toml("[profiles.x]\nprovider = \"other\"\n").is_err());
    }

    #[test]
    fn the_default_has_no_remote_port() {
        let config = ServerConfig::from_toml("").unwrap();
        assert_eq!(config.local_port, DEFAULT_LOCAL_PORT);
        assert!(config.remote.is_none());
    }

    #[test]
    fn a_remote_section_is_parsed_and_validated() {
        let config = ServerConfig::from_toml(
            r#"
            local_port = 5000
            [remote]
            port = 5001
            origin = "https://machine.example.test:8443"
            allowed_logins = ["someone@example.com"]
            "#,
        )
        .unwrap();
        let remote = config.remote.unwrap();
        assert_eq!(remote.authority(), "machine.example.test:8443");
    }

    #[test]
    fn bad_remote_settings_are_rejected() {
        let with = |origin: &str, logins: &str, port: u16| {
            ServerConfig::from_toml(&format!(
                "local_port = 5000\n[remote]\nport = {port}\norigin = \"{origin}\"\nallowed_logins = {logins}\n"
            ))
        };
        let ok = "https://machine.example.test";
        assert!(with(ok, r#"["a@example.com"]"#, 5001).is_ok());
        assert!(with("http://machine.example.test", r#"["a@example.com"]"#, 5001).is_err());
        assert!(
            with(
                "https://machine.example.test/",
                r#"["a@example.com"]"#,
                5001
            )
            .is_err()
        );
        assert!(with("https://Machine.example.test", r#"["a@example.com"]"#, 5001).is_err());
        assert!(with(ok, "[]", 5001).is_err());
        assert!(with(ok, r#"["a@example.com", "A@example.com"]"#, 5001).is_err());
        assert!(with(ok, r#"[" a@example.com"]"#, 5001).is_err());
        assert!(with(ok, r#"["a@example.com"]"#, 5000).is_err());
        assert!(ServerConfig::from_toml("unknown_key = 1").is_err());
    }
}
