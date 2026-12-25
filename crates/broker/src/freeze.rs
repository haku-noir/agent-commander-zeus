//! リポジトリの凍結と解除（docs/DETAIL.md 10章、ACZ-35）。印の保存と、OSの書き込みの拒否を組み合わせる。
//!
//! 凍結は、次の順に行う。
//!
//! 1. [`Broker::mark_frozen`]：印と、会話を止める理由を保存する。ここから、pushと実行の規則は、もう効いていて、
//!    会話は次を始めない。
//! 2. サーバーが、応答をやめさせ、CLIが終わるのを待つ。動いているプロセスは、開いているファイルへ書き続けられるため。
//! 3. [`Broker::ban_frozen`]：OSの設定を付ける。
//!
//! 解除（[`Broker::ask_thaw`] と [`Broker::thaw_asked`]）は、OSの設定を外してから、印と理由を消す。どこで落ちても、
//! どちらも残り、[`Broker::mend_frozen`] が、始め直した後に裏で付け直す。
//!
//! 同じリポジトリの付け外しは、一つずつ行う。最後の利用者の操作のとおりになるよう、操作のたびに番号を進め、
//! 後から別の操作があったものは、途中でやめる。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use acz_os_platform::{
    BanError, BanReport, Unreached, WriteBan, ban_writes, check_write_ban, cosmos_places,
    lift_write_ban, write_ban,
};
use acz_rules::ThreadId;
use acz_store::{Applied, ChangeError, Notice, Operation};
use acz_workspace_git::Reading;
use serde_json::json;

use crate::{Books, Broker, Inner};

/// リポジトリごとの、付け外しの順番。
#[derive(Default)]
pub(crate) struct Freezing(Mutex<HashMap<String, Arc<Turn>>>);

#[derive(Default)]
struct Turn {
    /// 付け外しをしている間だけ持つ。
    work: Mutex<()>,
    /// 利用者の操作の番号。DBの口の中でだけ、読み、進める。
    asked: Mutex<u64>,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Freezing {
    fn turn(&self, repository: &str) -> Arc<Turn> {
        lock(&self.0).entry(repository.into()).or_default().clone()
    }

    #[cfg(test)]
    pub(crate) fn asked(&self, repository: &str) -> u64 {
        *lock(&self.turn(repository).asked)
    }
}

/// OSの設定を付けたか、外した結果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FreezeReport {
    /// 行ったか。間に別の操作があって、やめたなら偽。
    pub done: bool,
    /// 手を付けた場所。リポジトリの本体、worktree、`.git` の実体。
    pub places: Vec<PathBuf>,
    /// できなかった場所と、見つからない場所。空なら、全部を終えた。
    pub unreached: Vec<Unreached>,
    /// `unreached` に載せ切れなかった数。
    pub more: u64,
}

/// 頼まれた解除。後から別の操作があれば、行わない。
#[derive(Debug)]
pub struct Thawing {
    repository: String,
    mine: u64,
}

/// 凍結の前に、済ませておくか決めるためのもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeforeFreeze {
    pub places: Vec<PlaceBefore>,
    /// 見つからない場所。凍結はできるが、OSの設定は付かない。
    pub gone: Vec<Unreached>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceBefore {
    pub path: PathBuf,
    /// 保存していない変更のあるファイルの数。作業フォルダでないか、調べられなければ `None`。
    pub unsaved: Option<usize>,
}

/// リポジトリの場所。
#[derive(Default)]
struct Places {
    found: Vec<PathBuf>,
    gone: Vec<Unreached>,
}

impl<B: Books> Broker<B> {
    /// 凍結の前に、本体とworktreeの、保存していない変更を調べる。時間がかかることがある。
    pub fn before_freeze(&self, repository: &str) -> Result<BeforeFreeze, String> {
        let Places { found, gone } = self.0.places(repository)?;
        let places = found.into_iter().map(|path| {
            let reading = Reading::open(&self.0.rooms, &path).ok();
            let here = reading.filter(|here| here.top().is_some_and(|top| real(&top) == path));
            PlaceBefore {
                unsaved: here.and_then(|here| here.unsaved().ok()),
                path: shown(&path),
            }
        });
        Ok(BeforeFreeze {
            places: places.collect(),
            gone,
        })
    }

    /// 凍結の印を保存し、その作業場所を使っている会話を、次を始めないようにする。待っているpushの確認は取り下げ、
    /// まとめての許しは終わる。サーバーが止まりかけていれば `None`
    ///
    /// 会話の応答とCLIが終わってから、[`Self::ban_frozen`] を呼ぶ。
    pub fn mark_frozen(
        &self,
        operation: &Operation<'_>,
        repository: &str,
    ) -> Option<Result<Applied, ChangeError>> {
        let turn = self.0.freezing.turn(repository);
        self.0.books.with(|w| {
            let done = w.freeze_repository(operation, repository)?;
            // 送り直しは、後の操作を追い越さない
            if matches!(done, Applied::First(_)) {
                *lock(&turn.asked) += 1;
            }
            Ok(done)
        })
    }

    /// 凍結したリポジトリに、OSの書き込みの拒否を付け、付いたかを全部見る。凍結していなければ、何もしない。
    ///
    /// 大きなリポジトリでは、数十秒かかる。
    pub fn ban_frozen(&self, repository: &str) -> Result<FreezeReport, String> {
        self.0.ban(repository, true)
    }

    /// 解除を頼まれた。順番だけを決めて、すぐ返す。同じ頼みの送り直しなら、行うことはない。サーバーが止まりかけて
    /// いれば `None`
    pub fn ask_thaw(
        &self,
        operation: &Operation<'_>,
        repository: &str,
    ) -> Option<Result<Option<Thawing>, ChangeError>> {
        let turn = self.0.freezing.turn(repository);
        self.0.books.with(|w| {
            if w.is_frozen(repository)?.is_none() {
                return Err(ChangeError::NotThere("リポジトリ"));
            }
            let done = w.apply(operation, |_| Ok::<_, ChangeError>(vec![]))?;
            Ok(matches!(done, Applied::First(_)).then(|| {
                let mut asked = lock(&turn.asked);
                *asked += 1;
                Thawing {
                    repository: repository.into(),
                    mine: *asked,
                }
            }))
        })
    }

    /// OSの設定を外してから、凍結の印を消す。凍結していなくても、残っている設定を外す。
    ///
    /// 見つからない場所があっても、解除する。二つ目は、続けられるようになった会話。解除しなかったなら空。
    pub fn thaw_asked(&self, thawing: &Thawing) -> Result<(FreezeReport, Vec<ThreadId>), String> {
        let Thawing { repository, mine } = thawing;
        let turn = self.0.freezing.turn(repository);
        let (report, threads) = {
            let _work = lock(&turn.work);
            if self.0.change(|_| Ok(*lock(&turn.asked)))? != *mine {
                return Ok(Default::default());
            }
            let mut report = self.0.each_place(repository, &lift_write_ban)?;
            #[cfg(test)]
            self.0.stop.at("lifted");
            let threads = self.0.change(|w| {
                // 外している間に、利用者がまた凍結したら、印を消さない。設定は、その凍結が付け直す。
                if *lock(&turn.asked) != *mine {
                    return Ok(None);
                }
                w.thaw_repository(repository)?;
                Ok(Some(w.repository_threads(repository)?))
            })?;
            report.done = threads.is_some();
            (report, threads.unwrap_or_default())
        };
        // 重なった場所に、ほかの凍結したリポジトリがあれば、そちらの設定まで外れている。
        for other in self.0.change(|w| Ok(w.frozen_repositories()?))? {
            let places = self.0.places(&other)?.found;
            let touched = |place: &PathBuf| {
                let mut lifted = report.places.iter().map(|lifted| real(lifted));
                lifted.any(|lifted| place.starts_with(&lifted) || lifted.starts_with(place))
            };
            if places.iter().any(touched) {
                self.0.ban(&other, false)?;
            }
        }
        Ok((report, threads))
    }

    /// 本体とworktreeの全部を見て、OSの設定が付いていない場所を返す。変えない。時間がかかる。
    pub fn check_frozen(&self, repository: &str) -> Result<FreezeReport, String> {
        let mut report = self.0.each_place(repository, &check_write_ban)?;
        report.done = true;
        Ok(report)
    }

    /// サーバーを始めたときに呼ぶ。裏で、凍結の印とOSの設定を合わせる。返事は待たせない。
    ///
    /// 見るのは、それぞれの場所の根だけ。足りなければ付け直す。逆に、印がないのに付いていれば、外さずに
    /// 利用者に知らせる。止める向きだけを、自動で行う。
    pub fn mend_frozen(&self) {
        let mine = self.0.clone();
        let named = std::thread::Builder::new().name("acz-freeze".into());
        // 始められなくても、印だけで、pushと実行の規則は効いている。
        let _ = named.spawn(move || mine.mend());
    }
}

impl<B: Books> Inner<B> {
    pub(crate) fn change<T>(
        &self,
        work: impl FnOnce(&mut acz_store::Writer) -> Result<T, ChangeError>,
    ) -> Result<T, String> {
        match self.books.with(work) {
            Some(done) => done.map_err(|why| why.to_string()),
            None => Err("ACZのデータを使えない".into()),
        }
    }

    fn ban(&self, repository: &str, check: bool) -> Result<FreezeReport, String> {
        let turn = self.freezing.turn(repository);
        let _work = lock(&turn.work);
        // 待つ間に解除されていれば、付けない。付けている間の解除は、終わるのを待ってから外す。
        if self.change(|w| Ok(w.is_frozen(repository)?))? != Some(true) {
            return Ok(FreezeReport::default());
        }
        #[cfg(test)]
        self.stop.at("banning");
        let keep: Vec<PathBuf> = [Some(self.data.clone()), cosmos_places().1]
            .into_iter()
            .flatten()
            .collect();
        let mut report = self.each_place(repository, &|place| {
            let mut report = ban_writes(place, &keep)?;
            if check {
                // 付ける前から開いていたフォルダに、その後で作られたものも見つける。
                #[cfg(test)]
                self.stop.at("banned");
                let seen = check_write_ban(place)?;
                let known =
                    |one: &Unreached| report.unreached.iter().any(|two| two.path == one.path);
                let new: Vec<_> = seen
                    .unreached
                    .into_iter()
                    .filter(|one| !known(one))
                    .collect();
                report.unreached.extend(new);
                report.more = report.more.max(seen.more);
            }
            Ok(report)
        })?;
        report.done = true;
        Ok(report)
    }

    /// 見つかった場所のそれぞれに行う。一つができなくても、ほかへ進む。
    fn each_place(
        &self,
        repository: &str,
        act: &dyn Fn(&Path) -> Result<BanReport, BanError>,
    ) -> Result<FreezeReport, String> {
        let Places { found, gone } = self.places(repository)?;
        let mut report = FreezeReport {
            unreached: gone,
            ..FreezeReport::default()
        };
        for place in found {
            match act(&place) {
                Ok(done) => {
                    report.unreached.extend(done.unreached);
                    report.more += done.more;
                }
                Err(why) => report.unreached.push(unreached(&place, why)),
            }
            report.places.push(shown(&place));
        }
        Ok(report)
    }

    /// 登録した作業場所と、そこから見つかる本体、worktree、`.git` の実体。どれも、このリポジトリのものだけ。
    fn places(&self, repository: &str) -> Result<Places, String> {
        let (registered, root) = self.change(|w| {
            let mut places = w.repository_places()?;
            places.retain(|place| place.repository == repository);
            Ok((places, w.repository_root(repository)?))
        })?;
        let mut places = Places::default();
        for place in registered {
            let path = PathBuf::from(place.path);
            if !path.is_dir() {
                places.gone.push(unreached(&path, "フォルダが見つからない"));
                continue;
            }
            let Ok(reading) = Reading::open(&self.rooms, &path) else {
                // Gitとして読めなくなっていても、利用者が登録した場所なので、止める。
                places.found.push(real(&path));
                continue;
            };
            if !is_same(&reading, repository, root.as_deref()) {
                places
                    .gone
                    .push(unreached(&path, "別のリポジトリに替わっている"));
                continue;
            }
            self.around(&reading, &path, &mut places);
        }
        // 中に含まれるものは、外側と一緒に行う。
        places.found.sort();
        let mut outer: Vec<PathBuf> = vec![];
        for place in places.found {
            if !outer.last().is_some_and(|last| place.starts_with(last)) {
                outer.push(place);
            }
        }
        places.found = outer;
        places.gone.sort_by(|a, b| a.path.cmp(&b.path));
        places.gone.dedup_by(|a, b| a.path == b.path);
        Ok(places)
    }

    fn around(&self, reading: &Reading, path: &Path, places: &mut Places) {
        let whole = |path: &Path, reading: &Reading| real(&reading.top().unwrap_or(path.into()));
        places.found.push(whole(path, reading));
        let Ok(common) = reading.common_dir().map(|common| real(&common)) else {
            places
                .gone
                .push(unreached(path, "リポジトリの本体が分からない"));
            return;
        };
        // 本体が別の場所にあるとき（別のリポジトリの中の、部分モジュールなど）は、その実体だけを止める。
        places.found.push(common.clone());
        let Ok(homes) = reading.homes() else {
            places
                .gone
                .push(unreached(path, "worktreeの一覧を読めない"));
            return;
        };
        for home in homes {
            if !home.is_dir() {
                places.gone.push(unreached(&home, "worktreeが見つからない"));
                continue;
            }
            // 一覧は、エージェントが書き換えられる。同じ本体を指しているものだけを、このリポジトリのものとする。
            let there = Reading::open(&self.rooms, &home);
            let there = there
                .ok()
                .filter(|there| there.common_dir().is_ok_and(|other| real(&other) == common));
            match there {
                Some(there) => places.found.push(whole(&home, &there)),
                None => places
                    .gone
                    .push(unreached(&home, "このリポジトリのworktreeではない")),
            }
        }
    }

    fn mend(&self) {
        let Ok(frozen) = self.change(|w| Ok(w.frozen_repositories()?)) else {
            return;
        };
        let mut covered = vec![];
        for repository in &frozen {
            let Ok(places) = self.places(repository) else {
                continue;
            };
            let whole = |place: &PathBuf| {
                // このOSで付けられないなら、付け直しても同じ。
                matches!(
                    write_ban(place),
                    Ok(WriteBan::Whole) | Err(BanError::Unsupported)
                )
            };
            if !places.found.iter().all(whole)
                && let Ok(report) = self.ban(repository, false)
                && report.done
                && !report.unreached.is_empty()
            {
                let many = report.unreached.len() as u64 + report.more;
                let body = json!({ "repository": repository, "unreached": many });
                self.tell("freeze_incomplete", body);
            }
            covered.extend(places.found);
        }
        let Ok(all) = self.change(|w| Ok(w.repository_places()?)) else {
            return;
        };
        for place in all {
            let path = real(Path::new(&place.path));
            let part = covered.iter().any(|frozen| path.starts_with(frozen));
            if part || frozen.contains(&place.repository) {
                continue;
            }
            // 見ている間に、利用者が凍結したかもしれない。
            let left = matches!(write_ban(&path), Ok(WriteBan::Partly | WriteBan::Whole));
            if left && self.change(|w| Ok(w.is_frozen(&place.repository)?)) == Ok(Some(false)) {
                let body = json!({ "repository": place.repository, "place": place.path });
                self.tell("freeze_left", body);
            }
        }
    }

    fn tell(&self, kind: &str, body: serde_json::Value) {
        let notice = Notice {
            kind: kind.into(),
            thread: None,
            body,
            once: None,
        };
        let _ = self.change(|w| Ok(w.tell_user(&notice)?));
    }
}

/// 今そこにあるのが、登録したときのリポジトリか。分からないときは、同じとみなす。
fn is_same(reading: &Reading, repository: &str, root: Option<&str>) -> bool {
    let Some(root) = root else {
        return true;
    };
    let roots = reading.local_tips().and_then(|tips| reading.roots(&tips));
    roots.map_or(true, |roots| {
        let ours = |oid: &acz_workspace_git::Oid| [root, repository].contains(&oid.as_str());
        roots.cut || roots.found.is_empty() || roots.found.iter().any(ours)
    })
}

fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.into())
}

/// 人に見せる形。
fn shown(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => rest.into(),
        _ => path.into(),
    }
}

fn unreached(path: &Path, why: impl ToString) -> Unreached {
    Unreached {
        path: shown(path),
        why: why.to_string(),
    }
}
