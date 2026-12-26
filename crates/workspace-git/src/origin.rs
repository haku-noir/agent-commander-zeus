//! 送る元が、どのリポジトリかを見分ける（docs/DETAIL.md 10章、ACZ-25）。
//!
//! リポジトリIDは、最初のコミットの番号。複製とworktreeでも変わらない。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::bounded::local;
use crate::outgoing::{LocalRefs, Objects, Oid, Piped, ReadError, Reading, lock};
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
    /// 名前を、番号に直す。手元になければ `None`。タグは、指す先ではなく、タグの番号になる。
    ///
    /// エージェントが後から名前を動かせるので、一つのpushで一度だけ呼び、その後は番号だけを使う。
    pub fn resolve_all(&self, names: &[&str]) -> Result<Vec<Option<Oid>>, ReadError> {
        if names.is_empty() {
            return Ok(vec![]);
        }
        let refs = self.refs()?;
        let known = |name: &&str| {
            let named = |(_, _, one): &&(_, _, Vec<u8>)| one == name.as_bytes();
            let held = refs.all.iter().find(named).map(|(_, oid, _)| oid.clone());
            // 番号をそのまま書いたものは、手元になくても通る。
            held.or_else(|| Oid::new(name).filter(|oid| oid.as_str().len() == self.digits))
        };
        let mut found: Vec<Option<Oid>> = names.iter().map(known).collect();
        if found.contains(&None) {
            let mut left: Vec<&str> = vec![];
            left.extend(
                names
                    .iter()
                    .zip(&found)
                    .filter(|(_, f)| f.is_none())
                    .map(|(n, _)| n),
            );
            // 今いる所も後で要るなら、一緒に尋ねる。
            left.push("HEAD");
            let mut told = self.numbers(&left)?;
            *lock(&self.kept.head) = told.pop();
            let mut told = told.into_iter();
            for one in found.iter_mut().filter(|one| one.is_none()) {
                *one = told.next().flatten();
            }
        }
        self.only_here(found)
    }

    /// [`Reading::resolve_all`] の、一つだけのもの。
    pub fn resolve(&self, name: &str) -> Result<Oid, ReadError> {
        let found = self.resolve_all(&[name])?.pop();
        found.flatten().ok_or(ReadError::Missing)
    }

    /// 手元にない番号を `None` にする。
    fn only_here(&self, mut oids: Vec<Option<Oid>>) -> Result<Vec<Option<Oid>>, ReadError> {
        let asked: Vec<&Oid> = oids.iter().flatten().collect();
        let mut here = self.objects()?.infos(&asked)?.into_iter();
        for oid in &mut oids {
            if oid.is_some() && here.next().flatten().is_none() {
                *oid = None;
            }
        }
        Ok(oids)
    }

    /// 参照の一覧にない書き方の名前を、元のリポジトリの中で番号に直す。
    fn numbers(&self, names: &[&str]) -> Result<Vec<Option<Oid>>, ReadError> {
        // 一行に一つずつ尋ねるので、行を分ける文字を含むものは、尋ねずに「ない」とする。
        let odd = |name: &str| name.is_empty() || name.contains(char::is_control);
        let input = names.iter().filter(|name| !odd(name));
        let input = input.map(|name| format!("info {name}\n")).collect();
        let command = self.inside(&["cat-file", "--batch-command=%(objectname) %(objecttype)"]);
        let told = Piped::start(command, "cat-file", input)?.all()?;
        let told = String::from_utf8_lossy(&told);
        let mut told = told.split_terminator('\n');
        let mut found = vec![];
        for name in names {
            found.push(match odd(name) {
                true => None,
                false => {
                    let line = told.next().ok_or(ReadError::Unreadable("cat-file"))?;
                    // 見つからなければ、尋ねた名前の後に、わけが付く。
                    let known = line
                        .split_once(' ')
                        .filter(|(_, kind)| matches!(*kind, "commit" | "tree" | "blob" | "tag"));
                    known.and_then(|(oid, _)| Oid::new(oid))
                }
            });
        }
        match told.next() {
            None => Ok(found),
            Some(_) => Err(ReadError::Unreadable("cat-file")),
        }
    }

    /// 手元の参照。初めの一度だけ読む。
    fn refs(&self) -> Result<Arc<LocalRefs>, ReadError> {
        const BAD: ReadError = ReadError::Unreadable("for-each-ref");
        let mut kept = lock(&self.kept.refs);
        if let Some(refs) = &*kept {
            return Ok(refs.clone());
        }
        let format = "--format=%(HEAD)%(objecttype) %(objectname) %(refname)";
        let done = local(self.inside(&["for-each-ref", format]));
        let (status, told) = done.map_err(|why| why.of("for-each-ref"))?;
        if !status.success() {
            return Err(ReadError::Failed("for-each-ref"));
        }
        let mut refs = LocalRefs {
            all: vec![],
            on_branch: false,
        };
        for line in told.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
            refs.on_branch |= line[0] == b'*';
            let mut parts = line[1..].splitn(3, |b| *b == b' ');
            let mut text = || std::str::from_utf8(parts.next()?).ok();
            let (kind, oid) = (text().ok_or(BAD)?, text().and_then(Oid::new).ok_or(BAD)?);
            let kind = kind.to_string();
            let name = parts.next().ok_or(BAD)?.to_vec();
            refs.all.push((kind, oid, name));
        }
        let refs = Arc::new(refs);
        *kept = Some(refs.clone());
        Ok(refs)
    }

    /// 今いる所が指す番号。まだコミットがなければ `None`。
    fn head(&self) -> Result<Option<Oid>, ReadError> {
        let kept = lock(&self.kept.head).clone();
        let head = match kept {
            Some(head) => head,
            None => self.numbers(&["HEAD"])?.pop().flatten(),
        };
        *lock(&self.kept.head) = Some(head.clone());
        Ok(self.only_here(vec![head])?.pop().flatten())
    }

    /// 手元のブランチ、タグ、今いる所の、指す先のコミット。
    pub fn local_tips(&self) -> Result<Vec<Oid>, ReadError> {
        let refs = self.refs()?;
        let mut tips = BTreeSet::new();
        // ブランチにいるなら、下の一覧に入っている。
        if !refs.on_branch {
            tips.extend(self.head()?);
        }
        let mut objects = self.objects()?;
        for (kind, oid, _) in &refs.all {
            match kind.as_str() {
                "commit" => drop(tips.insert(oid.clone())),
                "tag" => tips.extend(objects.commit_of(oid)?),
                _ => {}
            }
        }
        Ok(tips.into_iter().collect())
    }

    /// 本体と、すべてのworktreeの場所。登録した作業場所と照らし合わせる。
    pub fn homes(&self) -> Result<Vec<PathBuf>, ReadError> {
        let told = self.ask(&["worktree", "list", "--porcelain"], "worktree")?;
        let all = parse_worktree_list(&told).into_iter();
        Ok(all.map(|home| PathBuf::from(home.path)).collect())
    }

    /// 作業フォルダの根。作業フォルダのないリポジトリなら `None`。
    pub fn top(&self) -> Option<&Path> {
        self.top.as_deref()
    }

    /// 本体と全部のworktreeが共有する、`.git` の実体。
    pub fn common_dir(&self) -> &Path {
        &self.common
    }

    /// 保存していない変更のあるファイルの数。Gitの知らないファイルも数える。
    pub fn unsaved(&self) -> Result<usize, ReadError> {
        // 索引を書き直させず、設定に書いた監視のプログラムも動かさない。
        let quiet = ["--no-optional-locks", "-c", "core.fsmonitor=false"];
        let status = ["status", "--porcelain", "--untracked-files=all"];
        let told = self.ask(&[&quiet[..], &status].concat(), "status")?;
        Ok(told.lines().count())
    }

    /// 今いるブランチ、最後のコミット、保存していない変更。会話を引き継ぐときに、続きの手がかりとして渡す。
    pub fn state(&self) -> Result<String, ReadError> {
        let quiet = [
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.quotePath=false",
            "-c",
            "log.showSignature=false",
        ];
        let ask = |args: &[&str], name| self.ask(&[&quiet[..], args].concat(), name);
        let status = ask(&["status", "--porcelain", "--branch"], "status")?;
        let mut lines = status.lines();
        let branch = lines.next().unwrap_or_default().trim_start_matches("## ");
        // まだコミットがなければ、読めない
        let last = ask(&["log", "-1", "--format=%h %s"], "log").unwrap_or_default();
        let last = match last.trim() {
            "" => "まだない",
            last => last,
        };
        let changed: Vec<&str> = lines.collect();
        let count = match changed.len() {
            0 => "ない".into(),
            count => format!("{count}件"),
        };
        let changed = changed.join("\n");
        Ok(format!(
            "ブランチ：{branch}\n最後のコミット：{last}\n保存していない変更：{count}\n{changed}"
        ))
    }

    /// `tips` からさかのぼって、最初のコミットを全部探す。コミットを指さないものは飛ばす。
    pub fn roots(&self, tips: &[Oid]) -> Result<Roots, ReadError> {
        let commits = Self::commits_of(&mut self.objects()?, tips)?;
        self.without_ends(self.first_commits(&commits)?)
    }

    /// `sending` からの最初のコミットと、`sending` と `here` を合わせた全部からの最初のコミット。
    pub fn roots_of_both(
        &self,
        sending: &[Oid],
        here: &[Oid],
    ) -> Result<(Roots, Roots), ReadError> {
        let (sending, here) = {
            let mut objects = self.objects()?;
            let sending = Self::commits_of(&mut objects, sending)?;
            (sending, Self::commits_of(&mut objects, here)?)
        };
        let all = self.first_commits(&(sending.clone() + &here))?;
        // どのコミットからも、必ず一つは最初のコミットに着く。全部で一つなら、`sending` からも同じ。
        let own = match all.len() {
            _ if sending.is_empty() => BTreeSet::new(),
            1 => all.clone(),
            _ => self.first_commits(&sending)?,
        };
        Ok((self.without_ends(own)?, self.without_ends(all)?))
    }

    /// 指す先のコミットを、一行に一つずつ並べる。
    fn commits_of(objects: &mut Objects, tips: &[Oid]) -> Result<String, ReadError> {
        let mut lines = String::new();
        for tip in tips {
            if let Some(commit) = objects.commit_of(tip)? {
                lines += &format!("{commit}\n");
            }
        }
        Ok(lines)
    }

    /// 親のないコミット。履歴の切れ目も入る。
    fn first_commits(&self, commits: &str) -> Result<BTreeSet<Oid>, ReadError> {
        if commits.is_empty() {
            return Ok(BTreeSet::new());
        }
        let args = ["rev-list", "--max-parents=0", "--stdin"];
        let told = self.start(&args, "rev-list", commits.into())?.all()?;
        let told = String::from_utf8_lossy(&told);
        let each = told.lines().map(Oid::new);
        let each: Option<_> = each.collect();
        each.ok_or(ReadError::Unreadable("rev-list"))
    }

    /// 切れ目のコミットを除く。親がないように見えるだけなので。
    fn without_ends(&self, found: BTreeSet<Oid>) -> Result<Roots, ReadError> {
        let mut roots = Roots { found, cut: false };
        if let Some(shallow) = self.shallow.as_ref().filter(|_| !roots.found.is_empty()) {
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
        // たいていは、数個さかのぼれば分かる。途中までの履歴では、切れ目の扱いをGitに任せる。
        if self.shallow.is_none()
            && let Some(near) = objects.leads_to(&to, &from)?
        {
            return Ok(Some(near));
        }
        drop(objects);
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
