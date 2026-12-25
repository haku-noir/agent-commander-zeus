//! 現在地の変更（6章、ACZ-21）。

use acz_rules::*;
use proptest::prelude::*;

/// 試験での、秘密らしい文字列。
const KEY: &str = "架空の鍵";

fn keys(text: &str) -> Vec<usize> {
    let rows = text.split('\n').enumerate();
    rows.filter(|(_, row)| row.contains(KEY))
        .map(|(at, _)| at + 1)
        .collect()
}

fn line(kind: NoteKind, text: &str, about: Option<&str>) -> NoteLine {
    NoteLine {
        kind,
        text: text.into(),
        about: about.map(Into::into),
    }
}

fn add(kind: NoteKind, text: &str) -> NoteEdit {
    NoteEdit::Add(line(kind, text, None))
}

fn text(id: u32, text: &str) -> NoteEdit {
    NoteEdit::Change {
        id,
        text: Some(text.into()),
        about: None,
    }
}

fn change(now: &Note, edit: &NoteEdit) -> Result<Option<Note>, NoteRefusal> {
    change_note(now, true, edit, &keys)
}

#[track_caller]
fn ok(now: &Note, edit: &NoteEdit) -> Note {
    change(now, edit).unwrap().expect("変わるはず")
}

#[track_caller]
fn refused(now: &Note, edit: &NoteEdit) -> NoteRefusal {
    change(now, edit).unwrap_err()
}

/// 1から順に、各欄を1件ずつ。
fn whole() -> Note {
    let lines = [
        line(NoteKind::Goal, "写真を並べ替える", None),
        line(NoteKind::Decided, "撮影日で並べる", Some("wmh:decision/1")),
        line(NoteKind::Decided, "動画は除く", None),
        line(NoteKind::Open, "日付のない写真の扱い", Some("利用者の答え")),
        line(NoteKind::Next, "並べ替えの試験", None),
        line(NoteKind::Avoid, "元の写真を消さない", None),
        line(NoteKind::See, "docs/order.md", Some("並べ方を変えるとき")),
    ];
    let lines = lines.into_iter().map(|line| (None, line));
    ok(&Note::default(), &NoteEdit::Set(lines.collect()))
}

fn ids(note: &Note) -> Vec<u32> {
    note.items().iter().map(|item| item.id).collect()
}

#[test]
fn the_words_show_every_kind_with_its_numbers() {
    let words = "### 目的
- [1] 写真を並べ替える
### 決まったこと
- [2] 撮影日で並べる（記録先：wmh:decision/1）
- [3] 動画は除く（未記録）
### 未決
- [4] 日付のない写真の扱い（待っているもの：利用者の答え）
### 次の一手
- [5] 並べ替えの試験
### 触れてはいけないこと
- [6] 元の写真を消さない
### 参照先
- [7] docs/order.md（開くとき：並べ方を変えるとき）
";
    let note = whole();
    assert_eq!(note.words(), words);
    assert_eq!(note.bytes(), words.len());
    let left: Vec<_> = note.unrecorded().map(|item| item.id).collect();
    assert_eq!(left, [3]);
    assert_eq!(Note::default().words(), "");
}

#[test]
fn one_item_is_added_changed_and_done_without_touching_the_others() {
    let first = whole();
    let note = ok(&first, &add(NoteKind::Open, " 並べ替えの速さ\r\n二行目 "));
    assert_eq!(ids(&note), [1, 2, 3, 4, 8, 5, 6, 7], "欄の順、書いた順");
    // 文の中の見出しは、欄の見出しに見えない
    assert!(note.words().contains("- [8] 並べ替えの速さ\n  二行目\n"));

    let recorded = NoteEdit::Change {
        id: 3,
        text: None,
        about: Some(Some("wmh:decision/2".into())),
    };
    let note = ok(&note, &recorded);
    assert_eq!(note.unrecorded().count(), 0);
    let back = NoteEdit::Change {
        id: 3,
        text: None,
        about: Some(None),
    };
    assert_eq!(ok(&note, &back).unrecorded().count(), 1);

    let note = ok(&note, &NoteEdit::Done(8));
    assert_eq!(ids(&note), ids(&first));
    // 外した番号は、もう使わない
    let note = ok(&note, &add(NoteKind::Next, "次"));
    assert_eq!(ids(&note), [1, 2, 3, 4, 5, 9, 6, 7]);
}

#[test]
fn the_whole_is_replaced_keeping_the_named_items() {
    let set = |all: &[(Option<u32>, &str)]| {
        let all = all.iter();
        NoteEdit::Set(
            all.map(|(id, text)| (*id, line(NoteKind::Next, text, None)))
                .collect(),
        )
    };
    let note = ok(&whole(), &set(&[(None, "新しい"), (Some(5), "直した")]));
    assert_eq!(ids(&note), [8, 5]);
    let words = "### 次の一手\n- [8] 新しい\n- [5] 直した\n";
    assert_eq!(note.words(), words);
    assert_eq!(
        refused(&note, &set(&[(Some(5), "一"), (Some(5), "二")])),
        NoteRefusal::TwiceNamed(5)
    );
    // 前に外した番号は、付け直せない
    assert_eq!(
        refused(&note, &set(&[(Some(1), "一")])),
        NoteRefusal::NoSuchItem(1)
    );
    assert!(ok(&note, &set(&[])).is_empty());
}

/// 版は、中身が変わったときだけ増える
#[test]
fn the_same_words_change_nothing() {
    let note = whole();
    assert_eq!(change(&note, &text(5, " 並べ替えの試験\n")), Ok(None));
    let same = note.items().iter().cloned();
    let same = same.map(|item| (Some(item.id), item.line)).collect();
    assert_eq!(change(&note, &NoteEdit::Set(same)), Ok(None));
}

#[test]
fn acz_21_an_edit_made_from_another_version_is_refused() {
    for edit in [
        add(NoteKind::Next, "次"),
        text(5, "次"),
        NoteEdit::Done(5),
        NoteEdit::Set(vec![]),
        // 中身が変わらなくても、見ていた版が違う
        text(5, "並べ替えの試験"),
    ] {
        let found = change_note(&whole(), false, &edit, &keys);
        assert_eq!(found, Err(NoteRefusal::Stale), "{edit:?}");
    }
}

/// 示すのは場所だけ。文は、答えのどこにも出ない
#[test]
fn acz_21_a_secret_is_told_by_its_line_only() {
    let secret = format!("一行目\n二行目 {KEY}\n{KEY}");
    let spot = |id, nth, about, line| NoteSpot {
        id,
        nth,
        about,
        line,
    };
    let note = whole();
    let about = NoteLine {
        about: Some(KEY.into()),
        ..line(NoteKind::See, "場所", None)
    };
    let cases = [
        (
            add(NoteKind::Next, &secret),
            vec![spot(None, Some(0), false, 2), spot(None, Some(0), false, 3)],
        ),
        (
            text(5, &secret),
            vec![
                spot(Some(5), Some(0), false, 2),
                spot(Some(5), Some(0), false, 3),
            ],
        ),
        (
            NoteEdit::Set(vec![
                (Some(5), line(NoteKind::Next, "よい", None)),
                (None, about),
            ]),
            vec![spot(None, Some(1), true, 1)],
        ),
    ];
    for (edit, spots) in cases {
        let found = refused(&note, &edit);
        assert!(!format!("{found:?}").contains(KEY));
        assert_eq!(found, NoteRefusal::Secret(spots));
    }
    // 前からある項目に見つかっても、保存しない。その項目を直すか外せば、通る
    let mut items = note.items().to_vec();
    items[0].line.text = KEY.into();
    let old = Note::new(items, note.last());
    assert_eq!(
        refused(&old, &add(NoteKind::Next, "次")),
        NoteRefusal::Secret(vec![spot(Some(1), None, false, 1)])
    );
    ok(&old, &NoteEdit::Done(1));
    ok(&old, &text(1, "目的"));
}

#[test]
fn what_cannot_be_written_is_refused_with_its_place() {
    let note = whole();
    let spot = |about, line| NoteSpot {
        id: None,
        nth: Some(0),
        about,
        line,
    };
    let with = |kind, about: &str| NoteEdit::Add(line(kind, "文", Some(about)));
    for (edit, why) in [
        (
            add(NoteKind::Next, " \n "),
            NoteRefusal::Empty(spot(false, 1)),
        ),
        (
            add(NoteKind::Next, "一\n二\u{7}"),
            NoteRefusal::BadCharacter(spot(false, 2)),
        ),
        (
            with(NoteKind::See, "一\n二"),
            NoteRefusal::BadCharacter(spot(true, 1)),
        ),
        (
            with(NoteKind::Next, "何か"),
            NoteRefusal::NothingToAdd(spot(true, 1)),
        ),
        (add(NoteKind::Goal, "別の目的"), NoteRefusal::SecondGoal),
        (text(99, "x"), NoteRefusal::NoSuchItem(99)),
        (NoteEdit::Done(99), NoteRefusal::NoSuchItem(99)),
    ] {
        assert_eq!(refused(&note, &edit), why, "{edit:?}");
    }
    // 空の添え書きは、ないのと同じ
    let empty = ok(&note, &with(NoteKind::Next, " "));
    assert_eq!(empty.items()[5].line.about, None);
}

/// 縮める候補は大きい順。未決と、触れてはいけないことは入れない
#[test]
fn acz_17_too_long_a_note_names_what_may_be_cut() {
    let mut note = whole();
    for (kind, bytes) in [
        (NoteKind::Open, 3_000),
        (NoteKind::Avoid, 2_000),
        (NoteKind::Decided, 1_500),
    ] {
        note = ok(&note, &add(kind, &"x".repeat(bytes)));
    }
    let NoteRefusal::TooLong { bytes, shrink } =
        refused(&note, &add(NoteKind::Next, &"y".repeat(1_400)))
    else {
        panic!()
    };
    assert!(bytes > NOTE_LIMIT);
    let first: Vec<_> = shrink
        .iter()
        .take(2)
        .map(|one| (one.id, one.kind))
        .collect();
    assert_eq!(
        first,
        [(Some(10), NoteKind::Decided), (None, NoteKind::Next)]
    );
    let kept = [NoteKind::Open, NoteKind::Avoid];
    assert!(shrink.iter().all(|one| !kept.contains(&one.kind)));
    assert!(shrink.windows(2).all(|w| w[0].bytes >= w[1].bytes));

    // ちょうど上限なら通り、1バイト超えれば断る
    let room = NOTE_LIMIT - ok(&note, &add(NoteKind::Next, "z")).bytes() + 1;
    let full = ok(&note, &add(NoteKind::Next, &"z".repeat(room)));
    assert_eq!(full.bytes(), NOTE_LIMIT);
    let over = refused(&note, &add(NoteKind::Next, &"z".repeat(room + 1)));
    assert!(matches!(over, NoteRefusal::TooLong { .. }));
}

/// 秘密を消した跡で上限を超えていても、縮める変更は受ける
#[test]
fn a_note_already_over_the_limit_can_shrink() {
    let item = |id, bytes: usize| NoteItem {
        id,
        line: line(NoteKind::Decided, &"x".repeat(bytes), None),
    };
    let over = Note::new(vec![item(1, 5_000), item(2, 5_000)], 2);
    ok(&over, &text(1, &"x".repeat(4_000)));
    assert!(matches!(
        refused(&over, &text(1, &"x".repeat(5_001))),
        NoteRefusal::TooLong { .. }
    ));
}

#[test]
fn there_are_not_too_many_items() {
    let many = |n| NoteEdit::Set(vec![(None, line(NoteKind::Next, "x", None)); n]);
    let note = ok(&Note::default(), &many(NOTE_MOST));
    assert_eq!(
        refused(&note, &add(NoteKind::Next, "x")),
        NoteRefusal::TooMany
    );
    assert_eq!(
        refused(&Note::default(), &many(NOTE_MOST + 1)),
        NoteRefusal::TooMany
    );
}

fn any_kind() -> impl Strategy<Value = NoteKind> {
    prop::sample::select(NoteKind::ALL.to_vec())
}

fn any_line() -> impl Strategy<Value = NoteLine> {
    let words = prop_oneof![
        8 => "[a-zあ-お \n\"\\\\]{0,40}",
        1 => Just(format!("x\n{KEY}")),
        2 => (500usize..3_000).prop_map(|n| "長".repeat(n / 3)),
    ];
    let about = prop::option::of(prop_oneof![8 => "[a-z/ ]{0,20}", 1 => Just(KEY.into())]);
    (any_kind(), words, about).prop_map(|(kind, text, about)| NoteLine { kind, text, about })
}

fn any_edit() -> impl Strategy<Value = NoteEdit> {
    let id = 1u32..12;
    let named = (prop::option::of(id.clone()), any_line());
    prop_oneof![
        6 => any_line().prop_map(NoteEdit::Add),
        3 => (id.clone(), any_line()).prop_map(|(id, line)| NoteEdit::Change {
            id,
            text: Some(line.text),
            about: Some(line.about),
        }),
        2 => id.prop_map(NoteEdit::Done),
        1 => prop::collection::vec(named, 0..6).prop_map(NoteEdit::Set),
    ]
}

proptest! {
    /// どの順で直しても、保存する版は、上限に収まり、秘密を含まず、番号が重ならない。書いていない項目は変わらない
    #[test]
    fn acz_19_21_every_saved_note_keeps_the_rules(edits in prop::collection::vec(any_edit(), 1..40)) {
        let mut now = Note::default();
        let mut gone: Vec<u32> = vec![];
        for edit in edits {
            let made = change(&now, &edit);
            prop_assert_eq!(&made, &change(&now, &edit), "同じ材料からは、同じ答え");
            let Ok(Some(new)) = made else { continue };
            prop_assert!(new.bytes() <= NOTE_LIMIT && new.items().len() <= NOTE_MOST);
            prop_assert!(!new.words().contains(KEY));
            prop_assert!(new.words() != now.words());
            let mut ids = ids(&new);
            ids.sort_unstable();
            prop_assert!(ids.windows(2).all(|w| w[0] < w[1]) && ids.iter().all(|id| *id <= new.last()));
            prop_assert!(!ids.iter().any(|id| gone.contains(id)), "外した番号を、また使った");
            let touched = match &edit {
                NoteEdit::Change { id, .. } | NoteEdit::Done(id) => Some(*id),
                _ => None,
            };
            if !matches!(edit, NoteEdit::Set(_)) {
                for item in now.items().iter().filter(|item| Some(item.id) != touched) {
                    prop_assert!(new.items().contains(item), "触れていない項目が変わった");
                }
            }
            gone.extend(now.items().iter().map(|i| i.id).filter(|id| !ids.contains(id)));
            // 保存した形から作り直しても、同じ
            prop_assert_eq!(&Note::new(new.items().to_vec(), new.last()), &new);
            now = new;
        }
    }
}
