//! 許可の後の送信。`ssh` の代わりに、このPCの中だけで動く台本を使う。

use acz_rules::TurnNo;
use acz_store::Ulid;

use super::*;

const STATE: &str = "SELECT send_state || ifnull(':' || send_why, '') FROM approvals WHERE id = ";

impl Place {
    /// 最後の確認の番号。
    pub(super) fn last(&self) -> Ulid {
        self.one("SELECT max(id) FROM approvals").parse().unwrap()
    }

    pub(super) fn state(&self, push: Ulid) -> String {
        self.one(&format!("{STATE}'{push}'"))
    }

    /// リポジトリを非公開と決める。見つけたものがあっても、許可できる。
    fn private(&self) {
        self.sql("UPDATE repositories SET audience = 'private', push_policy = 'confirm'");
    }

    /// 確認を求める。番号を返す。
    pub(super) fn asked(&self, broker: &Broker<Shelf>, who: ThreadId, offer: &PushOffer) -> Ulid {
        assert_eq!(why(&broker.offer(who, offer)), ASKED);
        self.private();
        self.last()
    }

    /// 許可して、終わるまで待つ。
    pub(super) fn allowed(&self, broker: &Broker<Shelf>, push: Ulid) -> String {
        assert_eq!(broker.allow(push), Ok(Allowed::Sending));
        self.ended(push)
    }

    pub(super) fn ended(&self, push: Ulid) -> String {
        until("送り終えるの", || self.state(push) != "sending");
        self.state(push)
    }

    pub(super) fn oid(&self, at: &str, name: &str) -> String {
        self.git(at, &["rev-parse", name])
    }

    /// `Work:<場所>` で届く送り先。命令は `mode` のファイルで変える。受け取りを始めた数を `received` に残す。
    pub(super) fn ssh(&self) {
        let root = self.0.to_string_lossy().replace('\\', "/");
        let script = r#"#!/bin/sh
for last; do :; done
cd "ROOT" || exit 9
mode=$(cat mode)
unset $(git rev-parse --local-env-vars)
export GIT_CONFIG_GLOBAL="ROOT/none"
# フォルダがなくなったら、待つのをやめる
hold() { : > reached; while [ -e mode ] && [ ! -e go ]; do sleep 0.1; done; }
case "$last" in git-receive-pack*) echo x >> received ;; esac
case "$mode:$last" in
  hold:git-receive-pack*) hold; exit 255 ;;
  after:git-receive-pack*) eval "git ${last#git-}"; hold; exit 255 ;;
  slow:git-upload-pack*) hold ;;
  down:*|lost:git-receive-pack*) exit 255 ;;
  half:git-receive-pack*) git --git-dir dst.git update-ref refs/heads/main "$(cat put)"; exit 255 ;;
esac
eval "git ${last#git-}"
"#;
        std::fs::write(self.at("ssh.sh"), script.replace("ROOT", &root)).unwrap();
        self.mode("");
        let config =
            format!("[core]\n\tsshCommand = sh '{root}/ssh.sh'\n[ssh]\n\tvariant = simple\n");
        std::fs::write(self.at("user"), config).unwrap();
    }

    pub(super) fn mode(&self, mode: &str) {
        std::fs::write(self.at("mode"), mode).unwrap();
    }

    pub(super) fn far(&self, refs: &[&str]) -> PushOffer {
        self.offer("src", "Work:dst.git", refs)
    }

    pub(super) fn know_work(&self) {
        self.sql("INSERT INTO settings VALUES ('push_hosts', '[\"Work\"]', 'x')");
    }
}

/// 会話に届いた、最後の文。
pub(super) fn told(broker: &Broker<Shelf>, who: ThreadId) -> String {
    let inputs = broker
        .0
        .books
        .with(|w| w.turn_inputs(who, TurnNo(2)).unwrap());
    let last = inputs.unwrap().pop().expect("何も届いていない");
    assert_eq!(last.kind, "push");
    last.body.unwrap()
}

/// ACZ-31：登録したコミットを一度だけ送り、結果を会話に届ける。後からブランチが動いても、変わらない
#[test]
fn acz_31_the_registered_commit_is_sent_once() {
    let place = Place::new();
    let broker = place.broker();
    let first = place.oid("src", "HEAD");
    let refs = ["main:refs/heads/main", "main:refs/heads/second"];
    let push = place.asked(&broker, WHO, &place.offer("src", "../dst.git", &refs));
    place.commit("src", "a.txt", "確認の後に加えた\n");
    assert_eq!(place.allowed(&broker, push), "sent");
    for name in ["main", "second"] {
        assert_eq!(place.oid("dst.git", name), first);
    }
    let text = told(&broker, WHO);
    assert!(
        text.contains("送り終えた") && text.contains(&first[..10]),
        "{text}"
    );
    // もう待っていないので、二度は送らない
    assert_eq!(broker.allow(push), Ok(Allowed::NotWaiting));
    assert_eq!(broker.deny(push, None), Ok(false));
    assert_eq!(
        place.one("SELECT count(*) FROM turn_inputs WHERE kind = 'push'"),
        "1"
    );
    // 次は、届いた続きとして分かる。削除も送れる
    let next = place.asked(&broker, WHO, &place.main());
    assert_eq!(place.allowed(&broker, next), "sent");
    let gone = place.asked(
        &broker,
        WHO,
        &place.offer("src", "../dst.git", &[":refs/heads/second"]),
    );
    assert_eq!(place.allowed(&broker, gone), "sent");
    let left = place.git("dst.git", &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(left, "refs/heads/main");
}

#[test]
fn a_denied_push_is_told_with_its_reason() {
    let place = Place::new();
    let broker = place.broker();
    let push = place.asked(&broker, WHO, &place.main());
    assert_eq!(broker.deny(push, Some("題を直してから")), Ok(true));
    let text = told(&broker, WHO);
    assert!(
        text.contains("利用者が断った") && text.ends_with("わけ：題を直してから"),
        "{text}"
    );
    assert_eq!(broker.allow(push), Ok(Allowed::NotWaiting));
    assert_eq!(place.git("dst.git", &["for-each-ref"]), "");
}

/// 待つ間に変わった設定は、許可と同じ確定の中で効く
#[test]
fn settings_changed_while_waiting_are_asked_again() {
    let place = Place::new();
    let key = ["ghp_", &"a9".repeat(18)].concat();
    place.commit("src", "a.txt", &format!("鍵 {key}\n"));
    let broker = place.broker();
    let set = |text: &str| place.sql(&format!("UPDATE repositories SET {text}"));
    let push = place.asked(&broker, WHO, &place.main());
    // 非公開なら示すだけでよかったものが、公開に変わると、確かめるまで許可できない
    set("audience = 'public'");
    let confirm = Allowed::Needs(vec![PushNeed::ConfirmFindings]);
    assert_eq!(broker.allow(push), Ok(confirm.clone()));
    set("audience = NULL");
    let both = vec![PushNeed::ChooseAudience, PushNeed::ConfirmFindings];
    assert_eq!(broker.allow(push), Ok(Allowed::Needs(both)));
    assert_eq!(place.one(WAITING), "1");
    // 確かめた印があれば、公開でも送れる
    set("audience = 'public'");
    place.sql(
        "UPDATE approvals SET findings = (SELECT json_group_array(json_set(value, '$.seen', json('true')))
             FROM json_each(findings))",
    );
    assert_eq!(place.allowed(&broker, push), "sent");

    for (change, why) in [
        ("push_policy = 'deny'", PushDenied::Forbidden),
        (
            "audience = 'local', push_policy = 'deny'",
            PushDenied::Forbidden,
        ),
        ("frozen_at = 'x'", PushDenied::Frozen),
        (
            "push_policy = 'listed', push_refs = '[\"refs/heads/main\"]'",
            PushDenied::NotListed { at: 0 },
        ),
    ] {
        set("audience = 'private', push_policy = 'confirm', push_refs = NULL, frozen_at = NULL");
        let push = place.asked(
            &broker,
            WHO,
            &place.offer("src", "../dst.git", &["main:refs/heads/x"]),
        );
        set(change);
        assert_eq!(
            broker.allow(push),
            Ok(Allowed::Refused(denied(why))),
            "{change}"
        );
        assert_eq!(place.one(WAITING), "0");
        assert!(told(&broker, WHO).contains("設定が変わった"));
    }
    assert_eq!(place.git("dst.git", &["for-each-ref", "refs/heads/x"]), "");
}

/// 登録した番号から動いていたら、送らない。確かめた直後に動いても、送り先の側で断られる。強制も同じ
#[test]
fn a_moved_destination_is_never_overwritten() {
    for (refs, point) in [
        ("main:refs/heads/main", "allowed"),
        ("main:refs/heads/main", "checked"),
        ("+main:refs/heads/main", "allowed"),
        ("+main:refs/heads/main", "checked"),
        (":refs/heads/main", "checked"),
    ] {
        let place = Place::new();
        place.git("src", &["push", "-q", "../dst.git", "main"]);
        let base = place.oid("src", "HEAD");
        place.commit("src", "a.txt", "送るもの\n");
        let (stop, seen, go) = gate(point);
        let broker = place.broker_with(patient(), stop);
        let push = place.asked(&broker, WHO, &place.offer("src", "../dst.git", &[refs]));
        assert_eq!(broker.allow(push), Ok(Allowed::Sending));
        seen.recv_timeout(LIMIT).unwrap();
        // ほかの人が、先に送る
        place.git("src", &["checkout", "-q", "-b", "other", &base]);
        let other = place.commit("src", "b.txt", "ほかの人\n");
        place.git("src", &["push", "-q", "../dst.git", "other:main"]);
        drop(go);
        assert_eq!(place.ended(push), "failed:moved", "{refs} {point}");
        assert_eq!(place.oid("dst.git", "main"), other);
        assert!(told(&broker, WHO).contains("動いていた"));
    }
}

/// 別の会話からの、同じブランチへの二つの許可。後の方は断られ、そのわけが、その会話に届く
#[test]
fn of_two_pushes_to_the_same_branch_the_later_is_refused() {
    let place = Place::new();
    let broker = place.broker();
    let one = place.asked(&broker, WHO, &place.main());
    let first = place.oid("src", "HEAD");
    place.git("src", &["checkout", "-q", "--orphan", "side"]);
    place.commit("src", "b.txt", "別のもの\n");
    let offer = place.offer("src", "../dst.git", &["side:refs/heads/main"]);
    let two = place.asked(&broker, ThreadId(2), &offer);
    for push in [one, two] {
        assert_eq!(broker.allow(push), Ok(Allowed::Sending));
    }
    let mut ends = [place.ended(one), place.ended(two)];
    let (winner, loser) = match ends[0] == "sent" {
        true => (first, ThreadId(2)),
        false => (place.oid("src", "side"), WHO),
    };
    ends.sort();
    assert_eq!(ends, ["failed:moved", "sent"]);
    assert_eq!(place.oid("dst.git", "main"), winner);
    assert!(told(&broker, loser).contains("動いていた"));
}

/// 登録の後に、手元の送り先が、リンクか `.git` のファイルで別の所へ差し替わったら、送らない
#[test]
fn a_replaced_destination_gets_nothing() {
    let place = Place::new();
    let broker = place.broker();
    let inside = "Cosmos-Data/main/inside.git";
    for name in ["other.git", inside] {
        std::fs::create_dir(place.at(name)).unwrap();
        place.git(name, &["init", "-q", "--bare", "-b", "main"]);
    }
    for (at, target) in ["other.git", inside].into_iter().enumerate() {
        for pointer in [false, true] {
            let name = format!("to{at}{pointer}");
            place.repository(&name);
            let offer = place.offer("src", &format!("../{name}"), &["main:refs/heads/x"]);
            let push = place.asked(&broker, WHO, &offer);
            if pointer {
                std::fs::rename(place.at(&name).join(".git"), place.at(&format!("old{at}")))
                    .unwrap();
                let text = place.at(target).to_string_lossy().replace('\\', "/");
                std::fs::write(place.at(&name).join(".git"), format!("gitdir: {text}\n")).unwrap();
            } else {
                std::fs::rename(place.at(&name), place.at(&format!("moved{at}"))).unwrap();
                link(&place.at(&name), &place.at(target));
            }
            assert_eq!(
                place.allowed(&broker, push),
                "failed:replaced",
                "{target} {pointer}"
            );
            assert_eq!(place.git(target, &["for-each-ref"]), "");
        }
    }
    // 元のリポジトリがなくなったとき
    let push = place.asked(&broker, WHO, &place.main());
    std::fs::rename(place.at("src"), place.at("away")).unwrap();
    assert_eq!(place.allowed(&broker, push), "failed:gone");
}

/// フック、一緒に送る設定、送り先のフックは、どこに書いてあっても効かない
#[test]
fn nothing_written_in_the_settings_runs_or_adds_to_the_push() {
    let place = Place::new();
    let root = place.0.to_string_lossy().replace('\\', "/");
    let ran = |name: &str| format!("echo x >> '{root}/ran-{name}'");
    let user = format!(
        "[core]\n\thooksPath = {root}/hooks\n[push]\n\tfollowTags = true\n\tpushOption = secret\n\tgpgSign = true\n\
         [hook \"mine\"]\n\tevent = pre-push\n\tevent = reference-transaction\n\tevent = pre-receive\n\
         \tcommand = \"{}\"\n",
        ran("user")
    );
    std::fs::write(place.at("user"), user).unwrap();
    std::fs::create_dir(place.at("hooks")).unwrap();
    for hook in [
        "pre-push",
        "reference-transaction",
        "pre-receive",
        "post-receive",
    ] {
        for folder in ["hooks", "dst.git/hooks"] {
            let name = folder.replace('/', "-");
            std::fs::create_dir_all(place.at(folder)).unwrap();
            let file = place.at(folder).join(hook);
            std::fs::write(&file, format!("#!/bin/sh\n{}\n", ran(&name))).unwrap();
        }
    }
    place.git("dst.git", &["config", "hook.theirs.event", "post-receive"]);
    place.git(
        "dst.git",
        &["config", "hook.theirs.command", &ran("config")],
    );
    place.git("src", &["tag", "-a", "v1", "-m", "x"]);
    let runs = || {
        let all = std::fs::read_dir(&place.0).unwrap();
        let all = all.map(|one| one.unwrap().file_name().into_string().unwrap());
        all.filter(|name| name.starts_with("ran-")).count()
    };
    let broker = place.broker();
    let push = place.asked(&broker, WHO, &place.main());
    assert_eq!(place.allowed(&broker, push), "sent");
    assert_eq!(runs(), 0, "フックが動いた");
    let refs = place.git("dst.git", &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(refs, "refs/heads/main", "タグも送られた");
    // 試験の道具の確かめ：何も打ち消さなければ、送り先のフックは動く
    place.git("src", &["push", "-q", "../dst.git", "main:plain"]);
    assert!(runs() > 0);

    // 送り先と同じ名前のリモートの設定があれば、別の所へ送り得るので、送らない
    let push = place.asked(
        &broker,
        WHO,
        &place.offer("src", "../dst.git", &["v1:refs/tags/v1"]),
    );
    let to = place.one("SELECT remote FROM approvals ORDER BY id DESC LIMIT 1");
    let text = format!("[remote \"{to}\"]\n\tpushurl = {root}/src\n");
    std::fs::write(place.at("user"), text).unwrap();
    assert_eq!(place.allowed(&broker, push), "failed:replaced");
}

/// 初めてのホストでは、送る前に尋ね、早送りだけを送る。見た後は、知っているホストになる
#[test]
fn a_first_host_is_asked_just_before_sending() {
    let zero = "0".repeat(40);
    // 送り先にあるもの、送り方、`--force-with-lease`、結果
    for (there, refs, lease, wanted) in [
        ("", "main:refs/heads/main", "", "sent"),
        ("base", "main:refs/heads/main", "", "sent"),
        ("side", "main:refs/heads/main", "", "failed:not_forward"),
        ("foreign", "main:refs/heads/main", "", "failed:foreign"),
        ("side", "+main:refs/heads/main", "", "failed:moved"),
        ("", "+main:refs/heads/main", "", "sent"),
        (
            "base",
            "main:refs/heads/new",
            "refs/heads/main:base",
            "sent",
        ),
        (
            "base",
            "main:refs/heads/new",
            "refs/heads/main:zero",
            "failed:moved",
        ),
    ] {
        let place = Place::new();
        place.ssh();
        let base = place.oid("src", "HEAD");
        place.git("src", &["checkout", "-q", "-b", "side"]);
        place.commit("src", "b.txt", "別の道\n");
        place.git("src", &["checkout", "-q", "main"]);
        place.commit("src", "a.txt", "二つ目\n");
        match there {
            "" => {}
            "foreign" => {
                place.repository("else");
                place.commit("else", "c.txt", "手元にない\n");
                place.git("else", &["push", "-q", "../dst.git", "main"]);
            }
            "base" => drop(place.git(
                "src",
                &[
                    "push",
                    "-q",
                    "../dst.git",
                    &format!("{base}:refs/heads/main"),
                ],
            )),
            name => drop(place.git(
                "src",
                &["push", "-q", "../dst.git", &format!("{name}:main")],
            )),
        }
        let before = place.git("dst.git", &["for-each-ref"]);
        let broker = place.broker();
        let mut offer = place.far(&[refs]);
        if !lease.is_empty() {
            offer.leases = vec![lease.replace("base", &base).replace("zero", &zero)];
        }
        let push = place.asked(&broker, WHO, &offer);
        assert_eq!(
            place.one("SELECT subject ->> 'first_host' FROM approvals"),
            "1"
        );
        assert_eq!(
            place.allowed(&broker, push),
            wanted,
            "{there} {refs} {lease}"
        );
        let same = place.git("dst.git", &["for-each-ref"]) == before;
        assert_eq!(same, wanted != "sent");
        // もう一度pushすると、今の番号が分かった確認になる
        let known = broker.list(&PushList { at: offer.at });
        assert!(known.say.is_empty() && known.refused.is_none(), "{known:?}");
    }
}

/// 送り先が断ったとき。相手の文は、どこにも残さない
#[test]
fn what_the_other_side_says_is_not_kept() {
    let place = Place::new();
    place.ssh();
    place.know_work();
    std::fs::create_dir_all(place.at("dst.git/hooks")).unwrap();
    let hook = "#!/bin/sh\necho 'found ghp_VeryLongSecret in a.txt' >&2\nexit 1\n";
    std::fs::write(place.at("dst.git/hooks/pre-receive"), hook).unwrap();
    let broker = place.broker();
    let push = place.asked(&broker, WHO, &place.far(&["main:refs/heads/main"]));
    assert_eq!(place.allowed(&broker, push), "failed:refused");
    assert!(told(&broker, WHO).contains("受け取らなかった"));
    let secret = b"VeryLongSecret";
    for name in ["acz.sqlite3", "acz.sqlite3-wal"] {
        let data = std::fs::read(place.data().sky().join(name)).unwrap_or_default();
        assert!(!data.windows(secret.len()).any(|w| w == secret), "{name}");
    }
}

/// つながらない、途中で切れた、のとき。送り先を見て、届いた、届いていない、分からない、に分ける
#[test]
fn a_lost_connection_is_settled_by_looking() {
    for (mode, put, wanted) in [
        ("lost", "", "failed:unreachable"),
        ("half", "main", "sent"),
        ("half", "side", "unknown:unreachable"),
    ] {
        let place = Place::new();
        place.ssh();
        place.know_work();
        place.git("src", &["push", "-q", "../dst.git", "main"]);
        place.git("src", &["checkout", "-q", "-b", "side"]);
        place.commit("src", "b.txt", "別の道\n");
        place.git("src", &["push", "-q", "../dst.git", "side"]);
        place.git("src", &["checkout", "-q", "main"]);
        let new = place.commit("src", "a.txt", "二つ目\n");
        // 番号だけを、先に渡しておく
        place.git("src", &["push", "-q", "../dst.git", "main:kept"]);
        let put = if put == "main" {
            new
        } else {
            place.oid("src", "side")
        };
        std::fs::write(place.at("put"), put).unwrap();
        let broker = place.broker();
        let push = place.asked(&broker, WHO, &place.far(&["main:refs/heads/main"]));
        place.mode(mode);
        assert_eq!(place.allowed(&broker, push), wanted, "{mode}");
        let notices = "SELECT count(*) FROM notifications WHERE kind = 'push_ended'";
        let unknown = wanted.starts_with("unknown");
        assert_eq!(place.one(notices), if unknown { "1" } else { "0" });
        assert_eq!(told(&broker, WHO).contains("分からない"), unknown);
    }
    // 送る前から、つながらない
    let place = Place::new();
    place.ssh();
    place.know_work();
    let broker = place.broker();
    let push = place.asked(&broker, WHO, &place.far(&["main:refs/heads/main"]));
    place.mode("down");
    assert_eq!(place.allowed(&broker, push), "failed:unreachable");
}

/// 片付けた会話には入れず、利用者に知らせる。止めてある会話では、待ちに入る
#[test]
fn the_result_reaches_a_stopped_talk_but_not_an_archived_one() {
    let place = Place::new();
    let (stop, seen, go) = gate("allowed");
    let broker = place.broker_with(patient(), stop);
    let push = place.asked(&broker, WHO, &place.main());
    assert_eq!(broker.allow(push), Ok(Allowed::Sending));
    seen.recv_timeout(LIMIT).unwrap();
    place.sql("UPDATE threads SET archived_at = 'x' WHERE id = printf('%026d', 1)");
    drop(go);
    assert_eq!(place.ended(push), "sent");
    assert_eq!(
        place.one("SELECT count(*) FROM turn_inputs WHERE kind = 'push'"),
        "0"
    );
    assert_eq!(place.one("SELECT kind FROM notifications"), "push_ended");

    let offer = place.offer("src", "../dst.git", &["main:refs/heads/x"]);
    let push = place.asked(&broker, ThreadId(2), &offer);
    place.sql("INSERT INTO thread_holds (thread_id, reason, at) VALUES (printf('%026d', 2), 'stopped', 'x')");
    assert_eq!(place.allowed(&broker, push), "sent");
    assert!(told(&broker, ThreadId(2)).contains("送り終えた"));
    let waits = "SELECT state FROM turns WHERE thread_id = printf('%026d', 2) AND number = 2";
    assert_eq!(place.one(waits), "waiting");
}
