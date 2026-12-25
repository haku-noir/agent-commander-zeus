//! 番号を尋ねてから、送るものを渡すまでの間、送り先の答えを使い回す（docs/DETAIL.md 10章）。その間に何が変わっても、
//! 送る直前に読み直すので、別の所へは送らず、動いたものを置き換えない。

use super::granting::{MINE, permit};
use super::*;

/// 送り先の番号を尋ねる。
#[track_caller]
pub(super) fn listed(broker: &Broker<Shelf>, offer: &PushOffer) -> Vec<RemoteRef> {
    let at = offer.at.clone();
    let listed = broker.list(&PushList { at });
    assert_eq!(listed.refused, None);
    listed.refs
}

const BEFORE: &str =
    "SELECT subject ->> '$.refs[0].before' FROM approvals ORDER BY id DESC LIMIT 1";
const LEFT: &str = "SELECT send_state || ':' || send_why FROM approvals
                    WHERE send_state <> 'sent' ORDER BY id DESC LIMIT 1";

/// 一度届いていて、続きをまとめて許してあり、送る新しいコミットがある。
fn granted() -> (Place, Broker<Shelf>) {
    let place = Place::new();
    let broker = place.broker();
    permit(&place, &broker, &place.main(), MINE);
    place.commit("src", "a.txt", "二つ目\n");
    (place, broker)
}

impl Place {
    /// ほかの人が、送り先を先に進める。
    fn move_on(&self) -> String {
        self.repository("others");
        self.git("others", &["pull", "-q", "../dst.git", "main"]);
        let other = self.commit("others", "b.txt", "ほかの人\n");
        self.git("others", &["push", "-q", "../dst.git", "main"]);
        other
    }
}

/// 尋ねた後に送り先が動いたら、許しの範囲でも、許可した後でも、送らない
#[test]
fn a_destination_moved_after_the_list_is_never_overwritten() {
    let (place, broker) = granted();
    listed(&broker, &place.main());
    let other = place.move_on();
    let answer = broker.offer(WHO, &place.main());
    assert_eq!((why(&answer), &answer.unsure), (NOT_SENT, &None));
    assert_eq!(place.one(LEFT), "failed:moved");
    assert_eq!(place.oid("dst.git", "main"), other);

    // 許しがなければ確認になり、許可した後に、同じに断る
    let (place, broker) = granted();
    place.sql("UPDATE push_grants SET revoked_at = 'x'");
    let old = place.oid("dst.git", "main");
    listed(&broker, &place.main());
    let other = place.move_on();
    assert_eq!(why(&broker.offer(WHO, &place.main())), ASKED);
    assert_eq!(place.one(BEFORE), old);
    assert_eq!(place.allowed(&broker, place.last()), "failed:moved");
    assert_eq!(place.oid("dst.git", "main"), other);
}

/// 尋ねた後に、手元の送り先が別の所を指すように替わったら、送らない
#[test]
fn a_destination_replaced_after_the_list_gets_nothing() {
    let inside = "Cosmos-Data/main/inside.git";
    for (target, grant) in [("other.git", true), (inside, true), (inside, false)] {
        let place = Place::new();
        std::fs::create_dir(place.at(target)).unwrap();
        place.git(target, &["init", "-q", "--bare", "-b", "main"]);
        place.repository("to");
        let broker = place.broker();
        let offer = place.offer("src", "../to", &["main:refs/heads/x"]);
        permit(&place, &broker, &offer, MINE);
        if !grant {
            place.sql("UPDATE push_grants SET revoked_at = 'x'");
        }
        place.commit("src", "a.txt", "二つ目\n");
        listed(&broker, &offer);
        std::fs::rename(place.at("to/.git"), place.at("old")).unwrap();
        let text = place.at(target).to_string_lossy().replace('\\', "/");
        std::fs::write(place.at("to/.git"), format!("gitdir: {text}\n")).unwrap();
        let answer = broker.offer(WHO, &offer);
        if grant {
            assert_eq!(why(&answer), NOT_SENT);
            assert_eq!(place.one(LEFT), "failed:replaced");
        } else {
            assert_eq!(why(&answer), ASKED);
            assert_eq!(place.allowed(&broker, place.last()), "failed:replaced");
        }
        assert_eq!(place.git(target, &["for-each-ref"]), "");
        // もう一度行えば、今の送り先を見る
        let again = broker.list(&PushList { at: offer.at });
        let wanted = (target == inside).then(|| Refused::InData.to_string());
        assert_eq!(again.refused, wanted);
    }
}

/// 尋ねた後に送り先が動いたら、尋ねた時に同じ番号だったものを「もう届いている」と言わない
#[test]
fn what_was_there_at_the_list_is_not_said_to_have_arrived() {
    let place = Place::new();
    let broker = place.broker();
    place.git("src", &["push", "-q", "../dst.git", "main"]);
    listed(&broker, &place.main());
    assert!(broker.offer(WHO, &place.main()).results[0].ok);
    listed(&broker, &place.main());
    place.move_on();
    let answer = broker.offer(WHO, &place.main());
    assert_eq!(why(&answer), denied(PushDenied::NotForward { at: 0 }));
}

/// 使い回すのは、すぐ後の一回だけ。二度目、時間が過ぎた後、フック、ほかの送り先では、今の番号を読む
#[test]
fn what_was_listed_is_used_only_once_and_soon() {
    let (place, broker) = granted();
    place.sql("UPDATE push_grants SET revoked_at = 'x'");
    let old = place.oid("dst.git", "main");
    let mut forced = place.main();
    forced.refs[0].force = true;
    listed(&broker, &forced);
    let now = place.move_on();
    let mut hook = place.main();
    hook.by_hook = true;
    assert_eq!(why(&broker.offer(WHO, &hook)), ASKED);
    assert_eq!(place.one(BEFORE), now, "フック");
    let mut other = forced.clone();
    other.at.url = "../dst".into();
    assert_eq!(why(&broker.offer(WHO, &other)), ASKED);
    assert_eq!(place.one(BEFORE), now, "書き方の違う送り先");
    assert_eq!(why(&broker.offer(WHO, &forced)), ASKED);
    assert_eq!(place.one(BEFORE), old, "すぐ後");
    assert_eq!(why(&broker.offer(WHO, &forced)), ASKED);
    assert_eq!(place.one(BEFORE), now, "二度目");

    listed(&broker, &forced);
    place.git("dst.git", &["update-ref", "refs/heads/main", &old]);
    broker.0.lately.pass(Duration::from_secs(61));
    assert_eq!(why(&broker.offer(WHO, &forced)), ASKED);
    assert_eq!(place.one(BEFORE), old, "時間が過ぎた後");
}

/// 尋ねた後に短縮を書き換えても、確認に出す送り先と、送る先は同じ
#[test]
fn a_shortcut_changed_after_the_list_does_not_split_what_is_shown_from_what_is_sent() {
    let place = Place::new();
    std::fs::create_dir(place.at("other.git")).unwrap();
    place.git("other.git", &["init", "-q", "--bare", "-b", "main"]);
    let root = place.0.to_string_lossy().replace('\\', "/");
    let name = |to: &str| format!("url.{root}/{to}.insteadOf");
    place.git("src", &["config", &name("dst.git"), "own:it"]);
    let broker = place.broker();
    let offer = place.offer("src", "own:it", &["main:refs/heads/main"]);
    listed(&broker, &offer);
    place.git("src", &["config", "--unset", &name("dst.git")]);
    place.git("src", &["config", &name("other.git"), "own:it"]);
    let push = place.asked(&broker, WHO, &offer);
    let shown = place.one("SELECT remote FROM approvals");
    assert!(shown.ends_with("/dst.git"), "{shown}");
    assert_eq!(place.allowed(&broker, push), "sent");
    assert_eq!(place.git("other.git", &["for-each-ref"]), "");
    assert_eq!(place.oid("dst.git", "main"), place.oid("src", "main"));
}

/// 送る元を読む口を使い回しても、送るのは調べたコミット。元のリポジトリがなくなれば、送らない
#[test]
fn what_was_scanned_is_what_is_sent() {
    for gone in [false, true] {
        let (place, _) = granted();
        let scanned = place.oid("src", "main");
        let old = place.oid("dst.git", "main");
        let (stop, seen, go) = gate("allowed");
        let broker = place.broker_with(patient(), stop);
        let offer = place.main();
        let answer = std::thread::scope(|scope| {
            let running = scope.spawn(|| broker.offer(WHO, &offer));
            seen.recv_timeout(LIMIT).unwrap();
            match gone {
                true => {
                    // 開いているものがあるフォルダは動かせないので、中身だけをなくす
                    let objects = place.at("src/.git/objects");
                    let (two, rest) = scanned.split_at(2);
                    let file = objects.join(two).join(rest);
                    std::fs::rename(&file, place.at("taken")).unwrap();
                }
                false => drop(place.commit("src", "a.txt", "調べていない\n")),
            }
            drop(go);
            running.join().unwrap()
        });
        assert_eq!(answer.results[0].ok, !gone, "{answer:?}");
        let now = place.oid("dst.git", "main");
        assert_eq!(now, if gone { old } else { scanned });
    }
}
