use std::path::PathBuf;

use serde::Deserialize;

use crate::paths::Located;
use crate::{EvalContext, RuleHit, Verdict, hit, rule};

#[derive(Debug, thiserror::Error)]
pub enum OverrideError {
    #[error("rules.toml を読めません: {0}")]
    Parse(#[from] toml::de::Error),
}

/// プロジェクトごとの規則の追加と上書き（`.acz/rules.toml`）。
///
/// ```toml
/// protected_branches = ["main", "release"]
/// data_roots = ["<守るデータ領域>"]
///
/// [[shell]]
/// command = "cargo publish"
/// decision = "deny"
///
/// [[path]]
/// glob = "migrations/**"
/// decision = "require_approval"
/// ```
///
/// 作業フォルダの中のファイルなので、エージェントも書き換えられる。厳しくする方向だけに効き、
/// `allow` は何も変えない（7章）。同じものに複数の行が当たれば、最も厳しいものを使う。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleOverrides {
    #[serde(default)]
    pub protected_branches: Option<Vec<String>>,
    #[serde(default)]
    pub data_roots: Vec<PathBuf>,
    #[serde(default)]
    pub shell: Vec<ShellOverride>,
    #[serde(default)]
    pub path: Vec<PathOverride>,
}

/// コマンドの先頭の語が `command` と一致する区切りに適用する。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellOverride {
    pub command: String,
    pub decision: Verdict,
}

/// worktree の根からの相対パスが `glob` に合うファイルに適用する。
/// `*` は 1 階層の中、`**` は階層をまたいで合う。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathOverride {
    pub glob: String,
    pub decision: Verdict,
}

impl RuleOverrides {
    pub fn from_toml(text: &str) -> Result<Self, OverrideError> {
        Ok(toml::from_str(text)?)
    }

    pub(crate) fn apply_to_context(&self, ctx: &EvalContext) -> EvalContext {
        let mut ctx = ctx.clone();
        ctx.protected_branches
            .extend(self.protected_branches.iter().flatten().cloned());
        ctx.data_roots.extend(self.data_roots.iter().cloned());
        ctx
    }

    pub(crate) fn adjust_path_hits(
        &self,
        located: &Located,
        mut hits: Vec<RuleHit>,
    ) -> Vec<RuleHit> {
        if let Some(relative) = &located.relative {
            let matched = self
                .path
                .iter()
                .filter(|rule| glob_match(&rule.glob, relative));
            hits.extend(strictest(matched.map(|r| (r.decision, r.glob.as_str()))));
        }
        hits
    }

    pub(crate) fn adjust_shell_hits(
        &self,
        words: &[String],
        mut hits: Vec<RuleHit>,
    ) -> Vec<RuleHit> {
        let matched = self.shell.iter().filter(|rule| {
            let prefix: Vec<&str> = rule.command.split_whitespace().collect();
            !prefix.is_empty()
                && words.len() >= prefix.len()
                && prefix.iter().zip(words).all(|(a, b)| a == b)
        });
        hits.extend(strictest(matched.map(|r| (r.decision, r.command.as_str()))));
        hits
    }
}

fn strictest<'a>(matched: impl Iterator<Item = (Verdict, &'a str)>) -> Option<RuleHit> {
    let (decision, source) = matched.max_by_key(|(decision, _)| *decision)?;
    (decision != Verdict::Allow).then(|| {
        hit(
            rule::PROJECT_OVERRIDE,
            decision,
            format!("プロジェクトの規則: {source}"),
        )
    })
}

/// `/` 区切りのパスを glob と照合する。
pub(crate) fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let path: Vec<char> = path.chars().collect();
    glob_inner(&pattern, &path)
}

fn glob_inner(pattern: &[char], path: &[char]) -> bool {
    match pattern {
        [] => path.is_empty(),
        ['*', '*', rest @ ..] => {
            let rest = rest.strip_prefix(&['/']).unwrap_or(rest);
            (0..=path.len()).any(|skip| glob_inner(rest, &path[skip..]))
        }
        ['*', rest @ ..] => (0..=path.len())
            .take_while(|&skip| skip == 0 || path[skip - 1] != '/')
            .any(|skip| glob_inner(rest, &path[skip..])),
        ['?', rest @ ..] => {
            matches!(path.first(), Some(c) if *c != '/') && glob_inner(rest, &path[1..])
        }
        [c, rest @ ..] => path.first() == Some(c) && glob_inner(rest, &path[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob_match("migrations/**", "migrations/0001/up.sql"));
        assert!(glob_match("**/*.snap", "tests/ui/a.snap"));
        assert!(glob_match("*.md", "README.md"));
        assert!(!glob_match("*.md", "docs/README.md"));
        assert!(glob_match("src/?.rs", "src/a.rs"));
        assert!(!glob_match("src/*.rs", "src/a/b.rs"));
    }

    #[test]
    fn parses_toml() {
        let parsed = RuleOverrides::from_toml(
            r#"
            protected_branches = ["main", "release"]
            [[shell]]
            command = "rm -rf target"
            decision = "allow"
            [[path]]
            glob = "migrations/**"
            decision = "require_approval"
            "#,
        )
        .unwrap();
        assert_eq!(parsed.shell[0].decision, Verdict::Allow);
        assert_eq!(parsed.path[0].decision, Verdict::RequireApproval);
        assert!(RuleOverrides::from_toml("unknown = 1").is_err());
    }
}
