//! エージェントの CLI を、その子孫ごと一つの組に入れて動かす。
//!
//! Windows では、止めた状態で起動し、ジョブに入れてから動かす。動かした後に入れると、その間に
//! 生まれた子がジョブから外れ、強制終了で残るため。ほかの OS では、プロセスグループを使う。

use std::process::{Child, Command};

use serde::{Deserialize, Serialize};

use crate::{PlatformError, imp};

/// プロセスの番号と、OS の返す開始時刻。番号は使い回されるので、両方で見分ける。
///
/// 開始時刻の単位は OS ごとに違う。比べるためだけに使う。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcessId {
    pub pid: u32,
    pub started: i64,
}

/// 起動したプロセスと、その子孫の組。
///
/// 値を捨てると、組の全部が止まる。Windows では、持ち主のプロセスが落ちたときも、OS が止める。
#[derive(Debug)]
pub struct AgentGroup(imp::Group);

impl AgentGroup {
    /// 組の全部を、すぐに止める。終了は待たない。何度呼んでもよい。
    pub fn stop(&self) -> Result<(), PlatformError> {
        self.0.stop()
    }
}

#[derive(Debug)]
pub struct AgentProcess {
    pub child: Child,
    pub id: ProcessId,
    pub group: AgentGroup,
}

/// エージェントの CLI を起動する。返った時点で、組に入って動いている。
/// 途中で失敗したら、起動したものを止めてから誤りを返す。
pub fn spawn_agent(command: &mut Command) -> Result<AgentProcess, PlatformError> {
    let (child, id, group) = imp::spawn_agent(command)?;
    Ok(AgentProcess {
        child,
        id,
        group: AgentGroup(group),
    })
}

/// すぐに終わる補助のプログラムを、子孫ごと止められる形で起動する。もう終わっていれば、組は `None`。
///
/// [`spawn_agent`] は、動かす前に組へ入れるために、PC の全部のスレッドの一覧を取るので、混むと数秒かかる。こちらは、
/// 動かしてから組に入れる。入れる前に生まれた子は外れるので、長く動くものには使わない。持ち主が落ちたときに止めるのは、
/// [`end_children_with_me`] に任せる。
pub fn spawn_helper(command: &mut Command) -> Result<(Child, Option<AgentGroup>), PlatformError> {
    let (child, group) = imp::spawn_helper(command)?;
    Ok((child, group.map(AgentGroup)))
}

/// このプロセスが落ちたら、これから起動するプロセスも、すべて OS に止めさせる。サーバーを始めるときに一度呼ぶ。
///
/// Windows だけで働く。[`spawn_agent`] の組だけでは、起動してから組に入れるまでに落ちたとき、止めた状態の
/// プロセスが残る。ほかの OS では、何もしない。
pub fn end_children_with_me() -> Result<(), PlatformError> {
    imp::end_children_with_me()
}

/// OS の返す開始時刻。動いていないか、調べられなければ `None`。
pub fn process_started_at(pid: u32) -> Option<i64> {
    imp::process_started_at(pid)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    Stopped,
    /// もう動いていないか、同じ番号の別のプロセス。何もしていない。
    NotThere,
}

/// 番号と開始時刻の両方が合うときだけ、子孫ごと止める。
/// 合うかどうかを調べられなければ、止めずに誤りを返す。
pub fn stop_same_process(id: ProcessId) -> Result<StopOutcome, PlatformError> {
    imp::stop_same_process(id)
}

/// Linux の `/proc/<pid>/stat` から、開始時刻（起動からの刻み）を取り出す。
/// 名前の欄には空白も括弧も入り得るので、最後の `)` の後から数える。
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn started_in_stat(stat: &str) -> Option<i64> {
    let (_, rest) = stat.rsplit_once(')')?;
    // 開始時刻は 22 番目。`)` の次が 3 番目。
    rest.split_whitespace().nth(22 - 3)?.parse().ok()
}

/// `ps -o lstart=` の `Wed Dec 23 10:20:30 2026` を、`20261223102030` にする。
#[cfg_attr(any(windows, target_os = "linux"), allow(dead_code))]
pub(crate) fn started_in_lstart(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let words: Vec<&str> = text.split_whitespace().collect();
    let [_, month, day, time, year] = words.as_slice() else {
        return None;
    };
    let month = MONTHS.iter().position(|name| name == month)? as i64 + 1;
    let mut value = year.parse::<i64>().ok()? * 100 + month;
    value = value * 100 + day.parse::<i64>().ok()?;
    let clock: Vec<i64> = time
        .split(':')
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    let [hour, minute, second] = clock.as_slice() else {
        return None;
    };
    Some(((value * 100 + hour) * 100 + minute) * 100 + second)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::is_process_alive;

    const DIR: &str = "ACZ_TEST_TREE_DIR";
    const DEPTH: &str = "ACZ_TEST_TREE_DEPTH";
    const LIMIT: Duration = Duration::from_secs(20);

    /// この試験の実行ファイルを、`depth` 代の子孫を作る木の一員として動かす。
    fn member(dir: &Path, depth: u32) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "agent::tests::tree_member", "--include-ignored"])
            .env(DIR, dir)
            .env(DEPTH, depth.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// 木の一員。番号を書き、次の代を起動して、止められるまで待つ。
    #[test]
    #[ignore = "ほかの試験が、子プロセスとして動かす"]
    fn tree_member() {
        let Some(dir) = std::env::var_os(DIR).map(PathBuf::from) else {
            return;
        };
        let depth: u32 = std::env::var(DEPTH).unwrap().parse().unwrap();
        let _server;
        let mut next = None;
        #[cfg(windows)]
        if depth == 101 {
            // 止めた状態で起動し、組に入れる前に落ちる、サーバーの役。
            use std::os::windows::process::CommandExt;
            const CREATE_SUSPENDED: u32 = 4;
            end_children_with_me().unwrap();
            let mut child = member(&dir, 0);
            let mut child = child.creation_flags(CREATE_SUSPENDED).spawn().unwrap();
            std::fs::write(dir.join("0.tmp"), child.id().to_string()).unwrap();
            std::fs::rename(dir.join("0.tmp"), dir.join("0.pid")).unwrap();
            return drop(child.wait());
        }
        if depth == 100 {
            // サーバーの役。持っている組は、落ちたときに OS が止める。
            _server = spawn_agent(&mut member(&dir, 2)).unwrap();
        } else {
            // 孫は、番号を書くより先に起動する。書いた直後に止められても、漏れがあれば分かる。
            if depth > 0 {
                next = Some(member(&dir, depth - 1).spawn().unwrap());
            }
            let partial = dir.join(format!("{depth}.tmp"));
            std::fs::write(&partial, std::process::id().to_string()).unwrap();
            std::fs::rename(partial, dir.join(format!("{depth}.pid"))).unwrap();
        }
        match next {
            Some(mut child) => drop(child.wait()),
            None => std::thread::sleep(Duration::from_secs(60)),
        }
    }

    fn until(what: &str, mut ready: impl FnMut() -> bool) {
        let end = Instant::now() + LIMIT;
        while !ready() {
            assert!(Instant::now() < end, "{what}を待ちましたが、なりません");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn pids(dir: &Path) -> Vec<u32> {
        (0..=2)
            .filter_map(|n| std::fs::read_to_string(dir.join(format!("{n}.pid"))).ok())
            .map(|text| text.parse().unwrap())
            .collect()
    }

    /// 木の全部が止まり、後から増えもしないこと。
    fn assert_all_gone(dir: &Path) {
        until("全部が止まるの", || {
            pids(dir).iter().all(|pid| !is_process_alive(*pid))
        });
        let before = pids(dir).len();
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(pids(dir).len(), before, "止めた後に、子孫が動いた");
    }

    #[test]
    fn stopping_the_group_stops_every_descendant() {
        let dir = tempfile::tempdir().unwrap();
        let mut agent = spawn_agent(&mut member(dir.path(), 2)).unwrap();
        until("孫まで動くの", || pids(dir.path()).len() == 3);
        assert!(pids(dir.path()).iter().all(|pid| is_process_alive(*pid)));
        assert_eq!(process_started_at(agent.id.pid), Some(agent.id.started));

        agent.group.stop().unwrap();
        agent.child.wait().unwrap();
        assert_all_gone(dir.path());
        agent.group.stop().unwrap();
    }

    #[test]
    fn a_helper_is_stopped_with_its_descendants() {
        let dir = tempfile::tempdir().unwrap();
        let (mut child, group) = spawn_helper(&mut member(dir.path(), 2)).unwrap();
        until("孫まで動くの", || pids(dir.path()).len() == 3);
        group.unwrap().stop().unwrap();
        child.wait().unwrap();
        assert_all_gone(dir.path());
    }

    #[test]
    fn a_descendant_born_just_before_the_stop_does_not_survive() {
        // 起動の途中のいろいろな所で止める。
        for wait in (0..12).map(|n| Duration::from_millis(n * 12)) {
            let dir = tempfile::tempdir().unwrap();
            let mut agent = spawn_agent(&mut member(dir.path(), 2)).unwrap();
            std::thread::sleep(wait);
            drop(agent.group);
            agent.child.wait().unwrap();
            assert_all_gone(dir.path());
        }
        // 孫の番号が出た直後に止める。
        let dir = tempfile::tempdir().unwrap();
        let mut agent = spawn_agent(&mut member(dir.path(), 2)).unwrap();
        until("孫が動くの", || dir.path().join("1.pid").exists());
        agent.group.stop().unwrap();
        agent.child.wait().unwrap();
        assert_all_gone(dir.path());
    }

    /// ACZ-10：組に入れる前に持ち主が落ちても、止めた状態のプロセスを残さない。
    #[cfg(windows)]
    #[test]
    fn acz_10_a_process_not_yet_in_its_group_is_not_left() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = member(dir.path(), 101).spawn().unwrap();
        until("起動するの", || pids(dir.path()).len() == 1);
        let pid = pids(dir.path())[0];
        assert!(is_process_alive(pid));
        server.kill().unwrap();
        server.wait().unwrap();
        let end = Instant::now() + LIMIT;
        while is_process_alive(pid) {
            if Instant::now() > end {
                // 残すと、試験の出力をつかんだままになり、流している側が終わらない
                let _ = crate::kill_process_tree(pid);
                panic!("止めた状態のプロセスが残った");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// ACZ-10：持ち主が強制終了されると、起動したプロセスも、その子孫も止まる。
    #[cfg(windows)]
    #[test]
    fn acz_10_everything_stops_when_the_owner_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = member(dir.path(), 100).spawn().unwrap();
        until("孫まで動くの", || pids(dir.path()).len() == 3);
        server.kill().unwrap();
        server.wait().unwrap();
        assert_all_gone(dir.path());
    }

    #[test]
    fn only_the_same_process_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let mut agent = spawn_agent(&mut member(dir.path(), 2)).unwrap();
        until("孫まで動くの", || pids(dir.path()).len() == 3);

        // 番号は同じでも、開始時刻が違えば別のもの。
        let other = ProcessId {
            started: agent.id.started + 1,
            ..agent.id
        };
        assert_eq!(stop_same_process(other).unwrap(), StopOutcome::NotThere);
        assert!(is_process_alive(agent.id.pid));

        assert_eq!(stop_same_process(agent.id).unwrap(), StopOutcome::Stopped);
        agent.child.wait().unwrap();
        assert_all_gone(dir.path());
        assert_eq!(stop_same_process(agent.id).unwrap(), StopOutcome::NotThere);
    }

    #[test]
    fn a_tree_is_stopped_while_it_is_still_growing() {
        for wait in (0..12).map(|n| Duration::from_millis(n * 12)) {
            let dir = tempfile::tempdir().unwrap();
            let mut agent = spawn_agent(&mut member(dir.path(), 2)).unwrap();
            std::thread::sleep(wait);
            assert_eq!(stop_same_process(agent.id).unwrap(), StopOutcome::Stopped);
            agent.child.wait().unwrap();
            assert_all_gone(dir.path());
        }
    }

    #[test]
    fn a_program_that_is_not_there_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(spawn_agent(&mut Command::new(dir.path().join("none"))).is_err());
        assert_eq!(process_started_at(u32::MAX - 7), None);
    }

    #[test]
    fn start_times_are_read_from_the_text_of_other_systems() {
        let stat = "42 (a b) c) S 1 42 42 0 -1 4194304 1 2 3 4 5 6 7 8 20 0 1 0 98765 10 20";
        assert_eq!(started_in_stat(stat), Some(98765));
        assert_eq!(started_in_stat("42 (a"), None);
        assert_eq!(
            started_in_lstart("Wed Dec 23 10:20:30 2026\n"),
            Some(20_261_223_102_030)
        );
        assert_eq!(
            started_in_lstart("Wed Dec  3 01:02:03 2026"),
            Some(20_261_203_010_203)
        );
        assert_eq!(started_in_lstart("水 12月 23"), None);
    }
}
