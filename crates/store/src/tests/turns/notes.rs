//! 現在地の保存（6章）。直し方の決まりは、規則の試験にある。

use super::*;
use crate::tests::redact::wish;
use crate::values::Computed;
use crate::{Applied, ChangeError, NoteBy, NoteRow, Operation, Reader, note_kind_name};

const KEY: &str = "架空の鍵";

fn keys(text: &str) -> Vec<usize> {
    let rows = text.split('\n').enumerate();
    let rows = rows.filter(|(_, row)| row.contains(KEY));
    rows.map(|(at, _)| at + 1).collect()
}

fn line(kind: NoteKind, text: &str) -> NoteLine {
    NoteLine {
        kind,
        text: text.into(),
        about: None,
    }
}

fn next(text: &str) -> NoteEdit {
    NoteEdit::Add(line(NoteKind::Next, text))
}

fn change(id: u32, text: &str) -> NoteEdit {
    NoteEdit::Change {
        id,
        text: Some(text.into()),
        about: None,
    }
}

fn save(
    writer: &mut Writer,
    n: u128,
    by: NoteBy,
    seen: &str,
    edit: &NoteEdit,
) -> Result<Applied, ChangeError> {
    let input = json!({ "seen": seen, "edit": format!("{edit:?}") });
    let operation = Operation {
        id: Ulid::from_number(1 << 100 | n),
        name: "note",
        caller: "acz:browser/1",
        input: &input,
    };
    writer.change_note(&operation, A, by, seen, edit, &keys)
}

/// 今の版を見て直す
#[track_caller]
fn edit(place: &Place, n: u128, by: NoteBy, edit: &NoteEdit) -> NoteRow {
    let seen = now(place).seen;
    save(&mut place.open().unwrap(), n, by, &seen, edit).unwrap();
    now(place)
}

fn now(place: &Place) -> NoteRow {
    Reader::open(&place.root).unwrap().note(A).unwrap()
}

/// 書いた人、値の元、反映した位置
fn origins(place: &Place) -> String {
    place.one(
        "SELECT group_concat(author || ':' || ifnull(written_turn || '/' || written_reads, '-') || ':' || reflected, ' ')
         FROM (SELECT * FROM notes ORDER BY version)",
    )
}

/// Aの次のTurnを始める
fn next_turn(writer: &mut Writer, words: &str) -> Token {
    let token = sent(writer);
    complete(writer, A, token);
    say(writer, A, words);
    answering(writer, A)
}

fn sent(writer: &mut Writer) -> Token {
    let thread = writer.thread(A).unwrap().unwrap();
    thread.sent().unwrap().1.tokens().as_slice()[0]
}

fn record(writer: &mut Writer, who: ThreadId, turn: u64, words: &str) {
    let records = Records {
        events: vec![Event::Said {
            kind: "agent".into(),
            text: Some(words.into()),
            data: None,
        }],
        ..Records::default()
    };
    writer.record(who, TurnNo(turn), &records).unwrap();
}

fn given(writer: &mut Writer, turn: u64, how: How, ai: Option<&str>) {
    let mut item = GivenItem::new(how);
    item.reference = Some("wmh:task/1".into());
    item.reason = Some("x".into());
    item.value.enforced = ai.map(|ai| ai.parse().unwrap());
    let records = Records {
        given: vec![item],
        ..Records::default()
    };
    writer.record(A, TurnNo(turn), &records).unwrap();
}

/// 現在地の値を、元からたどる
fn value(place: &Place) -> String {
    let row =
        "SELECT written_turn || '/' || written_reads FROM notes ORDER BY version DESC LIMIT 1";
    let row = place.one(row);
    let (turn, reads) = row.split_once('/').unwrap();
    let all = Computed::read(&place.direct()).unwrap();
    let me = format!("{:026}", 1);
    let value = all.written(&me, turn.parse().unwrap(), Some(reads.parse().unwrap()));
    value.to_string()
}

const CLOSED_TO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;

/// ACZ-21、ACZ-56：版は中身が変わったときだけ増え、古い版を見た変更と、二度目の操作では変わらない
#[test]
fn acz_21_a_version_grows_only_with_a_change_made_from_the_current_one() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    let empty = now(&place);
    assert_eq!((empty.version, empty.items.len()), (0, 0));
    let user = NoteBy::User;
    let first = save(&mut writer, 1, user, &empty.seen, &next("一")).unwrap();
    let Applied::First(items) = &first else {
        panic!()
    };
    assert_eq!((items[0].version, items[0].created), (Some(1), true));
    // 見ていた版が、もう古い。断った操作は残らないので、同じ操作IDで、見直して送り直せる
    let stale = save(&mut writer, 2, user, &empty.seen, &next("二"));
    assert!(matches!(stale, Err(ChangeError::Stale)), "{stale:?}");
    let seen = now(&place).seen;
    save(&mut writer, 2, user, &seen, &next("二")).unwrap();
    // 送り直しには、最初の結果を返す。版は増えない
    let again = save(&mut writer, 1, user, &empty.seen, &next("一"));
    assert!(matches!(again, Ok(Applied::Again(all)) if all == *items));

    // 変わらない変更も、受けたことを覚える。版は増えない
    let row = now(&place);
    let same = save(&mut writer, 3, user, &row.seen, &change(1, " 一 ")).unwrap();
    let Applied::First(items) = same else {
        panic!()
    };
    assert_eq!((items[0].version, items[0].created), (Some(2), false));
    assert_eq!(now(&place), row);
    let other = save(&mut writer, 3, user, &row.seen, &change(1, "別"));
    assert!(other.is_err(), "同じ操作IDで、内容が違う");

    let texts: Vec<_> = row.items["next"].iter().map(|i| (i.id, &*i.text)).collect();
    assert_eq!(texts, [(1, "一"), (2, "二")]);
    let reader = Reader::open(&place.root).unwrap();
    let old = reader.note_at(A, 1).unwrap().unwrap();
    assert_eq!(old.items["next"].len(), 1);
    let versions = reader.note_versions(A, 9).unwrap();
    let versions: Vec<_> = versions.iter().map(|one| one.version).collect();
    assert_eq!(versions, [2, 1]);
    assert_eq!(reader.note_at(A, 3).unwrap(), None);
}

/// 保存した中身から、同じ現在地を読み戻せる。外した番号も覚えている
#[test]
fn a_note_is_read_back_as_it_was_written() {
    let place = a_is_answering();
    let about = |kind: NoteKind| kind.about().map(|_| "\"添え\" \\ {}".to_string());
    let all = NoteKind::ALL.into_iter().map(|kind| {
        let text = format!("{}\n\"引用\" \\n\t終わり", note_kind_name(kind));
        let about = about(kind);
        (None, NoteLine { kind, text, about })
    });
    let row = edit(&place, 1, NoteBy::User, &NoteEdit::Set(all.collect()));
    let names: Vec<_> = row.items.keys().map(String::as_str).collect();
    assert_eq!(names, ["avoid", "decided", "goal", "next", "open", "see"]);
    for (name, items) in &row.items {
        assert_eq!(items[0].text, format!("{name}\n\"引用\" \\n\t終わり"));
        let kind = crate::note_kind_named(name).unwrap();
        assert_eq!(items[0].about, about(kind));
    }
    assert_eq!((row.unrecorded, row.limit), (0, 8192));
    edit(&place, 2, NoteBy::User, &NoteEdit::Done(6));
    let row = edit(&place, 3, NoteBy::User, &next("次"));
    assert_eq!(row.items["next"][1].id, 7);
}

/// エージェントの版の、書いたTurn、読んだ数、反映した位置は、保存した時の、今のTurnから決まる
#[test]
fn an_agents_note_takes_its_turn_from_the_talk_as_it_is_saved() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    record(&mut writer, A, 1, "一つ目の返事");
    given(&mut writer, 1, How::Given, Some(r#"{"all":"allow"}"#));
    given(&mut writer, 1, How::Omitted, None);
    given(&mut writer, 1, How::Opened, Some(r#"{"all":"allow"}"#));
    // 省いたものは数えない。ほかの会話の記録は、位置に入らない
    let seen = now(&place).seen;
    let end = place.one("SELECT max(seq) FROM events");
    say(&mut writer, B, "別の会話");
    answering(&mut writer, B);
    record(&mut writer, B, 1, "別の返事");
    save(&mut writer, 1, NoteBy::Agent, &seen, &next("一")).unwrap();
    assert_eq!(origins(&place), format!("agent:1/2:{end}"));

    // 見てから保存するまでに、次のTurnが始まっていた。保存した時のTurnになる
    let seen = now(&place).seen;
    next_turn(&mut writer, "次");
    record(&mut writer, A, 2, "二つ目の返事");
    let end2 = place.one("SELECT max(seq) FROM events");
    save(&mut writer, 2, NoteBy::Agent, &seen, &next("二")).unwrap();
    // 応答を終えた後の、裏の処理からの書き込みは、最後に応答したTurnのもの
    let token = sent(&mut writer);
    complete(&mut writer, A, token);
    let seen = now(&place).seen;
    save(&mut writer, 3, NoteBy::Agent, &seen, &next("三")).unwrap();
    let wanted = format!("agent:1/2:{end} agent:2/0:{end2} agent:2/0:{end2}");
    assert_eq!(origins(&place), wanted);
}

/// 応答したことのない会話では、エージェントのものと言える書き込みはない
#[test]
fn an_agent_cannot_write_before_any_answer() {
    let place = talk();
    let seen = now(&place).seen;
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "まだ送っていない");
    let refused = save(&mut writer, 1, NoteBy::Agent, &seen, &next("一"));
    assert!(matches!(refused, Err(ChangeError::NotAnswering)));
    save(&mut writer, 1, NoteBy::User, &seen, &next("一")).unwrap();
    assert_eq!(origins(&place), "user:-:0");
}

/// 利用者の版は、反映した位置も、値の元も、直す前の版から引き継ぐ。位置を進めると、その間の会話が引き継ぎから
/// 抜ける。元を空けると、送れない内容が送れるものに見える（ACZ-24）
#[test]
fn acz_24_a_persons_edit_keeps_where_the_words_came_from() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    record(&mut writer, A, 1, "一");
    let end = place.one("SELECT max(seq) FROM events");
    given(&mut writer, 1, How::Opened, Some(CLOSED_TO_CODEX));
    drop(writer);
    edit(&place, 1, NoteBy::Agent, &next("資料の中身"));
    assert_eq!(value(&place), CLOSED_TO_CODEX);

    let mut writer = place.open().unwrap();
    next_turn(&mut writer, "次");
    record(&mut writer, A, 2, "二");
    drop(writer);
    edit(&place, 2, NoteBy::User, &change(1, "少し直した"));
    // 全体を置き換えても、引き継ぐ
    let whole = NoteEdit::Set(vec![(None, line(NoteKind::Goal, "書き直した"))]);
    edit(&place, 3, NoteBy::User, &whole);
    let wanted = format!("agent:1/1:{end} user:1/1:{end} user:1/1:{end}");
    assert_eq!(origins(&place), wanted);
    assert_eq!(value(&place), CLOSED_TO_CODEX);
}

/// 次のTurnを、`left_out` を抜いて送る。受領はまだ
fn send_without(writer: &mut Writer, left_out: &[u64]) {
    let token = sent(writer);
    complete(writer, A, token);
    say(writer, A, "次");
    let prep = prepare(writer, A);
    let left_out = left_out.iter().map(|no| TurnNo(*no)).collect();
    let commit = |new: &mut crate::Fresh<'_, '_>| Op::Commit {
        prep,
        token: new.token(),
        left_out,
    };
    writer.turn(A, commit, &With::default()).unwrap();
}

/// 直す前の版を書いたTurnが、今の会話に入っていなければ、それも読んだものとして残す。残さないと、前からある項目の
/// 元をたどれなくなる
#[test]
fn acz_24_items_from_a_turn_outside_the_talk_keep_their_value() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    given(&mut writer, 1, How::Opened, Some(CLOSED_TO_CODEX));
    drop(writer);
    edit(&place, 1, NoteBy::Agent, &next("資料の中身"));
    let mut writer = place.open().unwrap();
    send_without(&mut writer, &[1]);
    let token = sent(&mut writer);
    op(&mut writer, A, Op::Ack { token });
    drop(writer);
    let opened = |turn: u64| {
        place.one(&format!(
            "SELECT group_concat(how || substr(ref, -7), ' ') FROM
             (SELECT * FROM given_items WHERE turn = {turn} ORDER BY position)"
        ))
    };
    for n in [2, 3] {
        edit(&place, n, NoteBy::Agent, &next("続き"));
        assert_eq!(value(&place), CLOSED_TO_CODEX);
        // もう今のTurnが元なので、次の書き込みでは足さない
        assert_eq!(opened(2), "opened#turn=1");
        let last = "SELECT max(written_turn || '/' || written_reads) FROM notes";
        assert_eq!(place.one(last), "2/1");
    }
}

/// 受領の前のTurnは、待ちに戻って、会話の中身を付け直すことがある。会話に入っていても、直す前の版の元と、前の応答を
/// 残す。前の応答の裏の処理が書いたかもしれないため
#[test]
fn acz_24_an_unreceived_turn_keeps_where_the_words_came_from() {
    let place = a_is_answering();
    edit(&place, 1, NoteBy::Agent, &next("一"));
    let mut writer = place.open().unwrap();
    send_without(&mut writer, &[1]);
    let token = sent(&mut writer);
    op(&mut writer, A, Op::Ack { token });
    send_without(&mut writer, &[]);
    drop(writer);
    let included = "SELECT included FROM turns WHERE number = 3";
    assert_eq!(place.one(included), "[[1,2]]");
    edit(&place, 2, NoteBy::Agent, &next("二"));
    let opened = "SELECT group_concat(substr(ref, -7), ' ') FROM given_items WHERE turn = 3";
    assert_eq!(place.one(opened), "#turn=1 #turn=2");
}

/// 秘密らしい文字列は、DBのどこにも残らない。断った操作も残らない
#[test]
fn acz_21_a_refused_secret_leaves_nothing() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    let before = place.count("requests");
    let seen = now(&place).seen;
    let secret = next(&format!("一\n{KEY}"));
    for by in [NoteBy::User, NoteBy::Agent] {
        let refused = save(&mut writer, 1, by, &seen, &secret).unwrap_err();
        let ChangeError::Note(NoteRefusal::Secret(spots)) = &refused else {
            panic!("{refused:?}")
        };
        assert_eq!((spots[0].line, spots[0].nth), (2, Some(0)));
        assert!(!format!("{refused:?} {refused}").contains(KEY));
    }
    drop(writer);
    assert_eq!((place.count("notes"), place.count("requests")), (0, before));
    let held = crate::tests::redact::holding(&place.root, KEY);
    assert!(held.is_empty(), "{held:?}");
}

/// 秘密を消した後も読めて、消す前に見ていた文では上書きできない
#[test]
fn a_note_is_read_after_an_erasure_and_not_written_back() {
    let place = a_is_answering();
    let old = edit(&place, 1, NoteBy::User, &next("合言葉は ひみつの箱 です"));
    let mut writer = place.open().unwrap();
    // 欄の名前と同じ文字列でも、欄は残る
    for secret in ["ひみつの箱", "next"] {
        writer.redact(wish(secret)).unwrap();
    }
    let row = now(&place);
    assert_eq!((row.version, row.items["next"][0].id), (1, 1));
    assert_eq!(row.items["next"][0].text, "合言葉は ［消去］ です");
    let back = save(
        &mut writer,
        2,
        NoteBy::User,
        &old.seen,
        &change(1, "ひみつの箱"),
    );
    assert!(matches!(back, Err(ChangeError::Stale)), "{back:?}");
    save(
        &mut writer,
        2,
        NoteBy::User,
        &row.seen,
        &change(1, "直した"),
    )
    .unwrap();
}

#[test]
fn a_closed_talk_keeps_its_note_unchanged() {
    let place = a_is_answering();
    let row = edit(&place, 1, NoteBy::User, &next("一"));
    let mut writer = place.open().unwrap();
    let token = sent(&mut writer);
    complete(&mut writer, A, token);
    let remove = MessageOp::Remove { thread: A };
    run(&mut writer, Ask::Message(remove), &With::default()).unwrap();
    let refused = save(&mut writer, 2, NoteBy::User, &row.seen, &next("二"));
    assert!(matches!(refused, Err(ChangeError::Closed)));
    // 前に受けた操作の送り直しには、最初の結果を返す
    let again = save(&mut writer, 1, NoteBy::User, &empty_seen(), &next("一"));
    assert!(matches!(again, Ok(Applied::Again(_))), "{again:?}");
    assert_eq!(now(&place), row);

    let input = json!({});
    let operation = Operation {
        id: Ulid::from_number(1 << 100 | 9),
        name: "note",
        caller: "x",
        input: &input,
    };
    let nobody = ThreadId(99);
    let missing = writer.change_note(&operation, nobody, NoteBy::User, "", &next("一"), &keys);
    assert!(matches!(missing, Err(ChangeError::NotThere(_))));
}

fn empty_seen() -> String {
    now(&talk()).seen
}

/// エージェントに返すのは、今のプロバイダに送れるものだけ。前のTurnで書いたものには、参照と値を付ける
#[test]
fn acz_24_the_agent_reads_its_note_only_if_it_can_be_given() {
    const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    let mut item = GivenItem::new(How::Opened);
    item.reference = Some("wmh:task/1".into());
    item.value.enforced = Some(NO_CODEX.parse().unwrap());
    let records = Records {
        given: vec![item],
        ..Records::default()
    };
    writer.record(A, TurnNo(1), &records).unwrap();
    // 直す道具は、自分で開く
    drop(writer);
    edit(&place, 1, NoteBy::Agent, &next("架空の次の一手"));
    let mut writer = place.open().unwrap();

    let read = |who, provider, untold| {
        let reader = Reader::open(&place.root).unwrap();
        reader.note_for_agent(who, provider, untold).unwrap()
    };
    // 書いたTurnが応答中なら、読んだものは足さない
    assert_eq!(read(A, "claude", false).unwrap().shown, []);
    assert!(read(A, "codex", false).is_none());
    // 値を残せないときは、制限のあるものを返さない
    assert!(read(A, "claude", true).is_none());
    assert_eq!(read(B, "codex", true).unwrap().note.version, 0);

    let token = place.one("SELECT tokens ->> 0 FROM turns WHERE state = 'sent'");
    complete(&mut writer, A, Token(number(token.parse().unwrap())));
    say(&mut writer, A, "次");
    answering(&mut writer, A);
    let shown = read(A, "claude", false).unwrap().shown;
    let own = format!("acz:thread/{}#turn=1", Ulid::from_number(A.0));
    let shown: Vec<_> = shown
        .iter()
        .map(|(own, ai)| (own.clone(), ai.to_string()))
        .collect();
    assert_eq!(shown, [(own, NO_CODEX.to_string())]);
}
