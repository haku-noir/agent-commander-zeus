//! 送る途中で落ちた後の復旧。送り先を見るだけで、二度は送らない（ACZ-31、ACZ-48）。

use acz_rules::SendWhy;

use super::sending::told;
use super::*;

const TOLD: &str = "SELECT count(*) FROM turn_inputs WHERE kind = 'push' AND withdrawn_at IS NULL";
pub(super) const NOTICES: &str = "SELECT count(*) FROM notifications WHERE kind = 'push_ended'";
const NOT_ARRIVED: &str = "failed:not_arrived";

/// 裏の係が終わるのを待って、閉じる。別のプロセスが、同じデータを開けるように。
pub(super) fn close(broker: Broker<Shelf>) {
    until("係の終わり", || Arc::strong_count(&broker.0) == 1);
}

/// `Work:dst.git` への、待っている確認を一つ作る。
fn waiting() -> (Place, Ulid) {
    let place = Place::new();
    place.ssh();
    place.know_work();
    let broker = place.broker();
    let push = place.asked(&broker, WHO, &place.far(&["main:refs/heads/main"]));
    close(broker);
    (place, push)
}

impl Place {
    fn recovered(&self) -> Broker<Shelf> {
        let broker = self.broker();
        broker.recover(RestartKind::Normal).unwrap();
        broker
    }

    /// 送り先が、受け取りを始めた数。
    fn received(&self) -> usize {
        std::fs::read_to_string(self.at("received")).map_or(0, |all| all.lines().count())
    }

    fn arrived(&self) -> bool {
        !self.git("dst.git", &["for-each-ref"]).is_empty()
    }

    /// 会話への知らせと、利用者への知らせの数。
    #[track_caller]
    fn told_once(&self, notices: &str) {
        assert_eq!(
            (self.one(TOLD), self.one(NOTICES)),
            ("1".into(), notices.into())
        );
    }
}

/// どこで落ちても、結果は送り先と合い、二度送らず、「送信中」を残さず、知らせは一つだけ届く
#[track_caller]
fn cut(cuts: &[(&str, &str)], mode: &str, wanted: &str, received: usize) {
    let (place, push) = waiting();
    let head = place.oid("src", "HEAD");
    place.mode(mode);
    for (act, at) in cuts {
        killed_while(&place, act, at);
        let left = if *at == "saved" { wanted } else { "sending" };
        assert_eq!(place.state(push), left, "{act} {at}");
    }
    place.mode("");
    // 落ちている間に、元のブランチが動く
    place.commit("src", "a.txt", "後から加えた\n");
    let broker = place.recovered();
    assert_eq!(place.ended(push), wanted, "{cuts:?}");
    assert_eq!(place.arrived(), wanted == "sent", "{cuts:?}");
    if place.arrived() {
        assert_eq!(place.oid("dst.git", "main"), head);
    }
    place.told_once("0");
    let text = told(&broker, WHO);
    let word = if wanted == "sent" {
        "送り終えた"
    } else {
        "届いていなかった"
    };
    assert!(text.contains(word), "{text}");
    // もう一度始め直しても、もう一度許可しても、何も変わらない
    close(broker);
    let broker = place.broker();
    assert_eq!(broker.recover(RestartKind::Normal), Ok(0));
    assert_eq!(broker.look_again(push), Ok(None));
    assert_eq!(broker.allow(push), Ok(Allowed::NotWaiting));
    close(broker);
    assert_eq!(place.state(push), wanted);
    place.told_once("0");
    assert_eq!(place.received(), received, "{cuts:?}");
}

/// 許可を保存する前なら、待っているまま残り、許可し直せる
#[test]
fn acz_31_a_kill_before_the_permission_is_saved_leaves_the_question() {
    let (place, push) = waiting();
    killed_while(&place, "allow", "allowing");
    assert_eq!(
        (place.one(WAITING), place.state(push)),
        ("1".into(), "なし".into())
    );
    let broker = place.recovered();
    assert_eq!((place.one(TOLD), place.received()), ("0".into(), 0));
    assert_eq!(place.allowed(&broker, push), "sent");
    place.told_once("0");
    assert_eq!(place.received(), 1);
}

#[test]
fn acz_31_a_kill_after_the_permission_is_saved_sends_nothing() {
    cut(&[("allow", "allowed")], "", NOT_ARRIVED, 0);
}

#[test]
fn acz_31_a_kill_after_the_check_sends_nothing() {
    cut(&[("allow", "checked")], "", NOT_ARRIVED, 0);
}

#[test]
fn acz_31_a_kill_before_the_other_side_receives_is_not_arrived() {
    cut(&[("allow", "held")], "hold", NOT_ARRIVED, 1);
}

#[test]
fn acz_31_a_kill_after_the_other_side_received_is_sent() {
    cut(&[("allow", "held")], "after", "sent", 1);
}

#[test]
fn acz_31_a_kill_before_the_result_is_saved_is_sent() {
    cut(&[("allow", "sent")], "", "sent", 1);
}

#[test]
fn acz_48_a_kill_around_saving_the_result_tells_once() {
    cut(&[("allow", "ended")], "", "sent", 1);
    cut(&[("allow", "saved")], "", "sent", 1);
}

#[test]
fn acz_31_a_kill_while_recovering_is_recovered_again() {
    let cuts = [
        ("allow", "sent"),
        ("recover", "looking"),
        ("recover", "ended"),
    ];
    cut(&cuts, "", "sent", 1);
}

#[test]
fn acz_48_a_kill_after_recovering_tells_once() {
    let cuts = [
        ("allow", "allowed"),
        ("recover", "settling"),
        ("recover", "saved"),
    ];
    cut(&cuts, "", NOT_ARRIVED, 0);
}

/// 送り先につながらなければ「分からない」とし、利用者が確かめ直すと決まる。知らせは重ならない
#[test]
fn an_unknown_result_is_settled_when_the_person_looks_again() {
    for (at, wanted) in [("sent", "sent"), ("allowed", NOT_ARRIVED)] {
        let (place, push) = waiting();
        killed_while(&place, "allow", at);
        place.mode("down");
        let broker = place.recovered();
        assert_eq!(place.ended(push), "unknown:unreachable");
        assert!(told(&broker, WHO).contains("分からない"));
        place.told_once("1");
        // まだつながらない
        let unknown = SendEnd::Unknown(Some(SendWhy::Unreachable));
        assert_eq!(broker.look_again(push), Ok(Some(unknown)));
        place.told_once("1");
        // 始め直しても、利用者が選ぶまで見ない
        close(broker);
        place.mode("");
        let broker = place.broker();
        assert_eq!(broker.recover(RestartKind::Normal), Ok(0));
        let end = match wanted {
            "sent" => SendEnd::Sent,
            _ => SendEnd::Failed(SendWhy::NotArrived),
        };
        assert_eq!(broker.look_again(push), Ok(Some(end)));
        assert_eq!(place.state(push), wanted);
        // まだ渡していない知らせが、新しい結果を伝える
        assert!(!told(&broker, WHO).contains("分からない"));
        place.told_once("1");
        assert_eq!(broker.look_again(push), Ok(None));
        assert_eq!(place.received(), usize::from(wanted == "sent"));
    }
}

/// 元のリポジトリがなくなっていても、送り先を見れば決まる
#[test]
fn a_missing_source_does_not_matter() {
    for (at, wanted) in [("sent", "sent"), ("allowed", NOT_ARRIVED)] {
        let (place, push) = waiting();
        killed_while(&place, "allow", at);
        std::fs::rename(place.at("src"), place.at("away")).unwrap();
        place.recovered();
        assert_eq!(place.ended(push), wanted);
    }
}

/// 手元の送り先が別の所へ替わったか、なくなっていれば、そこを見て決めない
#[test]
fn a_replaced_destination_is_not_believed() {
    for by in ["link", "pointer", ""] {
        let place = Place::new();
        let broker = place.broker();
        let push = place.asked(&broker, WHO, &place.main());
        close(broker);
        killed_while(&place, "allow", "sent");
        let to = place.at("dst.git");
        std::fs::rename(&to, place.at("old.git")).unwrap();
        // 空の別のリポジトリ。見て決めると「届いていない」になる
        let other = place.at("other.git");
        std::fs::create_dir(&other).unwrap();
        place.git("other.git", &["init", "-q", "--bare", "-b", "main"]);
        match by {
            "link" => link(&to, &other),
            "pointer" => {
                std::fs::create_dir(&to).unwrap();
                let other = other.to_string_lossy().replace('\\', "/");
                std::fs::write(to.join(".git"), format!("gitdir: {other}\n")).unwrap();
            }
            _ => {}
        }
        let broker = place.recovered();
        assert_eq!(place.ended(push), "unknown:replaced", "{by}");
        place.told_once("1");
        // 元に戻せば、決まる
        if to.exists() {
            std::fs::rename(&to, place.at("replaced")).unwrap();
        }
        std::fs::rename(place.at("old.git"), &to).unwrap();
        assert_eq!(broker.look_again(push), Ok(Some(SendEnd::Sent)));
    }
}

/// 落ちた後も、送り先の側で受け取りが続いていることがある。待つ間に届けば「届いた」、別のものなら「分からない」
#[test]
fn what_arrives_while_looking_is_seen() {
    for (from, wanted) in [("main", "sent"), ("side", "unknown")] {
        let (place, push) = waiting();
        killed_while(&place, "allow", "allowed");
        place.git("src", &["checkout", "-q", "-b", "side"]);
        place.commit("src", "b.txt", "ほかの人\n");
        let (stop, seen, go) = gate("settling");
        let broker = place.broker_with(patient(), stop);
        assert_eq!(broker.recover(RestartKind::CrashedTwice), Ok(1));
        seen.recv_timeout(LIMIT).unwrap();
        place.git(
            "src",
            &["push", "-q", "../dst.git", &format!("{from}:main")],
        );
        drop(go);
        assert_eq!(place.ended(push), wanted);
    }
}

/// 送り先が答えなくても、始まりを待たせず、ほかのpushも受けられる。上限を過ぎたら「分からない」
#[test]
fn a_silent_destination_does_not_hold_the_start() {
    let (place, push) = waiting();
    killed_while(&place, "allow", "sent");
    place.mode("slow");
    // 答えるのは、`go` を置いた後だけ。待たせるなら、ここから戻らない
    let broker = place.recovered();
    until("尋ねるの", || place.at("reached").exists());
    let offer = place.offer("src", "../dst.git", &["main:refs/heads/x"]);
    assert_eq!(why(&broker.offer(ThreadId(2), &offer)), ASKED);
    // 送っている途中のものは、もう一度確かめる対象ではない
    assert_eq!(broker.look_again(push), Ok(None));
    assert_eq!(place.state(push), "sending");
    std::fs::write(place.at("go"), "").unwrap();
    assert_eq!(place.ended(push), "sent");

    let (place, push) = waiting();
    killed_while(&place, "allow", "sent");
    place.mode("slow");
    let limits = Push {
        ask_remote: Duration::from_secs(1),
        ..patient()
    };
    let broker = place.broker_with(limits, Stop::default());
    assert_eq!(broker.recover(RestartKind::Normal), Ok(1));
    assert_eq!(place.ended(push), "unknown:too_long");
    place.told_once("1");
}

/// 初めてのホストでは、前の番号を知らない。「ない」なら届いていないと言え、別のものがあれば分からない
#[test]
fn a_first_host_has_no_former_number() {
    for (there, wanted) in [(false, NOT_ARRIVED), (true, "unknown")] {
        let place = Place::new();
        place.ssh();
        place.git("src", &["push", "-q", "../dst.git", "main:kept"]);
        if there {
            place.git("src", &["push", "-q", "../dst.git", "main"]);
        }
        place.commit("src", "a.txt", "二つ目\n");
        let broker = place.broker();
        let offer = place.far(&["main:refs/heads/main"]);
        let push = place.asked(&broker, WHO, &offer);
        close(broker);
        killed_while(&place, "allow", "allowed");
        let broker = place.recovered();
        assert_eq!(place.ended(push), wanted);
        // 番号を見て決めたら、知っているホストになる
        let listed = broker.list(&PushList { at: offer.at });
        assert_eq!(listed.refs.is_empty(), there, "{listed:?}");
    }
}

/// 片付けた会話には入れず、利用者に一度だけ知らせる
#[test]
fn a_push_recovered_for_an_archived_talk_reaches_the_person() {
    let (place, push) = waiting();
    killed_while(&place, "allow", "sent");
    place.sql("UPDATE threads SET archived_at = 'x' WHERE id = printf('%026d', 1)");
    let broker = place.recovered();
    assert_eq!(place.ended(push), "sent");
    close(broker);
    close(place.recovered());
    assert_eq!(
        (place.one(TOLD), place.one(NOTICES)),
        ("0".into(), "1".into())
    );
}

/// 名前を消してあるものは、送り先を見ても決められない。ほかのpushは、いつもどおり決まる
#[test]
fn an_erased_name_is_unknown_and_does_not_stop_the_others() {
    let (place, first) = waiting();
    let broker = place.broker();
    let offer = place.far(&["main:refs/heads/second"]);
    let second = place.asked(&broker, WHO, &offer);
    close(broker);
    killed_while(&place, "allow", "allowed");
    let sending =
        "UPDATE approvals SET state = 'allowed', decided_at = 'x', send_state = 'sending'";
    place.sql(&format!("{sending} WHERE id = '{first}'"));
    place.sql(
        "BEGIN; INSERT INTO erase_gate DEFAULT VALUES;
         UPDATE approvals SET subject = replace(subject, 'second', '［消去］');
         DELETE FROM erase_gate; COMMIT",
    );
    let broker = place.recovered();
    assert_eq!(place.ended(first), NOT_ARRIVED);
    assert_eq!(place.ended(second), "unknown");
    assert_eq!(broker.look_again(second), Ok(Some(SendEnd::Unknown(None))));
}

/// 控えから戻したときは、分からないものも見る。まだ分からなければ、一度だけ知らせる
#[test]
fn after_a_restore_the_unknown_ones_are_looked_at() {
    for (mode, wanted, notices) in [("", "sent", "0"), ("down", "unknown:unreachable", "1")] {
        let (place, push) = waiting();
        killed_while(&place, "allow", "sent");
        place.sql("UPDATE approvals SET send_state = 'unknown'");
        place.mode(mode);
        for _ in 0..2 {
            let broker = place.broker();
            broker.recover(RestartKind::Restored).unwrap();
            until("見終えるの", || place.state(push) == wanted);
            close(broker);
        }
        place.told_once(notices);
    }
}
