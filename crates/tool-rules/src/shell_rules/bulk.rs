//! まとめての読み取り。場所を名指ししなくても、守っている場所の中身を読むコマンドを見分ける（docs/DETAIL.md 10章）。
//!
//! 名指しした場所は、引数の判定（`check_argument`、`data_in_word`）が拾う。ここでは、上のフォルダからの検索と写し、
//! 名前の型（`*/a.txt`）、名前の一覧を受け取って読む形（`find … | xargs cat`）、道を絞らないGitの読み取りを見る。
//! 道が文字で分からない読み取り（`cat $F`）には、許可を変えない印だけを付ける。

use std::path::{Component, Path, PathBuf};

use super::{Scope, Word, ps_flag, surely};
use crate::paths::{Located, PathResolver, is_within, normalize};
use crate::publish::listed;
use crate::{RuleHit, Verdict, hit, rule};

/// 名前だけを扱い、中身を出さない。
const NAMES_ONLY: &str = "ls dir echo printf rm rmdir del rd mkdir touch du stat test [ chmod chown basename \
    dirname realpath readlink cd pushd";
/// 前の出力を選ぶか、並べ替えるだけ。名前の一覧は、そのまま次へ渡る。
const FILTERS: &str = "grep egrep fgrep rg sort uniq head tail sed awk tr cut tee cat where-object where ? \
    sort-object select-object select";
/// PowerShellで、受け取ったファイルの中身を読む。
const TAKES_FILES: &str = "get-content gc cat type select-string sls copy-item cp cpi foreach-object foreach % \
    import-csv compress-archive";
/// ファイルの中身を出す。
const READERS: &str = "cat bat head tail less more type gc get-content select-string sls grep egrep fgrep rg sed \
    awk nl od xxd strings jq diff cmp sort uniq cut wc cp copy-item paste tac base64";
/// 初めの引数が、場所ではなく、探す文字か式。
const TAKES_PATTERN: &str = "grep egrep fgrep rg ag ack sed awk jq select-string sls fd fdfind";
/// 次の引数が、場所ではない。
const TAKES_VALUE: &str = "-g --glob --iglob --type --max-count --context --include --exclude --exclude-dir -name -iname -path -ipath -filter \
    -include -exclude -e --regexp";

/// 検索から除いたもの。
#[derive(Default)]
struct Excluded {
    /// どの深さでも、この名前のもの。
    names: Vec<String>,
    /// 検索の起点からの道。
    paths: Vec<String>,
}

impl Excluded {
    /// `rg -g '!x'`、`grep --exclude-dir=x`、`find -not -path './x/*'`、`-Exclude x`
    fn read(texts: &[&str]) -> Self {
        let mut all = Self::default();
        for (at, text) in texts.iter().enumerate() {
            let before = at.checked_sub(1).map_or("", |at| texts[at]);
            let found = text
                .strip_prefix('!')
                .filter(|name| !name.is_empty())
                .or(text.split_once("=!").map(|(_, name)| name))
                .or(text.strip_prefix("--exclude-dir="))
                .or_else(|| {
                    let ps = ps_flag(&before.to_ascii_lowercase(), "-exclude", 3);
                    (found_out(texts, at) || ps || before == "--exclude-dir").then_some(*text)
                });
            let Some(found) = found.map(|name| name.replace('\\', "/")) else {
                continue;
            };
            let anchored = found.starts_with('/') || found.starts_with("./");
            let name = found.trim_start_matches("./").trim_matches(['/', '*']);
            match anchored || name.contains('/') {
                true => all.paths.push(name.to_ascii_lowercase()),
                false => all.names.push(name.to_ascii_lowercase()),
            }
        }
        all
    }

    /// `place` から下を読むとき、`root` は除かれるか。
    fn covers(&self, place: &Path, root: &Path) -> bool {
        let below = root.strip_prefix(place).unwrap_or(root).to_string_lossy();
        let below = below.replace('\\', "/").to_ascii_lowercase();
        let under = |path: &String| {
            let rest = below.strip_prefix(path.as_str());
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        self.paths.iter().any(under)
            || below
                .split('/')
                .any(|part| self.names.iter().any(|n| n == part))
    }
}

/// `find` の `at` 番目が、除くものの名前か道か。`-not -path x` か、`-path x -prune`。
fn found_out(texts: &[&str], at: usize) -> bool {
    let before = |n: usize| at.checked_sub(n).map_or("", |at| texts[at]);
    let named = matches!(
        before(1),
        "-path" | "-ipath" | "-name" | "-iname" | "-wholename"
    );
    let goes_on =
        |t: &&&str| !(matches!(**t, "-o" | "-or" | "," | "!" | "-not") || t.starts_with("-exec"));
    let mut after = texts[at + 1..].iter().take_while(goes_on);
    named && (matches!(before(2), "-not" | "!") || after.any(|t| *t == "-prune"))
}

/// 場所を書いていても、読むのではなく、除くための語か。
pub(super) fn left_out(words: &[&Word], at: usize) -> bool {
    let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
    let runs = |name: &str| texts[..at].iter().any(|t| super::program_name(t) == name);
    let text = texts[at];
    if text.starts_with(":!") || text.starts_with(":^") {
        return runs("git");
    }
    if let Some(magic) = text.strip_prefix(":(").and_then(|t| t.split_once(')')) {
        return magic.0.contains("exclude") && runs("git");
    }
    runs("find") && found_out(&texts, at)
}

/// `*`、`?`、`[…]` のある一つの名前の型。`[…]` は、どの一文字とも合うとみなす。
///
/// 合わなければ、最後の `*` だけを延ばしてやり直す。`*` ごとに試すと、`*` の多い型で終わらなくなる。
fn fits(pattern: &[char], name: &[char]) -> bool {
    let same = |a: &char, b: &char| a.to_lowercase().eq(b.to_lowercase());
    let (mut at, mut read) = (0, 0);
    let mut star = None;
    while let Some(letter) = name.get(read) {
        let step = match pattern.get(at) {
            Some('*') => {
                star = Some((at, read));
                at += 1;
                continue;
            }
            Some('?') => Some(1),
            Some('[') => {
                let end = pattern[at..].iter().position(|c| *c == ']');
                Some(end.map_or(pattern.len() - at, |end| end + 1))
            }
            Some(c) if same(c, letter) => Some(1),
            _ => None,
        };
        match (step, star) {
            (Some(step), _) => (at, read) = (at + step, read + 1),
            (None, Some((from, skipped))) => {
                star = Some((from, skipped + 1));
                (at, read) = (from + 1, skipped + 1);
            }
            (None, None) => return false,
        }
    }
    pattern[at..].iter().all(|c| *c == '*')
}

/// 名前の型が、守っている場所に届くか。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    No,
    /// 上のフォルダに当たる。下まで読む道具なら届く。
    Above,
    /// 場所そのものに当たる。
    Itself,
    Inside,
}

fn reach(pattern: &Path, root: &Path) -> Reach {
    let mut names = root.components();
    for part in pattern.components() {
        let shown = part.as_os_str().to_string_lossy();
        if shown == "**" {
            return Reach::Inside;
        }
        let Some(name) = names.next() else {
            return Reach::Inside;
        };
        let same = match part {
            Component::Normal(_) => {
                let chars = |text: &str| text.chars().collect::<Vec<_>>();
                fits(&chars(&shown), &chars(&name.as_os_str().to_string_lossy()))
            }
            _ => is_within(Path::new(&part), Path::new(&name)),
        };
        if !same {
            return Reach::No;
        }
    }
    match names.next() {
        Some(_) => Reach::Above,
        None => Reach::Itself,
    }
}

/// `find` か `fd` の、見つけたもので動かす指定。
fn executing(text: &str) -> bool {
    text.starts_with("-exec")
        || text.starts_with("--exec")
        || matches!(text, "-ok" | "-okdir" | "-x" | "-X")
}

fn bulk(detail: &str) -> RuleHit {
    surely(rule::DATA_ACCESS, detail)
}

const BULK: &str = "守っている場所を中に含む、まとめての読み取り。場所を絞るか、`rg -g '!<場所>'` で除けば、確認は要らない";
const BULK_GIT: &str = "守っている場所を中に含む、Gitでのまとめての読み取り。道を絞るか、`-- ':(exclude)<場所>'` で\
    除けば、確認は要らない";

/// 次の語が、場所ではなく、この指定の値か。`searches` は、`rg` と `grep` の仲間。
fn takes_value(flag: &str, searches: bool) -> bool {
    let short = flag.starts_with('-') && !flag.starts_with("--");
    let values = ['A', 'B', 'C', 'm', 't', 'T', 'g', 'e', 'f', 'M', 'j'];
    listed(TAKES_VALUE, flag) || searches && short && flag.ends_with(values)
}

/// 指定と、その値を除いた語。
fn operands<'a>(texts: &[&'a str], searches: bool) -> Vec<&'a str> {
    let all = texts.iter().enumerate();
    let all = all.filter(|(at, t)| {
        let value = *at > 0 && takes_value(texts[at - 1], searches);
        !t.starts_with('-') && !value
    });
    all.map(|(_, t)| *t).collect()
}

/// 前から渡るもの。
#[derive(Clone, Copy)]
pub(super) struct Feed {
    /// 前のコマンドの出力を受け取る。
    pub piped: bool,
    /// `xargs` が、受け取った名前を引数に足して動かす。
    pub xargs: bool,
    pub powershell: bool,
}

impl<R: PathResolver> Scope<'_, R> {
    fn here(&self) -> Vec<Located> {
        self.cwd.locate(self.locator, ".", false)
    }

    /// `places` から下に、守っている場所があるか。中を指すものは、引数の判定が拒否する。
    fn over<'p>(&self, places: impl IntoIterator<Item = &'p Located>, excluded: &Excluded) -> bool {
        places.into_iter().any(|place| {
            let mut paths = place.lexical.iter().chain(&place.real);
            !place.in_data && paths.any(|path| self.above(path, excluded))
        })
    }

    fn above(&self, path: &Path, excluded: &Excluded) -> bool {
        let roots = &self.locator.data_roots;
        roots
            .iter()
            .any(|root| is_within(path, root) && !excluded.covers(path, root))
    }

    /// 名前の型が、守っている場所の中のファイルに当たるか。`deep` は、フォルダの下まで読む道具。
    fn glob_reaches(&self, text: &str, deep: bool, excluded: &Excluded) -> bool {
        let shown = |path: PathBuf| normalize(&path);
        let paths = self
            .cwd
            .known()
            .filter_map(|cwd| self.locator.shell_path(Some(cwd), text));
        let paths: Vec<PathBuf> = paths.map(shown).collect();
        let roots = &self.locator.data_roots;
        paths.iter().any(|path| {
            roots.iter().any(|root| {
                let reaches = match reach(path, root) {
                    Reach::No => false,
                    Reach::Inside => true,
                    Reach::Above => deep,
                    Reach::Itself => deep || !self.locator.is_directory(root),
                };
                let start: PathBuf = path
                    .components()
                    .take_while(|part| {
                        !part.as_os_str().to_string_lossy().contains(['*', '?', '['])
                    })
                    .collect();
                reaches && !excluded.covers(&start, root)
            })
        })
    }

    /// そこに何かがあるか、名前の型か。
    fn is_there(&self, text: &str) -> bool {
        let known = self.locator.expand(text);
        let paths = self.cwd.known();
        let mut paths = paths.filter_map(|cwd| self.locator.shell_path(Some(cwd), &known));
        text.contains(['*', '?']) || paths.any(|path| self.locator.exists(&path))
    }

    pub(super) fn bulk_rules(
        &mut self,
        program: &str,
        args: &[&Word],
        feed: Feed,
        hits: &mut Vec<RuleHit>,
    ) {
        let texts: Vec<&str> = args.iter().map(|w| w.text.as_str()).collect();
        let lower: Vec<String> = texts.iter().map(|t| t.to_ascii_lowercase()).collect();
        let has = |flags: &[char], long: &str| {
            texts.iter().any(|t| {
                t.eq_ignore_ascii_case(long)
                    || t.starts_with('-') && !t.starts_with("--") && t.contains(flags)
            })
        };
        let recurses = || lower.iter().any(|t| ps_flag(t, "-recurse", 2));
        let excluded = Excluded::read(&texts);
        let was_listed = self.listed.take().filter(|_| feed.piped);

        let finds = matches!(program, "find" | "fd" | "fdfind");
        let searches = match program {
            "rg" | "ag" | "ack" => true,
            "grep" | "egrep" | "fgrep" => has(&['r', 'R'], "--recursive"),
            "diff" => has(&['r'], "--recursive"),
            "findstr" | "xcopy" => has(&[], "/s"),
            _ => false,
        };
        let copies = match program {
            "cp" => has(&['r', 'R', 'a'], "--recursive"),
            "copy-item" | "cpi" => recurses(),
            "rsync" | "robocopy" | "tar" | "zip" | "7z" | "compress-archive" => true,
            _ => false,
        };
        let lists = matches!(program, "ls" | "dir" | "gci" | "get-childitem");

        // 場所の引数。検索では、初めの語は探す文字
        let start = |t: &str| !(t.starts_with(['-', '(', ')']) || t == "!");
        let mut from: Vec<&str> = match program {
            "find" => texts.iter().copied().take_while(|t| start(t)).collect(),
            _ if finds => {
                let all = texts.iter().copied().take_while(|t| !executing(t));
                all.filter(|t| !t.starts_with('-')).collect()
            }
            _ => operands(&texts, searches),
        };
        let pattern = (searches || program.starts_with("fd")) && program != "diff";
        if pattern && !has(&['e', 'f'], "--regexp") && !from.is_empty() {
            from.remove(0);
        }
        // 前の出力を受け取る `rg` は、場所がなければ、それを探す
        // 打ち間違いか、値を取る知らない指定。場所を絞ったことにはしない
        if searches {
            from.retain(|t| self.is_there(t));
        }
        let from_input = from.is_empty() && matches!(program, "rg" | "ag" | "ack") && feed.piped;
        let mut places: Vec<Located> = from
            .iter()
            .flat_map(|t| self.cwd.locate(self.locator, t, false))
            .collect();
        if from.is_empty() {
            places = self.here();
        }
        let over = self.over(&places, &excluded);

        let executes = finds && texts.iter().any(|t| executing(t));
        let takes_names = !listed(NAMES_ONLY, program)
            && (feed.xargs || feed.powershell && feed.piped && listed(TAKES_FILES, program));
        // 何の一覧か分からなければ、現在地の下の全部かもしれない
        let fed = takes_names
            && match (was_listed, feed.xargs) {
                (Some(listed), _) => listed,
                (None, true) => self.over(&self.here(), &excluded),
                (None, false) => false,
            };
        let globs = !finds
            && !listed(NAMES_ONLY, program)
            && texts.iter().enumerate().any(|(at, text)| {
                let value = at > 0 && takes_value(texts[at - 1], searches);
                !text.starts_with('-')
                    && !value
                    && text.contains(['*', '?', '['])
                    && self.glob_reaches(text, searches || copies || recurses(), &excluded)
            });
        if ((searches || copies) && over && !from_input && !feed.xargs)
            || (executes && over)
            || fed
            || globs
        {
            hits.push(bulk(BULK));
        }

        self.listed = if finds || searches {
            Some(over && !from_input)
        } else if lists {
            let deep = recurses() || has(&['R'], "--recursive") || has(&[], "/s");
            Some(deep && over)
        } else if matches!(program, "echo" | "printf") {
            Some(false)
        } else if listed(FILTERS, program) {
            was_listed
        } else {
            None
        };
        if from_input {
            self.listed = was_listed;
        }
        self.unclear_rules(program, args, hits);
    }

    /// 道が文字で分からない読み取り。守っている場所が、作業フォルダと重なるときだけ。
    fn unclear_rules(&self, program: &str, args: &[&Word], hits: &mut Vec<RuleHit>) {
        if !listed(READERS, program) {
            return;
        }
        let pattern = listed(TAKES_PATTERN, program)
            && !args
                .iter()
                .any(|w| matches!(w.text.as_str(), "-e" | "-f" | "--regexp"));
        let operands = args.iter().filter(|w| !w.text.starts_with('-'));
        let unclear = operands.skip(usize::from(pattern)).any(|word| {
            // 一重の引用の中は、文字のまま
            !word.raw.starts_with('\'') && {
                let known = self.locator.expand(&word.text);
                self.locator
                    .shell_path(self.cwd.known().next(), &known)
                    .is_none()
                    && known.contains(['$', '`', '%'])
            }
        });
        if unclear && self.locator.is_near_data() {
            hits.push(hit(
                rule::GUARDED_UNCLEAR,
                Verdict::Allow,
                "守っている場所の中を読むか分からない",
            ));
        }
    }

    /// 道を絞らないGitの読み取り。`repositories` は、`--work-tree` などで決めた場所。
    pub(super) fn git_bulk(
        &mut self,
        sub: &str,
        rest: &[&str],
        repositories: &[Located],
        hits: &mut Vec<RuleHit>,
    ) {
        self.listed = None;
        let patch = rest.iter().any(|a| {
            matches!(
                *a,
                "-p" | "-u" | "--patch" | "--cc" | "--patch-with-stat" | "--patch-with-raw"
            ) || a.starts_with("-L")
                || a.starts_with("-U")
                || a.starts_with("--unified")
        });
        let brief = !patch
            && rest.iter().any(|a| {
                let name = a.split('=').next().unwrap_or(a);
                matches!(
                    name,
                    "--stat"
                        | "--shortstat"
                        | "--numstat"
                        | "--dirstat"
                        | "--summary"
                        | "--name-only"
                        | "--name-status"
                        | "--no-patch"
                        | "-s"
                        | "--quiet"
                )
            });
        let reads = match sub {
            "grep" | "archive" | "format-patch" => true,
            "diff" | "show" | "difftool" | "range-diff" => !brief,
            "log" | "whatchanged" | "reflog" | "stash" | "diff-tree" | "diff-index"
            | "diff-files" | "add" | "checkout" | "restore" | "reset" => patch,
            _ => false,
        };
        let lists = brief || matches!(sub, "ls-files" | "ls-tree" | "log");
        if !(reads || lists) {
            return;
        }
        let (before, after) = match rest.iter().position(|a| *a == "--") {
            Some(at) => (&rest[..at], Some(&rest[at + 1..])),
            None => (rest, None),
        };
        let mut words: Vec<&str> = before
            .iter()
            .copied()
            .filter(|a| !a.starts_with('-'))
            .collect();
        // `git show <版>:<道>` は、その一つだけを出す。守っている場所なら、引数の判定が拾う
        let one_file = |a: &&str| a.contains(':') && !a.starts_with(':');
        if sub == "show" && after.is_none() && !words.is_empty() && words.iter().all(one_file) {
            return;
        }
        let takes = before.iter().any(|a| *a == "-e" || *a == "-f");
        if sub == "grep" && !takes && !words.is_empty() {
            words.remove(0);
        }
        // Gitと同じに、版の名前か道かは、その場所があるかで見分ける
        let there = |a: &&str| a.starts_with(':') || self.is_there(a);
        words.retain(there);
        words.extend(after.into_iter().flatten());

        let roots: Vec<PathBuf> = self
            .cwd
            .known()
            .map(|cwd| self.locator.repository(cwd))
            .collect();
        let whole_tree = !matches!(sub, "grep" | "ls-files" | "ls-tree" | "archive");
        let mut out: Vec<PathBuf> = vec![];
        let mut only: Vec<PathBuf> = vec![];
        for word in words {
            let (magic, path) = match word.strip_prefix(':') {
                None => ("", word),
                Some(long) if long.starts_with('(') => {
                    long[1..].split_once(')').unwrap_or((&long[1..], ""))
                }
                Some(short) => {
                    let end = short
                        .find(|c| !matches!(c, '!' | '^' | '/'))
                        .unwrap_or(short.len());
                    (&short[..end], &short[end..])
                }
            };
            let top = magic.contains('/') || magic.contains("top");
            let excludes = magic.contains(['!', '^']) || magic.contains("exclude");
            // Gitの `*` は、下のフォルダにも当たる。除く方では、型の分からないものを数えない
            let glob = path.contains(['*', '?', '[']);
            let kept = match (excludes, glob) {
                (true, true) => match path.strip_suffix("/**").or(path.strip_suffix("/*")) {
                    Some(folder) if !folder.contains(['*', '?', '[']) => folder,
                    _ => continue,
                },
                (_, _) => path,
            };
            let base: Vec<&Path> = match top {
                true => roots.iter().map(PathBuf::as_path).collect(),
                false => self.cwd.known().collect(),
            };
            let kept = if kept.is_empty() { "." } else { kept };
            let found = base
                .iter()
                .flat_map(|base| self.locator.locate_from(Some(base), kept));
            let found = found.filter_map(|place| place.lexical);
            match excludes {
                true => out.extend(found),
                false => only.extend(found),
            }
        }
        if only.is_empty() {
            only = match whole_tree {
                true => roots,
                false => self
                    .here()
                    .into_iter()
                    .filter_map(|place| place.lexical)
                    .collect(),
            };
            only.extend(
                repositories
                    .iter()
                    .filter_map(|place| place.lexical.clone()),
            );
        }
        let over = only.iter().any(|path| {
            self.locator
                .data_roots
                .iter()
                .any(|root| is_within(path, root) && !out.iter().any(|out| is_within(out, root)))
        });
        self.listed = Some(over);
        if reads && over {
            hits.push(bulk(BULK_GIT));
        }
    }
}
