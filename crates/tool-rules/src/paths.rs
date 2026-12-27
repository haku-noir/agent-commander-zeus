use std::io;
use std::path::{Component, Path, PathBuf};

use crate::{EvalContext, NoPushList, SCRATCH_ENV};

/// 実際のファイルシステムでパスを解決する口。試験では差し替える。
pub trait PathResolver {
    /// リンクをすべてたどった実体のパスを返す。存在しなければ `NotFound`。
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;

    /// リンクをたどらず、実在するディレクトリだと確かめられる場合だけ真。
    fn is_directory(&self, _path: &Path) -> bool {
        false
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct FsPathResolver;

impl PathResolver for FsPathResolver {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }

    fn is_directory(&self, path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
    }
}

/// worktree から見たパスの位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Location {
    Inside,
    Outside,
    /// 見かけは worktree の中だが、リンクをたどると外に出る。
    LinkEscape,
    Unresolvable,
}

#[derive(Debug, Clone)]
pub(crate) struct Located {
    pub location: Location,
    /// worktree の根からの相対パス（`/` 区切り）。中にあるときだけ。
    pub relative: Option<String>,
    pub in_data: bool,
    /// スレッドの一時ファイルの置き場所の中か。
    pub in_scratch: bool,
    /// 読むことだけを許すファイルか。
    pub read_only: bool,
    pub file_name: String,
    pub lexical: Option<PathBuf>,
    pub real: Option<PathBuf>,
    /// 移動失敗時に限って到達する候補。破壊的削除の判定だけに使う。
    pub failed_cd_only: bool,
}

impl Located {
    /// SQLite の DB 実体（本体、WAL、共有メモリ、ジャーナル）らしい名前か。
    pub fn is_db_file(&self) -> bool {
        Self::db_name(&self.file_name)
    }

    pub fn db_name(name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        let base = ["-wal", "-shm", "-journal"]
            .iter()
            .find_map(|suffix| name.strip_suffix(suffix))
            .unwrap_or(&name);
        [".sqlite3", ".sqlite", ".db"]
            .iter()
            .any(|ext| base.ends_with(ext))
    }
}

pub(crate) struct Locator<'a, R: PathResolver> {
    root: PathBuf,
    pub(crate) home: Option<PathBuf>,
    real_root: Option<PathBuf>,
    pub(crate) data_roots: Vec<PathBuf>,
    /// 一覧を読めなければ `None`。
    no_push_roots: Option<Vec<PathBuf>>,
    /// 一時ファイルの置き場所。字面の上のパスと、リンクをたどった実体。
    pub(crate) scratch: Option<(PathBuf, PathBuf)>,
    /// 読むことだけを許すファイル。一つずつの形は `scratch` と同じ。
    pub(crate) files: Vec<(PathBuf, PathBuf)>,
    pub(crate) wards: crate::wards::Wards,
    resolver: &'a R,
}

impl<'a, R: PathResolver> Locator<'a, R> {
    pub fn new(ctx: &EvalContext, resolver: &'a R) -> Self {
        let root = normalize(&ctx.worktree_root);
        let real_root = resolver.canonicalize(&root).ok();
        let mut data_roots = Vec::new();
        for root in &ctx.data_roots {
            let lexical = normalize(root);
            if let Ok(real) = resolver.canonicalize(&lexical) {
                data_roots.push(real);
            }
            data_roots.push(lexical);
        }
        let no_push_roots = match &ctx.no_push {
            NoPushList::Unreadable => None,
            NoPushList::Listed(listed) => {
                let mut roots = Vec::new();
                for forbidden in listed {
                    let lexical = normalize(forbidden);
                    if let Ok(real) = resolver.canonicalize(&lexical) {
                        roots.push(real);
                    }
                    roots.push(lexical);
                }
                Some(roots)
            }
        };
        // 置き場所の実体が分からなければ、置き場所としては扱わない。
        let place = |dir: &Option<PathBuf>| {
            let lexical = normalize(dir.as_ref()?);
            let real = resolver.canonicalize(&lexical).ok()?;
            Some((lexical, real))
        };
        let scratch = place(&ctx.scratch_root);
        let files = ctx.read_only_files.iter().cloned();
        let files = files.filter_map(|file| place(&Some(file))).collect();
        Self {
            root,
            home: ctx.home_root.clone(),
            real_root,
            data_roots,
            no_push_roots,
            scratch,
            files,
            wards: crate::wards::Wards::new(ctx, resolver),
            resolver,
        }
    }

    /// 書かれたパスを、判定できる形に読み替える。
    ///
    /// - 一時ファイルの置き場所の変数（`$ACZ_SCRATCH_DIR` など）で始まるパスは、置き場所に
    ///   読み替える。
    /// - ドライブのある worktree では、Git Bash の書き方（`/c/dir`）を、ドライブの書き方
    ///   （`c:/dir`）に読み替える。
    fn rewrite(&self, raw: &str) -> String {
        if let Some((scratch, _)) = &self.scratch {
            let forms = [
                format!("${{{SCRATCH_ENV}}}"),
                format!("$env:{SCRATCH_ENV}"),
                format!("${SCRATCH_ENV}"),
                format!("%{SCRATCH_ENV}%"),
            ];
            for form in forms {
                let Some(rest) = raw.strip_prefix(form.as_str()) else {
                    continue;
                };
                // 変数の名前がそこで終わっているときだけ（`$ACZ_SCRATCH_DIR_X` は別の変数）。
                if rest.is_empty() || rest.starts_with(['/', '\\']) {
                    return format!("{}{rest}", scratch.to_string_lossy());
                }
            }
        }
        let on_drive = matches!(self.root.components().next(), Some(Component::Prefix(_)));
        let mut chars = raw.chars();
        if on_drive
            && let (Some('/'), Some(drive)) = (chars.next(), chars.next())
            && drive.is_ascii_alphabetic()
            && matches!(chars.next(), None | Some('/'))
        {
            return format!("{drive}:/{}", raw.get(3..).unwrap_or_default());
        }
        raw.to_string()
    }

    /// 不明な場所を「禁止の外」とはみなさない。
    /// 一覧を読めなければ、どの場所も禁止とみなす。
    pub fn in_no_push(&self, target: &Located) -> Option<bool> {
        let Some(roots) = &self.no_push_roots else {
            return Some(true);
        };
        if roots.is_empty() {
            return Some(false);
        }
        if target
            .lexical
            .iter()
            .chain(&target.real)
            .any(|path| roots.iter().any(|root| is_within(root, path)))
        {
            return Some(true);
        }
        (target.location != Location::Unresolvable).then_some(false)
    }

    /// シェルが字面で .. を畳む場合と、OS がリンク先から戻る場合の両方を残す。
    /// Windows では canonicalize に渡す前に .. が消えるので親ごとに解決する。
    fn physical(&self, path: &Path) -> io::Result<PathBuf> {
        let mut out = PathBuf::new();
        for component in path.components() {
            if component == Component::ParentDir {
                out = resolve_existing_prefix(self.resolver, &out)?;
                out.pop();
            } else {
                out.push(component);
            }
        }
        // canonicalize が返す拡張パスでも、既知の根の内側は元の表記にそろえる。
        if let Some(real) = &self.real_root
            && let Ok(rest) = out.strip_prefix(real)
        {
            return Ok(self.root.join(rest));
        }
        if let Some((root, real)) = &self.scratch
            && let Ok(rest) = out.strip_prefix(real)
        {
            return Ok(root.join(rest));
        }
        // ドライブの拡張接頭辞はワイルドカードではない。
        if let Some(Component::Prefix(prefix)) = out.components().next()
            && matches!(prefix.kind(), std::path::Prefix::VerbatimDisk(_))
            && let Some(path) = out.to_str().and_then(|s| s.get(4..))
        {
            return Ok(PathBuf::from(path));
        }
        Ok(out)
    }

    pub fn locate_from(&self, cwd: Option<&Path>, raw: &str) -> Vec<Located> {
        let path = self.shell_path(cwd, raw);
        let mut results = vec![self.locate_path(path.as_deref(), raw)];
        if let Some(path) = path
            && path.components().any(|c| c == Component::ParentDir)
        {
            let physical = self.physical(&path).ok();
            if physical != results[0].lexical {
                results.push(self.locate_path(physical.as_deref(), raw));
            }
        }
        results
    }

    /// cd 後の相対パスは移動先を基準にする。絶対パスなら未知の移動先からも復帰できる。
    pub fn shell_path(&self, cwd: Option<&Path>, raw: &str) -> Option<PathBuf> {
        let raw = self.rewrite(raw);
        if raw.is_empty() || has_unexpanded_parts(&raw) {
            return None;
        }
        let path = Path::new(&raw);
        if path.is_absolute() {
            return Some(path.to_owned());
        }
        Some(cwd?.join(path))
    }

    /// まだ無い親の補完や、リンク・ジャンクションを介した移動では成功を仮定しない。
    pub fn confirmed_directory(&self, cwd: Option<&Path>, raw: &str) -> bool {
        let Some(path) = self.shell_path(cwd, raw) else {
            return false;
        };
        // .. を畳む前に経路全体を検査する。拡張接頭辞は親の実体との比較で吸収する。
        path.ancestors().all(|dir| {
            if !self.resolver.is_directory(dir) {
                return false;
            }
            let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
                return true;
            };
            let (Ok(base), Ok(real)) = (
                self.resolver.canonicalize(parent),
                self.resolver.canonicalize(dir),
            ) else {
                return false;
            };
            let expected = base.join(name);
            is_within(&expected, &real) && is_within(&real, &expected)
        })
    }

    /// 強制削除では、存在する親だけでなく、対象自体も一時フォルダの配下と確かめる。
    pub fn is_scratch_child(&self, raw: &str) -> bool {
        let Some((root, real_root)) = &self.scratch else {
            return false;
        };
        if has_unexpanded_parts(raw) || raw.contains(['*', '?', '[', '{', '!']) {
            return false;
        }
        // cwd を渡さず、相対パスとリンク直後の .. を含むパスは受け付けない。
        let Some(path) = self.shell_path(None, raw) else {
            return false;
        };
        let child =
            |root: &Path, path: &Path| path.parent().is_some_and(|parent| is_within(root, parent));
        !path.components().any(|c| c == Component::ParentDir)
            && child(root, &path)
            && self
                .resolver
                .canonicalize(&path)
                .is_ok_and(|real| child(real_root, &real))
    }

    /// ドライブが存在しなくても、字面で両方の根の外なら削除を拒否できる。
    pub fn check_deletion(&self, path: &Path, located: &mut Located) {
        // 中間のワイルドカードはリンクを指す可能性がある。リンク直後の
        // .. も、字面で消してしまう前に外への脱出を確かめる。
        for ancestor in path.ancestors().skip(1) {
            if ancestor
                .file_name()
                .is_some_and(|n| n.to_string_lossy().contains(['*', '?', '[']))
                && located.location == Location::Inside
            {
                located.location = Location::Unresolvable;
            }
            if ancestor.components().next_back() == Some(Component::ParentDir)
                && let Some(parent) = ancestor.parent()
                && self.locate(&parent.to_string_lossy()).location == Location::LinkEscape
            {
                located.location = Location::LinkEscape;
            }
        }
        let Some(lexical) = located.lexical.as_deref() else {
            return;
        };
        if !is_within(&self.root, lexical)
            && !self
                .scratch
                .as_ref()
                .is_some_and(|(root, _)| is_within(root, lexical))
        {
            located.location = Location::Outside;
        }
    }

    pub fn locate(&self, raw: &str) -> Located {
        self.locate_path(self.shell_path(Some(&self.root), raw).as_deref(), raw)
    }

    fn locate_path(&self, path: Option<&Path>, raw: &str) -> Located {
        let file_name = raw
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_string();
        let unresolvable = |lexical: Option<PathBuf>| Located {
            location: Location::Unresolvable,
            relative: None,
            in_data: lexical.as_ref().is_some_and(|path| self.in_data_root(path)),
            lexical,
            real: None,
            failed_cd_only: false,
            in_scratch: false,
            read_only: false,
            file_name: file_name.clone(),
        };
        let Some(path) = path else {
            return unresolvable(None);
        };
        let mut lexical = normalize(path);
        // ワイルドカードは、それを含む階層より上には広がらない。そこから下を切って判定する。
        while lexical
            .components()
            .any(|c| matches!(c,Component::Normal(n) if n.to_string_lossy().contains(['*', '?'])))
        {
            if !lexical.pop() {
                return unresolvable(None);
            }
        }
        let lexical_in_data = self.in_data_root(&lexical);
        let Some(real_root) = &self.real_root else {
            return unresolvable(Some(lexical));
        };
        let Ok(real) = resolve_existing_prefix(self.resolver, &lexical) else {
            return unresolvable(Some(lexical));
        };

        let lexical_inside = is_within(&self.root, &lexical);
        let real_inside = is_within(real_root, &real);
        // 一時ファイルの置き場所の中は、字面も実体も中にあるときだけ、worktree の中と同じに扱う。
        let inside = |place: &Option<(PathBuf, PathBuf)>| {
            place.as_ref().is_some_and(|(dir, real_dir)| {
                is_within(dir, &lexical) && is_within(real_dir, &real)
            })
        };
        let in_scratch = inside(&self.scratch);
        // 読むだけのファイルも、字面と実体の両方が、そのファイルのときだけ。
        let read_only = self
            .files
            .iter()
            .any(|(file, real_file)| is_within(file, &lexical) && is_within(real_file, &real));
        let location = match (lexical_inside, real_inside) {
            _ if in_scratch => Location::Inside,
            (true, true) => Location::Inside,
            (true, false) => Location::LinkEscape,
            (false, _) => Location::Outside,
        };
        let relative = (location == Location::Inside && !in_scratch)
            .then(|| relative_to(real_root, &real))
            .flatten();
        Located {
            location,
            relative,
            in_data: (lexical_in_data || self.in_data_root(&real)) && !in_scratch && !read_only,
            in_scratch,
            read_only,
            file_name,
            lexical: Some(lexical),
            real: Some(real),
            failed_cd_only: false,
        }
    }

    pub fn search_overlaps_data(&self, path: &Path) -> bool {
        !self.own(path)
            && self
                .data_roots
                .iter()
                .any(|root| is_within(root, path) || is_within(path, root))
    }

    /// 作業フォルダが、守っている場所と重なるか。
    pub fn is_near_data(&self) -> bool {
        let near = |root: &PathBuf| is_within(root, &self.root) || is_within(&self.root, root);
        self.data_roots.iter().any(near)
    }

    pub fn is_directory(&self, path: &Path) -> bool {
        self.resolver.is_directory(path)
    }

    pub fn exists(&self, path: &Path) -> bool {
        self.resolver.canonicalize(path).is_ok()
    }

    /// `path` のあるリポジトリの根。見つからなければ `path`。
    pub fn repository(&self, path: &Path) -> PathBuf {
        let mut all = path.ancestors();
        let found = all.find(|dir| self.exists(&dir.join(".git")));
        normalize(found.unwrap_or(path))
    }

    pub fn search_overlaps_no_push(&self, path: &Path) -> bool {
        self.no_push_roots
            .iter()
            .flatten()
            .any(|root| is_within(root, path) || is_within(path, root))
    }

    pub fn search_includes_home(&self, located: &Located) -> bool {
        let Some(home) = &self.home else {
            return false;
        };
        located
            .lexical
            .as_ref()
            .is_some_and(|path| is_within(path, home))
            || located.real.as_ref().is_some_and(|path| {
                resolve_existing_prefix(self.resolver, home)
                    .is_ok_and(|real| is_within(path, &real))
            })
    }

    fn in_data_root(&self, path: &Path) -> bool {
        self.data_roots.iter().any(|root| is_within(root, path))
    }
}

/// シェルやホームの展開が残っていて、行き先を決められない書き方か。
fn has_unexpanded_parts(raw: &str) -> bool {
    raw.starts_with('~')
        || raw.contains('$')
        || raw.contains('`')
        || raw.matches('%').count() >= 2
        || raw.contains('\0')
}

/// `.` と `..` を字面の上で解決する。ファイルシステムには触れない。
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                // 根より上には出られないので、根のところで止まる。
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 存在するいちばん深い祖先までを実体のパスにし、残りをその下につなぐ。
/// まだ無いファイルの書き込み先でも、途中のリンクは解決される。
fn resolve_existing_prefix<R: PathResolver>(resolver: &R, path: &Path) -> io::Result<PathBuf> {
    let mut current = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match resolver.canonicalize(&current) {
            Ok(mut real) => {
                for part in tail.iter().rev() {
                    real.push(part);
                }
                return Ok(real);
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let Some(name) = current.file_name().map(|n| n.to_os_string()) else {
                    return Err(err);
                };
                tail.push(name);
                if !current.pop() {
                    return Err(err);
                }
            }
            Err(err) => return Err(err),
        }
    }
}

fn component_eq(a: &Component<'_>, b: &Component<'_>) -> bool {
    if cfg!(windows) {
        a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
    } else {
        a == b
    }
}

pub(crate) fn is_within(root: &Path, path: &Path) -> bool {
    let mut path_components = path.components();
    for expected in root.components() {
        match path_components.next() {
            Some(actual) if component_eq(&expected, &actual) => {}
            _ => return false,
        }
    }
    true
}

fn relative_to(root: &Path, path: &Path) -> Option<String> {
    let skip = root.components().count();
    let parts: Vec<String> = path
        .components()
        .skip(skip)
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_resolves_dots() {
        assert_eq!(normalize(Path::new("a/./b/../c")), PathBuf::from("a/c"));
        assert_eq!(normalize(Path::new("a/../../b")), PathBuf::from("../b"));
    }

    #[test]
    fn within_compares_whole_components() {
        assert!(is_within(
            Path::new("/work/tree"),
            Path::new("/work/tree/src")
        ));
        assert!(!is_within(
            Path::new("/work/tree"),
            Path::new("/work/tree-other/src")
        ));
        assert!(!is_within(Path::new("/work/tree"), Path::new("/work")));
    }
}
