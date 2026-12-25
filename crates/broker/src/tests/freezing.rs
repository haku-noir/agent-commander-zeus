//! 凍結と解除（ACZ-35）。一時フォルダの中だけに、本当に付ける。残ったときの外し方は、`acz-os-platform` の
//! `README.md`。

use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};

use acz_os_platform::{BanError, WriteBan, ban_writes, lift_write_ban, write_ban};
use acz_store::{Operation, Source};
use serde_json::json;

use super::recovering::close;
use super::sending::told;
use super::*;

const MARK: &str = "SELECT count(*) FROM repositories WHERE frozen_at IS NOT NULL";

/// どう終わっても、中の全部から外してから捨てる。
pub(super) struct Cage(Place);

impl Deref for Cage {
    type Target = Place;

    fn deref(&self) -> &Place {
        &self.0
    }
}

impl Drop for Cage {
    fn drop(&mut self) {
        let _ = lift_write_ban(&self.0.0);
    }
}

/// 押すたびに、別の操作になる。
fn pressed<T>(press: impl FnOnce(&Operation<'_>) -> T) -> T {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let count = u64::from(std::process::id()) << 32 | NEXT.fetch_add(1, Ordering::Relaxed);
    let id = Ulid::from_number(u128::from(SystemSource.now_ms()) << 80 | u128::from(count));
    let input = json!({});
    press(&Operation {
        id,
        name: "x",
        caller: "wmh:actor/1",
        input: &input,
    })
}

impl Broker<Shelf> {
    fn freeze(&self, id: &str) -> Result<Vec<ThreadId>, String> {
        let done = pressed(|operation| self.mark_frozen(operation, id));
        done.unwrap().map_err(|why| why.to_string())?;
        self.0.change(|w| Ok(w.repository_threads(id)?))
    }

    pub(super) fn thaw(&self, id: &str) -> Result<(FreezeReport, Vec<ThreadId>), String> {
        let asked = pressed(|operation| self.ask_thaw(operation, id));
        let asked = asked.unwrap().map_err(|why| why.to_string())?;
        self.thaw_asked(&asked.unwrap())
    }
}

impl Place {
    pub(super) fn only_repository(&self) -> String {
        self.one("SELECT id FROM repositories")
    }

    /// 作業場所として登録し、非公開のリポジトリに結び付ける。番号を返す。
    fn register(&self, at: &str, name: &str) -> String {
        let root = self.git(name, &["rev-list", "--max-parents=0", "HEAD"]);
        let path = self.at(name).to_string_lossy().replace('\\', "/");
        self.sql(&format!(
            "INSERT OR IGNORE INTO repositories (id, root_commit, audience, push_policy)
                 SELECT '{root}', '{root}', 'private', 'confirm'
                 WHERE NOT EXISTS (SELECT 1 FROM repositories WHERE id = '{root}');
             INSERT INTO workspaces (id, name, kind, path, path_key, created_at, repository_id)
                 VALUES (printf('%026d', {at}), 'x', 'git', '{path}', '{path}', 'x', '{root}');
             UPDATE threads SET workspace_id = printf('%026d', {at}) WHERE id = printf('%026d', 1)"
        ));
        root
    }

    fn ban_of(&self, name: &str) -> WriteBan {
        write_ban(&self.at(name)).unwrap()
    }

    fn can_write(&self, name: &str) -> bool {
        let file = self.at(name).join("written.txt");
        let done = std::fs::write(&file, "x").is_ok();
        let _ = std::fs::remove_file(file);
        done
    }
}

/// `src` を登録し、worktreeの `wt` を足したもの。このOSで付けられなければ `None`。
pub(super) fn cage() -> Option<(Cage, String)> {
    let cage = Cage(Place::new());
    if let Err(BanError::Unsupported) = write_ban(&cage.at("src")) {
        return None;
    }
    cage.git("src", &["worktree", "add", "-q", "../wt", "-b", "side"]);
    let id = cage.register("5", "src");
    Some((cage, id))
}

fn reasons(report: &FreezeReport) -> Vec<&str> {
    report
        .unreached
        .iter()
        .map(|one| one.why.as_str())
        .collect()
}

/// 印を保存した時からpushを断り、会話を止めた後に、本体とworktreeを止める。解除すると、元へ戻る
#[test]
fn acz_35_a_frozen_repository_is_stopped_in_two_steps() {
    let Some((place, id)) = cage() else { return };
    let broker = place.broker();
    std::fs::write(place.at("wt/half.txt"), "書きかけ").unwrap();
    let before = broker.before_freeze(&id).unwrap();
    let unsaved: Vec<_> = before.places.iter().map(|place| place.unsaved).collect();
    assert_eq!((unsaved, before.gone), (vec![Some(0), Some(1)], vec![]));

    assert_eq!(why(&broker.offer(WHO, &place.main())), ASKED);
    // 使っている会話だけを返す。待っている確認は取り下げて、会話に知らせる
    assert_eq!(broker.freeze(&id), Ok(vec![WHO]));
    assert_eq!(place.one(WAITING), "0");
    assert!(told(&broker, WHO).contains("リポジトリを凍結した"));
    // OSの設定は、まだ付けていない。pushは、もう断る
    assert!(place.can_write("src") && place.can_write("wt"));
    let refused = denied(PushDenied::Frozen);
    assert_eq!(why(&broker.offer(WHO, &place.main())), refused);

    let report = broker.ban_frozen(&id).unwrap();
    assert!(report.done && report.places.len() == 2, "{report:?}");
    assert_eq!(report.unreached, []);
    for name in ["src", "wt", "src/.git"] {
        assert!(!place.can_write(name), "{name}");
    }
    assert_eq!(broker.check_frozen(&id).unwrap().unreached, []);
    // 複製した先からも送れない。書くことは止めない
    std::fs::create_dir(place.at("copy")).unwrap();
    place.git("copy", &["clone", "-q", "../src", "."]);
    assert!(place.can_write("copy"));
    let copied = place.offer("copy", "../dst.git", &["HEAD:refs/heads/x"]);
    assert_eq!(why(&broker.offer(WHO, &copied)), refused);

    let (report, threads) = broker.thaw(&id).unwrap();
    assert!(report.done && report.unreached.is_empty(), "{report:?}");
    assert_eq!(threads, [WHO]);
    assert_eq!(place.one(MARK), "0");
    assert!(place.can_write("src") && place.can_write("wt"));
    assert_eq!(why(&broker.offer(WHO, &place.main())), ASKED);
    // 解除の後に、遅れて付けようとしても、付かない
    assert!(!broker.ban_frozen(&id).unwrap().done);
    assert!(place.can_write("src"));
    assert!(broker.freeze("ない").is_err() && broker.thaw("ない").is_err());
}

/// 付け終えたすぐ後に全部を見て、付いていない所があれば返す
#[test]
fn what_slipped_through_is_told() {
    let Some((place, id)) = cage() else { return };
    let (stop, seen, go) = gate("banned");
    let broker = place.broker_with(patient(), stop);
    broker.freeze(&id).unwrap();
    let report = std::thread::scope(|scope| {
        let ban = scope.spawn(|| broker.ban_frozen(&id).unwrap());
        seen.recv_timeout(LIMIT).unwrap();
        // 一か所だけ、付いていないものにする
        lift_write_ban(&place.at("src/.git/info")).unwrap();
        drop(go);
        ban.join().unwrap()
    });
    let missed: Vec<_> = report.unreached.iter().map(|one| &one.path).collect();
    assert!(!missed.is_empty(), "{report:?}");
    assert!(
        missed
            .iter()
            .all(|path| path.to_string_lossy().contains("info")),
        "{report:?}"
    );
}

/// 場所がなくなっていても、凍結も解除もできる。見つからない場所は、返り値で示す
#[test]
fn missing_places_do_not_block_freezing_or_thawing() {
    let Some((place, id)) = cage() else { return };
    let broker = place.broker();
    std::fs::rename(place.at("wt"), place.at("away")).unwrap();
    for (gone, places, why) in [
        (None, 1, vec!["worktreeが見つからない"]),
        (Some("src"), 0, vec!["フォルダが見つからない"]),
    ] {
        if let Some(name) = gone {
            std::fs::rename(place.at(name), place.at("moved")).unwrap();
        }
        broker.freeze(&id).unwrap();
        for report in [
            broker.ban_frozen(&id).unwrap(),
            broker.check_frozen(&id).unwrap(),
            broker.thaw(&id).unwrap().0,
        ] {
            assert!(report.done, "{report:?}");
            assert_eq!(
                (report.places.len(), reasons(&report)),
                (places, why.clone())
            );
        }
        assert_eq!(place.one(MARK), "0");
    }
}

/// 本体が別のリポジトリの中にあるときは、その実体だけを止める。書き換えられた一覧では、ほかを巻き込まない
#[test]
fn another_repository_is_not_dragged_in() {
    let Some((place, _)) = cage() else { return };
    place.repository("super");
    place.commit("super", "s.txt", "外側\n");
    place.git(
        "super",
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            "../src",
            "sub",
        ],
    );
    place.commit("super", "s.txt", "部分モジュールを足した\n");
    let id = place.register("6", "super/sub");
    // 前の登録は、見つからないものにしておく
    place.sql("UPDATE workspaces SET path = 'none' WHERE id = printf('%026d', 5)");
    // エージェントが、関係のないフォルダを、worktreeとして書き足した
    place.repository("innocent");
    let fake = place.at("super/.git/modules/sub/worktrees/fake");
    std::fs::create_dir_all(&fake).unwrap();
    let to = place
        .at("innocent/.git")
        .to_string_lossy()
        .replace('\\', "/");
    std::fs::write(fake.join("gitdir"), format!("{to}\n")).unwrap();
    std::fs::write(fake.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(fake.join("commondir"), "../..\n").unwrap();

    let broker = place.broker();
    broker.freeze(&id).unwrap();
    let report = broker.ban_frozen(&id).unwrap();
    assert_eq!(report.places.len(), 2, "{report:?}");
    assert!(
        reasons(&report).contains(&"このリポジトリのworktreeではない"),
        "{report:?}"
    );
    assert!(!place.can_write("super/sub") && !place.can_write("super/.git/modules/sub"));
    for name in ["super", "super/.git", "innocent", "innocent/.git"] {
        assert!(place.can_write(name), "{name}");
    }
    place.commit("super", "s.txt", "外側は続けられる\n");
    // 登録した場所が、別のリポジトリに替わっていたら、止めない
    place.sql("UPDATE workspaces SET path = replace(path, 'super/sub', 'super') WHERE id = printf('%026d', 6)");
    broker.thaw(&id).unwrap();
    broker.freeze(&id).unwrap();
    let report = broker.ban_frozen(&id).unwrap();
    assert!(
        reasons(&report).contains(&"別のリポジトリに替わっている"),
        "{report:?}"
    );
    assert!(place.can_write("super"));
}

/// 続けて凍結と解除をしたとき、途中のものと重なっても、最後の操作のとおりになる
#[test]
fn the_last_thing_the_person_did_wins() {
    let Some((place, id)) = cage() else { return };
    let asked = |broker: &Broker<Shelf>| broker.0.freezing.asked(&id);
    // 外している途中で、また凍結した
    let (stop, seen, go) = gate("lifted");
    let broker = place.broker_with(patient(), stop);
    broker.freeze(&id).unwrap();
    broker.ban_frozen(&id).unwrap();
    std::thread::scope(|scope| {
        let thaw = scope.spawn(|| broker.thaw(&id).unwrap());
        seen.recv_timeout(LIMIT).unwrap();
        broker.freeze(&id).unwrap();
        drop(go);
        assert!(!thaw.join().unwrap().0.done);
    });
    assert_eq!(place.one(MARK), "1");
    assert!(broker.ban_frozen(&id).unwrap().done);
    assert_eq!(place.ban_of("src"), WriteBan::Whole);
    close(broker);

    // 付けている途中で、解除した。続けて、また凍結したときは、待っていた解除をやめる
    for again in [false, true] {
        let (stop, seen, go) = gate("banning");
        let broker = place.broker_with(patient(), stop);
        broker.freeze(&id).unwrap();
        std::thread::scope(|scope| {
            let ban = scope.spawn(|| broker.ban_frozen(&id).unwrap());
            seen.recv_timeout(LIMIT).unwrap();
            let thaw = scope.spawn(|| broker.thaw(&id).unwrap());
            until("解除が待つの", || asked(&broker) == 2);
            if again {
                broker.freeze(&id).unwrap();
            }
            drop(go);
            assert!(ban.join().unwrap().done);
            // やめたなら、どこも外していない
            let report = thaw.join().unwrap().0;
            assert_eq!((report.done, report.places.is_empty()), (!again, again));
        });
        let (mark, ban) = match again {
            true => ("1", WriteBan::Whole),
            false => ("0", WriteBan::None),
        };
        assert_eq!((place.one(MARK).as_str(), place.ban_of("src")), (mark, ban));
        assert_eq!(place.can_write("wt"), !again);
        close(broker);
    }
}

/// どこで落ちても、凍結したままになる。始め直すと、待たせずに、裏で付け直す
#[test]
fn a_kill_leaves_it_frozen_and_the_start_mends_it() {
    let Some((place, id)) = cage() else { return };
    for (act, at) in [("ban", "banning"), ("thaw", "lifted")] {
        let broker = place.broker();
        broker.freeze(&id).unwrap();
        close(broker);
        killed_while(&place, act, at);
        assert_eq!(
            (place.one(MARK), place.can_write("src")),
            ("1".into(), true),
            "{act}"
        );

        let (stop, seen, go) = gate("banning");
        let broker = place.broker_with(patient(), stop);
        // 付け直しが止まっていても、返ってきて、pushは断る
        broker.mend_frozen();
        seen.recv_timeout(LIMIT).unwrap();
        let refused = denied(PushDenied::Frozen);
        assert_eq!(why(&broker.offer(WHO, &place.main())), refused);
        assert!(place.can_write("src"), "付け直しを待っていた");
        drop(go);
        until("付け直すの", || Arc::strong_count(&broker.0) == 1);
        assert_eq!(broker.check_frozen(&id).unwrap().unreached, [], "{act}");
        assert!(!place.can_write("src") && !place.can_write("wt"));
        assert_eq!(place.one("SELECT count(*) FROM notifications"), "0");
        close(broker);
    }
}

/// 印がないのに付いているものは、自動では外さず、利用者に知らせる。利用者が解除すれば外れる
#[test]
fn a_ban_without_the_mark_is_only_told() {
    let Some((place, id)) = cage() else { return };
    ban_writes(&place.at("src"), &[]).unwrap();
    let broker = place.broker();
    broker.mend_frozen();
    until("見終えるの", || Arc::strong_count(&broker.0) == 1);
    assert_eq!(place.ban_of("src"), WriteBan::Whole);
    assert_eq!(place.one("SELECT kind FROM notifications"), "freeze_left");
    let told = place.one("SELECT body ->> 'repository' FROM notifications");
    assert_eq!(told, id);
    assert!(broker.thaw(&id).unwrap().0.done);
    assert!(place.can_write("src"));
}

/// 凍結したリポジトリの中にある、別の凍結したリポジトリを解除しても、外側は止まったまま
#[test]
fn thawing_an_inner_repository_keeps_the_outer_frozen() {
    let Some((place, outer)) = cage() else { return };
    place.repository("src/inner");
    place.commit("src/inner", "i.txt", "内側\n");
    let inner = place.register("6", "src/inner");
    let broker = place.broker();
    for id in [&outer, &inner] {
        broker.freeze(id).unwrap();
        assert_eq!(broker.ban_frozen(id).unwrap().unreached, []);
    }
    assert!(broker.thaw(&inner).unwrap().0.done);
    assert_eq!(broker.check_frozen(&outer).unwrap().unreached, []);
    assert!(!place.can_write("src/inner"));
    broker.thaw(&outer).unwrap();
    assert!(place.can_write("src") && place.can_write("src/inner"));
}
