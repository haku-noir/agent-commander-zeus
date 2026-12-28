//! 担当と依頼の画面が読む、待ちの輪と、自分からは動き出さない会話。

use super::*;

#[test]
fn a_talk_rests_unless_it_is_moving_or_waiting_for_an_answer() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let asked = [format!("{:026}", 1), format!("{:026}", 2)];
    let look = |writer: &mut Writer| {
        let now = writer.now().unwrap().0;
        let reader = Reader::open(&place.root).unwrap();
        let waits = reader.waits(now, &asked).unwrap();
        let resting: Vec<bool> = asked
            .iter()
            .map(|one| waits.resting.contains(one))
            .collect();
        (resting, waits.cycles)
    };
    let request = |writer: &mut Writer, from, to| {
        let id = MessageId(new_id(writer));
        let kind = MessageKind::Request { confirm: false };
        let op = MessageOp::Send { id, kind, from, to };
        writer.message(|_| op, &letter(1, "本文")).unwrap();
    };

    say(&mut writer, A, "頼み");
    let mine = answering(&mut writer, A);
    assert_eq!(look(&mut writer).0, [false, true], "応答中と、何もない会話");
    request(&mut writer, A, B);
    complete(&mut writer, A, mine);
    assert_eq!(
        look(&mut writer).0,
        [false, false],
        "返事を待つ方と、すぐ始められる方"
    );
    let theirs = answering(&mut writer, B);
    complete(&mut writer, B, theirs);
    let (resting, cycles) = look(&mut writer);
    assert_eq!(
        (resting, cycles.len()),
        (vec![false, true], 0),
        "番を持つのに、何も待たずに終えた方"
    );

    // 互いに頼んで、どちらも終えると、輪になる
    say(&mut writer, B, "頼み返して");
    let theirs = answering(&mut writer, B);
    request(&mut writer, B, A);
    complete(&mut writer, B, theirs);
    let mine = answering(&mut writer, A);
    complete(&mut writer, A, mine);
    let (resting, cycles) = look(&mut writer);
    assert_eq!(resting, [false, false]);
    assert_eq!(cycles.iter().map(Vec::len).collect::<Vec<_>>(), [2]);
    assert_eq!(reader_letters(&place).len(), 2);

    // 止めた会話は、返事を待っていても、動き出さない
    stop(&mut writer, A);
    assert_eq!(look(&mut writer).0, [true, false]);
}

fn reader_letters(place: &Place) -> Vec<crate::LetterRow> {
    Reader::open(&place.root).unwrap().open_letters().unwrap()
}

fn stop(writer: &mut Writer, who: ThreadId) {
    let (by, unwritten) = (Stopper::User, None);
    op(writer, who, Op::Stop { by, unwritten });
}
