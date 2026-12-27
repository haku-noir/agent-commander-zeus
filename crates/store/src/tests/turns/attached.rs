//! 添付を置くことと、片付け。

use std::fs::{self, File};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use super::*;
use crate::tests::backup::take;
use crate::{ChangeError, MOST_ATTACHMENT, stage_attachment};

pub(super) const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0";
const OLD: &str = "2000-01-01T00:00:00.000Z";

fn folder(place: &Place) -> PathBuf {
    place.root.sky().join("attachments")
}

/// `attachments/` にあるファイルの名前
fn files(place: &Place) -> Vec<String> {
    let found = fs::read_dir(folder(place)).unwrap();
    let mut names: Vec<_> = found
        .map(|one| one.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

pub(super) fn add(
    place: &Place,
    writer: &mut Writer,
    op: u128,
    thread: ThreadId,
    name: &str,
    body: &[u8],
) -> Result<crate::Attached, ChangeError> {
    let staged = stage_attachment(&place.root, body).unwrap().unwrap();
    writer.add_attachment(Ulid::from_number(op), PERSON, thread, name, &staged)
}

const PERSON: &str = "acz:browser/1";

/// ファイルを、2日前に書いたことにする
fn aged(place: &Place, name: &str) {
    let file = File::options().write(true).open(folder(place).join(name));
    let then = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
    file.unwrap().set_modified(then).unwrap();
}

#[test]
fn an_attachment_is_kept_under_its_number() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let first = add(&place, &mut writer, 1, A, "a/b\n図.exe", PNG).unwrap();
    assert_eq!(
        (
            first.name.as_str(),
            first.media_type,
            first.bytes,
            first.again
        ),
        ("b図.exe", "image/png", PNG.len(), false)
    );
    // 拡張子は、申告の名前でなく、中身の形から
    let kept = format!("{}.png", first.id);
    assert_eq!(files(&place), [kept.as_str()]);
    assert_eq!(fs::read(folder(&place).join(&kept)).unwrap(), PNG);
    let row =
        "SELECT name || '/' || media_type || '/' || bytes || '/' || hex(digest) FROM attachments";
    let digest = crate::digest::hex(&crate::digest::of(PNG)).to_uppercase();
    assert_eq!(
        place.one(row),
        format!("b図.exe/image/png/{}/{digest}", PNG.len())
    );

    // 送り直しは、同じ番号。中身の違う送り直しは、断る。どちらも、何も足さない
    let again = add(&place, &mut writer, 1, A, "a/b\n図.exe", PNG).unwrap();
    assert_eq!((again.id, again.again), (first.id, true));
    let other = add(&place, &mut writer, 1, A, "a/b\n図.exe", b"text");
    assert!(
        matches!(
            other,
            Err(ChangeError::Store(TurnError::Store(StoreError::OpMismatch)))
        ),
        "{other:?}"
    );
    assert_eq!(files(&place), [kept.as_str()]);
    assert_eq!(place.one("SELECT count(*) FROM attachments"), "1");

    let reader = Reader::open(&place.root).unwrap();
    let found = reader.attachment(&place.root, first.id).unwrap().unwrap();
    assert_eq!(found.path, folder(&place).join(&kept));
    let none = reader.attachment(&place.root, Ulid::from_number(9));
    assert_eq!(none.unwrap(), None);
    fs::remove_file(found.path).unwrap();
    assert_eq!(reader.attachment(&place.root, first.id).unwrap(), None);
}

#[test]
fn only_an_open_talk_takes_an_attachment() {
    let place = talk();
    place.raw(
        "UPDATE threads SET archived_at = 'x' WHERE id = printf('%026d', 2);
         UPDATE threads SET deleted_at = 'x', title = NULL WHERE id = printf('%026d', 3)",
    );
    let mut writer = place.open().unwrap();
    let closed = add(&place, &mut writer, 1, B, "a", PNG);
    assert!(matches!(closed, Err(ChangeError::Closed)), "{closed:?}");
    for (op, who) in [(2, ThreadId(3)), (3, ThreadId(99))] {
        let gone = add(&place, &mut writer, op, who, "a", PNG);
        assert!(matches!(gone, Err(ChangeError::NotThere(_))), "{gone:?}");
    }
    assert_eq!(files(&place), [""; 0]);

    for body in [&b""[..], b"MZ\x90\0\x03\0"] {
        assert!(stage_attachment(&place.root, body).unwrap().is_none());
    }
    let most = vec![b'a'; MOST_ATTACHMENT + 1];
    assert!(stage_attachment(&place.root, &most).unwrap().is_none());
    assert!(stage_attachment(&place.root, &most[1..]).unwrap().is_some());
    assert_eq!(files(&place), [""; 0]);
}

#[test]
fn unused_attachments_go_after_a_day() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let [used, unused, young] = [(1, "a"), (2, "b"), (3, "c")]
        .map(|(op, name)| add(&place, &mut writer, op, A, name, name.as_bytes()).unwrap());
    place.raw(&format!(
        "INSERT INTO turns (thread_id, number, state, created_at)
             VALUES (printf('%026d', 1), 1, 'waiting', 'x');
         INSERT INTO turn_inputs (id, thread_id, turn, kind, body, attachments, created_at, withdrawn_at)
             VALUES (printf('%026d', 98), printf('%026d', 1), 1, 'user', 'x', '[\"{}\"]', 'x', 'x');
         UPDATE attachments SET at = '{OLD}' WHERE id IN ('{}', '{}')",
        used.id, used.id, unused.id
    ));
    let name = |id: Ulid| format!("{id}.txt");
    for id in [used.id, unused.id, young.id] {
        aged(&place, &name(id));
    }
    // 行のないもの。書いたばかりのものは、これから行ができるかもしれない
    let (stray, fresh) = (name(Ulid::from_number(5)), name(Ulid::from_number(6)));
    for (file, old) in [(&stray, true), (&fresh, false)] {
        fs::write(folder(&place).join(file), "x").unwrap();
        if old {
            aged(&place, file);
        }
    }

    writer.sweep_attachments().unwrap();
    // 取り下げた入力の添付は、本文と同じく残る
    let mut rows = [used.id.to_string(), young.id.to_string()];
    rows.sort();
    let left = "SELECT group_concat(id, ' ' ORDER BY id) FROM attachments";
    assert_eq!(place.one(left), rows.join(" "));
    let mut kept = vec![name(used.id), name(young.id), fresh];
    kept.sort();
    assert_eq!(files(&place), kept);
}

/// 控えが指すファイルは、行がなくなっても残す。控えの中身が分からない間は、どれも消さない
#[test]
fn files_that_a_backup_names_stay() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let added = add(&place, &mut writer, 1, A, "a", b"a").unwrap();
    let backup = take(&mut writer);
    assert_eq!(
        backup.attachments.iter().collect::<Vec<_>>(),
        [&added.id.to_string()]
    );
    let kept = format!("{}.txt", added.id);
    place.raw(&format!("UPDATE attachments SET at = '{OLD}'"));
    aged(&place, &kept);
    writer.sweep_attachments().unwrap();
    assert_eq!(place.one("SELECT count(*) FROM attachments"), "0");
    assert_eq!(files(&place), [kept.as_str()]);

    // 記録を読めない控えがある
    let record = place.root.sky().join("backup");
    let record = record.join(format!("{}.json", backup.id));
    let good = fs::read(&record).unwrap();
    let stray = format!("{}.txt", Ulid::from_number(5));
    fs::write(folder(&place).join(&stray), "x").unwrap();
    aged(&place, &stray);
    fs::write(&record, "broken").unwrap();
    writer.sweep_attachments().unwrap();
    assert_eq!(files(&place).len(), 2);

    fs::write(&record, good).unwrap();
    writer.sweep_attachments().unwrap();
    assert_eq!(files(&place), [kept.as_str()]);
}

/// 上げている途中で落ちたファイルは、次に開くときに消える
#[test]
fn half_uploaded_files_go_at_the_next_open() {
    let place = talk();
    let staged = stage_attachment(&place.root, b"a").unwrap().unwrap();
    std::mem::forget(staged);
    assert_eq!(files(&place).len(), 1);
    drop(place.open().unwrap());
    assert_eq!(files(&place), [""; 0]);
}

/// 確かめた後に片付けや別の会話が割り込んでも、この会話にない添付を指す入力は、保存しない
#[test]
fn an_input_points_only_to_files_of_its_talk() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let mine = add(&place, &mut writer, 1, A, "a.png", PNG).unwrap().id;
    let theirs = add(&place, &mut writer, 2, B, "b.png", PNG).unwrap().id;
    let unknown = Ulid::from_number(3);
    for (files, fine) in [
        (vec![theirs], false),
        (vec![unknown], false),
        (vec![mine, mine], false),
        (vec![mine], true),
    ] {
        let input = Input::new(InputId(new_id(&mut writer)), Source::User);
        let content = Content {
            body: Some("見て".into()),
            attachments: files.clone(),
            ..Content::default()
        };
        let with = With {
            input: Some(content),
            ..With::default()
        };
        let duplicate = false;
        let ask = Ask::Op(A, Op::Arrive { input, duplicate });
        assert_eq!(run(&mut writer, ask, &with).is_ok(), fine, "{files:?}");
    }
    assert_eq!(place.one("SELECT count(*) FROM turn_inputs"), "1");
}
