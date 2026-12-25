//! 送る元が、どのリポジトリかを見分ける（docs/DETAIL.md 10章、ACZ-25）。
//!
//! リポジトリIDは、最初のコミットの番号。複製とworktreeでも変わらない。

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::bounded::local;
use crate::outgoing::{Oid, ReadError, Reading};
use crate::parse_worktree_list;

/// 送り先での名前として使えるか。`refs/` から始まる、Gitの決まりに合うものだけ。
pub fn is_ref_name(name: &str) -> bool {
    let part = |part: &str| {
        !part.is_empty()
            && !part.starts_with('.')
            && !part.ends_with('.')
            && !part.ends_with(".lock")
    };
    let odd = |c: char| c.is_control() || " ~^:?*[\\".contains(c);
    name.strip_prefix("refs/")
        .is_some_and(|rest| rest.contains('/'))
        && name.split('/').all(part)
        && !name.contains(odd)
        && !name.contains("..")
        && !name.contains("@{")
}

/// たどり着いた、最初のコミット。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Roots {
    pub found: BTreeSet<Oid>,
    /// 途中までしかない履歴の、切れ目に着いた。ほかにも根があるかもしれない。
    pub cut: bool,
}

impl Reading {
    /// 名前を、番号に直す。タグは、指す先ではなく、タグの番号になる。
    ///
    /// エージェントが後から名前を動かせるので、一つのpushで一度だけ呼び、その後は番号だけを使う。
    pub fn resolve(&self, name: &str) -> Result<Oid, ReadError> {
        let args = ["rev-parse", "--verify", "--end-of-options", name];
        let told = self.ask(&args, "rev-parse");
        let oid = told.ok().as_deref().and_then(Oid::new);
        let oid = oid.ok_or(ReadError::Missing)?;
        // 番号をそのまま書いたものは、手元になくても通る。
        let here = self.objects()?.info(&oid)?;
        here.map(|_| oid).ok_or(ReadError::Missing)
    }

    /// 手元のブランチ、タグ、今いる所の、指す先のコミット。
    pub fn local_tips(&self) -> Result<Vec<Oid>, ReadError> {
        const BAD: ReadError = ReadError::Unreadable("for-each-ref");
        let format = "--format=%(objecttype) %(objectname)";
        let told = self.ask(&["for-each-ref", format], "for-each-ref")?;
        let mut objects = self.objects()?;
        let mut tips = BTreeSet::new();
        for line in told.lines() {
            let (kind, oid) = line.split_once(' ').ok_or(BAD)?;
            let oid = Oid::new(oid).ok_or(BAD)?;
            match kind {
                "commit" => drop(tips.insert(oid)),
                "tag" => tips.extend(objects.commit_of(&oid)?),
                _ => {}
            }
        }
        // まだコミットがなければ、指す先もない。
        tips.extend(self.resolve("HEAD").ok());
        Ok(tips.into_iter().collect())
    }

    /// 本体と、すべてのworktreeの場所。登録した作業場所と照らし合わせる。
    pub fn homes(&self) -> Result<Vec<PathBuf>, ReadError> {
        let told = self.ask(&["worktree", "list", "--porcelain"], "worktree")?;
        let all = parse_worktree_list(&told).into_iter();
        Ok(all.map(|home| PathBuf::from(home.path)).collect())
    }

    /// 作業フォルダの根。作業フォルダのないリポジトリなら `None`。
    pub fn top(&self) -> Option<PathBuf> {
        let told = self.ask(&["rev-parse", "--show-toplevel"], "rev-parse");
        told.ok().filter(|top| !top.is_empty()).map(PathBuf::from)
    }

    /// 本体と全部のworktreeが共有する、`.git` の実体。
    pub fn common_dir(&self) -> Result<PathBuf, ReadError> {
        let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        self.ask(&args, "rev-parse").map(PathBuf::from)
    }

    /// 保存していない変更のあるファイルの数。Gitの知らないファイルも数える。
    pub fn unsaved(&self) -> Result<usize, ReadError> {
        // 索引を書き直させず、設定に書いた監視のプログラムも動かさない。
        let quiet = ["--no-optional-locks", "-c", "core.fsmonitor=false"];
        let status = ["status", "--porcelain", "--untracked-files=all"];
        let told = self.ask(&[&quiet[..], &status].concat(), "status")?;
        Ok(told.lines().count())
    }

    /// `tips` からさかのぼって、最初のコミットを全部探す。コミットを指さないものは飛ばす。
    pub fn roots(&self, tips: &[Oid]) -> Result<Roots, ReadError> {
        let mut objects = self.objects()?;
        let mut input = String::new();
        for tip in tips {
            if let Some(commit) = objects.commit_of(tip)? {
                input += &format!("{commit}\n");
            }
        }
        if input.is_empty() {
            return Ok(Roots::default());
        }
        let args = ["rev-list", "--max-parents=0", "--stdin"];
        let told = self.start(&args, "rev-list", input)?.all()?;
        let mut roots = Roots::default();
        for line in String::from_utf8_lossy(&told).lines() {
            let oid = Oid::new(line).ok_or(ReadError::Unreadable("rev-list"))?;
            roots.found.insert(oid);
        }
        // 切れ目のコミットは、親がないように見えるだけ。
        if let Some(shallow) = &self.shallow {
            let ends = std::fs::read_to_string(shallow);
            let ends = ends.map_err(|_| ReadError::Unreadable("shallow"))?;
            for end in ends.lines().filter_map(|line| Oid::new(line.trim())) {
                roots.cut |= roots.found.remove(&end);
            }
        }
        Ok(roots)
    }

    /// `from` から `to` へが早送りか。`from` が手元になければ、分からないので `None`。
    pub fn is_forward(&self, from: &Oid, to: &Oid) -> Result<Option<bool>, ReadError> {
        let mut objects = self.objects()?;
        if objects.info(from)?.is_none() {
            return Ok(None);
        }
        let (Some(from), Some(to)) = (objects.commit_of(from)?, objects.commit_of(to)?) else {
            return Ok(Some(false));
        };
        let args = ["merge-base", "--is-ancestor", from.as_str(), to.as_str()];
        let done = local(self.command(&args));
        let (status, _) = done.map_err(|why| why.of("merge-base"))?;
        match status.code() {
            Some(0) => Ok(Some(true)),
            Some(1) => Ok(Some(false)),
            _ => Err(ReadError::Failed("merge-base")),
        }
    }
}
