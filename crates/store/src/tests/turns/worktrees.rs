//! 会話が作る作業場所の登録（10章「作業場所を作る」）。Gitは動かさない。

use std::collections::BTreeSet;

use super::*;
use crate::{
    Applied, ChangeError, GitPlace, Making, NewProfile, NewThread, NewWorkspace, NewWorktree,
    Operation, ProfileContent, UNFIT,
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
    place: Place,
    writer: Writer,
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
        self.writer.begin_worktree(&op_id(op), self.who, new)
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
