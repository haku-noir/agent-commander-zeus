//! 消した結果の、ほかの製品に返す形と、その残し方（製品間の約束の3章、ACZ-46、ACZ-56）。

use std::path::Path;

use super::backup::take;
use super::redact::{cut, holding, one, run, saying, secrets, wish};
use super::restore::{back, break_db};
use super::results::{THREAD, save, talk};
use super::*;
use crate::table_tests::erasing;
use crate::{BeyondKind, Field, Redacted, Spot, Told, Wish, Workspaces, backups};

const KEY: &str = "hidden-word-77";
const HIDDEN: &str = "［消去］";

fn spot(field: Field, count: u64) -> Spot {
    Spot {
        reference: Some(format!("acz:thread/{THREAD}#turn=1")),
        field,
        count,
    }
}

/// 同じ操作IDで、もう一度頼んだときの答え
#[track_caller]
fn sent_again(writer: &mut Writer, first: &Wish) -> Option<Told> {
    match writer.redact(same(first)).unwrap() {
        Redacted::Before(past) => past.told,
        other => panic!("前に消したと答えるはず: {other:?}"),
    }
}

fn same(first: &Wish) -> Wish {
    Wish {
        op: first.op,
        reason: first.reason.clone(),
        ..wish(KEY)
    }
}

/// 鍵の書かれた所が三つある会話と、控え二つ。作業場所は、本物のフォルダ
fn written() -> (Place, Writer) {
    let place = talk();
    let mut writer = place.open().unwrap();
    saying(&mut writer, "agent", Some(&format!("鍵は {KEY}")));
    save(&mut writer, &format!("{KEY} と {KEY}")).unwrap();
    take(&mut writer);
    take(&mut writer);
    let work = place.root.path().join("../work");
    fs::create_dir_all(&work).unwrap();
    let work = fs::canonicalize(work).unwrap();
    let work = work.to_string_lossy();
    let work = work.strip_prefix(r"\\?\").unwrap_or(&work);
    run(
        &mut writer,
        &format!("UPDATE workspaces SET path = '{work}', path_key = '{work}'"),
    );
    (place, writer)
}

fn work(place: &Place) -> std::path::PathBuf {
    place.root.path().join("../work")
}

fn changed(writer: &mut Writer, path: &str) {
    run(
        writer,
        &format!("INSERT INTO turn_files VALUES ('{THREAD}', 1, '{path}')"),
    );
}

/// リンクを作る。Windowsでは、権限の要らないジャンクション
fn link(from: &Path, to: &Path) {
    // `/` は、`mklink` の指定とみなされる
    let native = |path: &Path| {
        let path = path.to_string_lossy();
        path.replace('/', std::path::MAIN_SEPARATOR_STR)
    };
    let windows = Command::new("cmd")
        .args(["/c", "mklink", "/J", &native(from), &native(to)])
        .output();
    if windows.is_err() {
        let unix = Command::new("ln").arg("-s").args([to, from]).status();
        assert!(unix.unwrap().success());
    }
    let real = |path: &Path| fs::canonicalize(path).unwrap();
    assert_eq!(real(from), real(to), "リンクになっていない");
}

/// 返した結果が、そのまま残り、送り直しに返る。所と件数は、消す前に見たものと同じ
#[test]
fn acz_56_what_was_told_is_told_again() {
    let (place, mut writer) = written();
    fs::write(work(&place).join(".env"), format!("KEY={KEY}")).unwrap();
    changed(&mut writer, ".env");
    let look = writer.redactor().look(&secrets(&[KEY])).unwrap();
    let first = wish(KEY);
    let told = writer.redact(same(&first)).unwrap().done().told;
    let found = [spot(Field::Utterance, 1), spot(Field::ToolResult, 2)];
    assert_eq!((Told::from(&look).found, look.total), (found.to_vec(), 3));
    assert_eq!(told.found, found);
    // 消しても残る所は、消す前にも同じに示す
    assert_eq!(Told::from(&look).outside, told.outside);
    assert!(told.erased && !told.pending);
    assert_eq!(told.backups_erased, 2);
    let [file] = &told.outside[..] else {
        panic!("{told:?}")
    };
    assert_eq!(
        (file.kind, file.place.as_str()),
        (BeyondKind::WorkspaceFile, "写真: .env")
    );
    assert_eq!(sent_again(&mut writer, &first), Some(told.clone()));
    drop(writer);
    let mut writer = place.open().unwrap();
    assert_eq!(sent_again(&mut writer, &first), Some(told));
    // 作業フォルダのファイルには触らない
    let left = fs::read_to_string(work(&place).join(".env")).unwrap();
    assert_eq!(left, format!("KEY={KEY}"));
}

/// どの段で止まっても、続きの結果に、前の回に見つけた数が入る。二重にも数えない
#[test]
fn acz_46_the_rest_of_a_stopped_erasure_tells_the_whole() {
    let points = [
        "redact:noted",
        "redact:changed",
        "redact:committed",
        "redact:stored",
        "redact:compacted",
        "redact:backup",
        "redact:discarded",
        "redact:checked",
        "redact:finished",
    ];
    let one = |point: &'static str| {
        let (_place, mut writer) = written();
        let whole = writer.redactor().look(&secrets(&[KEY])).unwrap();
        let first = wish(KEY);
        cut(&mut writer, same(&first), point);
        let told = match writer.redact(same(&first)).unwrap() {
            Redacted::Done(done) => done.told,
            Redacted::Before(past) => past.told.unwrap(),
            other => panic!("{point}: {other:?}"),
        };
        assert_eq!(told.found, Told::from(&whole).found, "{point}");
        assert_eq!((told.backups_erased, told.pending), (2, false), "{point}");
        assert_eq!(sent_again(&mut writer, &first), Some(told), "{point}");
    };
    std::thread::scope(|scope| {
        for some in points.chunks(3) {
            scope.spawn(move || some.iter().for_each(|point| one(point)));
        }
    });
}

/// 前の操作の続きとして終えたら、前の操作の結果も、残っていないことになる
#[test]
fn both_operations_end_when_the_rest_is_done() {
    let (place, mut writer) = written();
    fs::write(work(&place).join("a.txt"), KEY).unwrap();
    changed(&mut writer, "a.txt");
    let first = wish(KEY);
    cut(&mut writer, same(&first), "redact:committed");
    let next = Wish {
        continues: Some(first.op),
        ..wish(KEY)
    };
    let next_op = same(&next);
    let done = writer.redact(next).unwrap().done();
    // 続きには、もう見つからない。届かない所は、前の回に見つけたものも示す
    assert_eq!((done.told.found.len(), done.told.outside.len()), (0, 1));
    assert_eq!(sent_again(&mut writer, &next_op), Some(done.told));
    let before = sent_again(&mut writer, &first).unwrap();
    assert_eq!((before.found.len(), before.pending), (2, false));
}

/// 会話から消えて、もう調べる会話がなくても、初めに示した作業フォルダのファイルは、同じ操作IDの続きから落とさない
#[test]
fn acz_46_a_file_told_first_is_told_by_the_rest_of_the_same_operation() {
    let (place, mut writer) = written();
    fs::write(work(&place).join("a.txt"), KEY).unwrap();
    changed(&mut writer, "a.txt");
    let id = backups(&place.root).unwrap()[0].id;
    fs::write(place.root.backup().join(format!("{id}.sqlite3.gz")), "x").unwrap();
    let first = wish(KEY);
    let accepted = || Wish {
        accept_unreachable: true,
        ..same(&first)
    };
    let kinds = |told: &Told| -> Vec<_> { told.outside.iter().map(|one| one.kind).collect() };
    let both = [BeyondKind::WorkspaceFile, BeyondKind::UnusableBackup];
    let told = writer.redact(accepted()).unwrap().done().told;
    assert_eq!((kinds(&told), told.pending), (both.to_vec(), true));
    // 残りがある間の続き
    let again = writer.redact(accepted()).unwrap().done().told;
    assert_eq!(
        (kinds(&again), again.pending, &again.found),
        (both.to_vec(), true, &told.found)
    );
    // 使えない控えがなくなれば、それだけを外して終わる
    writer.backups().remove_unusable(id).unwrap();
    let last = match writer.redact(accepted()).unwrap() {
        Redacted::Done(done) => done.told,
        Redacted::Before(past) => past.told.unwrap(),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        (kinds(&last), last.pending),
        (vec![BeyondKind::WorkspaceFile], false)
    );
    assert_eq!(sent_again(&mut writer, &first), Some(last));
}

/// 使えない控えがなくなって、自動で終わったら、残っていないことになる
#[test]
fn an_erasure_that_ends_by_itself_is_no_longer_pending() {
    let (place, mut writer) = written();
    let id = backups(&place.root).unwrap()[0].id;
    fs::write(place.root.backup().join(format!("{id}.sqlite3.gz")), "x").unwrap();
    let first = wish(KEY);
    let accepted = Wish {
        accept_unreachable: true,
        ..same(&first)
    };
    let told = writer.redact(accepted).unwrap().done().told;
    assert!(told.pending && told.backups_erased == 1, "{told:?}");
    let waits = told.outside.last().unwrap();
    assert_eq!(
        (waits.kind, &waits.place),
        (BeyondKind::UnusableBackup, &id.to_string())
    );
    assert!(waits.at.is_some());
    let kept: i64 = one(
        &place,
        "SELECT json_extract(result, '$.pending') FROM erasures",
    );
    assert_eq!(kept, 1);
    writer.backups().remove_unusable(id).unwrap();
    drop(writer);
    let mut writer = place.open().unwrap();
    let wanted = Told {
        pending: false,
        outside: vec![],
        ..told
    };
    assert_eq!(sent_again(&mut writer, &first), Some(wanted));
}

/// 消した文字列が、ファイルか、書き出した場所か、作業場所の名前にあっても、返すものにも、残すものにも入らない。
/// 残した名前に、後から消す文字列があれば、それも消える
#[test]
fn acz_46_a_name_with_the_word_is_told_without_it() {
    let (place, mut writer) = written();
    let out = place.root.path().join(format!("../out-{KEY}"));
    writer.start_export(&out).unwrap().finish().unwrap();
    run(
        &mut writer,
        &format!("UPDATE workspaces SET name = '{KEY} の仕事部屋'"),
    );
    let name = format!("memo-{KEY}.txt");
    fs::write(work(&place).join(&name), KEY).unwrap();
    changed(&mut writer, &name);
    let first = wish(KEY);
    let told = writer.redact(same(&first)).unwrap().done().told;
    let shown = serde_json::to_string(&told).unwrap();
    assert!(!shown.contains(KEY), "{shown}");
    let kinds: Vec<_> = told.outside.iter().map(|one| one.kind).collect();
    assert_eq!(kinds, [BeyondKind::WorkspaceFile, BeyondKind::Export]);
    assert_eq!(
        told.outside[0].place,
        format!("{HIDDEN} の仕事部屋: memo-{HIDDEN}.txt")
    );
    assert_eq!(holding(&place.root, KEY), [""; 0]);

    writer.redact(wish("の仕事部屋")).unwrap().done();
    assert_eq!(holding(&place.root, "の仕事部屋"), [""; 0]);
    let again = sent_again(&mut writer, &first).unwrap();
    assert_eq!(
        again.outside[0].place,
        format!("{HIDDEN} {HIDDEN}: memo-{HIDDEN}.txt")
    );
    assert_eq!(again.found, told.found);
    // 後の消去で、内容の照合値はなくなっている。それでも、ほかの人の頼みには返さない
    let other = Wish {
        by: Some("wmh:actor/2".into()),
        ..same(&first)
    };
    assert_eq!(writer.redact(other).unwrap_err().code(), "op_mismatch");
    // 種類の名前や時刻に当たる文字列でも、残した結果は読める
    for word in ["workspace_file", "utterance"] {
        saying(&mut writer, "agent", Some(&format!("語は {word}")));
        writer.redact(wish(word)).unwrap().done();
        let now = sent_again(&mut writer, &first).unwrap();
        assert_eq!((now.found, now.outside.len()), (told.found.clone(), 2));
    }
}

/// 控えから戻した後。今のDBが読めれば結果を引き継ぎ、読めなければ、結果がないと分かる
#[test]
fn a_result_goes_over_a_restore_only_when_it_can_be_read() {
    for readable in [true, false] {
        let (place, mut writer) = written();
        let info = take(&mut writer);
        let first = wish(KEY);
        let told = writer.redact(same(&first)).unwrap().done().told;
        drop(writer);
        if !readable {
            break_db(&place);
        }
        back(&place, &info).unwrap();
        let mut writer = place.open().unwrap();
        let again = sent_again(&mut writer, &first);
        assert_eq!(again, readable.then_some(told));
        let Redacted::Before(past) = writer.redact(same(&first)).unwrap() else {
            panic!()
        };
        assert_eq!(past.items[0].reference, format!("acz:thread/{THREAD}"));
    }
}

/// 秘密の入り得るどの列にも、返す種類がある。件数の合計は、利用者に示す合計と同じ
#[test]
fn every_place_is_told_as_a_field_of_the_contract() {
    let place = empty();
    fs::create_dir_all(place.root.sky()).unwrap();
    let secret = super::redact::SECRET;
    erasing::full_of(secret, &place.root.db());
    let writer = place.open().unwrap();
    let look = writer.redactor().look(&secrets(&[secret])).unwrap();
    let told = Told::from(&look);
    let sum: u64 = told.found.iter().map(|one| one.count).sum();
    assert_eq!(sum, look.total);
    let kinds = |field| {
        let of = told
            .found
            .iter()
            .filter(move |one: &&Spot| one.field == field);
        let kinds = of.map(|one| {
            one.reference
                .as_ref()?
                .split(['/', ':'])
                .nth(1)
                .map(str::to_owned)
        });
        kinds.collect::<std::collections::BTreeSet<_>>()
    };
    let named = |name: &str| Some(name.to_owned());
    // 開ける参照があれば付ける
    assert!(
        kinds(Field::Instructions).contains(&named("profile")),
        "{told:?}"
    );
    assert!(
        kinds(Field::Setting).is_superset(&[None, named("workspace")].into()),
        "{told:?}"
    );
    assert_eq!(kinds(Field::FileName), [named("thread")].into());
    let mut fields: Vec<_> = told.found.iter().map(|one| one.field).collect();
    assert!(fields.is_sorted());
    fields.dedup();
    // 残る一つは発言。元の行が、道具の呼び出しと結果のため
    assert_eq!(fields.len(), 15, "{fields:?}");
    assert!(!fields.contains(&Field::Utterance));
}

/// 作業フォルダ：ある、ない、もうない、調べていない、を分ける
#[test]
fn a_workspace_that_was_not_searched_is_told_apart() {
    let search = |files: &[&str], make: &dyn Fn(&Path)| {
        let (place, mut writer) = written();
        make(&work(&place));
        files.iter().for_each(|file| changed(&mut writer, file));
        let done = writer.redact(wish(KEY)).unwrap().done();
        let found: Vec<_> = done.told.outside.into_iter().map(|one| one.place).collect();
        (found, done.workspaces)
    };
    let how = |looked, skipped| Workspaces { looked, skipped };
    let none: Vec<String> = vec![];
    // 記録がなければ、ファイルがあっても、調べていない
    let made = |work: &Path| fs::write(work.join("a.txt"), KEY).unwrap();
    assert_eq!(search(&[], &made), (none.clone(), how(0, 0)));
    // 前に変えたファイルに、今はもうないか、ファイルそのものがない
    let clean = |work: &Path| fs::write(work.join("a.txt"), "きれい").unwrap();
    assert_eq!(
        search(&["a.txt", "gone.txt"], &clean),
        (none.clone(), how(2, 0))
    );
    // 作業場所の外を指すもの、フォルダ、大きすぎるもの
    let other = |work: &Path| {
        fs::write(work.join("../out.txt"), KEY).unwrap();
        fs::create_dir(work.join("folder")).unwrap();
        fs::write(work.join("a.txt"), KEY).unwrap();
        let big = fs::File::create(work.join("big.bin")).unwrap();
        big.set_len(17 << 20).unwrap();
    };
    let files = [
        "../out.txt",
        "C:/out.txt",
        "/out.txt",
        "folder",
        "big.bin",
        "a.txt",
    ];
    let found = vec!["写真: a.txt".to_owned()];
    assert_eq!(search(&files, &other), (found, how(1, 5)));
}

/// 送らない場所のファイルと、リンクの先は読まない
#[test]
fn a_file_kept_from_reading_is_not_read() {
    let (place, mut writer) = written();
    let folder = work(&place);
    let out = folder.join("../out");
    for one in [&folder.join("private"), &out] {
        fs::create_dir_all(one).unwrap();
        fs::write(one.join("a.txt"), KEY).unwrap();
    }
    link(&folder.join("link"), &out);
    let path: String = one(&place, "SELECT path FROM workspaces");
    let key = acz_os_platform::workspace_path_key(&format!("{path}/private"));
    run(
        &mut writer,
        &format!(
            "INSERT INTO path_rules VALUES ('{key}', '{path}/private', '{{\"all\":\"deny\"}}', '2030-01-01T00:00:00.000Z')"
        ),
    );
    changed(&mut writer, "private/a.txt");
    changed(&mut writer, "link/a.txt");
    let done = writer.redact(wish(KEY)).unwrap().done();
    assert_eq!(done.told.outside, []);
    let how = Workspaces {
        looked: 0,
        skipped: 2,
    };
    assert_eq!(done.workspaces, how);
}
