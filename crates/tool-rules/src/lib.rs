//! Tool Rule Engine。
//!
//! Tool Rule Engine は、エージェントが出すファイル操作とシェル実行の要求を同期で評価する。
//! 危険な操作の一覧（ブラックリスト）に当たるものだけを止め、それ以外で対象 worktree の中に
//! 閉じた操作は自動で通す。評価できないもの、パスを解決できないもの、リンクで worktree の
//! 外へ出るものは、通さずに確認へ回す。

mod always;
mod cwd;
mod cwd_syntax;
mod file_rules;
mod guarded;
mod judge;
mod mode;
mod overrides;
mod paths;
mod plain;
mod products;
mod publish;
mod sed;
mod shell;
mod shell_rules;
mod wards;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use cwd::{Cwds, ShellTransition, shell_after};
pub use judge::{
    AskKind, Facts, Judged, McpClass, Origin, judge, judge_ask, mcp_key, start_of, touched,
};
pub use mode::{AUTO_RULES, ApprovalMode, verdict_under};
pub use overrides::{OverrideError, PathOverride, RuleOverrides, ShellOverride};
pub use paths::{FsPathResolver, PathResolver};
pub use products::Given;

/// 評価の結論。下へ行くほど厳しい。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Allow,
    RequireApproval,
    Deny,
}

/// 当たった規則 1 件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleHit {
    /// 規則の識別子（`rule` モジュールの定数）。
    pub rule: &'static str,
    pub verdict: Verdict,
    pub detail: String,
    /// `Turbo` でも省かない確認。
    pub hard: bool,
    /// どの承認モードでも確認する（10章）。[`judge`] が見る。
    pub always: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Decision {
    pub verdict: Verdict,
    pub hits: Vec<RuleHit>,
}

impl Decision {
    pub(crate) fn from_hits(hits: Vec<RuleHit>) -> Self {
        let verdict = hits
            .iter()
            .map(|hit| hit.verdict)
            .max()
            .unwrap_or(Verdict::Allow);
        Self { verdict, hits }
    }

    pub fn is_allowed(&self) -> bool {
        self.verdict == Verdict::Allow
    }

    pub fn has_rule(&self, rule: &str) -> bool {
        self.hits.iter().any(|hit| hit.rule == rule)
    }
}

/// 規則の識別子。
pub mod rule {
    pub const PATH_UNRESOLVABLE: &str = "path_unresolvable";
    pub const BROAD_SEARCH: &str = "broad_search";
    pub const NO_PUSH_SEARCH: &str = "no_push_search";
    pub const LINK_ESCAPE: &str = "link_escape";
    pub const WRITE_OUTSIDE_WORKTREE: &str = "write_outside_worktree";
    pub const PROTECTED_FILE: &str = "protected_file";
    pub const DATA_ACCESS: &str = "data_access";
    /// 守っている場所の中を読むか、文字では分からない。それだけでは確認しない。値を足すかだけに使う。
    pub const GUARDED_UNCLEAR: &str = "guarded_unclear";
    /// 3製品の設定ファイルへの書き込み。
    pub const SETTINGS_WRITE: &str = "settings_write";
    /// 凍結したリポジトリへの書き込み。
    pub const FROZEN_WRITE: &str = "frozen_write";
    pub const EXTERNAL_DB_ACCESS: &str = "external_db_access";
    pub const GIT_PUSH: &str = "git_push";
    /// 仲介役の検査を通らないpush。
    pub const GIT_PUSH_UNSCANNED: &str = "git_push_unscanned";
    /// 外へ出してはならないリポジトリからの push。プロジェクトの上書きでは緩められない。
    pub const GIT_PUSH_FORBIDDEN: &str = "git_push_forbidden";
    pub const GIT_HISTORY_REWRITE: &str = "git_history_rewrite";
    pub const GIT_DISCARD_CHANGES: &str = "git_discard_changes";
    pub const GIT_PROTECTED_BRANCH_DELETE: &str = "git_protected_branch_delete";
    pub const GIT_OUTSIDE_WORKTREE: &str = "git_outside_worktree";
    pub const GIT_GLOBAL_CONFIG: &str = "git_global_config";
    pub const DESTRUCTIVE_DELETE_OUTSIDE_WORKTREE: &str = "destructive_delete_outside_worktree";
    pub const DESTRUCTIVE_DELETE: &str = "destructive_delete";
    pub const RECURSIVE_PERMISSION_CHANGE: &str = "recursive_permission_change";
    pub const CD_OUTSIDE_WORKTREE: &str = "cd_outside_worktree";
    pub const NETWORK_SEND: &str = "network_send";
    /// 外から読む道具。URLに内容を載せて送れる。
    pub const WEB_READ: &str = "web_read";
    pub const REMOTE_ACCESS: &str = "remote_access";
    pub const CLOUD_CLI: &str = "cloud_cli";
    /// 鍵を画面に出す操作。
    pub const SECRET_READ: &str = "secret_read";
    pub const PACKAGE_PUBLISH: &str = "package_publish";
    /// ACZが渡した値を変えるか、外す。
    pub const GIVEN_VALUE: &str = "given_value";
    /// つないでいない製品の呼び出し。
    pub const NOT_CONNECTED: &str = "not_connected";
    /// 人だけの操作。
    pub const PERSON_ONLY: &str = "person_only";
    /// ACZのサーバーを直接呼ぶ。
    pub const SCREEN_ACCESS: &str = "screen_access";
    /// 代理の記録。発端のTurnを確かめるまでの、内側だけの印。
    pub(crate) const PROXY_ORIGIN: &str = "proxy_origin";
    /// 作業フォルダの外のファイルを、3製品に読ませる。それだけでは確認しない。
    pub const PRODUCT_FILE: &str = "product_file";
    /// Codexの囲いの外で動かす。
    pub const OUTSIDE_SANDBOX: &str = "outside_sandbox";
    pub const AUTH_CHANGE: &str = "auth_change";
    pub const OS_CHANGE: &str = "os_change";
    pub const UNEVALUABLE: &str = "unevaluable";
    pub const PROJECT_OVERRIDE: &str = "project_override";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileOp {
    Read,
    Search,
    Write,
    Delete,
}

/// エージェントが出す要求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolRequest {
    File {
        op: FileOp,
        path: String,
    },
    Shell {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<Cwds>,
    },
}

/// スレッドの一時ファイルの置き場所を、エージェントに伝える環境変数の名前。
/// コマンドの中にこの変数で書かれたパスは、置き場所に読み替えて判定する。
pub const SCRATCH_ENV: &str = "ACZ_SCRATCH_DIR";

/// コマンドを読む、シェルの決まり。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    Posix,
    PowerShell,
    Cmd,
    /// 分からない。どれで読んでもよいことを確かめる。
    Unstated,
    /// [`ToolRuleEngine::evaluate`] の読み方。POSIXを主とし、注記と本文を取り分けない。
    Mixed,
}

/// push を禁じるリポジトリの一覧。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum NoPushList {
    /// 一覧を読めない。どのリポジトリを禁じているか分からないので、push はすべて拒否する。
    #[default]
    Unreadable,
    /// 一覧を読めた。この場所の中のリポジトリからの push を、確認に回さず拒否する。
    Listed(Vec<PathBuf>),
}

/// 評価の前提。スレッドの `cwd`（対象 worktree）と、保護する対象。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalContext {
    pub worktree_root: PathBuf,
    pub home_root: Option<PathBuf>,
    /// 強制削除を確認に回すブランチ。
    pub protected_branches: Vec<String>,
    /// 守るデータ領域。この中を直接読むことも書くことも、拒否する。
    /// スレッド自身の一時ファイルの置き場所と、読むだけを許すファイルは、この中にあっても除く。
    /// 今のプロバイダに送れない場所（`path_rules`）も、ここに入れる。
    pub data_roots: Vec<PathBuf>,
    /// 外へ出してはならないリポジトリ。どの承認モードでも、プロジェクトの上書きでも緩められない。
    pub no_push: NoPushList,
    /// スレッドの一時ファイルの置き場所。この中は、worktree の中と同じに扱う。
    pub scratch_root: Option<PathBuf>,
    /// データ領域の中で、読むことだけを許すファイル（会話の添付）。フォルダではなく、一つずつ名指しする。
    /// 書く、消す、移す、別の名前を付けるのは、拒否する。
    pub read_only_files: Vec<PathBuf>,
    /// `git push` を、送る直前に仲介役が受けるか。受けるなら、普通のpushは実行の段階で尋ねない。
    pub push_broker: bool,
    /// ACZがエージェントのプロセスに渡したもの。`None` なら、3製品の規則を使わない。
    pub given: Option<Given>,
    /// 3製品の設定ファイル。書かせない。そこに書かれた実行ファイルを、3製品が囲いの外で動かすため。
    pub settings: Vec<PathBuf>,
    /// 凍結したリポジトリの本体と、すべての作業場所。書かせない。
    pub frozen: Vec<PathBuf>,
}

impl EvalContext {
    pub fn new(worktree_root: impl Into<PathBuf>) -> Self {
        Self {
            worktree_root: worktree_root.into(),
            home_root: None,
            protected_branches: vec!["main".into(), "master".into()],
            data_roots: Vec::new(),
            no_push: NoPushList::default(),
            scratch_root: None,
            read_only_files: Vec::new(),
            push_broker: false,
            given: None,
            settings: Vec::new(),
            frozen: Vec::new(),
        }
    }

    pub fn with_scratch_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.scratch_root = Some(root.into());
        self
    }

    /// 読めた一覧に、禁じるリポジトリの場所を足す。
    pub fn with_no_push_root(mut self, root: impl Into<PathBuf>) -> Self {
        let mut roots = match self.no_push {
            NoPushList::Unreadable => Vec::new(),
            NoPushList::Listed(roots) => roots,
        };
        roots.push(root.into());
        self.no_push = NoPushList::Listed(roots);
        self
    }

    /// 凍結したリポジトリの場所を足す。そこからのpushも禁じる。
    pub fn with_frozen(mut self, places: impl IntoIterator<Item = PathBuf>) -> Self {
        for place in places {
            self.frozen.push(place.clone());
            if matches!(self.no_push, NoPushList::Listed(_)) {
                self = self.with_no_push_root(place);
            }
        }
        self
    }

    pub fn with_data_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.data_roots.push(root.into());
        self
    }
}

/// 既定の安全境界と、プロジェクトごとの上書きを持つ評価器。
pub struct ToolRuleEngine<R: PathResolver = FsPathResolver> {
    resolver: R,
    overrides: RuleOverrides,
}

impl Default for ToolRuleEngine<FsPathResolver> {
    fn default() -> Self {
        Self::new(FsPathResolver)
    }
}

impl<R: PathResolver> ToolRuleEngine<R> {
    pub fn new(resolver: R) -> Self {
        Self {
            resolver,
            overrides: RuleOverrides::default(),
        }
    }

    /// プロジェクトの上書き（`.acz/rules.toml`）を適用する。
    pub fn with_overrides(mut self, overrides: RuleOverrides) -> Self {
        self.overrides = overrides;
        self
    }

    pub fn evaluate(&self, ctx: &EvalContext, request: &ToolRequest) -> Decision {
        let ctx = self.overrides.apply_to_context(ctx);
        let locator = paths::Locator::new(&ctx, &self.resolver);
        match request {
            ToolRequest::File { op, path } => {
                file_rules::evaluate(&locator, &self.overrides, *op, path)
            }
            ToolRequest::Shell { command, cwd } => {
                self.shell(&ctx, command, cwd.as_ref(), Dialect::Mixed)
            }
        }
    }

    /// 3製品だけのコマンドが読ませるファイルを確かめる。`ctx` には、上書きを当てたものを渡す。
    fn product_files(
        &self,
        ctx: &EvalContext,
        cwd: &Cwds,
        calls: &products::Calls,
    ) -> Vec<RuleHit> {
        let Some(given) = &ctx.given else {
            return Vec::new();
        };
        let locator = paths::Locator::new(ctx, &self.resolver);
        let args = calls
            .args
            .iter()
            .map(|args| args.iter().map(String::as_str).collect());
        args.flat_map(|args: Vec<&str>| products::files(given, &locator, cwd, &args))
            .collect()
    }

    /// `ctx` には、上書きを当てたものを渡す。
    fn shell(
        &self,
        ctx: &EvalContext,
        command: &str,
        cwd: Option<&Cwds>,
        dialect: Dialect,
    ) -> Decision {
        let locator = paths::Locator::new(ctx, &self.resolver);
        shell_rules::evaluate(ctx, &locator, &self.overrides, command, cwd, dialect)
    }

    /// 形の分からない要求の文字列に、守るデータ領域の場所が現れれば、拒否の結論を返す。
    pub fn evaluate_text(&self, ctx: &EvalContext, text: &str) -> Option<Decision> {
        let ctx = self.overrides.apply_to_context(ctx);
        paths::Locator::new(&ctx, &self.resolver)
            .data_in_text(text)
            .map(|found| Decision::from_hits(vec![data_denied(&found)]))
    }
}

pub(crate) fn hit(rule: &'static str, verdict: Verdict, detail: impl Into<String>) -> RuleHit {
    RuleHit {
        rule,
        verdict,
        detail: detail.into(),
        hard: false,
        always: false,
    }
}

/// どの承認モードでも、プロジェクトの上書きでも緩められない、データ領域への直接の操作の拒否。
pub(crate) fn data_denied(what: &str) -> RuleHit {
    RuleHit {
        hard: true,
        ..hit(
            rule::DATA_ACCESS,
            Verdict::Deny,
            format!(
                "守っている場所には直接触れられない: {what}。3製品の中身は `wmh show`、`kbp open`、\
                 `acz thread read` で読む。一時ファイルは、自分の一時フォルダに置く"
            ),
        )
    }
}

pub(crate) fn ask(rule: &'static str, detail: impl Into<String>) -> RuleHit {
    hit(rule, Verdict::RequireApproval, detail)
}
