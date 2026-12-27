//! 作業場所と会話を作る口、画面と許可の判断が読む口。

use super::*;
use crate::{ApprovalKind, Notice, Operation};
use crate::{
    ChangeError, GitPlace, NewApproval, NewProfile, NewThread, NewWorkspace, Page, ProfileContent,
    Reader, ThreadChange,
};

const ROOT: &str = "1111111111111111111111111111111111111111";
const OTHER: &str = "2222222222222222222222222222222222222222";

fn op_id(number: u128) -> Operation<'static> {
    static INPUT: serde_json::Value = serde_json::Value::Null;
    Operation {
        id: Ulid::from_number(number),
        name: "make",
        caller: "acz:browser/1",
        input: &INPUT,
    }
}

/// `roots` が `None` なら、普通のフォルダ
fn folder(path: &str, roots: Option<&[&str]>) -> NewWorkspace {
    NewWorkspace {
        name: "写真".into(),
        path: path.into(),
        git: roots.map(|roots| GitPlace {
            worktree: false,
            roots: roots.iter().map(|root| root.to_string()).collect(),
            cut: false,
        }),
    }
}

fn made_id(done: crate::Applied) -> (Ulid, bool) {
    let (crate::Applied::First(items) | crate::Applied::Again(items)) = done;
    let id = items[0].reference.rsplit('/').next().unwrap();
    (id.parse().unwrap(), items[0].created)
}

fn begin() -> (Place, Writer) {
    let place = empty();
    let writer = Writer::create(&place.root, SystemSource).unwrap();
    (place, writer)
}

fn new_thread(workspace: Ulid, profile: Ulid) -> NewThread {
    NewThread {
        title: None,
        workspace,
        profile: Some(profile),
        provider: Some("claude".into()),
        model: Some("m1".into()),
        effort: None,
    }
}

/// 作業場所と会話を作り、`writer` と会話を返す
fn made_thread() -> (Place, Writer, ThreadId) {
    let (place, mut writer) = begin();
    let new = NewProfile {
        name: "リード".into(),
        content: ProfileContent::default(),
    };
    let (profile, _) = made_id(writer.add_profile(&op_id(900), &new).unwrap());
    let done = writer.add_workspace(&op_id(1), &folder("Z:/work/photo", None));
    let (workspace, _) = made_id(done.unwrap());
    let done = writer.add_thread(&op_id(2), &new_thread(workspace, profile));
    let (thread, created) = made_id(done.unwrap());
    assert!(created);
    (place, writer, ThreadId(thread.number()))
}

#[test]
fn a_place_is_registered_once_and_keeps_its_repository() {
    let (place, mut writer) = begin();
    let add = |writer: &mut Writer, op: u128, path: &str, git: Option<&[&str]>| {
        made_id(
            writer
                .add_workspace(&op_id(op), &folder(path, git))
                .unwrap(),
        )
    };
    // コミットのないリポジトリには、IDを割り当てる
    let (first, created) = add(&mut writer, 1, "Z:/work/photo", Some(&[]));
    assert!(created);
    let assigned = place.one("SELECT id FROM repositories");
    assert_eq!(assigned.len(), 26);
    place.raw("UPDATE repositories SET push_policy = 'deny'");
    // 書き方が違っても、同じ場所。最初のコミットができたら、同じ行に結び付け、禁止を引き継ぐ
    let again = add(&mut writer, 2, "Z:/work/photo/", Some(&[ROOT]));
    assert_eq!(again, (first, false));
    let all = "SELECT group_concat(id || root_commit || push_policy) FROM repositories";
    assert_eq!(place.one(all), format!("{assigned}{ROOT}deny"));
    // 同じ操作IDの送り直しでは、何も変えない
    assert_eq!(
        add(&mut writer, 1, "Z:/work/photo", Some(&[])),
        (first, true)
    );
    // 複製も、最初のコミットで同じリポジトリになる
    let (copy, _) = add(&mut writer, 3, "Z:/work/copy", Some(&[ROOT]));
    let mine = |id: Ulid| format!("SELECT repository_id FROM workspaces WHERE id = '{id}'");
    assert_eq!(place.one(&mine(copy)), assigned);
    // 普通のフォルダに見えても、前のリポジトリを外さない
    add(&mut writer, 4, "Z:/work/copy", None);
    assert_eq!(place.one(&mine(copy)), assigned);
    // 最初のコミットが一つなら、その番号がIDになる。後からGitになった場所も合わせる
    let (plain, _) = add(&mut writer, 5, "Z:/work/plain", None);
    add(&mut writer, 6, "Z:/work/plain", Some(&[OTHER]));
    assert_eq!(place.one(&mine(plain)), OTHER);
    let kind = format!("SELECT kind || rev FROM workspaces WHERE id = '{plain}'");
    assert_eq!(place.one(&kind), "git2");

    let reader = Reader::open(&place.root).unwrap();
    let rows = reader.workspaces(false).unwrap();
    assert_eq!(rows.len(), 3);
    let policy = rows.iter().find(|w| w.id == copy.to_string()).unwrap();
    assert_eq!(policy.push_policy.as_deref(), Some("deny"));
}

#[test]
fn a_talk_is_made_changed_and_shown() {
    let (place, mut writer, who) = made_thread();
    let reader = Reader::open(&place.root).unwrap();
    let missing = new_thread(Ulid::from_number(9), Ulid::from_number(9));
    let refused = writer.add_thread(&op_id(3), &missing);
    assert!(matches!(refused, Err(ChangeError::NotThere("作業場所"))));

    let change = |writer: &mut Writer, op: u128, change: ThreadChange| {
        writer.change_thread(&op_id(op), who, &change)
    };
    let first = |title: &str| ThreadChange {
        title_if_none: Some(title.into()),
        ..ThreadChange::default()
    };
    change(&mut writer, 4, first("最初の発言")).unwrap();
    change(&mut writer, 5, first("次の発言")).unwrap();
    let codex = || ThreadChange {
        provider: Some("codex".into()),
        model: Some(None),
        ..ThreadChange::default()
    };
    change(&mut writer, 6, codex()).unwrap();
    let row = reader.thread_row(who).unwrap().unwrap();
    assert_eq!(row.title.as_deref(), Some("最初の発言"));
    assert_eq!((row.provider.as_deref(), row.model), (Some("codex"), None));
    assert_eq!((row.sent, row.waiting, row.rev), (None, 0, 4));

    say(&mut writer, who, "一");
    assert_eq!(reader.thread_row(who).unwrap().unwrap().waiting, 1);
    let token = answering(&mut writer, who);
    // 送った後は、プロバイダだけを変えられない。同じものを書くのはよい
    let claude = ThreadChange {
        provider: Some("claude".into()),
        ..ThreadChange::default()
    };
    let refused = change(&mut writer, 7, claude);
    assert!(matches!(refused, Err(ChangeError::ProviderFixed)));
    let mut model = codex();
    model.model = Some(Some("m2".into()));
    change(&mut writer, 8, model).unwrap();

    let ask = NewApproval {
        turn: TurnNo(1),
        kind: ApprovalKind::Run,
        subject: json!({"tool": "Bash"}),
    };
    let ask = writer
        .ask_person(who, &ask, &Records::default())
        .unwrap()
        .unwrap();
    let row = reader.thread_row(who).unwrap().unwrap();
    assert_eq!((row.sent, row.approvals), (Some(1), 1));
    assert_eq!(reader.threads().unwrap(), vec![row]);
    let waiting = reader.approvals(true, 10).unwrap();
    assert_eq!(waiting, vec![reader.approval(ask).unwrap().unwrap()]);
    assert_eq!(
        (waiting[0].subject["tool"].as_str(), &waiting[0].push),
        (Some("Bash"), &None)
    );
    writer.answer_approval(ask, false, Some("だめ")).unwrap();
    assert!(reader.approvals(true, 10).unwrap().is_empty());
    assert_eq!(reader.approvals(false, 10).unwrap()[0].state, "denied");

    complete(&mut writer, who, token);
    let (turns, more) = reader.turn_rows(who, Page::Tail, 5).unwrap();
    assert!(!more);
    assert_eq!(
        (turns[0].state.as_str(), turns[0].order),
        ("completed", Some(1))
    );
    assert_eq!(turns[0].inputs[0].body.as_deref(), Some("一"));

    // 片付けた会話は、読めるが変えられない
    run(
        &mut writer,
        Ask::Message(MessageOp::Remove { thread: who }),
        &With::default(),
    )
    .unwrap();
    let refused = change(&mut writer, 9, first("後"));
    assert!(matches!(refused, Err(ChangeError::Closed)));
    assert!(
        reader
            .thread_row(who)
            .unwrap()
            .unwrap()
            .archived_at
            .is_some()
    );
}

#[test]
fn records_are_read_by_pages_in_the_order_written() {
    let (place, mut writer, who) = made_thread();
    say(&mut writer, who, "一");
    answering(&mut writer, who);
    let texts = |from: usize, to: usize| -> Vec<Event> {
        let one = |n: usize| Event::Said {
            kind: "agent".into(),
            text: Some(n.to_string()),
            data: Some(json!({ "n": n })),
        };
        (from..to).map(one).collect()
    };
    let write = |writer: &mut Writer, events| {
        let records = Records {
            events,
            ..Records::default()
        };
        writer.record(who, TurnNo(1), &records).unwrap();
    };
    write(&mut writer, texts(0, 7));
    let result = writer
        .result_store()
        .keep(&"長い結果。".repeat(4000))
        .unwrap();
    let data = json!({"call_id": "c1"});
    write(&mut writer, vec![Event::ToolResult { data, result }]);

    let reader = Reader::open(&place.root).unwrap();
    let read = |page| {
        let (rows, more) = reader.events(who, page, 3).unwrap();
        let shown: Vec<_> = rows
            .iter()
            .map(|e| e.text.clone().unwrap_or("-".into()))
            .collect();
        (shown.join(""), more, rows[0].seq, rows.last().unwrap().seq)
    };
    let (shown, more, first, last) = read(Page::Tail);
    assert_eq!((shown.as_str(), more), ("56-", true));
    assert!(matches!(read(Page::Before(first)), (shown, true, ..) if shown == "234"));
    assert!(
        matches!(read(Page::After(first)), (shown, false, _, end) if shown == "6-" && end == last)
    );
    assert!(matches!(read(Page::Before(first - 3)), (shown, false, ..) if shown == "01"));
    let (rows, _) = reader.events(who, Page::Tail, 1).unwrap();
    let cut = rows[0].result.as_ref().unwrap();
    assert!(cut.size > 16_384 && cut.head.starts_with("長い"));
    let whole = reader.full_result(rows[0].id.parse().unwrap()).unwrap();
    assert_eq!(whole.unwrap().len() as u64, cut.size);
    assert!(
        reader
            .events(ThreadId(99), Page::Tail, 3)
            .unwrap()
            .0
            .is_empty()
    );
}

#[test]
fn the_gate_reads_what_is_set_now() {
    let (place, mut writer, who) = made_thread();
    let reader = Reader::open(&place.root).unwrap();
    let facts = |reader: &Reader| reader.gate_facts(who).unwrap().unwrap();
    let found = facts(&reader);
    assert_eq!(
        (found.place.as_str(), found.approval_mode),
        ("Z:/work/photo", None)
    );
    assert!(reader.gate_facts(ThreadId(99)).unwrap().is_none());

    writer.set_approval_mode("auto").unwrap();
    writer.set_approval_mode("turbo").unwrap();
    writer
        .add_workspace(&op_id(5), &folder("Z:/work/secret", Some(&[ROOT])))
        .unwrap();
    writer
        .add_workspace(&op_id(6), &folder("Z:/work/old", Some(&[OTHER])))
        .unwrap();
    place.raw(&format!(
        "UPDATE repositories SET audience = 'local', push_policy = 'deny' WHERE id = '{ROOT}';
         UPDATE repositories SET frozen_at = 'x' WHERE id = '{OTHER}';
         INSERT INTO path_rules VALUES ('a', 'Z:/a', '{{\"all\":\"deny\",\"except\":{{\"claude\":\"allow\"}}}}', 'x');
         INSERT INTO path_rules VALUES ('b', 'Z:/b', '{{\"all\":\"allow\",\"except\":{{\"claude\":\"deny\"}}}}', 'x');
         INSERT INTO tool_classes VALUES ('mail/send', 'external', 'x'), ('mail/read', 'read', 'x');"
    ));
    let found = facts(&reader);
    assert_eq!(found.approval_mode.as_deref(), Some("turbo"));
    assert_eq!(found.guarded, ["Z:/b"], "今のプロバイダに送れないものだけ");
    assert_eq!(
        (found.no_push, found.frozen),
        (vec!["Z:/work/secret".into()], vec!["Z:/work/old".into()])
    );
    let class = |tool| reader.tool_is_external(tool).unwrap();
    assert_eq!(
        (class("mail/send"), class("mail/read"), class("x")),
        (Some(true), Some(false), None)
    );
    // 読めない設定は、ないものとみなさない
    place.raw("UPDATE settings SET value = '7' WHERE key = 'approval_mode'");
    assert!(reader.gate_facts(who).is_err());

    // 代理の記録の発端
    assert!(reader.origin_turn(who, None).unwrap().is_none());
    say(&mut writer, who, "進めて");
    let token = answering(&mut writer, who);
    let turn = reader.origin_turn(who, None).unwrap();
    assert_eq!(proxy_origin(turn.as_ref()), Ok(()));
    complete(&mut writer, who, token);
    let turn = reader.origin_turn(who, Some(TurnNo(1))).unwrap();
    assert_eq!(proxy_origin(turn.as_ref()), Ok(()));
    assert!(reader.origin_turn(who, Some(TurnNo(7))).unwrap().is_none());
}

/// 画面の読み込みと、実行係の保存は、互いを待たない
#[test]
fn reading_and_saving_do_not_wait_for_each_other() {
    let (place, mut writer, who) = made_thread();
    let reader = Reader::open(&place.root).unwrap();
    let change = |tx: &mut crate::WriteTx<'_>| -> Result<(), StoreError> {
        tx.conn().execute("UPDATE threads SET title = '途中'", [])?;
        assert_eq!(
            reader.threads().unwrap()[0].title,
            None,
            "確定の前は見えない"
        );
        Ok(())
    };
    writer.change(change).unwrap();
    // 読んでいる途中の接続があっても、保存できる
    let mut read = reader
        .conn
        .prepare("SELECT id FROM repositories UNION ALL SELECT id FROM threads")
        .unwrap();
    let mut rows = read.query([]).unwrap();
    assert!(rows.next().unwrap().is_some());
    say(&mut writer, who, "一");
    drop(rows);
    assert_eq!(reader.threads().unwrap()[0].waiting, 1);
}

/// ACZ-54：鍵の照合値だけを置く
#[test]
fn browsers_settings_and_notices_are_kept() {
    let (place, mut writer, who) = made_thread();
    let reader = Reader::open(&place.root).unwrap();
    assert!(reader.browser(&[1; 32]).unwrap().is_none());
    let browser = writer.add_browser("このPC", &[1; 32]).unwrap();
    writer.use_browser(browser).unwrap();
    assert_eq!(reader.browser(&[1; 32]).unwrap().unwrap().0, browser);
    assert!(reader.browser(&[2; 32]).unwrap().is_none());

    assert!(reader.pass_names().unwrap().is_empty());
    writer.set_pass_names(&["MY_TOOL_HOME".into()]).unwrap();
    assert_eq!(reader.pass_names().unwrap(), ["MY_TOOL_HOME"]);
    assert!(reader.auto_resume().unwrap());
    writer.set_auto_resume(false).unwrap();
    assert!(!reader.auto_resume().unwrap());

    for n in 0..3 {
        let notice = Notice {
            kind: "left_behind".into(),
            thread: Some(who),
            body: json!({ "n": n }),
            once: None,
        };
        writer.tell_user(&notice).unwrap();
    }
    let (all, left) = reader.notices(false, 2).unwrap();
    assert_eq!(
        (all.len(), left, all[0].body["n"].as_i64()),
        (2, 3, Some(2))
    );
    assert_eq!(
        writer
            .read_notices(Some(all[0].id.parse().unwrap()))
            .unwrap(),
        1
    );
    assert_eq!(reader.notices(true, 9).unwrap().0.len(), 2);
    assert_eq!(writer.read_notices(None).unwrap(), 2);
    assert_eq!(reader.notices(true, 9).unwrap(), (vec![], 0));
}

/// ACZ-54：番号を出したブラウザが外された後は、その番号では足さない
#[test]
fn acz_54_a_removed_browser_adds_no_other() {
    let (place, mut writer, _) = made_thread();
    let reader = Reader::open(&place.root).unwrap();
    let first = writer.add_browser("このPC", &[1; 32]).unwrap();
    let second = writer
        .add_browser_by(first, "電話", &[2; 32])
        .unwrap()
        .unwrap();
    let names: Vec<_> = reader
        .browsers()
        .unwrap()
        .into_iter()
        .map(|row| row.name)
        .collect();
    assert_eq!(names, ["このPC", "電話"]);

    writer.remove_browser(&op_id(9001), first).unwrap();
    assert!(reader.browser(&[1; 32]).unwrap().is_none());
    assert_eq!(
        writer.add_browser_by(first, "別の端末", &[3; 32]).unwrap(),
        None
    );
    assert!(reader.browser(&[3; 32]).unwrap().is_none());
    assert_eq!(reader.browsers().unwrap().len(), 1);
    assert_eq!(reader.browser(&[2; 32]).unwrap().unwrap().0, second);

    // 送り直しは前の返事。もうないものは、外せない
    let again = writer.remove_browser(&op_id(9001), first).unwrap();
    assert!(matches!(again, crate::Applied::Again(_)), "{again:?}");
    let gone = writer.remove_browser(&op_id(9002), first);
    assert!(matches!(gone, Err(ChangeError::NotThere(_))), "{gone:?}");
}

/// 登録し直しで、禁止と凍結が外れない（ACZ-25）
mod registering_again {
    use super::*;

    const PLACE: &str = "Z:/work/photo";

    /// `roots` のリポジトリとして `PLACE` を登録し、`rule` を設定する
    fn begin_with(roots: &[&str], rule: &str) -> (Place, Writer, String) {
        let (place, mut writer) = begin();
        let done = writer.add_workspace(&op_id(1), &folder(PLACE, Some(roots)));
        done.unwrap();
        place.raw(&format!("UPDATE repositories SET {rule}"));
        let id = place.one("SELECT id FROM repositories");
        (place, writer, id)
    }

    /// 別の作業場所の、別の行を先に作る
    fn other(place: &Place, writer: &mut Writer, root: &str, rule: &str) {
        let done = writer.add_workspace(&op_id(2), &folder("Z:/work/copy", Some(&[root])));
        done.unwrap();
        place.raw(&format!(
            "UPDATE repositories SET {rule} WHERE root_commit = '{root}'"
        ));
    }

    fn again(writer: &mut Writer, op: u128, roots: &[&str], cut: bool) {
        let mut same = folder(PLACE, Some(roots));
        same.git.as_mut().unwrap().cut = cut;
        writer.add_workspace(&op_id(op), &same).unwrap();
    }

    fn rule_of(place: &Place, path: &str) -> String {
        place.one(&format!(
            "SELECT r.id || ' ' || ifnull(audience, '-') || ' ' || ifnull(push_policy, '-') || ' '
                 || ifnull(push_refs, '-') || iif(frozen_at IS NULL, '', ' frozen')
             FROM workspaces JOIN repositories AS r ON r.id = repository_id WHERE path = '{path}'"
        ))
    }

    fn replaced(place: &Place) -> String {
        place.one("SELECT count(*) FROM notifications WHERE kind = 'repository_replaced'")
    }

    /// 割り当てたIDの行のほかに、同じ最初のコミットの行が、先にできていた
    #[test]
    fn two_rows_of_one_repository_keep_the_stricter() {
        let deny = "push_policy = 'deny', frozen_at = 'x'";
        let (place, mut writer, _) = begin_with(&[], deny);
        let listed =
            r#"audience = 'private', push_policy = 'listed', push_refs = '["refs/heads/a"]'"#;
        other(&place, &mut writer, ROOT, listed);
        again(&mut writer, 3, &[ROOT], false);
        let want = format!("{ROOT} private deny - frozen");
        assert_eq!(rule_of(&place, PLACE), want);
        assert_eq!(rule_of(&place, "Z:/work/copy"), want);
        assert_eq!(replaced(&place), "0");

        // 逆に、後からできた行の方が厳しくても同じ
        let (place, mut writer, _) =
            begin_with(&[], "audience = 'private', push_policy = 'confirm'");
        other(
            &place,
            &mut writer,
            ROOT,
            "audience = 'local', push_policy = 'deny'",
        );
        again(&mut writer, 3, &[ROOT], false);
        assert_eq!(rule_of(&place, PLACE), format!("{ROOT} local deny -"));

        // どちらも「決めたものだけ」なら、両方にあるものだけ
        let refs = |refs: &str| format!("push_policy = 'listed', push_refs = '{refs}'");
        let (place, mut writer, _) = begin_with(&[], &refs(r#"["refs/heads/a","refs/heads/b"]"#));
        other(
            &place,
            &mut writer,
            ROOT,
            &refs(r#"["refs/heads/b","refs/heads/c"]"#),
        );
        again(&mut writer, 3, &[ROOT], false);
        let want = format!(r#"{ROOT} - listed ["refs/heads/b"]"#);
        assert_eq!(rule_of(&place, PLACE), want);
    }

    /// 別の根の履歴を足して、選ばれる一つが変わっても、付け替えない
    #[test]
    fn another_first_commit_does_not_move_the_place() {
        let (place, mut writer, before) = begin_with(&[OTHER], "push_policy = 'deny'");
        other(&place, &mut writer, ROOT, "push_policy = 'confirm'");
        assert!(ROOT < OTHER, "選ばれる一つは、足した方になる");
        again(&mut writer, 3, &[ROOT, OTHER], false);
        assert_eq!(rule_of(&place, PLACE), format!("{before} - deny -"));
        // 混ざった側の設定は、変えない
        assert_eq!(
            rule_of(&place, "Z:/work/copy"),
            format!("{ROOT} - confirm -")
        );
        // 途中までの履歴で、前のコミットが見えないだけかもしれない
        again(&mut writer, 4, &[ROOT], true);
        assert_eq!(rule_of(&place, PLACE), format!("{before} - deny -"));
        assert_eq!(replaced(&place), "0");
    }

    /// 前のコミットが一つもない。置き換わったことを知らせ、設定は引き継ぐ
    #[test]
    fn a_replaced_repository_is_told_and_is_not_looser() {
        for known in [false, true] {
            let (place, mut writer, before) = begin_with(&[OTHER], "push_policy = 'deny'");
            if known {
                other(
                    &place,
                    &mut writer,
                    ROOT,
                    "audience = 'public', push_policy = 'confirm'",
                );
            }
            again(&mut writer, 3, &[], false);
            assert_eq!(rule_of(&place, PLACE), format!("{before} - deny -"));
            assert_eq!(replaced(&place), "0");
            again(&mut writer, 4, &[ROOT], false);
            let audience = if known { "public" } else { "-" };
            assert_eq!(rule_of(&place, PLACE), format!("{ROOT} {audience} deny -"));
            assert_eq!(replaced(&place), "1");
            let told = "SELECT (body ->> 'before') || (body ->> 'after') FROM notifications";
            assert_eq!(place.one(told), format!("{before}{ROOT}"));
        }
    }
}

/// 途中で終わったことは、最後に受領したTurnで決める。受領されずに終わったTurnが挟まっても、失われない
#[test]
fn a_cut_answer_is_told_until_a_later_one_is_received() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let cut = || {
        reader
            .cut_turn(A)
            .unwrap()
            .map(|cut| (cut.number.0, cut.why))
    };
    let failed = || Some((1, "failed".to_string()));
    let exit = |writer: &mut Writer, token| {
        let cause = Cause::ProcessExit;
        op(writer, A, Op::Interrupt { token, cause });
    };
    say(&mut writer, A, "一");
    let token = send(&mut writer, A);
    assert_eq!(cut(), None);
    op(&mut writer, A, Op::Ack { token });
    assert_eq!(cut(), None, "応答している間は、まだ途中で終わっていない");
    let cause = Cause::Failed;
    op(&mut writer, A, Op::Interrupt { token, cause });
    assert_eq!(cut(), failed());

    // 不明から、送り直すと決めた。次に、送り直した分も受領されず、届いたものとした
    say(&mut writer, A, "二");
    for (turn, resend) in [(2, true), (3, false)] {
        let token = send(&mut writer, A);
        exit(&mut writer, token);
        assert_eq!(cut(), failed());
        let target = ResolveTarget::Turn(TurnNo(turn));
        op(&mut writer, A, Op::Resolve { target, resend });
        assert_eq!(cut(), failed());
    }
    // 待ちに一度戻って、二度目も何も出さずに終わった
    say(&mut writer, A, "三");
    for _ in 0..2 {
        let token = send(&mut writer, A);
        op(&mut writer, A, Op::Return(ReturnProof::SilentExit(token)));
        assert_eq!(cut(), failed());
    }
    // 受領したら、そのTurnで決まる。終われば、もう知らせない
    say(&mut writer, A, "四");
    let token = send(&mut writer, A);
    assert_eq!(cut(), failed());
    op(&mut writer, A, Op::Ack { token });
    assert_eq!(cut(), None);
    complete(&mut writer, A, token);
    assert_eq!(cut(), None);

    // 取り消したTurnは見ない
    say(&mut writer, A, "五");
    let token = answering(&mut writer, A);
    exit(&mut writer, token);
    assert_eq!(cut(), Some((6, "process_exit".into())));
    place.raw("UPDATE turns SET undone = 1 WHERE number = 6");
    assert_eq!(cut(), None);
}
