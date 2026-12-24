//! コマンド実行の承認モード。
//!
//! Tool Rule Engine の結論（通す・確認する・拒否する）を、利用者が選んだモードで読み替える。
//! 規則そのものは変えない。どのモードでも拒否は拒否のまま。`RuleHit::hard` の確認を
//! 省くのは Full Access だけ。

use serde::{Deserialize, Serialize};

use crate::{Decision, Verdict, rule};

/// 承認モード。下へ行くほど、確認が減る。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    /// 規則が通すものも含めて、すべて確認する。
    RequestReview,
    /// 規則のとおり。危険な操作の一覧に当たるものだけを確認する。
    #[default]
    Default,
    /// この PC の中で完結する操作（`AUTO_RULES`）は、確認せずに通す。
    Auto,
    /// 緩められない規則と、プロジェクトが確認を求めた操作のほかは、確認せずに通す。
    Turbo,
    /// 拒否がない限り、すべて確認せずに通す。
    FullAccess,
}

impl ApprovalMode {
    pub const ALL: [ApprovalMode; 5] = [
        ApprovalMode::RequestReview,
        ApprovalMode::Default,
        ApprovalMode::Auto,
        ApprovalMode::Turbo,
        ApprovalMode::FullAccess,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ApprovalMode::RequestReview => "request_review",
            ApprovalMode::Default => "default",
            ApprovalMode::Auto => "auto",
            ApprovalMode::Turbo => "turbo",
            ApprovalMode::FullAccess => "full_access",
        }
    }

    /// DBの設定（`None` なら、決めていない）で働くモード。読めない名前なら、最も多く尋ねるものにする。
    pub fn in_use(setting: Option<&str>) -> Self {
        setting.map_or(Self::default(), |name| {
            Self::parse(name).unwrap_or(Self::RequestReview)
        })
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
    }
}

/// `Auto` で、確認せずに通す規則。どれも、この PC の中で完結する操作への確認。
///
/// 外へ出る操作（push、通信、遠隔、クラウド、公開）、秘密を含みうるファイル、Git の履歴や
/// 変更を捨てる操作、広い範囲の削除、認証と OS の変更は、ここに入れない。評価できないコマンドも、
/// 中に何が入っているか分からないので入れない。一時ファイルの掃除は、
/// スレッドの置き場所の中なら、規則がそのまま通す。
pub const AUTO_RULES: &[&str] = &[
    rule::WRITE_OUTSIDE_WORKTREE,
    rule::CD_OUTSIDE_WORKTREE,
    rule::GIT_OUTSIDE_WORKTREE,
    rule::PATH_UNRESOLVABLE,
    rule::EXTERNAL_DB_ACCESS,
];

/// 規則の結論を、モードで読み替える。
///
/// 結論が 1 件も無い（評価できなかった）ときは、Full Access 以外では確認に回す。
pub fn verdict_under(mode: ApprovalMode, decisions: &[Decision]) -> Verdict {
    let strictest = decisions
        .iter()
        .map(|decision| decision.verdict)
        .max()
        .unwrap_or(Verdict::RequireApproval);
    if strictest == Verdict::Deny {
        return Verdict::Deny;
    }
    // 確認を求めている規則。
    let asking = || {
        decisions
            .iter()
            .flat_map(|decision| &decision.hits)
            .filter(|hit| hit.verdict == Verdict::RequireApproval)
    };
    let passes = |allowed: &dyn Fn(&str) -> bool| {
        if !decisions.is_empty() && asking().all(|hit| !hit.hard && allowed(hit.rule)) {
            Verdict::Allow
        } else {
            Verdict::RequireApproval
        }
    };
    match mode {
        ApprovalMode::RequestReview => Verdict::RequireApproval,
        ApprovalMode::Default => strictest,
        ApprovalMode::Auto => passes(&|rule| AUTO_RULES.contains(&rule)),
        // プロジェクトが確認を求めた操作は、利用者がそのプロジェクトのために決めたことなので残す。
        ApprovalMode::Turbo => passes(&|rule| rule != rule::PROJECT_OVERRIDE),
        ApprovalMode::FullAccess => Verdict::Allow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_git_approval_depends_on_mode_and_other_hits() {
        let git = crate::ask(rule::GIT_OUTSIDE_WORKTREE, "");
        let outside = [Decision::from_hits(vec![git.clone()])];
        for mode in [ApprovalMode::Default, ApprovalMode::RequestReview] {
            assert_eq!(verdict_under(mode, &outside), Verdict::RequireApproval);
        }
        for mode in [ApprovalMode::Auto, ApprovalMode::Turbo] {
            assert_eq!(verdict_under(mode, &outside), Verdict::Allow);
        }
        let push = Decision::from_hits(vec![git, crate::ask(rule::GIT_PUSH, "")]);
        assert_eq!(
            verdict_under(ApprovalMode::Auto, &[push]),
            Verdict::RequireApproval
        );
    }

    #[test]
    fn names_round_trip() {
        for mode in ApprovalMode::ALL {
            assert_eq!(ApprovalMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(ApprovalMode::parse("yolo"), None);
        assert_eq!(ApprovalMode::default(), ApprovalMode::Default);
    }
}
