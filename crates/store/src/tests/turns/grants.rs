//! まとめての許し（ACZ-41）。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value;

use super::*;
use crate::{
    Allowing, Applied, Asked, ChangeError, Found, IdError, NewPush, Operation, PushFrom, Reader,
    SendEnd, Source as Clock, Together,
};

const HOUR: Duration = Duration::from_secs(3600);
const START: u64 = 1_900_000_000_000;

#[derive(Clone)]
struct Now(Arc<AtomicU64>);

impl Clock for Now {
    fn now_ms(&mut self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    fn random(&mut self) -> Result<[u8; 10], IdError> {
        Ok([0; 10])
    }
}

/// AとBが応答中。時計は、試験が進める
fn answering_two() -> (Place, Writer, Now) {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    say(&mut writer, B, "始めて");
    answering(&mut writer, B);
    drop(writer);
    let clock = Now(Arc::new(START.into()));
    let writer = Writer::open(&place.root, clock.clone()).unwrap();
    (place, writer, clock)
}

fn push_to(root: &str, refs: &[(&str, &str)]) -> NewPush {
    let each = refs.iter().map(|(name, step)| {
        json!({ "name": name, "step": step, "before": null, "after": format!("c-{name}") })
    });
    NewPush {
        from: PushFrom::Known(root.into()),
        remote: "https://host.example.test/a".into(),
        subject: json!({
            "place": "x", "places": [], "leases": [], "repositories": [root],
            "refs": each.collect::<Vec<_>>(),
            "first_host": false, "by_hook": false, "mixed": false,
        }),
        commits: refs.iter().map(|(name, _)| format!("c-{name}")).collect(),
        deletes: refs.iter().any(|(_, step)| *step == "delete"),
    }
}

fn private(place: &Place, root: &str) {
    place.raw(&format!(
        "INSERT INTO repositories (id, root_commit, audience, push_policy)
         VALUES ('{root}', '{root}', 'private', 'confirm')"
    ));
}

const MAIN: &str = "refs/heads/main";

/// 確認を求め、まとめて許す
fn permit(writer: &mut Writer, root: &str, refs: &[(&str, &str)], how: Together) -> Allowing {
    let asked = writer.ask_push(A, &push_to(root, refs), Some(&[])).unwrap();
    let Asked::New(push) = asked else {
        panic!("{asked:?}")
    };
    let done = writer.allow_push_together(push, how).unwrap();
    if done == Allowing::NotTogether {
        // 待ったまま残る
        assert!(writer.deny_push(push, None).unwrap());
    } else {
        writer.end_push(&[push], SendEnd::Sent, true).unwrap();
    }
    done
}

const MINE: Together = Together {
    length: HOUR,
    every_thread: false,
};

/// 範囲から外す一つのこと
struct Off {
    name: &'static str,
    /// 許した後に、DBか時計を変える
    after: fn(&Place, &Now, &str),
    push: fn(&mut NewPush, &str),
    found: bool,
    who: ThreadId,
    /// 外れたときに、確認ではなく、拒否になる
    denied: bool,
}

fn offs() -> Vec<Off> {
    let same = || Off {
        name: "",
        after: |_, _, _| {},
        push: |_, _| {},
        found: false,
        who: A,
        denied: false,
    };
    let after = |name, after| Off {
        name,
        after,
        ..same()
    };
    let push = |name, push| Off {
        name,
        push,
        ..same()
    };
    fn set(place: &Place, root: &str, what: &str) {
        place.raw(&format!(
            "UPDATE repositories SET {what} WHERE id = '{root}'"
        ));
    }
    vec![
        after("時間が過ぎた", |_, now, _| {
            now.0.fetch_add(3_600_000, Ordering::Relaxed);
        }),
        after("許す前の時刻に戻った", |_, now, _| {
            now.0.fetch_sub(3_600_001, Ordering::Relaxed);
        }),
        after("取り消した", |place, _, _| {
            place.raw("UPDATE push_grants SET revoked_at = 'x' WHERE revoked_at IS NULL");
        }),
        after("公開に変えた", |place, _, root| {
            set(place, root, "audience = 'public'")
        }),
        after("区分を外した", |place, _, root| {
            set(place, root, "audience = NULL")
        }),
        Off {
            denied: true,
            ..after("禁止した", |place, _, root| {
                set(place, root, "push_policy = 'deny'")
            })
        },
        Off {
            denied: true,
            ..after("凍結した", |place, _, root| {
                set(place, root, "frozen_at = 'x'")
            })
        },
        Off {
            denied: true,
            ..after("決めたブランチから外した", |place, _, root| {
                set(
                    place,
                    root,
                    "push_policy = 'listed', push_refs = '[\"refs/heads/no\"]'",
                );
            })
        },
        push("別の送り先", |push, _| push.remote += "b"),
        push("別のブランチ", |push, _| {
            push.subject["refs"][0]["name"] = json!("refs/heads/b")
        }),
        push(
            "タグ",
            |push, _| {
                push.subject["refs"] =
                    json!([{ "name": "refs/tags/main", "step": "new", "after": "c" }])
            },
        ),
        push("強制", |push, _| {
            push.subject["refs"][0]["step"] = json!("forced")
        }),
        push("削除", |push, _| {
            push.subject["refs"][0]["step"] = json!("delete");
            push.deletes = true;
        }),
        push("範囲の外のブランチも一緒", |push, _| {
            let more = json!({ "name": "refs/heads/more", "step": "new", "after": "c" });
            push.subject["refs"].as_array_mut().unwrap().push(more);
        }),
        push("フックで受けた", |push, _| {
            push.subject["by_hook"] = json!(true)
        }),
        push("初めてのホスト", |push, _| {
            push.subject["first_host"] = json!(true)
        }),
        push("別の根が混じる", |push, _| {
            push.subject["mixed"] = json!(true)
        }),
        push(
            "登録した別のリポジトリも当たる",
            |push, root| {
                push.subject["repositories"] = json!([root, "other"]);
            },
        ),
        Off {
            name: "見つけたものがある",
            found: true,
            ..same()
        },
        Off {
            name: "別の会話",
            who: B,
            ..same()
        },
    ]
}

/// ACZ-41：範囲から一つでも外れれば、二つ外れても、何も送らない。どれも外れていなければ送る
#[test]
fn acz_41_nothing_goes_without_asking_outside_the_grant() {
    let (place, mut writer, now) = answering_two();
    private(&place, "other");
    let all = offs();
    let mut cases = vec![vec![]];
    for (at, one) in all.iter().enumerate() {
        cases.push(vec![one]);
        cases.extend(all[at + 1..].iter().map(|two| vec![one, two]));
    }
    for (at, case) in cases.iter().enumerate() {
        let root = format!("r{at}");
        let name: Vec<_> = case.iter().map(|off| off.name).collect();
        now.0
            .store(START + at as u64 * 10_000_000, Ordering::Relaxed);
        private(&place, &root);
        let done = permit(&mut writer, &root, &[(MAIN, "new")], MINE);
        assert!(matches!(done, Allowing::Sending(_)), "{done:?}");
        let mut push = push_to(&root, &[(MAIN, "forward")]);
        let (mut found, mut who) = (vec![], A);
        for off in case {
            (off.after)(&place, &now, &root);
            (off.push)(&mut push, &root);
            who = if off.who == B { B } else { who };
            if off.found {
                let (kind, place) = ("key".into(), "a:1".into());
                found = vec![Found {
                    kind,
                    place,
                    seen: false,
                }];
            }
        }
        let sent = "SELECT count(*) FROM approvals WHERE grant_id IS NOT NULL";
        let asked = writer.ask_push(who, &push, Some(&found)).unwrap();
        match asked {
            Asked::Sending(_) => assert!(case.is_empty(), "{name:?}"),
            Asked::Denied(_) => assert!(case.iter().any(|off| off.denied), "{name:?}"),
            _ => assert!(
                !case.is_empty() && case.iter().all(|off| !off.denied),
                "{name:?}"
            ),
        }
        assert_eq!(place.one(sent), "1", "{name:?}");
    }
    assert_eq!(cases.len(), 1 + 20 + 190);
}

/// ブランチごとの行を同じ確定で保存し、結果も同じ確定で決まる。会話には、一度だけ知らせる
#[test]
fn acz_41_each_branch_has_its_row_and_they_end_together() {
    let (place, mut writer, _) = answering_two();
    private(&place, "r");
    let refs = [(MAIN, "new"), ("refs/heads/b", "new")];
    permit(&mut writer, "r", &refs, MINE);
    let send = |writer: &mut Writer| {
        let refs = [(MAIN, "forward"), ("refs/heads/b", "forward")];
        match writer.ask_push(A, &push_to("r", &refs), Some(&[])).unwrap() {
            Asked::Sending(to) => to,
            other => panic!("{other:?}"),
        }
    };
    let rows = "SELECT group_concat(send_state || ':' || json_array_length(commits), ' ')
                FROM approvals WHERE grant_id IS NOT NULL";
    let told = "SELECT count(*) FROM turn_inputs WHERE kind = 'push'";
    let to = send(&mut writer);
    assert_eq!((to.ids.len(), to.refs.len()), (2, 2));
    assert_eq!(place.one(rows), "sending:1 sending:1");
    // 落ちた後にも、一度に送ったものとして見つかる
    let left = writer.unsettled_pushes().unwrap();
    assert_eq!((left.len(), &left[0].ids), (1, &to.ids));
    assert_eq!(left[0].to.as_ref().unwrap().refs, to.refs);
    // `git push` の答えで伝えたら、会話には入れない
    assert!(writer.end_push(&to.ids, SendEnd::Sent, true).unwrap());
    assert_eq!(
        (place.one(rows), place.one(told)),
        ("sent:1 sent:1".into(), "0".into())
    );

    // 分からないものは、利用者に一度だけ知らせ、決まったら会話にも一度だけ届く
    let to = send(&mut writer);
    for answered in [true, false] {
        writer
            .end_push(&to.ids, SendEnd::Unknown(None), answered)
            .unwrap();
        assert_eq!(place.one(told), "0");
    }
    assert_eq!(place.one("SELECT count(*) FROM notifications"), "1");
    assert!(writer.end_push(&to.ids, SendEnd::Sent, false).unwrap());
    assert_eq!(place.one(told), "1");
    let words = writer
        .turn_inputs(A, TurnNo(2))
        .unwrap()
        .pop()
        .unwrap()
        .body
        .unwrap();
    assert!(
        words.contains("ほか1件") && words.contains("送り終えた"),
        "{words}"
    );
    assert!(!words.contains("許"), "許しの中身を出した: {words}");

    // どの許しで、いつ、何を送ったかが、後から分かる
    drop(writer);
    let grants = Reader::open(&place.root)
        .unwrap()
        .push_grants(None, 10)
        .unwrap();
    assert_eq!(grants.len(), 2);
    for grant in grants {
        assert_eq!(grant.pushes.len(), 2);
        let commit = json!([format!("c-{}", grant.branch)]);
        for push in grant.pushes {
            assert_eq!(push.commits, Some(commit.clone()));
            assert_eq!(
                (push.send_state.as_deref(), push.at.len()),
                (Some("sent"), 24)
            );
        }
    }
}

/// まとめて許せるのは、非公開の一つのリポジトリの、普通のブランチだけ。長さは8時間まで
#[test]
fn only_an_ordinary_private_push_can_be_granted() {
    let (place, mut writer, now) = answering_two();
    private(&place, "r");
    private(&place, "other");
    let long = |hours: u32| Together {
        length: HOUR * hours,
        ..MINE
    };
    let grants = "SELECT count(*) FROM push_grants";
    for (refs, how) in [
        (&[("refs/tags/v1", "new")][..], MINE),
        (&[(MAIN, "forced")], MINE),
        (&[(MAIN, "delete")], MINE),
        (&[(MAIN, "new"), ("refs/tags/v1", "new")], MINE),
        (&[(MAIN, "new")], long(0)),
        (&[(MAIN, "new")], long(9)),
    ] {
        assert_eq!(
            permit(&mut writer, "r", refs, how),
            Allowing::NotTogether,
            "{refs:?}"
        );
    }
    let change: [fn(&mut Value); 3] = [
        |subject| subject["by_hook"] = json!(true),
        |subject| subject["mixed"] = json!(true),
        |subject| subject["repositories"] = json!(["r", "other"]),
    ];
    for change in change {
        let mut push = push_to("r", &[(MAIN, "new")]);
        change(&mut push.subject);
        let Asked::New(id) = writer.ask_push(A, &push, Some(&[])).unwrap() else {
            panic!()
        };
        assert_eq!(
            writer.allow_push_together(id, MINE).unwrap(),
            Allowing::NotTogether
        );
        writer.deny_push(id, None).unwrap();
    }
    place.raw("UPDATE repositories SET audience = 'public'");
    assert_eq!(
        permit(&mut writer, "r", &[(MAIN, "new")], MINE),
        Allowing::NotTogether
    );
    assert_eq!(place.one(grants), "0");
    place.raw("UPDATE repositories SET audience = 'private'");
    now.0.fetch_add(1, Ordering::Relaxed);
    assert!(matches!(
        permit(&mut writer, "r", &[(MAIN, "new")], long(8)),
        Allowing::Sending(_)
    ));
}

fn renew(
    writer: &mut Writer,
    number: u128,
    old: &str,
    how: Together,
) -> Result<Applied, ChangeError> {
    let (input, id) = (json!({}), Ulid::from_number(number << 60));
    let operation = Operation {
        id,
        ..operation(&input)
    };
    writer.renew_push_grant(&operation, old.parse().unwrap(), how)
}

/// 選び直すと、今からの新しい許しになる。取り消したものと切れたものは、選び直せない
#[test]
fn a_grant_is_renewed_widened_and_revoked_by_the_person() {
    let (place, mut writer, now) = answering_two();
    private(&place, "r");
    permit(&mut writer, "r", &[(MAIN, "new")], MINE);
    let list = |now: &Now| {
        let at = crate::id::rfc3339(now.0.load(Ordering::Relaxed));
        let found = Reader::open(&place.root)
            .unwrap()
            .push_grants(Some(&at), 10);
        found.unwrap()
    };
    let first = list(&now).pop().unwrap();
    assert_eq!(first.thread.as_deref(), Some("00000000000000000000000001"));
    let id = |text: &str| text.parse::<Ulid>().unwrap();
    now.0.fetch_add(1_800_000, Ordering::Relaxed);
    let wide = Together {
        length: HOUR * 4,
        every_thread: true,
    };
    let none = Together {
        length: Duration::ZERO,
        ..wide
    };
    let not = |done| matches!(done, Err(ChangeError::NotInEffect));
    assert!(not(renew(&mut writer, 1, &first.id, none)));
    let done = renew(&mut writer, 2, &first.id, wide).unwrap();
    let Applied::First(items) = &done else {
        panic!("{done:?}")
    };
    let second = id(items[0].reference.rsplit('/').next().unwrap());
    // 送り直しても、もう一度は選び直さない
    let again = renew(&mut writer, 2, &first.id, wide).unwrap();
    assert_eq!(again, Applied::Again(items.clone()));
    let [only] = &list(&now)[..] else { panic!() };
    assert_eq!(
        (only.id.clone(), only.thread.clone()),
        (second.to_string(), None)
    );
    assert!(not(renew(&mut writer, 3, &first.id, wide)));
    // 広げたので、別の会話からも送れる
    let push = push_to("r", &[(MAIN, "forward")]);
    let sent = writer.ask_push(B, &push, Some(&[])).unwrap();
    assert!(matches!(sent, Asked::Sending(_)), "{sent:?}");

    assert!(writer.revoke_push_grant(second).unwrap());
    assert!(!writer.revoke_push_grant(second).unwrap());
    assert!(list(&now).is_empty());
    let asked = writer.ask_push(B, &push, Some(&[])).unwrap();
    assert!(matches!(asked, Asked::New(_)), "{asked:?}");
    // 待っている確認は、新しい許しができても、勝手には送らない
    permit(&mut writer, "r", &[(MAIN, "forward")], wide);
    let waiting = "SELECT count(*) FROM approvals WHERE state = 'waiting'";
    assert_eq!(place.one(waiting), "1");
    // 凍結すると、その時に終わり、解除しても戻らない
    let third = list(&now).pop().unwrap().id;
    place.raw("UPDATE repositories SET frozen_at = 'x'");
    assert!(list(&now).is_empty());
    assert!(not(renew(&mut writer, 4, &third, wide)));
    place.raw("UPDATE repositories SET frozen_at = NULL");
    assert!(list(&now).is_empty());
    let asked = writer.ask_push(A, &push, Some(&[])).unwrap();
    assert!(!matches!(asked, Asked::Sending(_)), "{asked:?}");

    now.0.fetch_add(1, Ordering::Relaxed);
    let again = push_to("r", &[("refs/heads/c", "new")]);
    let Asked::New(again) = writer.ask_push(A, &again, Some(&[])).unwrap() else {
        panic!()
    };
    writer.allow_push_together(again, wide).unwrap();
    // どう許したかは、後から分かる
    let reader = Reader::open(&place.root).unwrap();
    assert_eq!(reader.granted_with(again).unwrap(), Some(wide));
    drop(reader);
    let fourth = list(&now).pop().unwrap().id;
    now.0.fetch_add(4 * 3_600_000, Ordering::Relaxed);
    assert!(not(renew(&mut writer, 5, &fourth, wide)));
    assert!(!writer.revoke_push_grant(id(&fourth)).unwrap());
}

/// 送るものの根に、登録のないものが一つでもあるとき（根が一つもないときも）は、禁止かどうか分からないので、
/// 確認を求めずに拒否する（ACZ-25）
#[test]
fn acz_25_a_push_with_a_root_that_is_not_known_is_refused() {
    let (place, mut writer, _) = answering_two();
    private(&place, "r1");
    let mut push = push_to("r1", &[(MAIN, "forward")]);
    for roots in [json!(["r1", "r2"]), json!([])] {
        push.subject["repositories"] = roots.clone();
        let asked = writer.ask_push(A, &push, Some(&[])).unwrap();
        assert_eq!(
            asked,
            Asked::Denied(acz_rules::PushDenied::Unreadable),
            "{roots}"
        );
    }
    private(&place, "r2");
    push.subject["repositories"] = json!(["r1", "r2"]);
    let asked = writer.ask_push(A, &push, Some(&[])).unwrap();
    assert!(matches!(asked, Asked::New(_)), "{asked:?}");
}
