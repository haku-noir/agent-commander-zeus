//! pushの扱い（10章）。小さな範囲のすべての組み合わせで確かめる。

use acz_rules::*;

fn repository(audience: Option<Audience>, policy: Option<PushPolicy>) -> RepositoryRule {
    RepositoryRule {
        audience,
        policy,
        frozen: false,
    }
}

fn branch(name: &str, step: PushStep, granted: bool) -> PushRef {
    let name = name.into();
    PushRef {
        name,
        step,
        granted,
    }
}

/// 非公開のリポジトリの、許した範囲の普通のpush。そのまま送れる。
fn granted() -> PushFacts {
    let rule = repository(Some(Audience::Private), Some(PushPolicy::Confirm));
    PushFacts {
        repositories: Repositories::Found(vec![rule]),
        mixed: false,
        by_hook: false,
        first_host: false,
        refs: vec![branch("refs/heads/main", PushStep::Forward, true)],
        checked: Checked::Clean,
    }
}

fn with(change: impl FnOnce(&mut PushFacts)) -> PushRuling {
    let mut facts = granted();
    change(&mut facts);
    decide_push(&facts)
}

fn found(rules: impl IntoIterator<Item = RepositoryRule>) -> Repositories {
    Repositories::Found(rules.into_iter().collect())
}

const ASK: PushRuling = PushRuling::Ask { needs: Vec::new() };

fn asks(needs: &[PushNeed]) -> PushRuling {
    PushRuling::Ask {
        needs: needs.to_vec(),
    }
}

fn each_case(mut check: impl FnMut(&PushFacts)) {
    use Audience::*;
    use PushStep::*;
    let main = || PushPolicy::Listed(vec!["refs/heads/main".into()]);
    let mut rules = vec![];
    for audience in [None, Some(Public), Some(Private), Some(Local)] {
        for policy in [
            None,
            Some(PushPolicy::Deny),
            Some(main()),
            Some(PushPolicy::Confirm),
        ] {
            for frozen in [false, true] {
                rules.push(RepositoryRule {
                    audience,
                    policy: policy.clone(),
                    frozen,
                });
            }
        }
    }
    let mut places = vec![
        Repositories::Unreadable,
        Repositories::Unidentified,
        found([]),
    ];
    for (at, one) in rules.iter().enumerate() {
        places.push(found([one.clone()]));
        places.extend(
            rules[at..]
                .iter()
                .map(|two| found([two.clone(), one.clone()])),
        );
    }
    let mut refs = vec![vec![]];
    for name in ["refs/heads/main", "refs/tags/v1", "refs/for/main"] {
        for step in [New, Forward, Forced, Delete, Rejected] {
            for granted in [false, true] {
                let one = branch(name, step, granted);
                refs.push(vec![branch("refs/heads/main", Forward, true), one.clone()]);
                refs.push(vec![one]);
            }
        }
    }
    let checks = [
        Checked::NotYet,
        Checked::Clean,
        Checked::Found { seen: false },
        Checked::Found { seen: true },
    ];
    for repositories in &places {
        for refs in &refs {
            for checked in checks {
                for bits in 0..8 {
                    check(&PushFacts {
                        repositories: repositories.clone(),
                        mixed: bits & 1 != 0,
                        by_hook: bits & 2 != 0,
                        first_host: bits & 4 != 0,
                        refs: refs.clone(),
                        checked,
                    });
                }
            }
        }
    }
}

fn rules(facts: &PushFacts) -> &[RepositoryRule] {
    match &facts.repositories {
        Repositories::Found(found) => found,
        _ => &[],
    }
}

#[test]
fn acz_25_a_forbidden_or_frozen_repository_is_always_refused() {
    each_case(|facts| {
        let unknown = !matches!(facts.repositories, Repositories::Found(_));
        let forbidden = rules(facts).iter().any(|r| {
            r.frozen || r.audience == Some(Audience::Local) || r.policy == Some(PushPolicy::Deny)
        });
        if unknown || forbidden {
            let ruling = decide_push(facts);
            assert!(matches!(ruling, PushRuling::Deny(_)), "{facts:?}");
        }
    });
}

#[test]
fn acz_26_41_only_a_granted_clean_and_ordinary_push_goes_without_asking() {
    let mut sent = 0;
    each_case(|facts| {
        if decide_push(facts) != PushRuling::Send {
            return;
        }
        sent += 1;
        let private = |r: &RepositoryRule| r.audience == Some(Audience::Private);
        let ordinary = |r: &PushRef| {
            r.granted
                && r.name.starts_with("refs/heads/")
                && [PushStep::New, PushStep::Forward].contains(&r.step)
        };
        assert!(!rules(facts).is_empty() && rules(facts).iter().all(private));
        assert!(!facts.refs.is_empty() && facts.refs.iter().all(ordinary));
        assert_eq!(facts.checked, Checked::Clean);
        assert!(!facts.mixed && !facts.by_hook && !facts.first_host);
    });
    assert!(sent > 0);
}

/// 許せないpushを許しても、効かない。許せるのは、いつか確認なしで送れるものだけ
#[test]
fn what_can_be_granted_is_what_a_grant_can_send() {
    let mut can = 0;
    each_case(|facts| {
        let mut later = facts.clone();
        later.first_host = false;
        later.checked = Checked::Clean;
        later.refs.iter_mut().for_each(|r| r.granted = true);
        let sent = decide_push(&later) == PushRuling::Send;
        // 禁止と凍結は、許す前に断る
        if !matches!(decide_push(facts), PushRuling::Deny(_)) {
            assert_eq!(may_grant(facts), sent, "{facts:?}");
            can += u32::from(sent);
        }
    });
    assert!(can > 0);
}

#[test]
fn acz_34_an_undecided_audience_is_chosen_before_it_is_allowed() {
    each_case(|facts| {
        let undecided =
            rules(facts).is_empty() || rules(facts).iter().any(|r| r.audience.is_none());
        let public = rules(facts)
            .iter()
            .any(|r| r.audience == Some(Audience::Public));
        match decide_push(facts) {
            PushRuling::Ask { needs } => {
                assert_eq!(needs.contains(&PushNeed::ChooseAudience), undecided);
                let unseen = facts.checked == Checked::Found { seen: false };
                let confirms = needs.contains(&PushNeed::ConfirmFindings);
                assert_eq!(confirms, unseen && (undecided || public), "{facts:?}");
                assert_ne!(facts.checked, Checked::NotYet);
            }
            PushRuling::Inspect => assert_eq!(facts.checked, Checked::NotYet),
            PushRuling::Deny(_) => {}
            PushRuling::Send => assert!(!undecided && !public),
        }
    });
}

/// 10章の表の「1回ずつに戻るとき」を、一つずつ
#[test]
fn a_grant_falls_back_to_asking_once() {
    assert_eq!(decide_push(&granted()), PushRuling::Send);
    assert_eq!(with(|f| f.mixed = true), ASK);
    assert_eq!(with(|f| f.by_hook = true), ASK);
    assert_eq!(with(|f| f.first_host = true), ASK);
    assert_eq!(with(|f| f.checked = Checked::Found { seen: false }), ASK);
    assert_eq!(with(|f| f.refs[0].granted = false), ASK);
    assert_eq!(with(|f| f.refs[0].step = PushStep::Forced), ASK);
    assert_eq!(with(|f| f.refs[0].step = PushStep::Delete), ASK);
    let tag = || branch("refs/tags/v1", PushStep::New, true);
    assert_eq!(with(|f| f.refs = vec![tag()]), ASK);
    // 一つでも外れれば、全部を戻す
    assert_eq!(with(|f| f.refs.push(tag())), ASK);
    // 許した範囲でも、登録した別のリポジトリの履歴が混じれば戻す
    let two = || repository(Some(Audience::Private), Some(PushPolicy::Confirm));
    assert_eq!(with(|f| f.repositories = found([two(), two()])), ASK);
}

/// 許可を待つ間に設定が変わったら、その時の設定で決める
#[test]
fn a_changed_setting_changes_the_answer() {
    use Audience::*;
    let now = |audience, seen| {
        with(|f| {
            f.repositories = found([repository(audience, None)]);
            f.checked = Checked::Found { seen };
        })
    };
    assert_eq!(now(Some(Private), false), ASK);
    assert_eq!(now(Some(Public), false), asks(&[PushNeed::ConfirmFindings]));
    assert_eq!(now(Some(Public), true), ASK);
    assert_eq!(
        now(None, false),
        asks(&[PushNeed::ChooseAudience, PushNeed::ConfirmFindings])
    );
    let local = PushRuling::Deny(PushDenied::Forbidden);
    assert_eq!(now(Some(Local), true), local);
}

#[test]
fn a_push_is_refused_with_the_place_of_the_reason() {
    let deny = PushRuling::Deny;
    let listed = PushPolicy::Listed(vec!["refs/heads/main".into()]);
    let other = branch("refs/heads/other", PushStep::New, true);
    assert_eq!(
        with(|f| {
            f.repositories = found([repository(Some(Audience::Private), Some(listed))]);
            f.refs.push(other.clone());
        }),
        deny(PushDenied::NotListed { at: 1 })
    );
    let late = branch("refs/heads/late", PushStep::Rejected, true);
    assert_eq!(
        with(|f| f.refs.push(late)),
        deny(PushDenied::NotForward { at: 1 })
    );
    let tag = branch("refs/tags/v1", PushStep::Forward, false);
    assert_eq!(
        with(|f| f.refs = vec![tag]),
        deny(PushDenied::NotForward { at: 0 })
    );
    assert_eq!(with(|f| f.refs.clear()), deny(PushDenied::Nothing));
    assert_eq!(with(|f| f.checked = Checked::NotYet), PushRuling::Inspect);
}

/// 番号の代わり。0は「ない」
fn number(n: u8) -> Option<u8> {
    (n > 0).then_some(n)
}

/// ACZ-31：送る直前に、登録したときの番号と違えば送らない。早送りでなければ、強制と登録したものだけを送る
#[test]
fn acz_31_what_is_sent_replaces_only_what_was_registered() {
    use PushStep::*;
    let mut sent = 0;
    for step in [New, Forward, Forced, Delete, Rejected] {
        for (registered, after, now) in (0..64).map(|n| (n / 16, n / 4 % 4, n % 4)) {
            for (asked, tag, forward) in [Some(true), Some(false), None].into_iter().flat_map(|f| {
                [
                    (true, true, f),
                    (true, false, f),
                    (false, true, f),
                    (false, false, f),
                ]
            }) {
                let at = RefNow {
                    registered: asked.then_some(number(registered)),
                    after: number(after),
                    now: number(now),
                };
                let done = check_before_send(step, tag, at, forward);
                if after == now {
                    assert_eq!(done, Ok(false), "もう同じなら、送るものがない");
                    continue;
                }
                if asked && registered != now {
                    assert_eq!(done, Err(SendWhy::Moved), "{step:?} {at:?}");
                }
                if done != Ok(true) || now == 0 {
                    continue;
                }
                sent += 1;
                // 今あるものを替えるのは、登録した番号の置き換えか、早送りだけ
                let replaces = asked && registered == now && [Forced, Delete].contains(&step);
                let forward = forward == Some(true) && !tag && [New, Forward].contains(&step);
                assert!(replaces || forward, "{step:?} {at:?}");
            }
        }
    }
    assert!(sent > 0);
}

/// 届いたと言えるのは、全部が送った番号のときだけ。届いていないと言えるのは、全部が元のままのときだけ
#[test]
fn an_unclear_push_is_settled_only_by_the_whole() {
    let at = |registered: Option<u8>, after: u8, now: u8| RefNow {
        registered: registered.map(number),
        after: number(after),
        now: number(now),
    };
    let (new, old) = (at(Some(1), 2, 2), at(Some(1), 2, 1));
    assert_eq!(arrival(&[new, at(Some(1), 0, 0)]), Arrival::Arrived);
    assert_eq!(arrival(&[old, at(Some(0), 2, 0)]), Arrival::NotArrived);
    assert_eq!(arrival(&[new, old]), Arrival::Unclear);
    assert_eq!(arrival(&[at(Some(1), 2, 3)]), Arrival::Unclear);
    // 初めてのホストで、何かがあれば、前からあったのか分からない
    assert_eq!(arrival(&[at(None, 2, 0)]), Arrival::NotArrived);
    assert_eq!(arrival(&[at(None, 2, 1)]), Arrival::Unclear);
    assert_eq!(arrival(&[at(None, 2, 2)]), Arrival::Arrived);
}
