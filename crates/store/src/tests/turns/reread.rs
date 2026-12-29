//! 控えから戻した後の値の読み直しと、WMHとKBPで消された対象の写し（docs/DETAIL.md 11章）。

use super::super::backup::take;
use super::super::restore::{back, break_db};
use super::*;
use crate::{Object, Rereading};

const DOC: &str = "wmh:doc/00000000000000000000000001";

fn reading(place: &Place, product: &str) -> Rereading {
    Reader::open(&place.root)
        .unwrap()
        .rereading(product)
        .unwrap()
}

/// Aが、二つの版の文書を渡され、問いの答えが届いている
fn told() -> (Place, Writer) {
    told_at(None)
}

/// 問いの答えを、`read_at` に読み始めた
fn told_at(read_at: Option<&str>) -> (Place, Writer) {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    answering(&mut writer, A);
    let given = |reference: &str, title: &str| {
        let mut item = GivenItem::new(How::Given);
        item.reference = Some(reference.into());
        item.title = Some(title.into());
        item.value.enforced = Some(r#"{"all":"allow"}"#.parse().unwrap());
        item
    };
    let records = Records {
        given: vec![
            given(&format!("{DOC}@1"), "秘密の題"),
            given(&format!("{DOC}@2"), "後の題"),
            given(&format!("{DOC}@1#sec=%E6%AC%A1"), "秘密の節"),
            given("wmh:doc/00000000000000000000000002@1", "ほかの題"),
        ],
        ..Records::default()
    };
    writer.record(A, TurnNo(1), &records).unwrap();
    let with = With {
        input: Some(Content {
            body: Some("秘密の答え".into()),
            origin: Some("wmh:question/00000000000000000000000003".into()),
            read_at: read_at.map(str::to_owned),
            ..Content::default()
        }),
        ..With::default()
    };
    let arrive = |new: &mut crate::Fresh<'_, '_>| Op::Arrive {
        input: new.input(Source::Wmh),
        duplicate: false,
    };
    writer.turn(A, arrive, &with).unwrap();
    (place, writer)
}

/// 控えから戻すと、行のある製品もない製品も、読み終えていないことになる。続きの位置は残る。つないだ製品だけが、会話を止める
#[test]
fn acz_24_a_restore_leaves_every_product_unread() {
    let place = talk();
    let mut writer = place.open().unwrap();
    assert!(reading(&place, "wmh").done, "控えから戻したことがない");
    say(&mut writer, A, "控えの中の発言");
    let token = answering(&mut writer, A);
    complete(&mut writer, A, token);
    writer
        .reread_to("wmh", Some("g:3"), true, None, &[])
        .unwrap();
    let info = take(&mut writer);
    writer
        .reread_to("wmh", Some("g:9"), true, None, &[])
        .unwrap();
    drop(writer);
    back(&place, &info).unwrap();
    for (product, position) in [("wmh", Some("g:3".to_owned())), ("kbp", None)] {
        let Rereading {
            position: at, done, ..
        } = reading(&place, product);
        assert_eq!((at, done), (position, false));
    }
    let unread = || {
        Reader::open(&place.root)
            .unwrap()
            .unread_products()
            .unwrap()
    };
    assert!(unread().is_empty());
    place.raw(r#"INSERT INTO settings VALUES ('linked_products', '["kbp","wmh"]', 'x')"#);
    assert_eq!(unread(), ["kbp", "wmh"]);
    let reader = Reader::open(&place.root).unwrap();
    let own = format!("acz:thread/{}", Ulid::from_number(A.0));
    // 人は復元直後にも会話を開ける。閲覧では製品の未読を解除しない
    let human = crate::Reading::by(acz_rules::Reader::Human);
    let resolved = reader.resolve(std::slice::from_ref(&own), &human).unwrap();
    assert_eq!(resolved.data["items"][0]["status"], "ok");
    let read = reader.read_thread(&own, None, None, &human).unwrap();
    assert!(read.data["turns"].to_string().contains("控えの中の発言"));
    assert_eq!(unread(), ["kbp", "wmh"]);
    for by in [
        acz_rules::Reader::Index,
        acz_rules::Reader::Ai(acz_rules::Provider("claude".into())),
        acz_rules::Reader::AnyAi,
    ] {
        let reading = crate::Reading::by(by);
        assert_eq!(
            reader
                .resolve(std::slice::from_ref(&own), &reading)
                .unwrap_err()
                .code(),
            "unavailable"
        );
        assert_eq!(
            reader
                .read_thread(&own, None, None, &reading)
                .unwrap_err()
                .code(),
            "unavailable"
        );
    }
    drop(reader);
    let mut writer = place.open().unwrap();
    // 途中までなら、位置だけが進む
    writer
        .reread_to("wmh", Some("g:9"), false, None, &[])
        .unwrap();
    assert_eq!(unread(), ["kbp", "wmh"]);
    writer
        .reread_to("wmh", Some("g:9"), true, None, &[])
        .unwrap();
    writer.reread_to("kbp", None, true, None, &[]).unwrap();
    assert!(unread().is_empty());
}

/// 消された版の題と、届けた知らせの文だけを消す。ほかの版と、ほかの対象は残す。`acz changes` に出し、控えから戻しても戻らない
#[test]
fn acz_46_copies_of_what_a_product_erased_are_erased_for_good() {
    let (place, mut writer) = told();
    let info = take(&mut writer);
    let titles =
        "SELECT group_concat(title, ' ') FROM (SELECT * FROM given_items ORDER BY position)";
    let erased = || Reader::open(&place.root).unwrap().erased().unwrap();
    let before = erased();
    assert!(
        writer
            .erase_copies(&format!("{DOC}@1"), None, None)
            .unwrap()
    );
    assert_eq!(place.one(titles), "［消去］ 後の題 ［消去］ ほかの題");
    assert!(
        !writer
            .erase_copies(&format!("{DOC}@1"), None, None)
            .unwrap(),
        "二度は消さない"
    );
    // 開いている画面は、この回数で気付く。利用者が消した回数は、変わらない
    let after = erased();
    assert_eq!(
        (after.words, after.places),
        (before.words, before.places + 1)
    );
    let question = "wmh:question/00000000000000000000000003";
    assert!(
        writer
            .erase_copies(&format!("{question}@1"), None, None)
            .unwrap()
    );
    let body = "SELECT body FROM turn_inputs WHERE origin_ref NOT NULL";
    assert_eq!(place.one(body), "［消去］");
    let changes =
        "SELECT group_concat(type || first_turn, ' ') FROM changes WHERE type = 'redacted'";
    assert_eq!(place.one(changes), "redacted1 redacted2");
    drop(writer);
    back(&place, &info).unwrap();
    assert_eq!(place.one(titles), "［消去］ 後の題 ［消去］ ほかの題");
    let lost = "SELECT count(*) FROM turn_inputs WHERE body = '秘密の答え'";
    assert_eq!(place.one(lost), "0");
    // 版を付けずに知らされたら、どの版も
    let mut writer = place.open().unwrap();
    assert!(writer.erase_copies(DOC, None, None).unwrap());
    assert_eq!(place.one(titles), "［消去］ ［消去］ ［消去］ ほかの題");
}

/// 消した後に写したと言えるものだけを残す。渡したものはTurnができた時刻、届いた文は読み始めた時刻、知らせの題は、残した題と同じか
/// で決める。時刻が分からないか、比べられなければ、消す
#[test]
fn acz_46_only_copies_surely_made_after_the_erasure_are_kept() {
    let (past, future) = ("2000-01-01T00:00:00.000Z", "2999-01-01T00:00:00.000Z");
    let question = "wmh:question/00000000000000000000000003";
    for (read_at, at, given, input) in [
        (Some("2999-01-01T00:00:00.000Z"), past, true, true),
        (None, past, true, false),
        (Some(past), past, true, false),
        (Some("2999-01-01T00:00:00.001Z"), future, false, true),
        (Some("2999-01-01T00:00:00.000Z"), "1999年", false, false),
    ] {
        let (place, mut writer) = told_at(read_at);
        for (n, title) in ["秘密の題", "前の題"].iter().enumerate() {
            place.raw(&format!(
                r#"INSERT INTO notifications (id, kind, body, at) VALUES (printf('%026d', {n}), 'x', '{{"ref":"{DOC}@1","title":"{title}"}}', '2999-01-01T00:00:00.000Z')"#
            ));
        }
        let reader = Reader::open(&place.root).unwrap();
        let count = |of: &str| reader.given_in(of, Some(at)).unwrap().len();
        let doc = format!("{DOC}@1");
        assert_eq!(
            (count(&doc), count(question)),
            (usize::from(!given), usize::from(!input)),
            "{read_at:?} {at}"
        );
        writer.erase_copies(&doc, Some(at), None).unwrap();
        assert_eq!(
            writer.erase_copies(question, Some(at), None).unwrap(),
            !input
        );
        let titles =
            "SELECT group_concat(title, ' ') FROM (SELECT * FROM given_items ORDER BY position)";
        let shown = "SELECT group_concat(body ->> '$.title', ' ') FROM (SELECT * FROM notifications ORDER BY id)";
        let want = match given {
            true => ("秘密の題 後の題 秘密の節 ほかの題", "秘密の題 ［消去］"),
            false => ("［消去］ 後の題 ［消去］ ほかの題", "［消去］ ［消去］"),
        };
        assert_eq!(
            (place.one(titles).as_str(), place.one(shown).as_str()),
            want,
            "{at}"
        );
        let body = place.one("SELECT body FROM turn_inputs WHERE origin_ref NOT NULL");
        assert_eq!(
            body,
            if input {
                "秘密の答え"
            } else {
                "［消去］"
            },
            "{read_at:?} {at}"
        );
        // もう一度読んでも、同じ
        assert!(!writer.erase_copies(&doc, Some(at), None).unwrap());
    }
}

/// Taskを読めなければ、前に渡した題を、新しいTurnにも写す。後のTurnでも、消すものと同じ題なら消す。違う題は残す
#[test]
fn acz_46_an_old_title_given_again_is_erased_too() {
    let (place, mut writer) = told();
    let wait = || std::thread::sleep(std::time::Duration::from_millis(5));
    wait();
    let at = place.one("SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now')");
    wait();
    say(&mut writer, B, "続けて");
    answering(&mut writer, B);
    let given = |title: &str| {
        let mut item = GivenItem::new(How::Given);
        item.reference = Some(format!("{DOC}@1"));
        item.title = Some(title.into());
        item.value.enforced = Some(r#"{"all":"allow"}"#.parse().unwrap());
        item
    };
    let records = Records {
        given: vec![given("秘密の題"), given("直した題")],
        ..Records::default()
    };
    writer.record(B, TurnNo(1), &records).unwrap();
    let titles = format!(
        "SELECT group_concat(title, ' ') FROM (SELECT * FROM given_items WHERE ref = '{DOC}@1' ORDER BY thread_id, position)"
    );
    for _ in 0..2 {
        writer
            .erase_copies(&format!("{DOC}@1"), Some(&at), None)
            .unwrap();
        assert_eq!(place.one(&titles), "［消去］ ［消去］ 直した題");
    }
}

/// 戻す前のDBが壊れていても、印から当て直す。`redacted` の変化も、続きに書く
#[test]
fn acz_46_the_marks_alone_keep_the_copies_erased() {
    let (place, mut writer) = told();
    let info = take(&mut writer);
    assert!(
        writer
            .erase_copies(&format!("{DOC}@1"), None, None)
            .unwrap()
    );
    drop(writer);
    break_db(&place);
    back(&place, &info).unwrap();
    let titles =
        "SELECT group_concat(title, ' ') FROM (SELECT * FROM given_items ORDER BY position)";
    assert_eq!(place.one(titles), "［消去］ 後の題 ［消去］ ほかの題");
    let changes =
        "SELECT group_concat(type || first_turn, ' ') FROM changes WHERE type = 'redacted'";
    assert_eq!(place.one(changes), "redacted1");
    assert_eq!(place.one("SELECT count(*) FROM erasures"), "1");
}

/// 箇所と版を除いて、同じ対象かを見る。Gitの文書のコミットは、途中に入る
#[test]
fn an_object_is_the_same_whatever_its_section_and_version() {
    let of = |reference: &str| {
        let Object { base, version } = Object::of(reference);
        format!("{base} {}", version.unwrap_or_default())
    };
    for (reference, want) in [
        ("wmh:doc/1@2", "wmh:doc/1 2"),
        ("wmh:doc/1@2#sec=%E6%AC%A1", "wmh:doc/1 2"),
        ("wmh:task/1#line=1-2", "wmh:task/1 "),
        ("kbp:knowledge/1@3#sec=a@4", "kbp:knowledge/1 3"),
        ("git:r@c1:docs/a@2/b#line=1", "git:r:docs/a@2/b c1"),
        ("git:r@c2:docs/a@2", "git:r:docs/a@2 c2"),
        ("git:odd@1", "git:odd@1 "),
        ("ad:thread/0a#seq=1..2", "ad:thread/0a "),
        ("odd@x", "odd@x "),
    ] {
        assert_eq!(of(reference), want, "{reference}");
    }
}

/// 確かめ直せていない参照は、読み終えた印と一緒に残る。持つ会話と、そこから渡った会話だけが止まり、中身も読ませない。つないで
/// いない製品は待たない。値が分かれば、終わる
#[test]
fn acz_24_only_the_talks_that_hold_an_unsure_value_are_held() {
    let place = super::actors::seated();
    place.raw(
        r#"INSERT INTO profile_versions SELECT profile_id, 3, '', '', '{}',
               '{"instruct":["same_workspace"],"contact":["same_workspace"]}', '[]', '{}', 'x'
               FROM profile_versions WHERE version = 2"#,
    );
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    let mine = answering(&mut writer, A);
    let own = format!("{DOC}@1");
    let open = super::values::OPEN;
    super::values::add(
        &mut writer,
        A,
        1,
        vec![super::values::opened(&own, Some(open))],
    );
    // Bは、受けた依頼を、まだ読んでいない
    super::values::ask(&mut writer, A, 1, 1, B);
    place.raw(
        r#"INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at)
           VALUES (printf('%026d', 1), 1, '{"goal":[{"id":1,"text":"並べる"}],"last":1}', 'agent', 1, 1, 5, 'x')"#,
    );
    complete(&mut writer, A, mine);
    super::succeed::stop(&mut writer);
    let next = super::succeed::go(&mut writer, 950, &super::succeed::ask(true, None)).unwrap();
    let held = |who: ThreadId| {
        let reader = Reader::open(&place.root).unwrap();
        let all = reader.unsure_in(who).unwrap().into_iter();
        all.map(|(product, _)| product).collect::<Vec<_>>()
    };
    let read = |who: ThreadId, by| {
        let reader = Reader::open(&place.root).unwrap();
        let reference = format!("acz:thread/{}", Ulid::from_number(who.0));
        let read = reader.read_thread(&reference, None, None, &crate::Reading::by(by));
        read.map(|_| ()).map_err(|error| error.code())
    };
    let unsure = [own.clone()];
    writer
        .reread_to("wmh", Some("g:3"), true, Some(&unsure), &[])
        .unwrap();
    assert_eq!(held(A), [""; 0], "つないでいない");
    place.raw(r#"INSERT INTO settings VALUES ('linked_products', '["kbp","wmh"]', 'x')"#);
    assert_eq!([held(A), held(B), held(next)], [["wmh"]; 3]);
    let other = ThreadId(3);
    say(&mut writer, other, "別の仕事");
    answering(&mut writer, other);
    assert_eq!(held(other), [""; 0]);
    for by in [
        acz_rules::Reader::Ai(acz_rules::Provider("fake".into())),
        acz_rules::Reader::AnyAi,
    ] {
        assert_eq!(read(A, by), Err("unavailable"));
    }
    assert_eq!(read(A, acz_rules::Reader::Human), Ok(()));
    // 落ちて開き直しても残り、ふだんの読みでは消えない
    drop(writer);
    let mut writer = place.open().unwrap();
    writer
        .reread_to("wmh", Some("g:4"), true, None, &[])
        .unwrap();
    assert_eq!(held(B), ["wmh"]);
    writer.no_longer_unsure(&[format!("{DOC}@2")]).unwrap();
    assert_eq!(held(B), ["wmh"], "ほかの版");
    writer.no_longer_unsure(&unsure).unwrap();
    assert_eq!([held(A), held(B), held(next)], [[""; 0]; 3]);
    assert_eq!(read(A, acz_rules::Reader::Index), Ok(()));
}

/// 値を答えるかは、尋ねられた範囲だけで決める。Turn 3を元にした知識を、同じ会話が後のTurnで開いていても、Turn 3の値は答える。
/// 会話の全体で断ると、その答えを待つ製品と、待ち合いになる。戻し直すと行も控えの時点に戻るが、読み終えれば入れ替わる
#[test]
fn acz_24_a_value_is_refused_only_for_the_turns_that_hold_the_unsure_one() {
    let place = talk();
    place.raw(r#"INSERT INTO settings VALUES ('linked_products', '["kbp","wmh"]', 'x')"#);
    let mut writer = place.open().unwrap();
    let open = super::values::OPEN;
    let known = "kbp:knowledge/00000000000000000000000004@1";
    let mut letter = String::new();
    for turn in 1..=2 {
        say(&mut writer, A, "進めて");
        let token = answering(&mut writer, A);
        if turn == 2 {
            letter = super::values::ask(&mut writer, A, 2, 0, B);
            super::values::add(
                &mut writer,
                A,
                2,
                vec![super::values::opened(known, Some(open))],
            );
        }
        complete(&mut writer, A, token);
    }
    let after = super::values::ask(&mut writer, A, 2, 1, B);
    writer
        .reread_to("kbp", None, true, Some(&[known.into()]), &[])
        .unwrap();
    let own = format!("acz:thread/{}", Ulid::from_number(A.0));
    let turns = |range: &str| format!("{own}#turn={range}");
    let letters = [&letter, &after].map(|id| format!("acz:message/{id}"));
    let asked = [
        turns("1"),
        turns("2"),
        turns("1-2"),
        own.clone(),
        letters[0].clone(),
        letters[1].clone(),
    ];
    let status = |by| {
        let reader = Reader::open(&place.root).unwrap();
        let opened = reader.resolve(&asked, &crate::Reading::by(by)).unwrap();
        let items = opened.data["items"].as_array().unwrap().clone();
        let words = items
            .iter()
            .map(|one| one["status"].as_str().unwrap().to_owned());
        words.collect::<Vec<_>>().join(" ")
    };
    let held = "ok unavailable unavailable unavailable ok unavailable";
    for by in [
        acz_rules::Reader::Ai(acz_rules::Provider("fake".into())),
        acz_rules::Reader::AnyAi,
    ] {
        assert_eq!(status(by), held);
    }
    for by in [acz_rules::Reader::Human, acz_rules::Reader::Index] {
        assert_eq!(status(by.clone()), "ok ok ok ok ok ok");
        let reader = Reader::open(&place.root).unwrap();
        let reading = crate::Reading::by(by);
        let opened = reader.resolve(&asked, &reading).unwrap();
        let read = reader
            .read_thread(&turns("2"), None, None, &reading)
            .unwrap();
        for reply in [opened, read] {
            let text = format!("{:?}", reply.warnings);
            assert!(
                text.contains("stale_source") && !text.contains(known),
                "{text}"
            );
        }
    }
    let read = |range: &str| {
        let reader = Reader::open(&place.root).unwrap();
        let by = crate::Reading::by(acz_rules::Reader::Index);
        let read = reader.read_thread(&turns(range), None, None, &by);
        read.map(|read| read.data["title"].is_null())
            .map_err(|error| error.code())
    };
    place.raw("UPDATE threads SET title = '架空の題'");
    // 題は、会話の全体の値に従うので、まだ渡せない
    assert_eq!([read("1"), read("2")], [Ok(true); 2]);

    let info = take(&mut writer);
    let (index, all_ok) = (acz_rules::Reader::Index, "ok ok ok ok ok ok");
    writer.reread_to("kbp", None, true, Some(&[]), &[]).unwrap();
    assert_eq!(
        status(index.clone()),
        all_ok,
        "読み終えるたびに、入れ替える"
    );
    assert_eq!([read("1"), read("2")], [Ok(false); 2]);
    drop(writer);
    back(&place, &info).unwrap();
    let mut writer = place.open().unwrap();
    writer.reread_to("wmh", None, true, Some(&[]), &[]).unwrap();
    writer.reread_to("kbp", None, true, None, &[]).unwrap();
    assert_eq!(status(acz_rules::Reader::AnyAi), held, "控えの時点の行");
    writer.reread_to("kbp", None, true, Some(&[]), &[]).unwrap();
    assert_eq!(status(index), all_ok);
}

/// 分岐して写した会話も、元のTurnが確かめ直せていない間は止まる。写す前に確かめ終えたTurnだけなら、止まらない
#[test]
fn acz_24_a_fork_of_a_held_talk_is_held_too() {
    let place = talk();
    place.raw(r#"INSERT INTO settings VALUES ('linked_products', '["wmh"]', 'x')"#);
    let mut writer = place.open().unwrap();
    let own = format!("{DOC}@1");
    for turn in 1..=2 {
        say(&mut writer, A, "進めて");
        let token = answering(&mut writer, A);
        if turn == 2 {
            let open = Some(super::values::OPEN);
            super::values::add(&mut writer, A, 2, vec![super::values::opened(&own, open)]);
        }
        complete(&mut writer, A, token);
    }
    let [early, whole] = [Some(1), None].map(|at| super::fork::fork(&mut writer, A, at).unwrap());
    writer
        .reread_to("wmh", Some("g:3"), true, Some(&[own]), &[])
        .unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let held = [A, whole, early].map(|who| reader.unsure_in(who).unwrap().len());
    assert_eq!(held, [1, 1, 0]);
}

/// ACZ-23 確認用の返事からだけ、保留した元の値とその写しを除く
#[test]
fn acz_23_r17_partial_values_keep_other_restrictions() {
    use super::values::*;
    let place = talk();
    place.raw(r#"INSERT INTO settings VALUES ('linked_products', '["kbp","wmh"]', 'x')"#);
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    let token = answering(&mut writer, A);
    let known = "kbp:knowledge/00000000000000000000000004@1";
    add(
        &mut writer,
        A,
        1,
        vec![opened(known, Some(NO_AGY)), opened(DOC, Some(NO_CODEX))],
    );
    complete(&mut writer, A, token);
    for one in [known, "kbp:other", known] {
        writer.pending_sources("kbp", &[one.into()]).unwrap();
    }
    let reader = Reader::open(&place.root).unwrap();
    assert_eq!(reader.unsure_refs("kbp").unwrap().len(), 2);
    assert!(reader.pending_change(&[known.into()]).unwrap());
    let old = reader
        .pending_ids()
        .unwrap()
        .into_iter()
        .map(|(_, id)| id)
        .collect::<Vec<_>>();
    writer.pending_sources("kbp", &[known.into()]).unwrap();
    writer.settle_ids(&old).unwrap();
    assert_eq!(reader.unsure_refs("kbp").unwrap(), [known]);
    let own = format!("acz:thread/{}#turn=1", Ulid::from_number(A.0));
    for by in [acz_rules::Reader::Human, acz_rules::Reader::Index] {
        let reading = crate::Reading::by(by.clone());
        let resolved = reader
            .resolve(std::slice::from_ref(&own), &reading)
            .unwrap();
        let read = reader.read_thread(&own, None, None, &reading).unwrap();
        let item = &resolved.data["items"][0];
        assert_eq!(item["ai"]["except"], serde_json::json!({"codex":"deny"}));
        assert_eq!(read.data["turns"][0]["ai"], item["ai"]);
        assert_eq!(item["hidden"].is_array(), by == acz_rules::Reader::Index);
        for reply in [resolved, read] {
            assert!(
                !reply
                    .warnings
                    .iter()
                    .any(|one| one.message.contains("送れないTurn"))
            );
        }
    }
    let reading = crate::Reading::by(acz_rules::Reader::AnyAi);
    assert_eq!(
        reader
            .resolve(std::slice::from_ref(&own), &reading)
            .unwrap()
            .data["items"][0]["status"],
        "unavailable"
    );
    assert_eq!(
        reader
            .read_thread(&own, None, None, &reading)
            .unwrap_err()
            .code(),
        "unavailable"
    );
    assert!(stored(&place, A, 1).contains("agy"));
    writer.no_longer_unsure(&[known.into()]).unwrap();
    assert_eq!(
        reader.resolve(&[own], &reading).unwrap().data["items"][0]["status"],
        "withheld"
    );
}

#[test]
fn acz_23_r17_notice_between_preparation_and_commit_invalidates_it() {
    let place = talk();
    place.raw(r#"INSERT INTO settings VALUES ('linked_products', '["wmh"]', 'x')"#);
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    let token = answering(&mut writer, A);
    super::values::add(
        &mut writer,
        A,
        1,
        vec![super::values::opened(DOC, Some(super::values::OPEN))],
    );
    complete(&mut writer, A, token);
    say(&mut writer, A, "続けて");
    let prep = prepare(&mut writer, A);
    writer.pending_sources("wmh", &[DOC.into()]).unwrap();
    let answer = writer.turn(
        A,
        |new| Op::Commit {
            prep,
            token: new.token(),
            left_out: TurnSet::default(),
        },
        &With::default(),
    );
    assert!(matches!(
        answer,
        Err(TurnError::Refused(
            acz_rules::Rule::T3,
            acz_rules::Refusal::StalePrep
        ))
    ));
}

#[test]
fn acz_46_r17_hide_notices_until_copies_are_checked() {
    let (place, mut writer) = told();
    place.raw(r#"UPDATE turn_inputs SET source_checked_at='x',source_ai='{"all":"allow"}',enforced_ai='{"all":"allow"}' WHERE kind='wmh'"#);
    let reader = Reader::open(&place.root).unwrap();
    let own = format!("acz:thread/{}", Ulid::from_number(A.0));
    let read = |by| {
        reader
            .read_thread(&own, None, None, &crate::Reading::by(by))
            .unwrap()
    };
    writer.checking_copies("wmh", true).unwrap();
    for by in [acz_rules::Reader::Index, acz_rules::Reader::AnyAi] {
        let got = read(by);
        assert!(!got.data.to_string().contains("秘密の答え"));
        assert!(got.warnings.iter().any(|one| one.code == "stale_source"));
    }
    assert!(
        read(acz_rules::Reader::Human)
            .data
            .to_string()
            .contains("秘密の答え")
    );
    writer.checking_copies("wmh", false).unwrap();
    assert!(
        read(acz_rules::Reader::Index)
            .data
            .to_string()
            .contains("秘密の答え")
    );
}
