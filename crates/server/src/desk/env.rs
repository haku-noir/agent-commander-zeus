//! エージェントのプロセスに渡す環境変数（11章）。
//!
//! サーバーの環境は引き継がず、ここに挙げた名前だけを渡す。挙げた名前でも、鍵らしい名前と、鍵の入った値は渡さ
//! ない。渡さなかったものは、名前とわけだけを覚え、道具が動かないときに見られるようにする。

use acz_guard::Finder;
use serde::Serialize;

/// 渡してよい名前。大文字と小文字は区別しない。`*` で終わるものは、その前までが同じもの。
///
/// 一覧はここだけに置く。足すときは、値に鍵や、送れない内容が入り得ないかを確かめる。
const NAMES: &str = "
    SystemRoot windir SystemDrive ComSpec OS PATH PATHEXT PSModulePath TEMP TMP TMPDIR
    ProgramData ALLUSERSPROFILE PUBLIC ProgramFiles ProgramFiles(x86) ProgramW6432
    CommonProgramFiles CommonProgramFiles(x86) CommonProgramW6432 DriverData
    USERPROFILE HOMEDRIVE HOMEPATH HOME APPDATA LOCALAPPDATA USERNAME USERDOMAIN USER LOGNAME COMPUTERNAME
    NUMBER_OF_PROCESSORS PROCESSOR_* MSYSTEM SHELL XDG_*
    LANG LANGUAGE LC_* TZ TERM COLORTERM NO_COLOR FORCE_COLOR

    HTTP_PROXY HTTPS_PROXY ALL_PROXY NO_PROXY
    SSL_CERT_FILE SSL_CERT_DIR CURL_CA_BUNDLE REQUESTS_CA_BUNDLE NODE_EXTRA_CA_CERTS

    CLAUDE_CONFIG_DIR CLAUDE_CODE_GIT_BASH_PATH CODEX_HOME

    CARGO_* RUST*
    NODE_* NPM_CONFIG_* NVM_* FNM_* VOLTA_* PNPM_* COREPACK_* YARN_* BUN_*
    PYTHON* VIRTUAL_ENV CONDA_* UV_* PIP_* PIPX_* POETRY_* PYENV*
    JAVA_* JDK_* MAVEN_* M2_HOME GRADLE_* KOTLIN_* ANDROID_*
    GOPATH GOROOT GOBIN GOCACHE GOMODCACHE GOPROXY GONOPROXY GONOSUMDB GOPRIVATE GOSUMDB GOFLAGS GOOS
    GOARCH GOTOOLCHAIN GOEXPERIMENT GO111MODULE CGO_*
    DOTNET_* NUGET_* MSBUILD*
    CC CXX CPP AR LD CFLAGS CXXFLAGS CPPFLAGS LDFLAGS LIB LIBPATH INCLUDE LIBRARY_PATH CPATH
    C_INCLUDE_PATH CPLUS_INCLUDE_PATH PKG_CONFIG_* CMAKE_* MAKEFLAGS VCPKG_* VSINSTALLDIR VCINSTALLDIR
    VCToolsInstallDir WindowsSdk* UniversalCRTSdkDir UCRTVersion LLVM_* LIBCLANG_PATH CCACHE_DIR SCCACHE_DIR
    HOMEBREW_PREFIX HOMEBREW_CELLAR HOMEBREW_REPOSITORY

    GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_AUTHOR_DATE GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL
    GIT_COMMITTER_DATE GIT_EDITOR GIT_PAGER GIT_TERMINAL_PROMPT GIT_LFS_SKIP_SMUDGE GIT_SSL_CAINFO
";

/// 名前から鍵と分かるもの。
const SECRET: &[&str] = &[
    "TOKEN",
    "KEY",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "PASSPHRASE",
    "CREDENTIAL",
    "AUTH",
];

/// ACZが決めて渡すもの。サーバーの環境からも、利用者の足した名前からも渡さない。
const OURS: &[&str] = &[
    "ACZ_*",
    "WMH_*",
    "KBP_*",
    "GIT_CONFIG*",
    "GIT_LFS_SKIP_PUSH",
];

/// 渡さなかったわけ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Withheld {
    /// 一覧にない。利用者が名前を足せば渡す。
    NotListed,
    /// 名前から鍵と分かる。利用者が名前を足せば渡す。
    SecretName,
    /// 値に、鍵か合言葉の形がある。利用者が名前を足せば渡す。
    SecretValue,
    /// ACZが自分で決めるもの。名前を足しても渡さない。
    Ours,
    /// 文字として読めない。
    Unreadable,
}

/// 渡すものと、渡さなかったもの。どちらも名前の順。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Picked {
    pub vars: Vec<(String, String)>,
    pub withheld: Vec<(String, Withheld)>,
}

// 値は、どこにも出さない
impl std::fmt::Debug for Picked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<_> = self.vars.iter().map(|(name, _)| name).collect();
        f.debug_struct("Picked")
            .field("vars", &names)
            .field("withheld", &self.withheld)
            .finish()
    }
}

fn is_secret(upper: &str) -> bool {
    // 作者（`GIT_AUTHOR_NAME`）は、認証ではない
    let upper = upper.replace("AUTHOR_", "");
    SECRET.iter().any(|part| upper.contains(part))
}

fn listed<'a>(mut list: impl Iterator<Item = &'a str>, upper: &str) -> bool {
    list.any(|one| match one.strip_suffix('*') {
        Some(start) => upper.starts_with(&start.to_ascii_uppercase()),
        None => one.eq_ignore_ascii_case(upper),
    })
}

/// `https://<名前>:<合言葉>@…` のように、URLに名乗りが入っているか。
fn names_someone(value: &str) -> bool {
    value.split("://").skip(1).any(|rest| {
        let end = rest.find(['/', '?', '#', ' ', ',', ';']);
        rest[..end.unwrap_or(rest.len())].contains('@')
    })
}

/// ACZが決めて渡すもの。名前を足しても渡さない。
pub fn is_ours(name: &str) -> bool {
    listed(OURS.iter().copied(), &name.to_ascii_uppercase())
}

/// サーバーの環境（`all`）から選ぶ。`added` は、利用者が足した名前。鍵が入っていても、利用者が名指ししたものは
/// 渡す（10章）。
pub fn pick<N, V>(all: impl IntoIterator<Item = (N, V)>, added: &[String]) -> Picked
where
    N: Into<std::ffi::OsString>,
    V: Into<std::ffi::OsString>,
{
    let finder = Finder::new([], []);
    let holds_key = |value: &str| {
        // 検査を作れなければ、渡さない側に倒す
        names_someone(value)
            || finder
                .as_ref()
                .map_or(true, |finder| finder.finds_key(value))
    };
    let mut picked = Picked::default();
    for (name, value) in all {
        let (name, value) = (name.into(), value.into());
        let shown = name.to_string_lossy().into_owned();
        // Windowsの、ドライブごとの今の場所（`=C:`）
        if shown.is_empty() || shown.starts_with('=') {
            continue;
        }
        let (Ok(name), Ok(value)) = (name.into_string(), value.into_string()) else {
            picked.withheld.push((shown, Withheld::Unreadable));
            continue;
        };
        let upper = name.to_ascii_uppercase();
        let named = added.iter().any(|one| one.eq_ignore_ascii_case(&name));
        let why = if listed(OURS.iter().copied(), &upper) {
            Some(Withheld::Ours)
        } else if !named && is_secret(&upper) {
            Some(Withheld::SecretName)
        } else if !named && !listed(NAMES.split_whitespace(), &upper) {
            Some(Withheld::NotListed)
        } else if !named && holds_key(&value) {
            Some(Withheld::SecretValue)
        } else {
            None
        };
        match why {
            Some(why) => picked.withheld.push((name, why)),
            None => picked.vars.push((name, value)),
        }
    }
    picked.vars.sort();
    picked.withheld.sort_by(|a, b| a.0.cmp(&b.0));
    picked
}
