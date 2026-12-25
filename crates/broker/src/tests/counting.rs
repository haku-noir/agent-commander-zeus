//! 一回のpushで起動する `git` の数。PCが混んでいると、一つの起動に1秒ほどかかるので、増えたら落とす。

use acz_workspace_git::tally;

use super::freezing::cage;
use super::granting::{MINE, permit};
use super::recovering::close;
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
    let listed = broker.list(&PushList {
        at: offer.at.clone(),
    });
    assert_eq!(listed.refused, None);
    broker.offer(WHO, offer)
}

#[test]
fn a_push_starts_only_a_few_gits() {
    let place = Place::new();
    let broker = place.broker();
    // 空のリポジトリを作る一回は、初めてのpushだけ
    broker.list(&PushList {
        at: place.main().at,
    });
    place.started();

    assert_eq!(why(&push(&broker, &place.main())), ASKED);
    place.counted("受け付け（新しいブランチ）", 24);
    assert_eq!(broker.deny(place.last(), None), Ok(true));
    permit(&place, &broker, &place.main(), MINE);
    place.started();

    place.commit("src", "a.txt", "二つ目\n");
    assert!(push(&broker, &place.main()).results[0].ok);
    place.counted("受け付けと、許しでの送信（早送り）", 37);

    let key = ["ghp_", &"a7".repeat(18)].concat();
    place.commit("src", "a.txt", &format!("鍵 {key}\n"));
    assert_eq!(why(&push(&broker, &place.main())), ASKED);
    place.counted("受け付け（早送り）", 27);
    assert_eq!(place.allowed(&broker, place.last()), "sent");
    place.counted("許可の後の送信（早送り）", 10);

    place.commit("src", "a.txt", "四つ目\n");
    let mut hook = place.main();
    hook.by_hook = true;
    hook.refs[0].from = place.oid("src", "main");
    assert_eq!(why(&broker.offer(WHO, &hook)), ASKED);
    place.counted("受け付け（フック、早送り）", 22);
}

#[test]
fn a_recovery_starts_only_a_few_gits() {
    let place = Place::new();
    killed_at(&place, "registered");
    let broker = place.broker();
    assert_eq!(broker.recover(RestartKind::Normal), Ok(1));
    close(broker);
    place.counted("検査のやり直し", 6);

    place.sql("UPDATE repositories SET audience = 'private', push_policy = 'confirm'");
    killed_while(&place, "allow", "sent");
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
    place.counted("凍結の場所の調べ", 16);
    broker.before_freeze(&id).unwrap();
    place.counted("凍結の前の調べ", 22);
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
                let key = ["ghp_", &"a7".repeat(18)].concat();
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
                    let (asked, answer) = took(format!("鍵 {key} {at}\n"));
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
