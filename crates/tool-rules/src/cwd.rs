//! コマンド列の中で到達し得る現在地。移動の失敗だけで残る候補を区別する。
use crate::paths::{Located, Location, Locator, PathResolver};
use crate::shell::Separator;
use std::path::PathBuf;

const LIMIT: usize = 16;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Candidate {
    path: Option<PathBuf>,
    // pushd の対応は分岐ごとに異なる。移動先が不明でも戻り先は保持する。
    stack: Vec<Option<PathBuf>>,
    inherited: usize,
    failed_cd_only: bool,
    // 不明な起点から、明示された相対ディレクトリに移動した経路。
    relative_base: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Cwds {
    paths: Vec<Candidate>,
    // OLDPWD は移動先の同一性に含めない。参照されたときだけ候補に戻す。
    #[serde(default)]
    previous: Vec<PathBuf>,
    // 前の呼び出しで移動の意味が変わった可能性。
    pub(crate) cdpath: bool,
    pub(crate) replaced_cd: bool,
}

impl Cwds {
    pub fn start(path: PathBuf) -> Self {
        Self {
            paths: vec![Candidate {
                path: Some(path),
                ..Candidate::default()
            }],
            ..Self::default()
        }
    }

    pub fn from_directory(ctx: &crate::EvalContext, raw: &str) -> Self {
        let root = Self::start(ctx.worktree_root.clone());
        let locator = Locator::new(ctx, &Lexical);
        root.resolve_move(&locator, raw, false, true).1
    }

    // 起点ごとに独立して判定する。候補が上限に達した場合も、従来の
    // 根からの判定を候補数の制限で落とさない。
    pub(crate) fn origins<R: PathResolver>(
        &self,
        root: &std::path::Path,
        locator: &Locator<R>,
    ) -> Vec<Self> {
        let mut bounded = Self::default();
        bounded.merge(self.clone());
        if self.replaced_cd || bounded.paths.is_empty() {
            bounded.mark_unknown();
        }
        let mut origins = Vec::new();
        let first = bounded.paths[0].path.as_deref();
        let include_root = bounded.paths.iter().any(|p| p.path.as_deref() != first)
            || locator
                .locate_from(first, ".")
                .iter()
                .any(|p| p.location != Location::Inside);
        for candidate in bounded.paths {
            origins.push(Self {
                paths: vec![candidate],
                previous: bounded.previous.clone(),
                cdpath: self.cdpath,
                replaced_cd: self.replaced_cd,
            });
        }
        let baseline = Self::start(root.to_owned());
        if include_root && !origins.contains(&baseline) {
            origins.push(baseline);
        }
        origins
    }

    pub(crate) fn history(&self) -> Self {
        let mut result = self.clone();
        result.mark_unknown();
        for previous in &self.previous {
            result.merge(Self::start(previous.clone()));
        }
        result
    }

    pub(crate) fn branches_from(&self, start: &Self) -> bool {
        self.paths
            .windows(2)
            .any(|pair| pair[0].path != pair[1].path)
            && self
                .paths
                .iter()
                .any(|p| !start.paths.iter().any(|s| s.path == p.path))
    }

    fn remember(&mut self, path: &PathBuf) {
        if self.previous.len() < LIMIT && !self.previous.contains(path) {
            self.previous.push(path.clone());
        }
    }

    /// 人に示す形。分かっている現在地と、ほかの場所もあり得るか。
    pub fn shown(&self) -> (Vec<&std::path::Path>, bool) {
        let unknown = self.replaced_cd || self.paths.is_empty() || self.unknown();
        let mut places: Vec<_> = self.known().collect();
        places.dedup();
        (places, unknown)
    }

    /// 不明な経路も含めて保持している候補数。
    pub fn candidate_count(&self) -> usize {
        self.paths.len()
    }

    pub fn unknown(&self) -> bool {
        self.paths.iter().any(|p| p.path.is_none())
    }

    pub fn mark_unknown(&mut self) {
        self.add(Candidate::default());
    }

    fn add(&mut self, candidate: Candidate) {
        if let Some(existing) = self.paths.iter_mut().find(|p| {
            p.path == candidate.path
                && p.stack == candidate.stack
                && p.inherited == candidate.inherited
                && p.relative_base == candidate.relative_base
        }) {
            existing.failed_cd_only &= candidate.failed_cd_only;
        } else if self.paths.len() < LIMIT {
            self.paths.push(candidate);
        } else if self.paths.len() == LIMIT {
            // 上限を超えた経路の移動履歴も不明とする。
            self.paths.push(Candidate::default());
        }
    }

    pub(crate) fn failed_move<R: PathResolver>(
        &self,
        locator: &Locator<R>,
        raw: &str,
        stable: bool,
    ) -> Self {
        let mut remaining = self.clone();
        if stable {
            // 絶対指定なら全候補で同じ経路。祖先までの確認は一度だけ行う。
            if locator.shell_path(None, raw).is_some() {
                if locator.confirmed_directory(None, raw) {
                    return Self::default();
                }
            } else {
                remaining
                    .paths
                    .retain(|p| !locator.confirmed_directory(p.path.as_deref(), raw));
            }
        }
        for p in &mut remaining.paths {
            p.failed_cd_only = true;
        }
        remaining
    }

    pub fn merge(&mut self, other: Self) {
        self.cdpath |= other.cdpath;
        self.replaced_cd |= other.replaced_cd;
        if !other.paths.is_empty() {
            for path in &other.previous {
                self.remember(path);
            }
        }
        for path in other.paths {
            self.add(path);
        }
    }

    /// 到達し得る現在地。分からない経路は含めない。
    pub(crate) fn known(&self) -> impl Iterator<Item = &std::path::Path> {
        self.paths.iter().filter_map(|p| p.path.as_deref())
    }

    pub(crate) fn locate<R: PathResolver>(
        &self,
        locator: &Locator<R>,
        raw: &str,
        delete: bool,
    ) -> Vec<Located> {
        let mut out = Vec::new();
        for candidate in &self.paths {
            let cwd = candidate.path.as_deref();
            let mut targets = locator.locate_from(cwd, raw);
            for target in &mut targets {
                target.failed_cd_only = candidate.failed_cd_only;
            }
            if delete && let Some(path) = locator.shell_path(cwd, raw) {
                for target in &mut targets {
                    locator.check_deletion(&path, target);
                }
            }
            out.extend(targets);
        }
        out
    }

    /// 移動先の判定と次の現在地に、同じ解決結果を使う。
    pub(crate) fn resolve_move<R: PathResolver>(
        &self,
        locator: &Locator<R>,
        raw: &str,
        push: bool,
        remember: bool,
    ) -> (Vec<Located>, Self) {
        let mut locations = Vec::new();
        let mut next = Self::default();
        let pattern =
            raw.contains(['*', '?', '[', '!']) || (raw.contains('{') && raw.contains(','));
        for origin in &self.paths {
            let mut candidate = origin.clone();
            if remember && let Some(path) = &origin.path {
                next.remember(path);
            }
            if push {
                if candidate.stack.len() == LIMIT {
                    candidate.stack.remove(0);
                    candidate.inherited = candidate.inherited.saturating_sub(1);
                }
                candidate.stack.push(origin.path.clone());
            }
            let targets = locator.locate_from(origin.path.as_deref(), raw);
            // 親参照は次の実操作でも字面とリンク先の両方から検査する。
            let preserve = remember && targets.len() == 1;
            for target in targets {
                candidate.path = if pattern || target.location == Location::Unresolvable {
                    None
                } else if preserve {
                    locator.shell_path(origin.path.as_deref(), raw)
                } else {
                    target.lexical.clone()
                };
                candidate.relative_base =
                    origin.path.is_none() && candidate.path.is_none() && plain_relative(raw);
                next.add(candidate.clone());
                locations.push(target);
            }
        }
        (locations, next)
    }

    pub(crate) fn popped(&self, remember: bool) -> Self {
        let mut next = Self::default();
        for mut candidate in self.paths.clone() {
            if let Some(saved) = candidate.stack.pop() {
                if candidate.stack.len() < candidate.inherited {
                    candidate.inherited = candidate.stack.len();
                    next.mark_unknown();
                }
                if remember && let Some(path) = &candidate.path {
                    next.remember(path);
                }
                candidate.path = saved;
                candidate.relative_base = false;
            } else {
                next.mark_unknown();
            }
            next.add(candidate);
        }
        next
    }

    // 明示した相対移動の後も、DB・削除・push には不明な経路を必ず渡す。
    pub(crate) fn has_relative_base(&self) -> bool {
        self.paths.iter().any(|p| p.path.is_some())
            && self.paths.iter().any(|p| p.relative_base)
            && self
                .paths
                .iter()
                .all(|p| p.path.is_some() || p.relative_base || p.failed_cd_only)
    }
}

// 通知欠落や時間切れで実行前の状態を確認できない場合は移動失敗を除外しない。
struct Lexical;
impl PathResolver for Lexical {
    fn canonicalize(&self, path: &std::path::Path) -> std::io::Result<PathBuf> {
        Ok(crate::paths::normalize(path))
    }
}

/// 実行前に同じ解析から計算した二通りの結果。
pub struct ShellTransition {
    pub success: Cwds,
    pub pending: Cwds,
}

impl ShellTransition {
    pub fn unconfirmed(ctx: &crate::EvalContext, before: &Cwds, command: &str) -> Self {
        let pending = shell_after(ctx, before, command, &Lexical).pending;
        Self {
            success: pending.clone(),
            pending,
        }
    }
}

/// 移動先の実在とリンクは単一コマンドの評価と同じ規則で確認する。
pub fn shell_after<R: PathResolver>(
    ctx: &crate::EvalContext,
    before: &Cwds,
    command: &str,
    resolver: &R,
) -> ShellTransition {
    let locator = Locator::new(ctx, resolver);
    let outcome = crate::shell_rules::transition(ctx, &locator, before, command);
    let mut pending = outcome.success.clone();
    pending.merge(outcome.failure);
    pending.merge(before.clone());
    ShellTransition {
        success: finish(ctx, before, outcome.success),
        pending: finish(ctx, before, pending),
    }
}

fn finish(ctx: &crate::EvalContext, before: &Cwds, mut after: Cwds) -> Cwds {
    after.cdpath |= before.cdpath;
    after.replaced_cd |= before.replaced_cd;
    if after.replaced_cd || after.paths.is_empty() {
        after.mark_unknown();
    }
    if after.unknown()
        || after.paths.iter().any(|p| {
            p.path.as_ref().is_some_and(|path| {
                !crate::paths::is_within(&ctx.worktree_root, &crate::paths::normalize(path))
            })
        })
    {
        after.merge(Cwds::start(ctx.worktree_root.clone()));
    }
    let mut result = Cwds {
        previous: after.previous,
        cdpath: after.cdpath,
        replaced_cd: after.replaced_cd,
        ..Default::default()
    };
    for mut candidate in after.paths {
        candidate.inherited = candidate.stack.len();
        candidate.failed_cd_only = false;
        candidate.relative_base = false;
        result.add(candidate);
    }
    result
}

pub(crate) fn plain_name(raw: &str) -> bool {
    !matches!(raw, "" | "." | "..")
        && raw
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn plain_relative(raw: &str) -> bool {
    raw.split(['/', '\\']).all(plain_name)
}

/// 同じシェルで実行する台本は、最後のコマンドの成否も呼び出し側に返す。
pub(crate) struct Outcome {
    pub success: Cwds,
    pub failure: Cwds,
}

impl Outcome {
    pub fn unchanged(input: Cwds) -> Self {
        Self {
            success: input.clone(),
            failure: input,
        }
    }
}

/// && と || は左結合。短絡した経路は次の演算子まで成否別に保つ。
pub(crate) struct Flow {
    pub input: Cwds,
    chain_start: Cwds,
    success: Cwds,
    failure: Cwds,
    pipeline: bool,
    pending: Option<Outcome>,
}

impl Flow {
    pub fn new(input: Cwds) -> Self {
        Self {
            chain_start: input.clone(),
            input,
            success: Cwds::default(),
            failure: Cwds::default(),
            pipeline: false,
            pending: None,
        }
    }

    /// 区切りの前に括弧（プロセス置換）が続くコマンドの、移動した結果。
    pub fn moved(&self) -> Option<&Outcome> {
        self.pending
            .as_ref()
            .filter(|after| !self.pipeline && after.success != self.input)
    }

    pub fn finish(&mut self, after: Outcome) {
        self.pending = Some(after);
    }

    fn collect(&mut self, after: Outcome) {
        let after = if self.pipeline {
            Outcome::unchanged(self.input.clone())
        } else {
            after
        };
        self.success.merge(after.success);
        self.failure.merge(after.failure);
        self.pipeline = false;
    }

    pub fn outcome(mut self) -> Outcome {
        if let Some(after) = self.pending.take() {
            self.collect(after);
            Outcome {
                success: self.success,
                failure: self.failure,
            }
        } else {
            Outcome::unchanged(self.input)
        }
    }

    pub fn separate(&mut self, op: Separator) {
        // && の直後の改行など、空の区切りで成否を混ぜない。
        let Some(after) = self.pending.take() else {
            return;
        };
        if op == Separator::Pipe {
            self.pipeline = true;
            return;
        }
        // || の右辺も検査する。成功先での失敗や、コマンド列の短絡を含む。
        if op == Separator::Or && !self.pipeline {
            self.failure.merge(after.success.clone());
        }
        self.collect(after);
        match op {
            Separator::And => self.input = std::mem::take(&mut self.success),
            Separator::Or => self.input = std::mem::take(&mut self.failure),
            Separator::Background => *self = Self::new(self.chain_start.clone()),
            Separator::End => {
                self.success.merge(std::mem::take(&mut self.failure));
                *self = Self::new(std::mem::take(&mut self.success));
            }
            _ => unreachable!(),
        }
    }
}
