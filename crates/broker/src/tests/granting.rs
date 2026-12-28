//! まとめての許しで送る（ACZ-41）。範囲の決まりの組み合わせは、`acz-store` の試験で確かめる。

use std::sync::atomic::{AtomicU64, Ordering};

use acz_store::{IdError, Source};

use super::recovering::{NOTICES, close};
use super::sending::told;
use super::*;

const HOUR: Duration = Duration::from_secs(3600);
pub(super) const MINE: Together = Together {
    length: HOUR,
    every_thread: false,
};
const STATES: &str = "SELECT group_concat(send_state || ifnull(':' || send_why, ''), ' ')
                      FROM approvals WHERE grant_id IS NOT NULL";
/// 許しで送ったpushの、会話への知らせの数。
const TOLD: &str =
    "SELECT count(*) FROM turn_inputs AS i JOIN approvals AS a ON a.id = i.approval_id
                    WHERE a.grant_id IS NOT NULL";
const TWO: [&str; 2] = ["main:refs/heads/main", "main:refs/heads/second"];

/// 試験が進める時計。
#[derive(Clone)]
struct Now(Arc<AtomicU64>);

impl Source for Now {
    fn now_ms(&mut self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    fn random(&mut self) -> Result<[u8; 10], IdError> {
        Ok([0; 10])
    }
}

/// `offer` を1回ずつ許可し、続きをまとめて許す。
pub(super) fn permit(place: &Place, broker: &Broker<Shelf>, offer: &PushOffer, how: Together) {
    let push = place.asked(broker, WHO, offer);
    assert_eq!(broker.allow_together(push, how), Ok(Allowed::Sending));
    assert_eq!(place.ended(push), "sent");
}

impl Place {
    /// `Work:dst.git` への、二つのブランチを許し、その先に新しいコミットを作る。
    pub(super) fn granted(&self) {
        self.ssh();
        self.know_work();
        let broker = self.broker();
        permit(self, &broker, &self.far(&TWO), MINE);
        close(broker);
        std::fs::remove_file(self.at("received")).unwrap();
        self.commit("src", "a.txt", "二つ目\n");
    }

    fn heads(&self) -> [String; 2] {
        ["main", "second"].map(|name| self.oid("dst.git", name))
    }
}

/// 許した範囲なら、検査だけをして送り、成功で答える。会話には、重ねて知らせない
#[test]
fn acz_41_a_push_within_the_grant_goes_after_the_scan() {
    let place = Place::new();
    place.granted();
    let broker = place.broker();
    let head = place.oid("src", "main");
    let answer = broker.offer(WHO, &place.far(&TWO));
    assert!(answer.results.iter().all(|r| r.ok), "{answer:?}");
    assert_eq!((answer.say.as_str(), &answer.unsure), (SENT, &None));
    assert_eq!(place.heads(), [head.clone(), head]);
    assert_eq!(place.one(STATES), "sent sent");
    assert_eq!(
        (place.one(TOLD), place.one(NOTICES)),
        ("0".into(), "0".into())
    );
    assert_eq!(
        std::fs::read_to_string(place.at("received")).unwrap(),
        "x\n"
    );

    // 見つけたものがあれば、範囲の中でも、全部を1回ずつの確認に戻す
    let key = ["ghp_", &"b8".repeat(18)].concat();
    place.commit("src", "a.txt", &format!("鍵 {key}\n"));
    let before = place.heads();
    let answer = broker.offer(WHO, &place.far(&TWO));
    assert_eq!(why(&answer), ASKED);
    assert!(answer.say.contains("a.txt:1") && answer.unsure.is_none());
    // 確認を決めても、まとめての許しは残る
    assert_eq!(broker.deny(place.last(), None), Ok(true));
    place.git("src", &["reset", "-q", "--hard", "HEAD~1"]);
    place.commit("src", "a.txt", "三つ目\n");
    // 範囲の外のブランチが一つでもあれば、範囲の中のものも送らない
    let more = [TWO[0], TWO[1], "main:refs/heads/third"];
    assert_eq!(why(&broker.offer(WHO, &place.far(&more))), ASKED);
    assert_eq!(why(&broker.offer(ThreadId(2), &place.far(&TWO))), ASKED);
    assert_eq!(place.heads(), before);
    let answer = broker.offer(WHO, &place.far(&TWO));
    assert!(answer.results[0].ok, "{answer:?}");
    assert_ne!(place.heads(), before);
    // 同じブランチの、待っていた確認は、取り下げる。別の会話のものは残る
    assert_eq!(place.one(WAITING), "1");
}

/// 調べていない部分があれば、許した範囲の中でも、送らずに確認に出す。場所は、確認の一覧に示す
#[test]
fn acz_32_41_a_part_that_was_not_scanned_is_shown_and_asked_about() {
    let place = Place::new();
    place.granted();
    let broker = place.broker();
    let before = place.heads();
    // 中身が二進のファイルは、調べられない
    place.commit("src", "picture.bin", "\0\u{1}\u{2}\0");
    let answer = broker.offer(WHO, &place.far(&TWO));
    assert_eq!(why(&answer), ASKED);
    assert!(answer.say.contains("picture.bin"), "{answer:?}");
    assert_eq!(place.heads(), before);
}

/// 調べている間に変わったことは、送ると保存する確定の中で効く
#[test]
fn acz_41_what_changes_while_scanning_stops_the_push() {
    type Change = fn(&Place, &Now);
    let changes: [(&str, Change, &str); 6] = [
        ("何もしない", |_, _| {}, ""),
        (
            "切れた",
            |_, now| {
                now.0.fetch_add(3_600_000, Ordering::Relaxed);
            },
            ASKED,
        ),
        (
            "取り消した",
            |place, _| {
                place.sql("UPDATE push_grants SET revoked_at = 'x' WHERE revoked_at IS NULL")
            },
            ASKED,
        ),
        (
            "公開に変えた",
            |place, _| place.sql("UPDATE repositories SET audience = 'public'"),
            ASKED,
        ),
        (
            "禁止した",
            |place, _| place.sql("UPDATE repositories SET push_policy = 'deny'"),
            denied(PushDenied::Forbidden),
        ),
        (
            "凍結した",
            |place, _| place.sql("UPDATE repositories SET frozen_at = 'x'"),
            denied(PushDenied::Frozen),
        ),
    ];
    let place = Place::new();
    for (at, (name, change, wanted)) in changes.into_iter().enumerate() {
        // 検査の途中と、検査が終わって保存する直前
        let point = ["scanning", "scanned"][at % 2];
        let to = format!("dst{at}.git");
        std::fs::create_dir(place.at(&to)).unwrap();
        place.git(&to, &["init", "-q", "--bare", "-b", "main"]);
        let offer = place.offer("src", &format!("../{to}"), &[TWO[0]]);
        place.sql(
            "UPDATE push_grants SET revoked_at = 'x' WHERE revoked_at IS NULL;
             UPDATE repositories SET audience = 'private', push_policy = 'confirm', frozen_at = NULL",
        );
        let now = Now(Arc::new(
            (1_900_000_000_000 + at as u64 * 100_000_000).into(),
        ));
        let broker = place.broker_at(now.clone(), Stop::default());
        permit(&place, &broker, &offer, MINE);
        close(broker);
        let before = place.oid(&to, "main");
        let head = place.commit("src", "a.txt", &format!("{name}\n"));
        let (stop, seen, go) = gate(point);
        let broker = place.broker_at(now.clone(), stop);
        let answer = std::thread::scope(|scope| {
            let running = scope.spawn(|| broker.offer(WHO, &offer));
            seen.recv_timeout(LIMIT).unwrap();
            change(&place, &now);
            drop(go);
            running.join().unwrap()
        });
        let after = place.oid(&to, "main");
        if wanted.is_empty() {
            assert!(answer.results[0].ok, "{name} {answer:?}");
            assert_eq!(after, head);
        } else {
            assert_eq!(why(&answer), wanted, "{name}");
            assert_eq!(after, before, "{name}");
        }
        close(broker);
    }
}

/// 成功と答えるのは、届いたと確かめたときだけ。分からなければ、「送っていない」とも言わない
#[test]
fn only_what_arrived_is_answered_as_sent() {
    for (mode, unsure, states) in [
        ("lost", false, "failed:unreachable failed:unreachable"),
        ("half", true, "unknown:unreachable unknown:unreachable"),
        ("down", false, ""),
    ] {
        let place = Place::new();
        place.granted();
        // 一つのブランチだけが、別のものに動く
        place.git("src", &["checkout", "-q", "-b", "side", "HEAD~1"]);
        let side = place.commit("src", "b.txt", "別の道\n");
        place.git("src", &["push", "-q", "../dst.git", "side:kept"]);
        std::fs::write(place.at("put"), side).unwrap();
        let broker = place.broker();
        place.mode(mode);
        let answer = broker.offer(WHO, &place.far(&TWO));
        assert!(answer.results.iter().all(|r| !r.ok), "{answer:?}");
        assert_eq!(answer.unsure.is_some(), unsure, "{answer:?}");
        assert!(!unsure || !format!("{answer:?}").contains("送っていない"));
        if mode == "down" {
            // 尋ねられないので、調べる前に断る
            assert_eq!(place.one(STATES), "なし");
            continue;
        }
        assert_eq!(place.one(STATES), states);
        assert_eq!(place.one(TOLD), "0");
        assert_eq!(place.one(NOTICES), if unsure { "1" } else { "0" });
        if !unsure {
            continue;
        }
        // 利用者が確かめ直して決まれば、会話にも一度だけ届く。どちらの行からでも、両方が決まる
        place.mode("");
        let head = place.oid("src", "main");
        for name in ["main", "second"] {
            place.git(
                "src",
                &["push", "-q", "-f", "../dst.git", &format!("{head}:{name}")],
            );
        }
        assert_eq!(broker.look_again(place.last()), Ok(Some(SendEnd::Sent)));
        assert_eq!(place.one(STATES), "sent sent");
        assert_eq!(place.one(TOLD), "1");
        assert!(told(&broker, WHO).contains("送り終えた"));
    }
}

/// 待ち切れなければ「まだ分からない」と答え、裏で続け、結果は会話に一度だけ届く
#[test]
fn a_long_send_goes_on_after_the_answer() {
    for point in ["checked", "ended"] {
        let place = Place::new();
        place.granted();
        let (stop, seen, go) = gate(point);
        let limits = Push {
            wait_send: Duration::from_millis(50),
            ..patient()
        };
        let broker = place.broker_with(limits, stop);
        let answer = broker.offer(WHO, &place.far(&TWO));
        assert_eq!(answer.unsure.as_deref(), Some(STILL_SENDING));
        assert!(answer.results.iter().all(|r| !r.ok));
        seen.recv_timeout(LIMIT).unwrap();
        assert_eq!(
            (place.one(STATES), place.one(TOLD)),
            ("sending sending".into(), "0".into())
        );
        drop(go);
        until("送り終えるの", || place.one(STATES) == "sent sent");
        close(broker);
        assert_eq!(place.one(TOLD), "1");
        assert_eq!(
            std::fs::read_to_string(place.at("received")).unwrap(),
            "x\n"
        );
    }
}

/// ACZ-31：許しで送っている途中で落ちても、全部の行が一緒に決まり、二度送らず、会話に一度だけ届く
#[test]
fn acz_31_a_kill_under_a_grant_settles_every_branch_together() {
    std::thread::scope(|all| {
        for (at, mode, wanted, received) in [
            ("scanned", "", "なし", 0),
            ("allowed", "", "failed:not_arrived failed:not_arrived", 0),
            ("held", "after", "sent sent", 1),
            ("ended", "", "sent sent", 1),
        ] {
            all.spawn(move || {
                let place = Place::new();
                place.granted();
                let old = place.heads();
                let head = place.oid("src", "main");
                place.mode(mode);
                killed_while(&place, "granted", at);
                place.mode("");
                let left = if at == "scanned" {
                    "なし"
                } else {
                    "sending sending"
                };
                assert_eq!(place.one(STATES), left, "{at}");
                // 落ちている間に切れても、もう送ると決めたものの結果は変わらない
                place.sql("UPDATE push_grants SET revoked_at = 'x'");
                let broker = place.broker();
                broker.recover(RestartKind::Normal).unwrap();
                until("決まるの", || !place.one(STATES).contains("sending"));
                close(broker);
                assert_eq!(place.one(STATES), wanted, "{at}");
                let now = if wanted.starts_with("sent") {
                    [head.clone(), head]
                } else {
                    old
                };
                assert_eq!(place.heads(), now, "{at}");
                let told = if at == "scanned" { "0" } else { "1" };
                assert_eq!(place.one(TOLD), told, "{at}");
                let count = std::fs::read_to_string(place.at("received"));
                assert_eq!(count.map_or(0, |all| all.lines().count()), received, "{at}");
            });
        }
    });
}

/// 本当に送り先を分ける。登録した別のリポジトリの履歴を混ぜると、片方の許しでは送らない
#[test]
fn a_grant_does_not_carry_another_repository() {
    let place = Place::new();
    let broker = place.broker();
    let offer = place.offer("src", "../dst.git", &[TWO[0]]);
    permit(&place, &broker, &offer, MINE);
    let before = place.oid("dst.git", "main");
    place.repository("own");
    let root = place.commit("own", "own.txt", "別のもの\n");
    place.sql(&format!(
        "INSERT INTO repositories (id, root_commit, audience, push_policy)
         VALUES ('{root}', '{root}', 'private', 'confirm')"
    ));
    place.git("src", &["fetch", "-q", "../own", "main"]);
    let merge = [
        "merge",
        "-q",
        "--allow-unrelated-histories",
        "-m",
        "m",
        "FETCH_HEAD",
    ];
    place.git("src", &merge);
    assert_eq!(why(&broker.offer(WHO, &offer)), ASKED);
    assert_eq!(place.oid("dst.git", "main"), before);
}
