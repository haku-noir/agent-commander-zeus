//! 一回のpushで起動する `git` の数。PCが混んでいると、一つの起動に1秒ほどかかるので、増えたら落とす。

use acz_workspace_git::tally;

use super::freezing::cage;
use super::granting::{MINE, permit};
use super::recovering::close;
use super::reusing::listed;
use super::*;

impl Place {
    /// 前に見た後で起動した `git` の、命令の名前。
    fn started(&self) -> Vec<String> {
        let mine = self.0.file_name().unwrap().to_str().unwrap();
        let all = tally::take(mine).into_iter();
        all.map(|words| {
            let mut words = words.iter();
            while let Some(word) = words.next() {
                match word.as_str() {
                    "-C" | "-c" | "--git-dir" => drop(words.next()),
                    name if name.starts_with('-') => {}
                    name => return name.to_string(),
                }
            }
            String::new()
        })
        .collect()
    }

    /// 起動した数を確かめ、内訳を出す。
    #[track_caller]
    fn counted(&self, what: &str, most: usize) {
        let all = self.started();
        println!("{what}：{} {all:?}", all.len());
        assert_eq!(all.len(), most, "{what} {all:?}");
    }
}

/// Gitが `git push` で行うのと同じに、送り先の番号を尋ねてから、送るものを渡す。
fn push(broker: &Broker<Shelf>, offer: &PushOffer) -> PushAnswer {
    listed(broker, offer);
    broker.offer(WHO, offer)
}

/// 送り先に一度届いていて、続きをまとめて許してあり、新しいコミットがある。初めに `git` を起動する分は、済ませてある
fn going_on(text: &str) -> (Place, Broker<Shelf>) {
    let place = Place::new();
    let broker = place.broker();
    permit(&place, &broker, &place.main(), MINE);
    place.commit("src", "a.txt", text);
    place.started();
    (place, broker)
}

fn with_key() -> String {
    format!("鍵 {}\n", ["ghp_", &"a7".repeat(18)].concat())
}

#[test]
fn a_first_push_starts_only_a_few_gits() {
    let place = Place::new();
    let broker = place.broker();
    // 空のリポジトリを作る一回は、初めてのpushだけ
    let at = place.main().at;
    broker.list(&PushList { at });
    place.started();
    assert_eq!(why(&push(&broker, &place.main())), ASKED);
    place.counted("受け付け（新しいブランチ）", 12);
}

#[test]
fn a_granted_push_starts_only_a_few_gits() {
    let (place, broker) = going_on("二つ目\n");
    assert!(push(&broker, &place.main()).results[0].ok);
    place.counted("受け付けと、許しでの送信（早送り）", 18);
}

#[test]
fn a_push_to_ask_about_starts_only_a_few_gits() {
    let (place, broker) = going_on(&with_key());
    assert_eq!(why(&push(&broker, &place.main())), ASKED);
    place.counted("受け付け（早送り）", 12);
    assert_eq!(place.allowed(&broker, place.last()), "sent");
    place.counted("許可の後の送信（早送り）", 8);
}

#[test]
fn a_push_by_the_hook_starts_only_a_few_gits() {
    let (place, broker) = going_on("二つ目\n");
    let mut hook = place.main();
    hook.by_hook = true;
    hook.refs[0].from = place.oid("src", "main");
    assert_eq!(why(&broker.offer(WHO, &hook)), ASKED);
    place.counted("受け付け（フック、早送り）", 11);
}

/// ブランチの数が増えても、起動する数は増えない
#[test]
fn many_branches_start_no_more_gits() {
    let (place, broker) = going_on("二つ目\n");
    let names = (0..20).map(|at| format!("main:refs/heads/b{at}"));
    let names: Vec<String> = names.collect();
    let mut refs: Vec<&str> = names.iter().map(String::as_str).collect();
    refs.push("main:refs/heads/main");
    // 短く書いた名前を番号に直すのに、もう一回
    let offer = place.offer("src", "../dst.git", &refs);
    place.started();
    assert_eq!(why(&push(&broker, &offer)), ASKED);
    place.counted("受け付け（21のブランチ）", 13);
}

#[test]
fn a_scan_done_again_starts_only_a_few_gits() {
    let place = Place::new();
    killed_at(&place, "registered");
    let broker = place.broker();
    assert_eq!(broker.recover(RestartKind::Normal), Ok(1));
    close(broker);
    place.counted("検査のやり直し", 6);
}

#[test]
fn a_recovery_starts_only_a_few_gits() {
    let place = Place::new();
    let broker = place.broker();
    place.asked(&broker, WHO, &place.main());
    close(broker);
    killed_while(&place, "allow", "sent");
    place.started();
    let broker = place.broker();
    assert_eq!(broker.recover(RestartKind::Normal), Ok(1));
    close(broker);
    place.counted("送信の復旧（届いていた）", 3);
}

#[test]
fn looking_for_what_to_freeze_starts_only_a_few_gits() {
    let Some((place, id)) = cage() else { return };
    let broker = place.broker();
    broker.check_frozen(&id).unwrap();
    place.started();
    // 登録した作業場所と、worktreeが一つ
    broker.check_frozen(&id).unwrap();
    place.counted("凍結の場所の調べ", 6);
    broker.before_freeze(&id).unwrap();
    // 場所ごとに四つ：開く、今の番号、改行などの設定、変更。設定に書いたプログラムを動かさないために、二つ多い
    place.counted("凍結の前の調べ", 14);
}

/// 混んだPCでの、一回のpushの時間。`ACZ_PUSHES_AT_ONCE` 人が、同時に続けてpushする。
///
/// `cargo test -p acz-broker -- --ignored --exact tests::counting::measure --nocapture`
#[test]
#[ignore = "測るときだけ流す"]
fn measure() {
    const EACH: usize = 3;
    let at_once = std::env::var("ACZ_PUSHES_AT_ONCE").map_or(8, |n| n.parse().unwrap());
    let ready = std::sync::Barrier::new(at_once);
    let mut all: Vec<[f64; 2]> = std::thread::scope(|scope| {
        let each = (0..at_once).map(|_| {
            scope.spawn(|| {
                let place = Place::new();
                let broker = place.broker();
                permit(&place, &broker, &place.main(), MINE);
                let offer = place.main();
                let times = (0..EACH).map(|at| {
                    let took = |text: String| {
                        place.commit("src", "a.txt", &text);
                        ready.wait();
                        let begun = Instant::now();
                        let answer = push(&broker, &offer);
                        (begun.elapsed().as_secs_f64(), answer)
                    };
                    let (granted, answer) = took(format!("{at}つ目\n"));
                    assert!(answer.results[0].ok, "{answer:?}");
                    let (asked, answer) = took(format!("{at} {}", with_key()));
                    assert_eq!(why(&answer), ASKED);
                    // 鍵のあるコミットは、送らずに捨てる
                    place.git("src", &["reset", "-q", "--hard", "HEAD~1"]);
                    [asked, granted]
                });
                times.collect::<Vec<_>>()
            })
        });
        let each: Vec<_> = each.collect();
        each.into_iter()
            .flat_map(|one| one.join().unwrap())
            .collect()
    });
    for (at, name) in ["受け付けだけ", "許しでの送信まで"].iter().enumerate() {
        all.sort_by(|a, b| a[at].total_cmp(&b[at]));
        let middle = all[all.len() / 2][at];
        let longest = all[all.len() - 1][at];
        println!("{at_once}人同時、{name}：中央 {middle:.2}秒、最長 {longest:.2}秒");
    }
}
