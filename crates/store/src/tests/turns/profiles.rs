//! Profileと共通の指示。

use super::*;
use crate::{
    Applied, ChangeError, NewProfile, NewThread, Operation, ProfileChange, ProfileContent, Reader,
    RunAs, RunChoice, SharedRow, permissions_named,
};

fn op_id(number: u128) -> Operation<'static> {
    static INPUT: serde_json::Value = serde_json::Value::Null;
    Operation {
        id: Ulid::from_number(number),
        name: "profile",
        caller: "acz:browser/1",
        input: &INPUT,
    }
}

fn named(name: &str, instructions: &str) -> NewProfile {
    NewProfile {
        name: name.into(),
        content: ProfileContent {
            instructions: instructions.into(),
            ..ProfileContent::default()
        },
    }
}

fn id_of(done: Applied) -> Ulid {
    let (Applied::First(items) | Applied::Again(items)) = done;
    let id = items[0].reference.rsplit('/').next().unwrap();
    id.parse().unwrap()
}

fn renamed(name: &str) -> ProfileChange {
    ProfileChange {
        name: Some(name.into()),
        ..ProfileChange::default()
    }
}

fn told(instructions: &str) -> ProfileChange {
    ProfileChange {
        instructions: Some(instructions.into()),
        ..ProfileChange::default()
    }
}

#[test]
fn a_profile_grows_a_version_only_when_its_words_change() {
    let place = talk();
    let mut writer = Writer::open(&place.root, SystemSource).unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let me = id_of(
        writer
            .add_profile(&op_id(10), &named("実装", "作る"))
            .unwrap(),
    );
    let now = |reader: &Reader| {
        let row = reader.profile(me).unwrap().unwrap();
        (row.name, row.rev, row.version, row.content.instructions)
    };
    let is = |name: &str, rev, version, words: &str| (name.into(), rev, version, words.into());
    assert_eq!(now(&reader), is("実装", 1, 1, "作る"));

    writer
        .change_profile(&op_id(11), me, 1, &told("作って確かめる"))
        .unwrap();
    assert_eq!(now(&reader), is("実装", 2, 2, "作って確かめる"));
    // 送り直しでは、もう一度直さない
    let again = writer.change_profile(&op_id(11), me, 1, &told("作って確かめる"));
    assert!(matches!(again, Ok(Applied::Again(_))));
    // 名前だけなら、版は同じ。何も変わらなければ、更新番号も同じ
    writer
        .change_profile(&op_id(12), me, 2, &renamed("担当"))
        .unwrap();
    assert_eq!(now(&reader), is("担当", 3, 2, "作って確かめる"));
    writer
        .change_profile(&op_id(13), me, 3, &renamed("担当"))
        .unwrap();
    assert_eq!(now(&reader), is("担当", 3, 2, "作って確かめる"));

    // 古いものを見て直すことも、ほかと同じ名前にすることもできない
    let refused = writer.change_profile(&op_id(14), me, 2, &told("古い画面"));
    assert!(matches!(refused, Err(ChangeError::Stale)));
    let refused = writer.change_profile(&op_id(15), me, 3, &renamed("リード"));
    assert!(matches!(refused, Err(ChangeError::Taken)));
    let refused = writer.add_profile(&op_id(16), &named("担当", ""));
    assert!(matches!(refused, Err(ChangeError::Taken)));
    let refused = writer.change_profile(&op_id(17), Ulid::from_number(77), 1, &told(""));
    assert!(matches!(refused, Err(ChangeError::NotThere(_))));
    assert_eq!(now(&reader), is("担当", 3, 2, "作って確かめる"));

    // 前の版も読める
    let old = reader.profile_at(me, 1).unwrap().unwrap();
    assert_eq!(old.content.instructions, "作る");
    let versions = reader.profile_versions(me).unwrap();
    let versions: Vec<_> = versions.iter().map(|one| one.version).collect();
    assert_eq!(versions, [2, 1]);

    // 片付けると、直せず、名前はまた使える
    writer.archive_profile(&op_id(18), me).unwrap();
    let refused = writer.change_profile(&op_id(19), me, 4, &told("x"));
    assert!(matches!(refused, Err(ChangeError::Closed)));
    writer.add_profile(&op_id(20), &named("担当", "")).unwrap();
    let count = |archived| reader.profiles(archived).unwrap().len();
    assert_eq!((count(false), count(true)), (2, 3));
}

/// 保存した中身が、同じ形で戻る。読めない名前の権限は、許していないものになる
#[test]
fn acz_15_only_known_names_are_permitted() {
    let place = talk();
    let mut writer = Writer::open(&place.root, SystemSource).unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let all = [
        (Permit::Start, Range::DerivedWorktree),
        (Permit::Instruct, Range::SameProject),
        (Permit::Stop, Range::Started),
        (Permit::Contact, Range::Starter),
        (Permit::Merge, Range::SameWorkspace),
    ];
    let new = NewProfile {
        name: "全部".into(),
        content: ProfileContent {
            instructions: "指示".into(),
            with_kbp: "探す".into(),
            run: RunAs {
                provider: Some("claude".into()),
                model: Some("m1".into()),
                others: vec![RunChoice {
                    provider: "codex".into(),
                    model: Some("m2".into()),
                    effort: Some("high".into()),
                }],
                env: vec!["MY_KEY".into()],
                ..RunAs::default()
            },
            permissions: all.into_iter().collect(),
            skills: vec!["調べる".into()],
            ..ProfileContent::default()
        },
    };
    let me = id_of(writer.add_profile(&op_id(10), &new).unwrap());
    let read = reader.profile(me).unwrap().unwrap().content;
    assert_eq!(read, new.content);
    let on = |provider| read.run.on(provider);
    assert_eq!(on("claude"), (Some("m1".into()), None));
    assert_eq!(on("codex"), (Some("m2".into()), Some("high".into())));
    assert_eq!(
        on("agy"),
        (None, None),
        "ほかのプロバイダのモデルを使わない"
    );

    let written = format!("SELECT permissions FROM profile_versions WHERE profile_id = '{me}'");
    let want = json!({ "start": ["derived_worktree"], "instruct": ["same_project"], "stop": ["started"],
                       "contact": ["starter"], "merge": ["same_workspace"] });
    let written: serde_json::Value = serde_json::from_str(&place.one(&written)).unwrap();
    assert_eq!(written, want);
    place.raw(&format!(
        "INSERT INTO profile_versions VALUES ('{me}', 2, '', '', '{{}}',
             '{{\"start\":[\"［消去］\",\"same_workspace\"],\"［消去］\":[\"started\"]}}', '[]', '{{}}', 'x')"
    ));
    let left = reader.profile(me).unwrap().unwrap().content.permissions;
    let left: Vec<_> = left.iter().collect();
    assert_eq!(left, [(Permit::Start, Range::SameWorkspace)]);

    let named = |json: serde_json::Value| {
        permissions_named(&serde_json::from_value(json).unwrap()).map(|all| all.iter().count())
    };
    assert_eq!(named(json!({ "stop": ["started", "starter"] })), Ok(2));
    assert_eq!(named(json!({ "fly": [] })), Err("fly".into()));
    assert_eq!(named(json!({ "stop": ["all"] })), Err("all".into()));
}

#[test]
fn shared_instructions_are_replaced_only_by_who_saw_them() {
    let place = talk();
    let mut writer = Writer::open(&place.root, SystemSource).unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let here = Ulid::from_number(1);
    let none = SharedRow::unwritten().seen;
    let mut put = |op, place, seen: &str, text| {
        let done = writer.change_instructions(&op_id(op), place, seen, text);
        done.map(|_| ())
    };
    put(10, None, &none, "全体").unwrap();
    put(11, Some(here), &none, "場所").unwrap();
    assert!(matches!(put(12, None, &none, "x"), Err(ChangeError::Stale)));
    let seen = reader.instructions(None).unwrap().seen;
    put(13, None, &seen, "全体").unwrap();
    assert_eq!(reader.instructions(None).unwrap().version, 1, "同じ文");
    put(14, None, &seen, "").unwrap();
    let missing = put(15, Some(Ulid::from_number(9)), &none, "x");
    assert!(matches!(missing, Err(ChangeError::NotThere("作業場所"))));

    let all = reader.all_instructions().unwrap();
    let all: Vec<_> = all.iter().map(|one| (one.version, &*one.text)).collect();
    assert_eq!(all, [(2, ""), (1, "場所")]);
    // 秘密を消すと、版は同じでも、見ていたものとは違う
    let before = reader.instructions(Some(here)).unwrap();
    place.raw(
        "BEGIN; INSERT INTO erase_gate DEFAULT VALUES;
         UPDATE shared_instructions SET text = '［消去］' WHERE workspace_id IS NOT NULL;
         DELETE FROM erase_gate; COMMIT",
    );
    let after = reader.instructions(Some(here)).unwrap();
    assert_eq!(after.version, before.version);
    assert_ne!(after.seen, before.seen);
}

/// 初めのProfileは、一度も作っていないデータにだけ入る
#[test]
fn the_first_profiles_are_put_in_once() {
    let place = empty();
    let mut writer = Writer::create(&place.root, SystemSource).unwrap();
    let first = [named("一", "1"), named("二", "2")];
    assert!(writer.begin_profiles("全体", &first).unwrap());
    let reader = Reader::open(&place.root).unwrap();
    let all = reader.profiles(false).unwrap();
    let names: Vec<_> = all.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(names, ["一", "二"]);
    assert_eq!(reader.instructions(None).unwrap().text, "全体");
    for (op, one) in all.iter().enumerate() {
        let one = one.id.parse().unwrap();
        writer
            .archive_profile(&op_id(10 + op as u128), one)
            .unwrap();
    }
    assert!(!writer.begin_profiles("別", &first).unwrap());
    assert_eq!(reader.profiles(false).unwrap(), []);
    assert_eq!(reader.instructions(None).unwrap().text, "全体");
}

/// プロバイダは、会話を作るときに決まる。後でProfileを直しても、渡した内容が別のプロバイダへ行かない
#[test]
fn a_talk_takes_its_provider_from_the_profile_once() {
    let place = talk();
    let mut writer = Writer::open(&place.root, SystemSource).unwrap();
    let new = |profile, provider: Option<&str>| NewThread {
        title: None,
        workspace: Ulid::from_number(1),
        profile,
        provider: provider.map(Into::into),
        model: None,
        effort: None,
    };
    let refused = writer.add_thread(&op_id(10), &new(None, None));
    assert!(matches!(refused, Err(ChangeError::NoProvider)));
    let on = |provider: &str| ProfileChange {
        run: Some(RunAs {
            provider: Some(provider.into()),
            ..RunAs::default()
        }),
        ..ProfileChange::default()
    };
    let lead = Ulid::from_number(1);
    writer
        .change_profile(&op_id(11), lead, 1, &on("codex"))
        .unwrap();
    // 書かなければ、いちばん古いもの
    let made = id_of(writer.add_thread(&op_id(12), &new(None, None)).unwrap());
    let other = id_of(
        writer
            .add_thread(&op_id(13), &new(None, Some("agy")))
            .unwrap(),
    );
    writer
        .change_profile(&op_id(14), lead, 2, &on("claude"))
        .unwrap();
    let reader = Reader::open(&place.root).unwrap();
    for (one, provider) in [(made, "codex"), (other, "agy")] {
        let row = reader.thread_row(ThreadId(one.number())).unwrap().unwrap();
        assert_eq!(row.provider.as_deref(), Some(provider));
        assert_eq!(row.profile, lead.to_string());
    }
    writer.archive_profile(&op_id(15), lead).unwrap();
    for profile in [None, Some(lead)] {
        let refused = writer.add_thread(&op_id(16), &new(profile, Some("agy")));
        assert!(matches!(refused, Err(ChangeError::NotThere("Profile"))));
    }
}
