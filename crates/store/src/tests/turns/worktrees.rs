//! 会話が作る作業場所の登録（10章「作業場所を作る」）。Gitは動かさない。

use std::collections::BTreeSet;

use super::*;
use crate::{
    Applied, ChangeError, GitPlace, Making, NewProfile, NewThread, NewWorkspace, NewWorktree,
    Operation, ProfileContent, Reader, UNFIT,
};

const ROOT: &str = "1111111111111111111111111111111111111111";
const OTHER: &str = "2222222222222222222222222222222222222222";

fn op_id(number: u128) -> Operation<'static> {
    static INPUT: serde_json::Value = serde_json::Value::Null;
    Operation {
        id: Ulid::from_number(number),
        name: "workspace_create",
        caller: "acz:thread/1",
        input: &INPUT,
    }
}

fn made(done: Applied) -> Ulid {
    let (Applied::First(items) | Applied::Again(items)) = done;
    let id = items[0].reference.rsplit('/').next().unwrap();
    id.parse().unwrap()
}

fn git(roots: &[&str]) -> GitPlace {
    GitPlace {
        worktree: false,
        roots: roots.iter().map(|root| root.to_string()).collect(),
        cut: false,
    }
}

struct Scene {
    writer: Writer,
    // DB を閉じてから一時フォルダを消すため、writer の後に置く。
    place: Place,
    who: ThreadId,
    from: Ulid,
}

/// `Z:/Work/repo` にいる、Claudeの会話
fn scene() -> Scene {
    let place = empty();
    let mut writer = Writer::create(&place.root, SystemSource).unwrap();
    let mut scene = {
        let profile = NewProfile {
            name: "担当".into(),
            content: ProfileContent::default(),
        };
        writer.add_profile(&op_id(900), &profile).unwrap();
        Scene {
            place,
            writer,
            who: ThreadId(0),
            from: Ulid::from_number(0),
        }
    };
    scene.from = scene.register(901, "Z:/Work/repo", Some(&[ROOT]));
    let talk = NewThread {
        title: None,
        workspace: scene.from,
        profile: None,
        provider: Some("claude".into()),
        model: None,
        effort: None,
    };
    scene.who = ThreadId(made(scene.writer.add_thread(&op_id(902), &talk).unwrap()).number());
    scene
}

impl Scene {
    fn register(&mut self, op: u128, path: &str, roots: Option<&[&str]>) -> Ulid {
        let new = NewWorkspace {
            name: "場所".into(),
            path: path.into(),
            git: roots.map(git),
        };
        made(self.writer.add_workspace(&op_id(op), &new).unwrap())
    }

    fn asked(&self, name: &str) -> NewWorktree {
        NewWorktree {
            from: self.from,
            name: name.into(),
            path: format!("Z:/Work/repo-worktrees/{name}"),
            there: false,
            git: git(&[ROOT]),
        }
    }

    fn begin(&mut self, op: u128, new: &NewWorktree) -> Result<Making, ChangeError> {
        self.writer.begin_worktree(&op_id(op), Some(self.who), new)
    }

    #[track_caller]
    fn begun(&mut self, op: u128, name: &str) -> Ulid {
        match self.begin(op, &self.asked(name)) {
            Ok(Making::Now(made)) => made,
            other => panic!("{other:?}"),
        }
    }

    /// 断ったわけ
    #[track_caller]
    fn refused(&mut self, new: &NewWorktree) -> &'static str {
        match self.begin(990, new) {
            Err(ChangeError::Blocked(why)) => why,
            other => panic!("{other:?}"),
        }
    }

    fn rows(&self) -> String {
        self.place.one(
            "SELECT group_concat(name || ':' || ifnull(making, 'ok') || iif(archived_at NOTNULL, '-', ''), ' ')
             FROM (SELECT * FROM workspaces WHERE kind = 'worktree' ORDER BY name)",
        )
    }

    fn rules(&self) -> BTreeSet<String> {
        let sql = "SELECT group_concat(path || ai, char(10)) FROM path_rules";
        self.place.one(sql).lines().map(Into::into).collect()
    }
}

/// 作り終えるまで使えず、同じ名前は一つだけ。送り直しには、最初の結果を返す（ACZ-56）
#[test]
fn acz_56_a_worktree_is_registered_once_after_it_is_made() {
    let mut s = scene();
    let made = s.begun(1, "a");
    assert_eq!(s.rows(), "a:now-");
    assert_eq!(s.writer.done_before(&op_id(1)).unwrap(), None);
    for op in [1, 2] {
        let again = s.begin(op, &s.asked("a"));
        let Err(ChangeError::Blocked(why)) = again else {
            panic!("{again:?}")
        };
        assert!(why.contains("今、作っている"), "{why}");
    }
    // 画面からも、作っている途中の場所は登録できない
    let folder = NewWorkspace {
        name: "横から".into(),
        path: "Z:/Work/repo-worktrees/a/".into(),
        git: Some(git(&[ROOT])),
    };
    assert!(s.writer.add_workspace(&op_id(3), &folder).is_err());

    let Applied::First(items) = s.writer.finish_worktree(&op_id(1), made).unwrap() else {
        panic!()
    };
    assert_eq!(items[0].reference, format!("acz:workspace/{made}"));
    assert_eq!(s.rows(), "a:ok");
    let from = s
        .place
        .one("SELECT made_from FROM workspaces WHERE name = 'a'");
    assert_eq!(from, s.from.to_string());
    let again = s.begin(1, &s.asked("a")).unwrap();
    assert_eq!(again, Making::Again(items.clone()));
    assert_eq!(s.writer.done_before(&op_id(1)).unwrap(), Some(items));
    assert!(s.refused(&s.asked("a")).contains("もうある"));
    // 同じ操作IDを、別の操作には使えない
    let other = Operation {
        name: "send",
        ..op_id(1)
    };
    assert!(s.writer.done_before(&other).is_err());
}

/// 途中で落ちたら、残ったものだけを知らせる。片付けた後と、画面で登録した後は、使える
#[test]
fn an_interrupted_one_is_told_or_forgotten() {
    let mut s = scene();
    s.begun(1, "gone");
    s.begun(2, "left");
    s.writer
        .settle_worktrees(|path| path.ends_with("left"))
        .unwrap();
    assert_eq!(s.rows(), "left:left-");
    let told =
        "SELECT group_concat(kind || ' ' || json_extract(body, '$.place')) FROM notifications";
    let once = "worktree_left Z:/Work/repo-worktrees/left";
    assert_eq!(s.place.one(told), once);
    s.writer.settle_worktrees(|_| true).unwrap();
    assert_eq!(s.place.one(told), once, "一度だけ知らせる");

    let there = NewWorktree {
        there: true,
        ..s.asked("left")
    };
    assert!(s.refused(&there).contains("作りかけが残っている"));
    let again = s.begun(3, "left");
    s.writer.finish_worktree(&op_id(3), again).unwrap();
    let half = s.begun(4, "half");
    s.writer.drop_worktree(half, true).unwrap();
    assert_eq!(s.rows(), "half:left- left:ok");
    s.register(5, "Z:/Work/repo-worktrees/half", Some(&[ROOT]));
    assert_eq!(s.rows(), "half:ok left:ok");
}

/// 凍結したリポジトリと、登録したときと替わったリポジトリには、作れない。作っている間に凍結しても、使えるようにしない
#[test]
fn acz_35_nothing_is_made_in_a_frozen_or_replaced_repository() {
    let mut s = scene();
    let swapped = |s: &Scene, roots: &[&str]| NewWorktree {
        git: git(roots),
        ..s.asked("a")
    };
    assert!(s.refused(&swapped(&s, &[OTHER])).contains("替わっている"));
    let count = "SELECT count(*) FROM repositories";
    assert_eq!(s.place.one(count), "1", "断ったら、何も残さない");
    // 混じった履歴の、もう一方が凍結している
    s.register(3, "Z:/Work/frozen", Some(&[OTHER]));
    s.writer.freeze_repository(&op_id(4), OTHER).unwrap();
    assert!(s.refused(&swapped(&s, &[ROOT, OTHER])).contains("凍結"));

    let made = s.begun(5, "a");
    s.writer.freeze_repository(&op_id(6), ROOT).unwrap();
    let done = s.writer.finish_worktree(&op_id(5), made);
    assert!(matches!(done, Err(ChangeError::Blocked(why)) if why.contains("凍結")));
    assert_eq!(s.rows(), "a:now-");
    assert!(s.refused(&s.asked("b")).contains("凍結"));
    s.writer.drop_worktree(made, false).unwrap();
    assert_eq!(s.rows(), "なし");

    // 調べた後に、会話が別の作業場所へ移った
    let elsewhere = NewWorktree {
        from: Ulid::from_number(9),
        ..s.asked("a")
    };
    assert!(matches!(s.begin(8, &elsewhere), Err(ChangeError::Stale)));
    let folder = s.register(7, "Z:/plain", None);
    let sql = format!("UPDATE threads SET workspace_id = '{folder}'");
    s.place.raw(&sql);
    assert!(s.refused(&s.asked("a")).contains("Gitのリポジトリとして"));
    s.place.raw("UPDATE threads SET archived_at = 'x'");
    assert!(matches!(
        s.begin(8, &s.asked("a")),
        Err(ChangeError::Closed)
    ));
}

/// ほかの作業場所と重なる所と、送れない場所は、どれも同じ文で断る
#[test]
fn acz_23_unusable_places_are_refused_with_the_same_words() {
    let mut s = scene();
    s.register(1, "Z:/Work/repo-worktrees/outer", None);
    s.register(2, "Z:/Work/repo-worktrees/in/side", None);
    let rule = |path: &str, ai: &str| {
        format!(
            "DELETE FROM path_rules; INSERT INTO path_rules VALUES ('{}', '{path}', '{ai}', 'x')",
            acz_os_platform::workspace_path_key(path)
        )
    };
    for name in ["outer/deep", "in"] {
        assert_eq!(s.refused(&s.asked(name)), UNFIT, "{name}");
    }
    let deny = r#"{"all":"allow","except":{"claude":"deny"}}"#;
    let other = r#"{"all":"allow","except":{"codex":"deny"}}"#;
    // 置く先を覆うもの、元の作業場所を覆うもの
    for path in [
        "Z:/Work/repo-worktrees",
        "Z:/Work/repo-worktrees/a",
        "Z:/Work",
        "Z:/Work/repo",
    ] {
        s.place.raw(&rule(path, deny));
        assert_eq!(s.refused(&s.asked("a")), UNFIT, "{path}");
        s.place.raw(&rule(path, other));
        let made = s.begun(3, "a");
        s.writer.drop_worktree(made, false).unwrap();
    }
    assert_eq!(s.rules(), [format!("Z:/Work/repo{other}")].into());
}

/// 元のリポジトリの中の送れない場所は、新しい作業場所の同じ所でも、送れない。ほかの作業場所にあるものも同じ
#[test]
fn acz_23_unsendable_places_follow_into_the_new_one() {
    let mut s = scene();
    s.register(1, "Z:/Work/copy", Some(&[ROOT]));
    let deny = r#"{"all":"deny"}"#;
    let codex = r#"{"all":"allow","except":{"codex":"deny"}}"#;
    let claude = r#"{"all":"allow","except":{"claude":"deny"}}"#;
    for (path, ai) in [
        ("Z:/Work/repo/Docs/Secret", deny),
        ("Z:/Work/repo/b", codex),
        ("Z:/Work/copy/b", claude),
        ("Z:/Work/elsewhere", deny),
    ] {
        let key = acz_os_platform::workspace_path_key(path);
        let sql = format!("INSERT INTO path_rules VALUES ('{key}', '{path}', '{ai}', '{path}')");
        s.place.raw(&sql);
    }
    let before = s.rules();
    let made = s.begun(2, "a");
    let to = "Z:/Work/repo-worktrees/a";
    let both = r#"{"all":"allow","except":{"claude":"deny","codex":"deny"}}"#;
    let new = [format!("{to}/b{both}"), format!("{to}/Docs/Secret{deny}")];
    let wanted = before.iter().cloned().chain(new).collect();
    assert_eq!(s.rules(), wanted, "Gitを動かす前から効く");
    s.writer.drop_worktree(made, false).unwrap();
    assert_eq!(s.rules(), before);
    let made = s.begun(3, "a");
    s.writer.finish_worktree(&op_id(3), made).unwrap();
    assert_eq!(s.rules(), wanted);
}

/// 写した規則の場所は、区切りを新しい作業場所にそろえる。一覧に、混ざった形で出さない
#[cfg(windows)]
#[test]
fn acz_23_a_carried_place_is_written_with_one_kind_of_separator() {
    let mut s = scene();
    let deny = r#"{"all":"deny"}"#;
    let path = r"Z:\Work\repo\Docs\Secret";
    let key = acz_os_platform::workspace_path_key(path);
    let sql = format!("INSERT INTO path_rules VALUES ('{key}', '{path}', '{deny}', 'x')");
    s.place.raw(&sql);
    let new = NewWorktree {
        path: r"Z:\Work\repo-worktrees\a".into(),
        ..s.asked("a")
    };
    s.begin(1, &new).unwrap();
    let carried = format!(r"Z:\Work\repo-worktrees\a\Docs\Secret{deny}");
    assert!(s.rules().contains(&carried), "{:?}", s.rules());
}

impl Scene {
    fn finished(&mut self, op: u128, name: &str) -> Ulid {
        let made = self.begun(op, name);
        self.writer.finish_worktree(&op_id(op), made).unwrap();
        made
    }

    fn talk(&mut self, op: u128, workspace: Ulid) -> ThreadId {
        let new = NewThread {
            title: None,
            workspace,
            profile: None,
            provider: Some("claude".into()),
            model: None,
            effort: None,
        };
        ThreadId(made(self.writer.add_thread(&op_id(op), &new).unwrap()).number())
    }

    fn opened(&mut self, who: ThreadId, workspace: Ulid) {
        let new = NewSession {
            thread: who,
            provider: "claude".into(),
            name: None,
            workspace,
            profile: None,
            shared: None,
            local: None,
        };
        self.writer.start_session(&new).unwrap();
    }

    fn go(&mut self, op: u128, who: ThreadId, to: Ulid) -> Result<Applied, ChangeError> {
        self.writer.use_workspace(&op_id(op), who, to, true)
    }

    fn seat(&self, who: ThreadId) -> String {
        let me = Ulid::from_number(who.0);
        self.place.one(&format!(
            "SELECT workspace_id FROM threads WHERE id = '{me}'"
        ))
    }
}

/// 移れるのは、自分の場所から作った所と、前にいた所だけ。ほかは、ないのと同じ答え（ACZ-15）。送り直しでは、後の
/// 移動を戻さない（ACZ-56）
#[test]
fn acz_15_56_a_talk_moves_only_where_it_may() {
    let mut s = scene();
    let (home, who) = (s.from, s.who);
    let a = s.finished(1, "a");
    let child = s.talk(2, a);
    let other = s.register(3, "Z:/Work/other", None);
    s.opened(who, home);
    let missing = |done: Result<Applied, ChangeError>| {
        assert!(
            matches!(done, Err(ChangeError::NotThere("作業場所"))),
            "{done:?}"
        );
    };
    // 起動されただけの会話は、元の場所へ行けない
    missing(s.go(10, child, home));
    for to in [other, Ulid::from_number(9)] {
        missing(s.go(10, who, to));
    }
    let first = s.go(10, who, a).unwrap();
    assert!(matches!(first, Applied::First(_)));
    assert_eq!(s.seat(who), a.to_string());
    s.opened(who, a);
    s.from = a;
    let b = s.finished(11, "b");
    missing(s.go(12, child, home));
    s.go(12, child, b).unwrap();
    s.go(13, who, home).unwrap();
    // 前にいた所から作った所へは、直に行ける
    s.go(14, who, b).unwrap();
    s.go(15, who, home).unwrap();
    assert!(matches!(s.go(10, who, a), Ok(Applied::Again(_))));
    assert_eq!(s.seat(who), home.to_string());
    // 今いる所へは、何も変えずに、操作IDだけを残す
    let rev = "SELECT group_concat(rev) FROM threads";
    let before = s.place.one(rev);
    assert!(matches!(s.go(16, who, home), Ok(Applied::First(_))));
    assert!(matches!(s.go(16, who, home), Ok(Applied::Again(_))));
    assert_eq!(s.place.one(rev), before);

    s.place.raw(&format!(
        "UPDATE workspaces SET archived_at = 'x' WHERE id = '{a}'"
    ));
    missing(s.go(17, who, a));
    let blocked = |done: Result<Applied, ChangeError>| match done {
        Err(ChangeError::Blocked(why)) => why,
        other => panic!("{other:?}"),
    };
    // フォルダがないときと、送れない場所のときは、同じ文
    let gone = blocked(s.writer.use_workspace(&op_id(18), who, b, false));
    s.place.raw(&format!(
        "INSERT INTO path_rules SELECT path_key, path, '{{\"all\":\"deny\"}}', 'x' FROM workspaces WHERE id = '{b}'"
    ));
    assert_eq!(blocked(s.go(18, who, b)), gone);
    s.place.raw("DELETE FROM path_rules");
    s.writer.freeze_repository(&op_id(19), ROOT).unwrap();
    assert!(blocked(s.go(20, who, b)).contains("凍結"));
    // 凍結していない所へ移れば、「凍結」の理由は外れる
    let plain = s.register(21, "Z:/Work/plain", None);
    s.opened(who, plain);
    let holds = "SELECT count(*) FROM thread_holds WHERE reason = 'frozen'";
    assert_eq!(s.place.one(holds), "2");
    s.go(22, who, plain).unwrap();
    assert_eq!(s.place.one(holds), "1");
}

/// 自分の指示がなければ、元の作業場所のものを使い、元を直せば、それも替わる。どこのものかも分かる
#[test]
fn instructions_come_from_where_the_place_was_made() {
    let mut s = scene();
    let home = s.from;
    let a = s.finished(1, "a");
    s.place
        .raw(&format!("UPDATE threads SET workspace_id = '{a}'"));
    s.from = a;
    let b = s.finished(2, "b");
    let reader = Reader::open(&s.place.root).unwrap();
    let told = |place: Ulid| {
        let row = reader.instructions(Some(place)).unwrap();
        (row.origin(), row.text)
    };
    let of =
        |place: Ulid, version, text: &str| (Some((place.to_string(), version)), text.to_string());
    assert_eq!(told(b), (None, String::new()));
    let none = crate::SharedRow::unwritten().seen;
    let mut put = |op, place, seen: &str, text| {
        let done = s
            .writer
            .change_instructions(&op_id(op), Some(place), seen, text);
        done.unwrap();
    };
    put(3, home, &none, "元の決まり");
    assert_eq!(told(b), of(home, 1, "元の決まり"));
    let seen = reader.instructions(Some(home)).unwrap().seen;
    s.place.raw(
        "INSERT INTO thread_holds (thread_id, reason, at) SELECT id, 'too_large', 'x' FROM threads",
    );
    put(4, home, &seen, "直した決まり");
    assert_eq!(told(b), of(home, 2, "直した決まり"));
    // 元の指示を使う会話も、「上限に収まらない」を試し直す
    assert_eq!(s.place.one("SELECT count(*) FROM thread_holds"), "0");
    put(5, a, &none, "間の決まり");
    assert_eq!(told(b), of(a, 1, "間の決まり"));
    put(6, b, &none, "自分の決まり");
    let seen = reader.instructions(Some(b)).unwrap().seen;
    put(7, b, &seen, "");
    assert_eq!(told(b), of(b, 2, ""), "空にしたら、元のものも使わない");
}

/// WMHのProjectとの対応も、自分の行がなければ、元の作業場所のものを使う
#[test]
fn projects_come_from_where_the_place_was_made() {
    let mut s = scene();
    let home = s.from;
    let a = s.finished(1, "a");
    let there = s.talk(2, a);
    let far = s.register(3, "Z:/Work/far", None);
    let far_talk = s.talk(4, far);
    let related = |s: &Scene| {
        let name = |who: ThreadId| Ulid::from_number(who.0).to_string();
        crate::turns::related(&s.writer.conn, &name(there), &name(far_talk)).unwrap()
    };
    let project = |place: Ulid, number: u32| {
        format!("INSERT INTO workspace_projects VALUES ('{place}', 'wmh:project/{number}')")
    };
    s.place.raw(&project(far, 1));
    assert_eq!(related(&s), Vec::<&str>::new());
    s.place.raw(&project(home, 1));
    assert_eq!(related(&s), ["same_project"]);
    s.place.raw(&project(a, 2));
    assert_eq!(
        related(&s),
        Vec::<&str>::new(),
        "自分の行があれば、元は見ない"
    );
}
