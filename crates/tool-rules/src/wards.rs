//! 書かせない場所。3製品の設定ファイルと、凍結したリポジトリ（10章、ACZ-35、ACZ-39）。
//!
//! 読むことは止めない。中への書き込みと削除、上のフォルダごとの移動と削除、書き込みの拒否を外す操作を
//! 拒否する。

use std::path::{Path, PathBuf};

use crate::always::surely;
use crate::paths::{Located, Locator, PathResolver, is_within, normalize};
use crate::publish::{self, tokens};
use crate::{EvalContext, FileOp, RuleHit, Verdict, hit, rule};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ward {
    Settings,
    Frozen,
}

impl Ward {
    pub fn denied(self) -> RuleHit {
        let (rule, detail) = match self {
            Ward::Settings => (
                rule::SETTINGS_WRITE,
                "3製品の設定ファイルには書けない。変えたい所を、利用者に伝える",
            ),
            Ward::Frozen => (
                rule::FROZEN_WRITE,
                "凍結したリポジトリには書けない。読むことはできる。直して試すなら、別の場所に複製する\
                 （複製からもpushはできない）。解除は、利用者が画面で行う",
            ),
        };
        RuleHit {
            hard: true,
            ..hit(rule, Verdict::Deny, detail)
        }
    }
}

/// 字面の上の場所と、リンクをたどった実体の両方を持つ。
pub(crate) struct Wards(Vec<(Ward, PathBuf)>);

impl Wards {
    pub fn new<R: PathResolver>(ctx: &EvalContext, resolver: &R) -> Self {
        let mut all = Vec::new();
        let settings = ctx.settings.iter().map(|p| (Ward::Settings, p));
        for (ward, path) in settings.chain(ctx.frozen.iter().map(|p| (Ward::Frozen, p))) {
            let lexical = normalize(path);
            all.extend(
                resolver
                    .canonicalize(&lexical)
                    .ok()
                    .map(|real| (ward, real)),
            );
            all.push((ward, lexical));
        }
        Self(all)
    }

    fn find(&self, located: &Located, hit: impl Fn(&Path, &Path) -> bool) -> Option<Ward> {
        let paths = || located.lexical.iter().chain(&located.real);
        let found = self
            .0
            .iter()
            .find(|(_, root)| paths().any(|p| hit(root, p)));
        found.map(|(ward, _)| *ward)
    }

    fn frozen(&self) -> Vec<PathBuf> {
        let frozen = self.0.iter().filter(|(ward, _)| *ward == Ward::Frozen);
        frozen.map(|(_, path)| path.clone()).collect()
    }
}

/// OSの権限を変える道具。
const PERMISSIONS: &str =
    "icacls cacls takeown attrib chmod chown chgrp setfacl chflags chattr set-acl";

/// 元を動かすか、消す道具。上のフォルダごと動かすこともある。
const MOVES: &str =
    "rm rmdir rd del erase remove-item ri mv move move-item mi rename ren rename-item rni";

impl<R: PathResolver> Locator<'_, R> {
    /// 守っている場所の中か。
    pub fn ward_of(&self, located: &Located) -> Option<Ward> {
        self.wards.find(located, is_within)
    }

    /// 守っている場所を、中に含むか。
    pub fn ward_under(&self, located: &Located) -> Option<Ward> {
        self.wards.find(located, |root, path| is_within(path, root))
    }

    /// ファイル操作の道具の判定。
    pub fn ward_hits(&self, located: &Located, op: FileOp) -> Option<RuleHit> {
        let ward = match op {
            FileOp::Read | FileOp::Search => None,
            FileOp::Write => self.ward_of(located),
            FileOp::Delete => self.ward_of(located).or_else(|| self.ward_under(located)),
        };
        ward.map(Ward::denied)
    }

    /// 動かす、消す、権限を変える道具の判定。`args` は、引数と、その場所。
    pub fn ward_program(&self, program: &str, args: &[(&str, Vec<Located>)]) -> Option<RuleHit> {
        let moves = publish::listed(MOVES, program);
        // `icacls <場所>` だけなら、権限を見る。
        let views = matches!(program, "icacls" | "cacls" | "attrib") && args.len() <= 1;
        let permits = publish::listed(PERMISSIONS, program) && !views;
        if !(moves || permits) {
            return None;
        }
        let mut places = args.iter().flat_map(|(_, places)| places);
        let ward = places.find_map(|l| self.ward_of(l).or_else(|| self.ward_under(l)));
        if let Some(ward) = ward {
            return Some(ward.denied());
        }
        let hidden = args.iter().any(|(text, places)| {
            text.contains(['$', '`', '%']) && places.iter().any(|l| l.lexical.is_none())
        });
        (permits && hidden && !self.wards.frozen().is_empty()).then(|| {
            surely(
                rule::FROZEN_WRITE,
                "権限を変える場所が分からない（凍結したリポジトリかもしれない）",
            )
        })
    }

    /// 台本の中に見える、守っている場所。
    pub fn wards_in_text(&self, text: &str) -> Vec<RuleHit> {
        let mut hits = Vec::new();
        let settings = self.wards.0.iter().filter(|(w, _)| *w == Ward::Settings);
        let settings: Vec<PathBuf> = settings.map(|(_, path)| path.clone()).collect();
        if self.place_in_text(&settings, text, &|_| true).is_some() {
            hits.push(surely(
                rule::SETTINGS_WRITE,
                "台本の中で、3製品の設定ファイルに触れる（書くかは分からない）",
            ));
        }
        let lower = text.to_ascii_lowercase();
        let permits = tokens(text)
            .iter()
            .any(|word| publish::listed(PERMISSIONS, &publish::name(word)))
            || ["setaccesscontrol", "setnamedsecurityinfo", "os.chmod"]
                .iter()
                .any(|call| lower.contains(call));
        if permits
            && self
                .place_in_text(&self.wards.frozen(), text, &|_| true)
                .is_some()
        {
            hits.push(Ward::Frozen.denied());
        }
        hits
    }
}

/// 凍結したリポジトリでも行える、読むだけのGitの操作か。
pub(crate) fn git_reads(sub: &str, rest: &[&str]) -> bool {
    const READS: &str = "status log show diff blame annotate grep ls-files ls-tree ls-remote cat-file rev-parse \
        rev-list describe shortlog name-rev merge-base for-each-ref show-ref archive var help version \
        diff-tree diff-index diff-files whatchanged cherry range-diff count-objects check-ignore \
        verify-commit verify-tag clone";
    let words: Vec<&str> = rest
        .iter()
        .copied()
        .filter(|a| !a.starts_with('-'))
        .collect();
    let first = words.first().copied();
    let flag = |names: &[&str]| rest.iter().any(|a| names.contains(a));
    // 結果をファイルに書く指定は、書き込みの規則で見る。
    match sub {
        "branch" => words.is_empty() || flag(&["--list", "-l", "--contains", "--merged"]),
        "tag" => words.is_empty() || flag(&["-l", "--list", "--contains"]),
        "remote" => first.is_none_or(|op| matches!(op, "show" | "get-url")),
        "worktree" | "stash" | "notes" | "submodule" | "bundle" => {
            first.is_some_and(|op| matches!(op, "list" | "show" | "status" | "verify"))
        }
        "reflog" => first.is_none_or(|op| op == "show"),
        "config" => {
            first.is_some_and(|op| matches!(op, "get" | "list"))
                || rest
                    .iter()
                    .any(|a| a.starts_with("--get") || matches!(*a, "-l" | "--list"))
        }
        _ => publish::listed(READS, sub),
    }
}
