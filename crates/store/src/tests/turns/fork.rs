//! 分岐の保存（docs/DETAIL.md「巻き戻しと分岐」）。

use super::actors::{X, asked, choosing, existing, seated};
use super::clearance::{allow, answering as answering_as, denies, read, reads_itself};
use super::erased::erase;
use super::follow::{answering_without, set};
use super::guarded::{place_of, rule};
use super::rewind::operation_at;
use super::values::*;
use super::*;
use crate::follow::{self, Known};
use crate::tests::backup::take;
use crate::tests::redact::wish;
use crate::tests::restore::back;
use crate::{ActorWish, Again, ForkLeft, NoteBy, Opens};
use crate::{Applied, ChangeError, Operation};

const C: ThreadId = ThreadId(3);
const NO_CLAUDE: &str = r#"{"all":"allow","except":{"claude":"deny"}}"#;

fn change(writer: &mut Writer, sql: &str) {
    let run = |tx: &mut crate::WriteTx<'_>| Ok::<_, StoreError>(tx.conn().execute_batch(sql)?);
    writer.change(run).unwrap();
}

/// 開いた資料を読み直したら、厳しくなっていた
fn reread(writer: &mut Writer, who: ThreadId, turn: u64, ai: &str) {
    let sql = format!(
        "UPDATE given_items SET enforced_ai = '{ai}' WHERE thread_id = '{}' AND turn = {turn}
             AND ref LIKE 'wmh:%'",
        thread(who)
    );
    change(writer, &sql);
}

/// 分岐した会話の、DBの番号。ほかの会話は数字の番号で作ってあるが、分岐した会話は、動いている時計の番号を持つ
pub(super) fn name(who: ThreadId) -> String {
    Ulid::from_number(who.0).to_string()
}

/// 分岐して、新しい会話を返す
pub(super) fn fork(
    writer: &mut Writer,
    who: ThreadId,
    at: Option<u64>,
) -> Result<ThreadId, ChangeError> {
    let id = Ulid::from_number(new_id(writer));
    let input = json!({ "fork": id.to_string() });
    let operation = Operation {
        id,
        name: "fork",
        caller: "acz:browser/1",
        input: &input,
    };
    let done = writer.fork(&operation, who, at.map(TurnNo))?;
    let (Applied::First(items) | Applied::Again(items)) = done;
    let id = items[0].reference.rsplit('/').next().unwrap();
    Ok(ThreadId(id.parse::<Ulid>().unwrap().number()))
}

const PLACE: &str = "Z:/work/closed";

/// AのTurn 1が資料を読んでBに頼む。Bは応答し、次の応答で別の資料を開き、もう一度応答する
fn asked_talk() -> (Place, Writer) {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    add(&mut writer, A, 1, vec![opened("wmh:task/1", Some(OPEN))]);
    ask(&mut writer, A, 1, 1, B);
    let token = answering(&mut writer, B);
    complete(&mut writer, B, token);
    // Turn 1が場所を開く。今の規則では、どこにも送れる
    let opens = Opens::Places(vec![place_of(PLACE, OPEN)]);
    writer.open_places(B, &opens).unwrap();
    say(&mut writer, B, "調べて");
    let token = answering(&mut writer, B);
    add(&mut writer, B, 2, vec![opened("wmh:task/2", Some(OPEN))]);
    complete(&mut writer, B, token);
    say(&mut writer, B, "まとめて");
    let token = answering(&mut writer, B);
    complete(&mut writer, B, token);
    (place, writer)
}

/// 厳しくする操作。それぞれ、別のプロバイダを送れなくする
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stricter {
    /// 元のTurn 2が開いた資料
    Opened,
    /// 元の会話の値
    Talk,
    /// 元へ届いた依頼を書いたTurnが読んだ資料
    Asker,
    /// 元の会話を消す
    Erased,
    /// 元のTurn 1が開いた場所の規則。元を消しても、写した行に効く
    Place,
}

impl Stricter {
    fn run(self, place: &Place, writer: &mut Writer, erased: bool) {
        match self {
            // 消した会話の中身は、もうない。値も変えられない
            Self::Opened if !erased => reread(writer, B, 2, NO_CODEX),
            Self::Talk if !erased => drop(set(writer, B, NO_AGY)),
            Self::Asker => reread(writer, A, 1, NO_CLAUDE),
            Self::Erased => drop(erase(writer, B, 1).unwrap()),
            Self::Place => {
                rule(place, PLACE, NO_CODEX);
                writer.follow_places().unwrap();
            }
            Self::Opened | Self::Talk => {}
        }
    }
}

/// `ops` の、すべての順
fn orders(ops: &[Stricter]) -> Vec<Vec<Stricter>> {
    if ops.is_empty() {
        return vec![vec![]];
    }
    let mut all = vec![];
    for (at, first) in ops.iter().enumerate() {
        let mut rest = ops.to_vec();
        rest.remove(at);
        all.extend(orders(&rest).into_iter().map(|mut order| {
            order.insert(0, *first);
            order
        }));
    }
    all
}

/// 分岐先のTurnは、元をどう厳しくしても、元より緩く送れない。分岐の前に厳しくしても、後でも（消した後は、
/// 分岐できない）
#[test]
fn a_fork_is_never_looser_than_its_source() {
    use Stricter::{Asker, Erased, Opened, Place, Talk};
    let all = orders(&[Opened, Talk, Asker, Erased, Place]);
    // 1通りごとに別のDBを作るので、分けて走らせる
    let ran: usize = std::thread::scope(|scope| {
        let each = |part: &[Vec<Stricter>]| {
            let both = part.iter().flat_map(|order| [(order, 0), (order, 3)]);
            both.filter(|(order, split)| stays(order, *split)).count()
        };
        let parts = all.chunks(30);
        let running: Vec<_> = parts.map(|part| scope.spawn(move || each(part))).collect();
        running.into_iter().map(|one| one.join().unwrap()).sum()
    });
    assert_eq!(
        ran,
        120 + 48,
        "4つ目より後に消す順だけ、3つの後に分岐できる"
    );
}

/// `split` 個の操作の後で分岐し、残りもかけて、分岐先が元より緩くないことを見る。分岐できなければ偽
fn stays(order: &[Stricter], split: usize) -> bool {
    use Stricter::{Asker, Erased, Opened, Place, Talk};
    let (place, mut writer) = asked_talk();
    follow::limit(Some(100));
    let mut erased = false;
    let mut denied: Vec<(u64, &str)> = vec![];
    let mut forked = None;
    for at in 0..=order.len() {
        if at == split {
            match fork(&mut writer, B, None) {
                Ok(made) => forked = Some(made),
                Err(why) => assert!(erased, "{order:?}: {why}"),
            }
        }
        let Some(&op) = order.get(at) else {
            continue;
        };
        op.run(&place, &mut writer, erased);
        match op {
            // 開いたTurnから後
            Opened if !erased => denied.extend([(2, "codex"), (3, "codex")]),
            Talk if !erased => denied.extend([(1, "agy"), (2, "agy"), (3, "agy")]),
            Asker => denied.extend([(1, "claude"), (2, "claude"), (3, "claude")]),
            Place => denied.extend([(1, "codex"), (2, "codex"), (3, "codex")]),
            Erased => erased = true,
            Opened | Talk => {}
        }
    }
    let Some(forked) = forked else {
        return false;
    };
    let conn = place.direct();
    let stored = Known::read(&conn).unwrap();
    let computed = Known::whole(&conn).unwrap();
    for turn in 1..=3 {
        for provider in ["codex", "agy", "claude"] {
            let can = !denied.contains(&(turn, provider));
            for (way, known) in [("保存", &stored), ("計算", &computed)] {
                let value = known.turn(&name(forked), turn.cast_signed()).unwrap();
                assert_eq!(
                    value.allows(provider),
                    can,
                    "{order:?} {split}: Turn {turn} を {provider} に送れるか（{way}）"
                );
            }
        }
    }
    true
}

/// 元で許したから送れていた、自分の会話を番号つきで指す行は、写すと元の会話を指す。許しは写らないので、分岐先では
/// 止まる。分岐先の、写した元のTurnを許しただけでは、その行のあるTurnは渡らない
#[test]
fn what_was_allowed_in_the_source_is_not_allowed_in_its_fork() {
    let place = talk();
    place.raw("UPDATE threads SET provider = 'claude'");
    let mut writer = place.open().unwrap();
    for (no, denied) in [(1, None), (2, Some("codex"))] {
        let token = answering_as(&mut writer, "claude", &format!("入力{no}"));
        read(&mut writer, no, &format!("wmh:doc/{no}@1"), denied);
        complete(&mut writer, A, token);
    }
    allow(&mut writer, &place, 11, &[2]);
    let token = answering_as(&mut writer, "codex", "替えた後");
    reads_itself(&mut writer, &place, "#turn=2", &denies("codex"));
    complete(&mut writer, A, token);
    let blocked = |who: ThreadId, allow: &[u64]| {
        let reader = Reader::open(&place.root).unwrap();
        let found = reader.switch_check(who, "codex", allow, vec![]).unwrap();
        found.unwrap().view.blocked
    };
    assert_eq!(blocked(A, &[]), [0u64; 0]);
    let forked = fork(&mut writer, A, None).unwrap();
    assert_eq!(blocked(forked, &[]), [2, 3]);
    assert_eq!(blocked(forked, &[2]), [3]);
    assert_eq!(blocked(forked, &[2, 3]), [0u64; 0]);
}

/// 分岐する前に元の会話の値で送れなくしていたものは、分岐先の会話の値を緩めても、写したTurnでは送れないまま
#[test]
fn loosening_the_fork_does_not_loosen_what_was_copied() {
    let (place, mut writer) = asked_talk();
    set(&mut writer, B, NO_AGY);
    let forked = fork(&mut writer, B, None).unwrap();
    set(&mut writer, forked, OPEN);
    set(&mut writer, B, OPEN);
    let conn = place.direct();
    for known in [Known::read(&conn), Known::whole(&conn)] {
        let known = known.unwrap();
        for turn in 1..=3 {
            assert!(!known.turn(&name(forked), turn).unwrap().allows("agy"));
        }
    }
}

/// Bは `asks` 番目の応答でCに頼み、次で返信を読み、その次でAの依頼を読んだ
fn borrowed(asks: u64) -> (Place, Writer) {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, B, "始めて");
    for _ in 1..asks {
        let token = answering(&mut writer, B);
        complete(&mut writer, B, token);
        say(&mut writer, B, "続けて");
    }
    let token = answering(&mut writer, B);
    let asked = ask(&mut writer, B, asks, 0, C);
    complete(&mut writer, B, token);
    let token = answering(&mut writer, C);
    let id = MessageId(asked.parse::<Ulid>().unwrap().number());
    let reply = |_: &mut crate::Fresh<'_, '_>| MessageOp::Reply {
        id,
        by: C,
        answer: ReplyAs::Result,
        lacking: false,
    };
    writer.message(reply, &letter(1, "結果")).unwrap();
    complete(&mut writer, C, token);
    let token = answering(&mut writer, B);
    complete(&mut writer, B, token);
    say(&mut writer, A, "始めて");
    let token = answering(&mut writer, A);
    ask(&mut writer, A, 1, 0, B);
    complete(&mut writer, A, token);
    let token = answering(&mut writer, B);
    complete(&mut writer, B, token);
    (place, writer)
}

/// 一つ目のTurnまで巻き戻して、届き直した入力の種類を返す
fn again(place: &Place, writer: &mut Writer, who: ThreadId) -> String {
    let id = new_id(writer);
    let operation = operation_at(id);
    writer.rewind(&operation, who, TurnNo(1), None).unwrap();
    place.one(&format!(
        "SELECT ifnull(group_concat(kind, ' '), '') FROM (SELECT kind FROM turn_inputs
             WHERE thread_id = '{}' AND resent_from IS NOT NULL ORDER BY kind)",
        name(who)
    ))
}

/// 分岐先を巻き戻しても、分岐元が受けた依頼は届き直さない。分岐元が出した依頼への返信は、依頼を出したTurnが
/// 残るときだけ届き直す。分岐の分岐でも同じ
#[test]
fn rewinding_a_fork_does_not_take_over_the_requests_of_its_source() {
    for (asks, forks, source) in [(1, "reply", "reply request"), (2, "", "request")] {
        let (place, mut writer) = borrowed(asks);
        let forked = fork(&mut writer, B, None).unwrap();
        let twice = fork(&mut writer, forked, None).unwrap();
        for who in [forked, twice] {
            assert_eq!(again(&place, &mut writer, who), forks, "{who:?} {asks}");
        }
        assert_eq!(again(&place, &mut writer, B), source, "{asks}");
    }
}

const PICTURE: &str = "01AAAAAAAAAAAAAAAAAAAAAAAA";

fn counted(place: &Place, sql: &str) -> String {
    place.one(&format!("SELECT CAST(({sql}) AS TEXT)"))
}

/// 会話の中身を、表ごとに並べたもの
fn rows_of(place: &Place, who: &str) -> String {
    let all = [
        "threads WHERE id",
        "turns WHERE thread_id",
        "turn_inputs WHERE thread_id",
        "events WHERE thread_id",
        "given_items WHERE thread_id",
        "turn_files WHERE thread_id",
        "approvals WHERE thread_id",
        "notes WHERE thread_id",
        "thread_holds WHERE thread_id",
    ];
    let conn = place.direct();
    let rows = all.map(|from| {
        let mut read = conn
            .prepare(&format!("SELECT * FROM {from} = '{who}'"))
            .unwrap();
        let columns = read.column_count();
        let rows = read.query_map([], |row| {
            let values = (0..columns).map(|at| row.get::<_, rusqlite::types::Value>(at));
            Ok(format!("{:?}", values.collect::<Result<Vec<_>, _>>()?))
        });
        rows.unwrap()
            .map(Result::unwrap)
            .collect::<Vec<_>>()
            .join("\n")
    });
    rows.join("\n--\n")
}

/// 列を `|` で、行を ` / ` でつないだもの
fn list(place: &Place, sql: &str) -> String {
    place.one(&format!(
        "SELECT ifnull(group_concat(line, ' / '), '') FROM ({sql})"
    ))
}

fn record(writer: &mut Writer, turn: u64, said: &str, files: &[&str]) {
    let event = Event::Said {
        kind: "agent".into(),
        text: Some(said.into()),
        data: None,
    };
    let records = Records {
        events: vec![event],
        files: files.iter().map(|file| (*file).into()).collect(),
        ..Records::default()
    };
    writer.record(A, TurnNo(turn), &records).unwrap();
}

/// 次の待ちのTurnに応答して、`said` と記録して終える
fn respond(writer: &mut Writer, turn: u64, said: &str) {
    let token = answering(writer, A);
    record(writer, turn, said, &[]);
    complete(writer, A, token);
}

/// Aの会話。Turn 1は添付と現在地と問いがあり、2は問いの答え。3と4は巻き戻して取り消し、5はTurn 1を抜いて
/// 送った。最後に、待ちのTurnがある
fn long_talk() -> (Place, Writer) {
    let keys = |_: &str| vec![];
    let place = talk();
    place.raw(&format!(
        "INSERT INTO attachments (id, thread_id, name, media_type, bytes, digest, at)
         VALUES ('{PICTURE}', printf('%026d', 1), 'a.png', 'image/png', 1, zeroblob(32), 'x')"
    ));
    let mut writer = place.open().unwrap();
    let with = With {
        input: Some(Content {
            body: Some("一".into()),
            attachments: vec![PICTURE.parse().unwrap()],
            ..Content::default()
        }),
        ..With::default()
    };
    let input = Input::new(InputId(new_id(&mut writer)), Source::User);
    let duplicate = false;
    run(
        &mut writer,
        Ask::Op(A, Op::Arrive { input, duplicate }),
        &with,
    )
    .unwrap();
    let token = answering(&mut writer, A);
    record(&mut writer, 1, "答え一", &["a.txt"]);
    let seen = Reader::open(&place.root).unwrap().note(A).unwrap().seen;
    let edit = NoteEdit::Add(NoteLine {
        kind: NoteKind::Next,
        text: "次に一".into(),
        about: None,
    });
    let id = new_id(&mut writer);
    let operation = operation_at(id);
    writer
        .change_note(&operation, A, NoteBy::Agent, &seen, &edit, &keys)
        .unwrap();
    let id = new_id(&mut writer);
    writer
        .ask_question(&operation_at(id), A, "どれにする", &[])
        .unwrap();
    complete(&mut writer, A, token);
    let asked = place.one("SELECT id FROM approvals WHERE kind = 'ask'");
    writer
        .reply_question(asked.parse().unwrap(), Some("甲にする"))
        .unwrap();
    respond(&mut writer, 2, "答え二");
    for (turn, body) in [(3, "三"), (4, "四")] {
        say(&mut writer, A, body);
        respond(&mut writer, turn, "消える");
    }
    let id = new_id(&mut writer);
    writer
        .rewind(&operation_at(id), A, TurnNo(2), None)
        .unwrap();
    say(&mut writer, A, "五");
    let token = answering_without(&mut writer, A, &[1]);
    record(&mut writer, 5, "答え五", &[]);
    complete(&mut writer, A, token);
    say(&mut writer, A, "待ち");
    // 利用者が現在地を直す
    let seen = Reader::open(&place.root).unwrap().note(A).unwrap().seen;
    let edit = NoteEdit::Add(NoteLine {
        kind: NoteKind::Avoid,
        text: "後で".into(),
        about: None,
    });
    let id = new_id(&mut writer);
    writer
        .change_note(&operation_at(id), A, NoteBy::User, &seen, &edit, &keys)
        .unwrap();
    (place, writer)
}

/// 待ちのTurnを送る前に渡し直すもの。抜いてあるTurnと、会話の文
fn carried(place: &Place, who: ThreadId, talk_of: &str) -> (TurnSet, String) {
    let reader = Reader::open(&place.root).unwrap();
    let next = place.one(&format!(
        "SELECT CAST(max(number) AS TEXT) FROM turns WHERE thread_id = '{talk_of}'"
    ));
    let turn = TurnNo(next.parse().unwrap());
    let before = reader
        .before_sending(who, turn, "claude", Again::All, None)
        .unwrap();
    let talk = before.talk.unwrap();
    let said = talk.turns.iter().flat_map(|turn| &turn.said);
    let said: Vec<&str> = said.map(|said| said.text.as_str()).collect();
    (before.left_out, said.join(" "))
}

/// 写すのは、取り消していない終わったTurnと、その中身。番号、応答した順、抜いたTurnは変わらない。待ち、担当、
/// 止めている理由は写さない。元の会話は、何も変わらない
#[test]
fn a_fork_takes_what_was_answered_and_leaves_the_source_as_it_was() {
    let (place, mut writer) = long_talk();
    let source = thread(A);
    let before = rows_of(&place, &source);
    let forked = fork(&mut writer, A, None).unwrap();
    assert_eq!(rows_of(&place, &source), before);
    let to = name(forked);
    let turns = "SELECT number || ' ' || state || ' ' || undone || ' ' || answer_order || ' '
                     || included || ' ' || (session_id IS NULL) AS line FROM turns";
    assert_eq!(
        list(
            &place,
            &format!("{turns} WHERE thread_id = '{to}' ORDER BY number")
        ),
        "1 completed 0 1 [] 1 / 2 completed 0 2 [[1,1]] 1 / 5 completed 0 5 [[2,2]] 1"
    );
    let inputs = format!(
        "SELECT turn || ' ' || kind || ' ' || body || ' ' || (approval_id IS NOT NULL)
             || ' ' || attachments AS line FROM turn_inputs WHERE thread_id = '{to}' ORDER BY id"
    );
    assert_eq!(
        list(&place, &inputs),
        format!("1 user 一 0 [\"{PICTURE}\"] / 2 user 甲にする 1 [] / 5 user 五 0 []")
    );
    let asked = format!(
        "SELECT a.thread_id || ' ' || a.turn || ' ' || (a.subject ->> '$.reads') AS line
         FROM turn_inputs AS i JOIN approvals AS a ON a.id = i.approval_id
         WHERE i.thread_id = '{to}'"
    );
    assert_eq!(list(&place, &asked), format!("{to} 1 1"), "数は1つ増える");
    let events = format!("SELECT text AS line FROM events WHERE thread_id = '{to}' ORDER BY seq");
    assert_eq!(list(&place, &events), "答え一 / 答え二 / 答え五");
    let files =
        format!("SELECT turn || ' ' || path AS line FROM turn_files WHERE thread_id = '{to}'");
    assert_eq!(list(&place, &files), "1 a.txt");
    let note = format!(
        "SELECT version || ' ' || written_turn || ' ' || written_reads || ' '
             || (reflected = (SELECT min(seq) FROM events WHERE thread_id = '{to}')) AS line
         FROM notes WHERE thread_id = '{to}'"
    );
    assert_eq!(
        list(&place, &note),
        "2 1 1 1",
        "最後に応答したTurnから分ければ、今の版"
    );
    assert_eq!(
        list(
            &place,
            &format!("SELECT reason AS line FROM thread_holds WHERE thread_id = '{to}'")
        ),
        ""
    );
    let origin = format!(
        "SELECT forked_turn || ' ' || (forked_from = '{source}') || ' ' || (started_by IS NULL) AS line
         FROM threads WHERE id = '{to}'"
    );
    assert_eq!(list(&place, &origin), "5 1 1");

    // 次の準備は、写した分を文章で渡す。抜いたTurnは抜いたまま
    say(&mut writer, forked, "続き");
    let copy = carried(&place, forked, &to);
    assert_eq!(copy, carried(&place, A, &source));
    assert!(copy.1.ends_with("甲にする 答え二 五 答え五"), "{}", copy.1);
}

/// 分岐点より後に直した現在地は写さない。添付と会話は、元の会話を消しても、分岐先に残る
#[test]
fn a_fork_keeps_its_copy_when_the_source_is_erased() {
    let (place, mut writer) = long_talk();
    let forked = fork(&mut writer, A, Some(1)).unwrap();
    let to = name(forked);
    // 分岐点より後に直した版は、写さない
    let note = format!("SELECT version AS line FROM notes WHERE thread_id = '{to}'");
    assert_eq!(list(&place, &note), "1");
    let kept = rows_of(&place, &to);
    erase(&mut writer, A, 1).unwrap();
    assert_eq!(counted(&place, "SELECT count(*) FROM attachments"), "1");
    assert_eq!(rows_of(&place, &to), kept);
    say(&mut writer, forked, "続き");
    assert_eq!(carried(&place, forked, &to).1, "一 答え一");
    assert!(matches!(
        fork(&mut writer, A, None),
        Err(ChangeError::NotThere("会話"))
    ));
}

/// 取り消したTurn、ないTurn、応答していない会話、応答中と不明の会話は断り、何も足さない。片付けた会話は、
/// 分岐できる
#[test]
fn what_cannot_be_forked_is_refused() {
    let (place, mut writer) = long_talk();
    let threads = || counted(&place, "SELECT count(*) FROM threads");
    let before = threads();
    let refused = |done: Result<ThreadId, ChangeError>| done.unwrap_err().to_string();
    assert_eq!(
        refused(fork(&mut writer, A, Some(3))),
        "そのTurnからは分岐できない"
    );
    assert_eq!(refused(fork(&mut writer, A, Some(99))), "Turnがない");
    assert_eq!(
        refused(fork(&mut writer, B, None)),
        "そのTurnからは分岐できない"
    );
    send(&mut writer, A);
    assert_eq!(
        refused(fork(&mut writer, A, None)),
        "応答している間は、分岐できない"
    );
    writer.restart(RestartKind::Normal).unwrap();
    assert_eq!(
        refused(fork(&mut writer, A, None)),
        "届いたか分からないTurnを決めてから、分岐する"
    );
    assert_eq!(threads(), before);
    let target = ResolveTarget::Turn(TurnNo(6));
    op(
        &mut writer,
        A,
        Op::Resolve {
            target,
            resend: false,
        },
    );
    place.raw("UPDATE threads SET archived_at = 'x' WHERE id = printf('%026d', 1)");
    let forked = fork(&mut writer, A, None).unwrap();
    let sql = format!(
        "SELECT count(*) FROM threads WHERE id = '{}' AND archived_at IS NULL",
        name(forked)
    );
    assert_eq!(counted(&place, &sql), "1");
}

/// 写さないものは、元の会話の数で示す。分岐先には、どれもない
#[test]
fn what_a_fork_leaves_behind_is_counted() {
    let (place, mut writer) = asked_talk();
    say(&mut writer, B, "待ち");
    place.raw(
        "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, created_at)
             VALUES (printf('%026d', 9), printf('%026d', 2), 1, 'ask', '{}', 'waiting', 'x');
         INSERT INTO awaited (id, thread_id, target_ref, asked_at)
             VALUES (printf('%026d', 9), printf('%026d', 2), 'wmh:question/1', 'x');
         INSERT INTO thread_actors (thread_id, actor, attached_at)
             VALUES (printf('%026d', 2), 'wmh:actor/1', 'x');
         INSERT INTO clearances (id, thread_id, provider, turns, denials, actor, at)
             VALUES (printf('%026d', 9), printf('%026d', 2), 'codex', '[[1,1]]', '[]', 'x', 'x');",
    );
    let forked = fork(&mut writer, B, None).unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let left = |who| reader.fork_left(who, "x").unwrap();
    let source = ForkLeft {
        waiting: 1,
        to_answer: 1,
        approvals: 1,
        clearances: 1,
        actor: Some("wmh:actor/1".into()),
        awaited: 1,
        ..ForkLeft::default()
    };
    assert_eq!(left(B), source);
    // 頼んだ側は、返事を待っている
    assert_eq!((left(A).awaiting, left(A).to_answer), (1, 0));
    assert_eq!(left(forked), ForkLeft::default());
}

/// 元の担当は写さない。WMHにつないでいれば、初めの値は新しい担当で、登録できるまで送らない。前からある担当は選べない
#[test]
fn a_fork_takes_a_new_actor_or_none() {
    let place = seated();
    // 今は使われていない担当
    place.raw(&format!(
        "INSERT INTO thread_actors VALUES (printf('%026d', 2), '{X}', 'x', 'y')"
    ));
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "一");
    respond(&mut writer, 1, "答え");
    let held = |place: &Place| {
        counted(
            place,
            "SELECT count(*) FROM thread_holds WHERE reason = 'actor_pending'",
        )
    };
    let fork = |writer: &mut Writer, number, wish| {
        writer.fork_with(&asked(number), A, None, &choosing(wish))
    };
    fork(&mut writer, 1, Some(ActorWish::Without)).unwrap();
    assert_eq!(held(&place), "0");
    let refused = fork(&mut writer, 2, existing(X)).unwrap_err().to_string();
    assert_eq!(refused, "この場面では、その担当は選べない");
    fork(&mut writer, 3, None).unwrap();
    assert_eq!(held(&place), "1");
}

/// 同じ操作IDで送り直すと、同じ会話を返す
#[test]
fn the_same_operation_makes_one_fork() {
    let (place, mut writer) = long_talk();
    let operation = operation_at(1 << 90);
    let first = writer.fork(&operation, A, None).unwrap();
    let again = writer.fork(&operation, A, None).unwrap();
    let (Applied::First(first), Applied::Again(again)) = (first, again) else {
        panic!("二度目は、前の結果");
    };
    assert_eq!(first, again);
    assert_eq!(
        counted(
            &place,
            "SELECT count(*) FROM threads WHERE forked_from IS NOT NULL"
        ),
        "1"
    );
}

/// 分岐した後に元の秘密を消すと、分岐先の写しも消える。控えから戻しても、消えたまま
#[test]
fn a_secret_erased_after_a_fork_is_erased_from_the_copy() {
    const SECRET: &str = "sk-himitsu-0123456789";
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, &format!("鍵は {SECRET}"));
    respond(&mut writer, 1, &format!("{SECRET} を覚えた"));
    let forked = fork(&mut writer, A, None).unwrap();
    let backup = take(&mut writer);
    writer.redact(wish(SECRET)).unwrap();
    let held = "SELECT (SELECT count(*) FROM turn_inputs WHERE body LIKE '%himitsu%')
                     + (SELECT count(*) FROM events WHERE text LIKE '%himitsu%')";
    assert_eq!(counted(&place, held), "0");
    drop(writer);
    back(&place, &backup).unwrap();
    assert_eq!(counted(&place, held), "0");
    let mut writer = place.open().unwrap();
    say(&mut writer, forked, "続き");
    let said = carried(&place, forked, &name(forked)).1;
    assert_eq!(said, "鍵は ［消去］ ［消去］ を覚えた");
    // 秘密を消した後の会話からも分岐でき、消した形が写る
    let later = fork(&mut writer, A, None).unwrap();
    assert_eq!(counted(&place, held), "0");
    say(&mut writer, later, "続き");
    assert_eq!(carried(&place, later, &name(later)).1, said);
}

/// 送り直した入力は、送り直した方だけを写す。止めたTurnは、分岐先では続きを始めないものになる
#[test]
fn a_fork_does_not_send_or_resume_anything_by_itself() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "一");
    send(&mut writer, A);
    writer.restart(RestartKind::Normal).unwrap();
    let target = ResolveTarget::Turn(TurnNo(1));
    op(
        &mut writer,
        A,
        Op::Resolve {
            target,
            resend: true,
        },
    );
    let token = answering(&mut writer, A);
    let cause = Cause::PlannedStop;
    op(&mut writer, A, Op::Interrupt { token, cause });
    // 抜くと選んで、まだ送っていないTurn
    place.raw("UPDATE threads SET left_out = '[[1,1],[7,7]]' WHERE id = printf('%026d', 1)");
    let forked = fork(&mut writer, A, None).unwrap();
    let left = format!("SELECT left_out FROM threads WHERE id = '{}'", name(forked));
    assert_eq!(place.one(&left), "[[1,1]]");
    let turns = |who: String| {
        list(
            &place,
            &format!(
                "SELECT number || ' ' || why || ' ' || resumed || ' ' || (SELECT count(*)
                     FROM turn_inputs AS i WHERE i.thread_id = t.thread_id AND i.turn = t.number)
                     AS line FROM turns AS t WHERE thread_id = '{who}' AND state <> 'waiting'
                     ORDER BY number"
            ),
        )
    };
    assert_eq!(turns(thread(A)), "1 decided 0 1 / 2 planned_stop 0 1");
    assert_eq!(turns(name(forked)), "1 decided 0 0 / 2 planned_stop 1 1");
}

/// 応答を終えたTurnを `count` 個持つ会話を、まとめて作る。1 Turnに、発言1件、記録 `events` 件、渡したもの3件
fn bulk(thread: u128, count: u32, events: u32) -> String {
    let id = format!("'{}'", name(ThreadId(thread)));
    let turns = |last: u32| {
        format!("WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < {last})")
    };
    let ai = OPEN;
    let made = turns(count);
    format!(
        "INSERT INTO threads (id, workspace_id, profile_id, provider, forked_from, forked_turn, ai,
             created_at)
         SELECT {id}, workspace_id, profile_id, provider, id, 1, ai, 'x' FROM threads
             WHERE id = printf('%026d', 1);
         INSERT INTO fork_gate (id, thread_id) VALUES (1, {id});
         {made} INSERT INTO turns (thread_id, number, state, created_at, sent_at, received_at,
             ended_at, answer_order, included, ai, ai_start)
         SELECT {id}, n, 'completed', 'x', 'x', 'x', 'x', n,
             iif(n = 1, '[]', '[[1,' || (n - 1) || ']]'), '{ai}', '{ai}' FROM t;
         {made} INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
         SELECT printf('%013d%013d', {thread}, n), {id}, n, 'user',
             printf('%.*c', 400, 'a'), 'x' FROM t;
         {made}, e(m) AS (SELECT 1 UNION ALL SELECT m + 1 FROM e WHERE m < {events})
         INSERT INTO events (id, thread_id, turn, kind, at, text)
         SELECT printf('%010d%010d%06d', {thread}, n, m), {id}, n, 'agent', 'x',
             printf('%.*c', 400, 'b') FROM t, e;
         {made} INSERT INTO given_items (thread_id, turn, position, how, ref, enforced_ai)
         SELECT {id}, n, m, 'opened', 'wmh:task/' || m, '{ai}'
             FROM t, (SELECT 1 AS m UNION SELECT 2 UNION SELECT 3);
         DELETE FROM fork_gate;"
    )
}

/// 会話500、応答5万の中の、1,000 Turnの会話を分岐する時間と、その後に元を厳しくしたときに伝える時間
#[test]
#[ignore = "時間を測る。--release --ignored --nocapture で走らせる"]
fn how_long_a_long_talk_takes_to_fork() {
    let place = talk();
    let mut writer = place.open().unwrap();
    answer_once(&mut writer);
    drop(writer);
    let others: String = (0..499).map(|n| bulk(1000 + n, 98, 2)).collect();
    place.raw(&format!("BEGIN; {}{others} COMMIT", bulk(900, 1000, 20)));
    let long = ThreadId(900);
    let mut writer = place.open().unwrap();
    follow::limit(None);
    let turns = counted(&place, "SELECT count(*) FROM turns");
    let start = std::time::Instant::now();
    let forked = fork(&mut writer, long, None).unwrap();
    println!("分岐: {:?}（Turnは全部で{turns}）", start.elapsed());
    for who in [long, forked] {
        let start = std::time::Instant::now();
        set(
            &mut writer,
            who,
            if who == long { NO_AGY } else { NO_CODEX },
        );
        println!("会話の値を厳しくする（{who:?}）: {:?}", start.elapsed());
    }
}

fn answer_once(writer: &mut Writer) {
    say(writer, A, "一");
    let token = answering(writer, A);
    complete(writer, A, token);
}

/// 分岐先からも、元の資料までたどって開き直せる（ACZ-13）
#[test]
fn the_origins_of_a_fork_are_those_of_its_source() {
    let (place, mut writer) = asked_talk();
    let forked = fork(&mut writer, B, None).unwrap();
    let origins = |who| {
        let reader = Reader::open(&place.root).unwrap();
        let all = reader.origins(who).unwrap().into_iter();
        all.map(|one| one.reference).collect::<Vec<_>>()
    };
    assert_eq!(origins(forked), ["wmh:task/1", "wmh:task/2"]);
    assert_eq!(origins(forked), origins(B));
}
