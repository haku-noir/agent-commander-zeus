//! 利用者が見て渡してよいと許した範囲（docs/DETAIL.md 9章「プロバイダを替えるとき」）。

use super::*;
use crate::values::Computed;
use crate::{
    Again, ChangeError, How, NewSession, Operation, SwitchChoice, SwitchSource, Switching,
};

fn operation_at(number: u128) -> Operation<'static> {
    static INPUT: serde_json::Value = serde_json::Value::Null;
    Operation {
        id: Ulid::from_number(number),
        name: "switch",
        caller: "acz:browser/1",
        input: &INPUT,
    }
}

/// `provider` の新しいSessionで、次のTurnを応答中にする
pub(super) fn answering(writer: &mut Writer, provider: &str, words: &str) -> Token {
    let new = NewSession {
        thread: A,
        provider: provider.into(),
        name: Some(words.into()),
        workspace: Ulid::from_number(1),
        profile: None,
        shared: None,
        local: None,
    };
    let session = writer.start_session(&new).unwrap();
    say(writer, A, words);
    prepare(writer, A);
    let sending = SendWith {
        session: Some(session),
        ..SendWith::default()
    };
    let with = With {
        sending: Some(sending),
        ..With::default()
    };
    let then = commit(writer, A, &with);
    let [(_, Act::Write(permit))] = &then[..] else {
        panic!("書く権利が出ない: {then:?}")
    };
    let token = permit.token();
    op(writer, A, Op::Ack { token });
    token
}

pub(super) fn denies(provider: &str) -> String {
    format!(r#"{{"all":"allow","except":{{"{provider}":"deny"}}}}"#)
}

/// Aの `turn` で、`denied` に送れないものか、どこにも送れるものを開く
pub(super) fn read(writer: &mut Writer, turn: u64, reference: &str, denied: Option<&str>) {
    read_in(writer, A, turn, reference, denied);
}

fn read_in(writer: &mut Writer, who: ThreadId, turn: u64, reference: &str, denied: Option<&str>) {
    let mut item = GivenItem::new(How::Opened);
    item.reference = Some(reference.into());
    let value = denied.map_or_else(|| r#"{"all":"allow"}"#.into(), denies);
    item.value.enforced = Some(value.parse().unwrap());
    let records = Records {
        given: vec![item],
        ..Records::default()
    };
    writer.record(who, TurnNo(turn), &records).unwrap();
}

/// 同じ会話のTurnを指すものを渡す。値は、指すTurnから写される
fn refer(writer: &mut Writer, turn: u64, of: &str) {
    let mut item = GivenItem::new(How::Given);
    item.reference = Some(format!("acz:thread/{}#turn={of}", Ulid::from_number(A.0)));
    let records = Records {
        given: vec![item],
        ..Records::default()
    };
    writer.record(A, TurnNo(turn), &records).unwrap();
}

fn found(place: &Place, to: &str, allow: &[u64]) -> Switching {
    let reader = Reader::open(&place.root).unwrap();
    reader.switch_check(A, to, allow, vec![]).unwrap().unwrap()
}

fn blocked(place: &Place) -> Vec<u64> {
    found(place, "codex", &[]).view.blocked
}

/// `allow` を見て許して、codexに替える
pub(super) fn allow(writer: &mut Writer, place: &Place, number: u128, turns: &[u64]) {
    let found = found(place, "codex", turns);
    assert_eq!(found.view.allow, turns);
    assert!(found.view.blocked.is_empty(), "{:?}", found.view.blocked);
    let check = &found.view.check;
    for _ in 0..2 {
        writer
            .switch_provider(
                &operation_at(number),
                A,
                SwitchChoice::Go,
                check,
                Some(&found),
            )
            .unwrap();
    }
}

/// 終えていない行の数。効くかどうかは、行からは分からない
fn active(place: &Place) -> String {
    place.one("SELECT count(*) FROM clearances WHERE ended_at IS NULL")
}

fn give(place: &Place, turn: u64, reads: i64, to: ThreadId) -> acz_rules::CanGive {
    let all = Computed::read(&place.direct()).unwrap();
    let me = Ulid::from_number(A.0).to_string();
    all.can_give_written(&me, turn.cast_signed(), Some(reads), to, "codex")
}

/// claudeのTurn 1で、codexに送れないものを読んだ会話
fn restricted(place: &Place) -> Writer {
    place.raw("UPDATE threads SET provider = 'claude'");
    let mut writer = place.open().unwrap();
    let token = answering(&mut writer, "claude", "一番");
    read(&mut writer, 1, "wmh:task/1", Some("codex"));
    complete(&mut writer, A, token);
    writer
}

/// 許して替えた後は、渡し直せて、その続きのTurnも送れる
#[test]
fn acz_24_what_was_allowed_is_given_and_stays_sendable() {
    let place = talk();
    let mut writer = restricted(&place);
    assert_eq!(blocked(&place), [1]);
    // 送れないTurnでないものは、選んでも許さない
    assert!(found(&place, "codex", &[7, 99]).view.allow.is_empty());
    allow(&mut writer, &place, 900, &[1]);
    assert_eq!(active(&place), "1");
    let kept = "SELECT provider || ' ' || turns || ' ' || actor FROM clearances";
    assert_eq!(place.one(kept), "codex [[1,1]] acz:browser/1");
    assert!(blocked(&place).is_empty());

    // 新しいSessionに、許したTurnも渡し直す
    let reader = Reader::open(&place.root).unwrap();
    let before = reader
        .before_sending(A, TurnNo(2), "codex", Again::All, None)
        .unwrap();
    assert!(before.left_out.is_empty() && !before.denied);
    let talk = before.talk.unwrap();
    assert!(talk.withheld.is_empty());
    let given: Vec<u64> = talk.turns.iter().map(|t| t.no.0).collect();
    assert_eq!(given, [1]);
    drop(reader);

    for (turn, words) in [(2, "二番"), (3, "三番")] {
        let token = answering(&mut writer, "codex", words);
        // 渡し直したものの行には、指すTurnの値が写る
        refer(&mut writer, turn, "1");
        complete(&mut writer, A, token);
        assert!(blocked(&place).is_empty(), "{turn}");
    }
    // 保存する値は、許しで変わらない
    let stored = "SELECT json_extract(ai, '$.except.codex') FROM turns WHERE number = 3";
    assert_eq!(place.one(stored), "deny");
    // 許しは、ほかの会話への依頼や返信には効かない
    assert_eq!(give(&place, 1, 1, A), acz_rules::CanGive::Yes);
    assert_eq!(give(&place, 1, 1, B), acz_rules::CanGive::No);
    assert_eq!(give(&place, 3, 1, B), acz_rules::CanGive::No);
}

/// 許した後に読んだ、別の送れないものは、止まる
#[test]
fn acz_24_what_was_read_after_allowing_is_still_stopped() {
    let place = talk();
    let mut writer = restricted(&place);
    allow(&mut writer, &place, 900, &[1]);
    let token = answering(&mut writer, "codex", "二番");
    read(&mut writer, 2, "wmh:task/2", Some("codex"));
    complete(&mut writer, A, token);
    assert_eq!(blocked(&place), [2]);
    assert_eq!(active(&place), "1");
    assert_eq!(give(&place, 2, 1, B), acz_rules::CanGive::No);
}

/// 許した範囲の内容の元に、見ていない送れないものが増えたら、許しは効かず、次が止まる
#[test]
fn acz_24_a_clearance_stops_holding_when_something_unseen_is_denied() {
    let place = talk();
    let mut writer = restricted(&place);
    allow(&mut writer, &place, 900, &[1]);
    let token = answering(&mut writer, "codex", "二番");
    complete(&mut writer, A, token);
    let set = |ai: &str| place.raw(&format!("UPDATE threads SET ai = '{ai}'"));

    // ほかのプロバイダに送れなくしても、緩めても、効いたまま
    set(&denies("agy"));
    set(r#"{"all":"allow"}"#);
    read(&mut writer, 1, "wmh:task/2", Some("agy"));
    read(&mut writer, 1, "wmh:task/3", None);
    // 許した範囲より後に応答したTurnで読んだものは、範囲に届かない
    read(&mut writer, 2, "wmh:task/4", Some("codex"));
    assert_eq!(blocked(&place), [2]);

    // 許したTurnで、利用者の見ていない送れないものを読んだ。前から送れないTurnでも、止まる
    read(&mut writer, 1, "wmh:task/5", Some("codex"));
    assert_eq!(blocked(&place), [1, 2]);

    allow(&mut writer, &place, 901, &[1, 2]);
    assert!(blocked(&place).is_empty());
    // 会話の値で止めている間は効かない。緩め直して、見たときのわけに戻れば、また効く
    set(&denies("codex"));
    assert_eq!(blocked(&place), [1, 2]);
    set(r#"{"all":"allow"}"#);
    assert!(blocked(&place).is_empty());
    // 行は書き換えない
    assert_eq!(active(&place), "2");

    writer
        .erase_talk(&operation_at(903), A, None, true)
        .unwrap();
    assert_eq!(
        place.one("SELECT count(*) FROM clearances"),
        "0",
        "許しの行も残らない"
    );
}

/// 渡したものの元が後から厳しくなって、保存したTurnの値が変わったら、そのTurn以後を許した分は効かない
#[test]
fn acz_24_a_tightened_turn_stops_the_clearance_of_the_turns_after_it() {
    let place = talk();
    place.raw("UPDATE threads SET provider = 'claude'");
    let mut writer = place.open().unwrap();
    let token = answering(&mut writer, "claude", "一番");
    read(&mut writer, 1, "wmh:task/1", None);
    complete(&mut writer, A, token);
    let token = answering(&mut writer, "claude", "二番");
    read(&mut writer, 2, "wmh:task/2", Some("codex"));
    complete(&mut writer, A, token);
    // 今のままで送れるTurnは、選んでも許さない
    assert_eq!(found(&place, "codex", &[1, 2]).view.allow, [2]);
    allow(&mut writer, &place, 900, &[2]);
    assert!(blocked(&place).is_empty());

    let tightened = writer.change(|tx| {
        let sql = "UPDATE given_items SET enforced_ai = ?1 WHERE turn = 1";
        tx.conn().execute(sql, [denies("codex")])?;
        let me = Ulid::from_number(A.0).to_string();
        crate::values::sent(tx.conn(), &me, 1)
    });
    tightened.unwrap();
    assert_eq!(blocked(&place), [1, 2]);
}

/// ほかの会話から届いた内容の元が、後から送れなくなったら、許しは効かない。受けた会話の値が
/// 前から送れず、保存した値がどれも変わらなくても
#[test]
fn acz_24_a_clearance_follows_the_source_in_another_talk() {
    let place = talk();
    place.raw("UPDATE threads SET provider = 'claude'");
    let mut writer = place.open().unwrap();
    say(&mut writer, B, "調べて");
    let other = super::answering(&mut writer, B);
    read_in(&mut writer, B, 1, "wmh:task/9", None);
    values::ask(&mut writer, B, 1, 1, A);
    complete(&mut writer, B, other);

    let token = answering(&mut writer, "claude", "一番");
    read(&mut writer, 1, "wmh:task/1", Some("codex"));
    complete(&mut writer, A, token);
    allow(&mut writer, &place, 900, &[1]);
    assert!(blocked(&place).is_empty());
    let stored = place.one("SELECT group_concat(ai) FROM turns");

    let sql = format!(
        "UPDATE given_items SET enforced_ai = '{}' WHERE thread_id = '{}'",
        denies("codex"),
        Ulid::from_number(B.0)
    );
    place.raw(&sql);
    assert_eq!(place.one("SELECT group_concat(ai) FROM turns"), stored);
    assert_eq!(blocked(&place), [1]);
    assert_eq!(give(&place, 1, 1, A), acz_rules::CanGive::No);
}

/// 見せるものが同じでも、わけが増えていたら、前の確かめの印では替えられない
#[test]
fn acz_24_a_new_denial_makes_the_earlier_check_stale() {
    let place = talk();
    place.raw("UPDATE threads SET provider = 'claude'");
    let mut writer = place.open().unwrap();
    say(&mut writer, B, "調べて");
    let other = super::answering(&mut writer, B);
    read_in(&mut writer, B, 1, "wmh:task/9", None);
    values::ask(&mut writer, B, 1, 1, A);
    complete(&mut writer, B, other);
    let token = answering(&mut writer, "claude", "一番");
    read(&mut writer, 1, "wmh:task/1", Some("codex"));
    complete(&mut writer, A, token);

    let shown = found(&place, "codex", &[1]);
    // 道具で開いたものには題がないので、参照で示す
    let sources = found(&place, "codex", &[]).view.sources;
    let mine = |one: &SwitchSource| one.opened && (one.turn, &*one.title) == (1, "wmh:task/1");
    assert!(sources.iter().any(mine), "{sources:?}");
    place.raw(&format!(
        "UPDATE given_items SET enforced_ai = '{}' WHERE thread_id = '{}'",
        denies("codex"),
        Ulid::from_number(B.0)
    ));
    let now = found(&place, "codex", &[1]);
    assert_eq!(
        (&now.view.blocked, &now.view.sources),
        (&shown.view.blocked, &shown.view.sources)
    );
    let refused = writer.switch_provider(
        &operation_at(900),
        A,
        SwitchChoice::Go,
        &shown.view.check,
        Some(&now),
    );
    assert!(matches!(refused, Err(ChangeError::Stale)), "{refused:?}");
    assert_eq!(active(&place), "0");
}

/// わけを読めない行は、許しとして数えない
#[test]
fn acz_24_a_clearance_whose_denials_cannot_be_read_does_not_hold() {
    let place = talk();
    let writer = restricted(&place);
    place.raw(&format!(
        "INSERT INTO clearances (id, thread_id, provider, turns, denials, actor, at)
             VALUES (printf('%026d', 7), '{}', 'codex', '[[1,1]]', '[\"x\"]', 'x', 'x')",
        Ulid::from_number(A.0)
    ));
    assert_eq!(blocked(&place), [1]);
    drop(writer);
}

/// 自分の会話の参照を、値のファイルから読ませる。`told` は、エージェントが使う道具の書く値
pub(super) fn reads_itself(writer: &mut Writer, place: &Place, rest: &str, told: &str) {
    use std::io::Write as _;
    writer.begin_values(A, None).unwrap().unwrap();
    let own = Ulid::from_number(A.0);
    let line = format!("{{\"ref\":\"acz:thread/{own}{rest}\",\"ai\":{told}}}\n");
    let file = std::fs::File::options()
        .append(true)
        .open(crate::value_file(&place.root, A));
    file.unwrap().write_all(line.as_bytes()).unwrap();
    writer.take_in(A, true).unwrap();
}

/// Turn 1と2で送れないものを読み、2だけに `later` を足し、`turns` を許してcodexに替えた会話の、次のTurn
fn allowed(turns: &[u64]) -> (Place, Writer) {
    let place = talk();
    let mut writer = place.open().unwrap();
    place.raw("UPDATE threads SET provider = 'claude'");
    for (no, denied) in [(1, None), (2, Some("codex")), (3, None)] {
        let token = answering(&mut writer, "claude", &format!("入力{no}"));
        read(&mut writer, no, &format!("wmh:doc/{no}@1"), denied);
        complete(&mut writer, A, token);
    }
    allow(&mut writer, &place, 11, turns);
    answering(&mut writer, "codex", "替えた後");
    (place, writer)
}

/// 自分の会話の全部の値を持つもの（題、様子）を読み返しても、許した範囲から来た分では止まらない。どのTurnから
/// 来たかは、記録に残る
#[test]
fn acz_24_reading_itself_again_does_not_undo_what_was_allowed() {
    for rest in ["", "#turn=2", "#turn=4", "#turn=1-4"] {
        let (place, mut writer) = allowed(&[2]);
        reads_itself(&mut writer, &place, rest, &denies("codex"));
        assert_eq!(blocked(&place), [0u64; 0], "{rest}");
        // ほかのプロバイダへの許しではない。値は、厳しいまま
        assert_eq!(found(&place, "agy", &[]).view.blocked, [0u64; 0], "{rest}");
        let ai = "SELECT ai FROM turns WHERE thread_id = printf('%026d', 1) AND number = 4";
        assert_eq!(place.one(ai), denies("codex"));
    }
    let (place, mut writer) = allowed(&[2]);
    reads_itself(&mut writer, &place, "", &denies("codex"));
    let rows =
        "SELECT group_concat(replace(ref, 'acz:thread/' || thread_id, '') || enforced_ai, ' ')
                FROM (SELECT * FROM given_items WHERE turn = 4 ORDER BY position)";
    // 替えた後のTurn 3までが、2の値を引き継いでいる
    let want = format!("#turn=2-3{} {}", denies("codex"), r#"{"all":"allow"}"#);
    assert_eq!(place.one(rows), want);
}

/// 許しのない会話、許していないTurn、許した後に増えたもの、ほかの会話の参照、違うプロバイダでは、今までどおり止まる
#[test]
fn acz_24_reading_itself_again_loosens_nothing_else() {
    let other = |writer: &mut Writer, reference: &str| {
        read(writer, 4, reference, Some("codex"));
    };
    // ほかの会話の、番号のない参照
    let (place, mut writer) = allowed(&[2]);
    let of_b = format!("acz:thread/{}", Ulid::from_number(B.0));
    other(&mut writer, &of_b);
    assert_eq!(blocked(&place), [4]);
    // 許した後に、ほかの送れないものを開いた
    let (place, mut writer) = allowed(&[2]);
    reads_itself(&mut writer, &place, "", &denies("codex"));
    other(&mut writer, "wmh:doc/9@1");
    assert_eq!(blocked(&place), [4]);
    // 許したTurnの元に、見ていない別の「送れない」が増えた
    let (place, mut writer) = allowed(&[2]);
    reads_itself(&mut writer, &place, "", &denies("codex"));
    read(&mut writer, 2, "wmh:doc/8@1", Some("codex"));
    assert!(blocked(&place).contains(&2) && blocked(&place).contains(&4));
    // 違うプロバイダに送れないものは、許していない。答えに入っていたので、読んだTurnも止まる
    let (place, mut writer) = allowed(&[2]);
    read(&mut writer, 1, "wmh:doc/7@1", Some("agy"));
    let both = r#"{"all":"allow","except":{"agy":"deny","codex":"deny"}}"#;
    reads_itself(&mut writer, &place, "", both);
    assert_eq!(blocked(&place), [0u64; 0]);
    assert_eq!(found(&place, "agy", &[]).view.blocked, [1, 2, 3, 4]);
    // 待っている入力から来た分は、どのTurnにもない。番号のない行に残し、許したことにしない
    let (place, mut writer) = allowed(&[2]);
    let with = With {
        input: Some(Content {
            body: Some("知らせ".into()),
            origin: Some("wmh:task/1".into()),
            value: crate::Checked {
                source: None,
                enforced: Some(denies("agy").parse().unwrap()),
            },
            ..Content::default()
        }),
        ..With::default()
    };
    let arrive = |new: &mut crate::Fresh<'_, '_>| Op::Arrive {
        input: new.input(Source::Wmh),
        duplicate: false,
    };
    writer.turn(A, arrive, &with).unwrap();
    reads_itself(&mut writer, &place, "", both);
    let left = "SELECT enforced_ai FROM given_items WHERE turn = 4 AND ref NOT LIKE '%#%'";
    assert_eq!(place.one(left), denies("agy"));
    assert_eq!(found(&place, "agy", &[]).view.blocked, [4]);
}

/// 抜いたTurnのほかにも、自分の理由で送れないTurnがあり、それが返った答えに入っていれば、止まる。許しのない会話も同じ
#[test]
fn acz_24_a_turn_that_was_not_allowed_still_stops_the_reader() {
    let place = talk();
    let mut writer = place.open().unwrap();
    place.raw("UPDATE threads SET provider = 'claude'");
    let token = answering(&mut writer, "claude", "一");
    read(&mut writer, 1, "wmh:doc/1@1", Some("codex"));
    complete(&mut writer, A, token);
    let token = answering(&mut writer, "claude", "二");
    reads_itself(&mut writer, &place, "", &denies("codex"));
    complete(&mut writer, A, token);
    assert_eq!(blocked(&place), [1, 2]);
    // 1を許せば、読み返しただけの2も渡せる。2だけを許しても、1は渡せない
    assert_eq!(found(&place, "codex", &[1]).view.blocked, [0u64; 0]);
    assert_eq!(found(&place, "codex", &[2]).view.blocked, [1]);
}
