//! 会話の値のファイル（docs/DETAIL.md 9章、ACZ-40）。エージェントの側の書き足しは、試験が直に行う。

use std::fs::{self, File};
use std::io::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::*;
use crate::stop::cut_at;
use crate::values::Computed;
use crate::{AiValue, RestoreFrom, value_file};

const OPEN: &str = r#"{"all":"allow"}"#;
const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;
const NO_AGY: &str = r#"{"all":"allow","except":{"agy":"deny"}}"#;
const NEITHER: &str = r#"{"all":"allow","except":{"agy":"deny","codex":"deny"}}"#;
const ONLY_CLAUDE: &str = r#"{"all":"deny","except":{"claude":"allow"}}"#;

/// 開いたものと、その値。`position` の順
const OPENED: &str = "SELECT group_concat(turn || ref, ' ') FROM
    (SELECT * FROM given_items WHERE how = 'opened' AND ref NOT NULL ORDER BY thread_id, turn, position)";
const UNREAD: &str = "SELECT count(*) || '-' || (SELECT count(*) FROM notifications
    WHERE kind = 'value_file_unread') FROM given_items WHERE section = 'value_file'";

fn file(place: &Place, who: ThreadId) -> PathBuf {
    value_file(&place.root, who)
}

fn line(reference: &str, ai: &str) -> String {
    format!("{{\"ref\":\"{reference}\",\"ai\":{ai}}}\n")
}

/// エージェントが使う道具と同じに、追記専用で開いて、一度に書く
fn append(place: &Place, who: ThreadId, text: &str) {
    let mut file = File::options().append(true).open(file(place, who)).unwrap();
    assert_eq!(file.write(text.as_bytes()).unwrap(), text.len());
}

fn stored(place: &Place, who: ThreadId, turn: u64) -> String {
    let who = who.0;
    place.one(&format!(
        "SELECT ai FROM turns WHERE thread_id = printf('%026d', {who}) AND number = {turn}"
    ))
}

/// 待ちのTurnを送り、応答を始める。実行係と同じ順で、ファイルを作り直す
fn go(writer: &mut Writer, who: ThreadId) -> Token {
    prepare(writer, who);
    writer.begin_values(who, None).unwrap().unwrap();
    let then = commit(writer, who, &With::default());
    writer.tell_given(who).unwrap().unwrap();
    let [(_, Act::Write(permit))] = &then[..] else {
        panic!("{then:?}")
    };
    let token = permit.token();
    op(writer, who, Op::Ack { token });
    token
}

fn answering_with_file() -> (Place, Writer, Token) {
    let place = talk();
    place.raw("UPDATE threads SET provider = 'claude'");
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    let token = go(&mut writer, A);
    (place, writer, token)
}

fn end(writer: &mut Writer, who: ThreadId, token: Token) {
    writer.take_in(who, true).unwrap();
    complete(writer, who, token);
}

fn to_b(writer: &mut Writer, number: u128, body: &str) -> String {
    let input = json!({ "text": body });
    let mut asked = operation(&input);
    asked.id = Ulid::from_number(number);
    let send = |id, from| MessageOp::Send {
        id,
        kind: MessageKind::Request { confirm: false },
        from,
        to: B,
    };
    let done = writer.message_by(&asked, A, |new| send(new.message(), A), body);
    let Once::First(Answer::Changed { items, .. }) = done.unwrap() else {
        panic!("送れない")
    };
    let message = items
        .iter()
        .find_map(|one| one.reference.strip_prefix("acz:message/"));
    message.unwrap().into()
}

/// 依頼を保存する前に、そこまでに開いたものを読む。書いた後に開いたものは、混ざらない
#[test]
fn acz_24_a_letter_carries_what_was_opened_before_it() {
    let (place, mut writer, _) = answering_with_file();
    assert_eq!(
        fs::read_to_string(file(&place, A)).unwrap(),
        "{\"ai\":{\"all\":\"allow\"}}\n"
    );
    let early = to_b(&mut writer, 901, "一つ目");
    append(&place, A, &line("wmh:report/1", NO_CODEX));
    let middle = to_b(&mut writer, 902, "二つ目");
    append(&place, A, &line("kbp:knowledge/1@2", NO_AGY));
    let late = to_b(&mut writer, 903, "三つ目");
    assert_eq!(stored(&place, A, 1), NEITHER);
    let values = Computed::read(&place.direct()).unwrap();
    for (one, want) in [(early, OPEN), (middle, NO_CODEX), (late, NEITHER)] {
        assert_eq!(values.message(&one).to_string(), want);
    }
    // 相手から読んだ値も残す。後で、相手の側で変わった分を見分ける
    let read = "SELECT group_concat(source_ai = enforced_ai AND source_checked_at NOTNULL) FROM given_items";
    assert_eq!(place.one(read), "1,1");
}

/// 何度読んでも、起動し直した後に読んでも、同じものは一度だけ残る。渡したものを、開いたものとは数えない
#[test]
fn acz_40_what_was_told_is_kept_once_however_often_it_is_read() {
    let (place, mut writer, token) = answering_with_file();
    append(&place, A, &line("wmh:report/1", NO_CODEX));
    to_b(&mut writer, 901, "依頼");
    writer.take_in(A, false).unwrap();
    append(&place, A, &line("wmh:report/1", OPEN));
    append(&place, A, &line("wmh:report/1", NO_AGY));
    end(&mut writer, A, token);
    let once = "1wmh:report/1 1wmh:report/1";
    assert_eq!(place.one(OPENED), once, "値が厳しくなった分だけ、足す");

    go(&mut writer, B);
    let told = fs::read_to_string(file(&place, B)).unwrap();
    assert!(
        told.contains("acz:message/") && told.contains("deny"),
        "{told}"
    );
    writer.take_in(B, true).unwrap();
    drop(writer);
    place.open().unwrap().start_run(&[]).unwrap();
    assert_eq!(place.one(OPENED), once);
    assert_eq!(place.one(UNREAD), "0-0");
    assert!(!file(&place, A).exists() && !file(&place, B).exists());
}

/// 応答の途中で落ちても、開いたものは、開いたTurnに残る
#[test]
fn acz_40_what_was_opened_survives_a_crash() {
    let (place, writer, _) = answering_with_file();
    append(&place, A, &line("wmh:report/1", NO_CODEX));
    drop(writer);
    let mut writer = place.open().unwrap();
    writer.start_run(&[]).unwrap();
    assert_eq!(
        place.one("SELECT state || why FROM turns"),
        "interruptedserver_crash"
    );
    assert_eq!(stored(&place, A, 1), NO_CODEX);
    // 次のTurnにも引き継ぐ
    say(&mut writer, A, "続けて");
    go(&mut writer, A);
    assert_eq!(stored(&place, A, 2), NO_CODEX);
    let head = format!("{{\"ai\":{NO_CODEX}}}\n");
    assert_eq!(fs::read_to_string(file(&place, A)).unwrap(), head);
}

/// 作り直す途中のどこで落ちても、失われず、二度は残らない
#[test]
fn acz_40_a_file_is_not_made_anew_before_it_is_read() {
    for point in [
        "change:done",
        "change:committed",
        "value_file:new",
        "value_file:moved",
    ] {
        let (place, mut writer, token) = answering_with_file();
        end(&mut writer, A, token);
        // 応答が終わった後に、裏の処理が開いた
        append(&place, A, &line("wmh:report/1", NO_CODEX));
        cut_at(Some(point));
        let cut = catch_unwind(AssertUnwindSafe(|| writer.begin_values(A, None)));
        assert!(cut.is_err(), "{point}");
        cut_at(None);
        drop(writer);
        let mut writer = place.open().unwrap();
        writer.start_run(&[]).unwrap();
        assert_eq!(place.one(OPENED), "1wmh:report/1", "{point}");
        assert_eq!(stored(&place, A, 1), NO_CODEX, "{point}");
        assert_eq!(place.one(UNREAD), "0-0", "{point}");
        say(&mut writer, A, "続けて");
        go(&mut writer, A);
        assert_eq!(stored(&place, A, 2), NO_CODEX, "{point}");
    }
}

/// 作り直す前に開いたファイルへ、作り直した後に書いても、失われない
#[test]
fn acz_40_a_line_written_to_the_former_file_is_read() {
    let (place, mut writer, token) = answering_with_file();
    append(&place, A, &line("wmh:report/1", NO_AGY));
    let mut held = File::options().append(true).open(file(&place, A)).unwrap();
    end(&mut writer, A, token);
    say(&mut writer, A, "続けて");
    let token = go(&mut writer, A);
    held.write_all(line("wmh:report/2", NO_CODEX).as_bytes())
        .unwrap();
    end(&mut writer, A, token);
    assert_eq!(place.one(OPENED), "1wmh:report/1 2wmh:report/2");
    assert_eq!(stored(&place, A, 2), NEITHER);
    // 読み終えた前のファイルは、次に消える
    drop(held);
    for _ in 0..2 {
        say(&mut writer, A, "続けて");
        let token = go(&mut writer, A);
        end(&mut writer, A, token);
    }
    let left = fs::read_dir(file(&place, A).parent().unwrap()).unwrap();
    // 同じフォルダに、発端のファイルもある
    let names = left.map(|one| one.unwrap().file_name().into_string().unwrap());
    assert_eq!(names.filter(|name| name != "source").count(), 2);
    assert_eq!(place.one(OPENED), "1wmh:report/1 2wmh:report/2");
}

/// 壊れているか、なくなったら、今のプロバイダのほかには送れない。読めた行は使い、知らせは一度だけ
#[test]
fn acz_40_what_cannot_be_read_is_taken_as_the_strictest() {
    let long = line(&"x".repeat(5000), OPEN);
    let broken = [
        "{\"ref\":\"wmh:report/9\"\n",
        "{\"ref\":\"wmh:report/9\",\"ai\":{\"all\":\"deny\",\"all\":\"allow\"}}\n",
        "{\"ref\":\"wmh:report/9\",\"ai\":{\"all\":\"allow\",\"except\":{\"CODEX\":\"deny\"}}}\n",
        "{\"ai\":{\"all\":\"allow\"}}\n",
        "{\"ref\":\"\",\"ai\":{\"all\":\"allow\"}}\n",
        "\u{fffd}\n",
        &long,
        // 終わりが切れている
        "{\"ref\":\"wmh:rep",
    ];
    for text in broken {
        let (place, mut writer, token) = answering_with_file();
        append(&place, A, &line("wmh:report/1", NO_AGY));
        append(&place, A, text);
        end(&mut writer, A, token);
        writer.take_in(A, true).unwrap();
        assert_eq!(stored(&place, A, 1), ONLY_CLAUDE, "{text}");
        assert_eq!(place.one(OPENED), "1wmh:report/1", "{text}");
        assert_eq!(place.one(UNREAD), "1-1", "{text}");
        drop(writer);
        place.open().unwrap().start_run(&[]).unwrap();
        assert_eq!(place.one(UNREAD), "1-1", "{text}");
    }
    type Spoil = fn(&PathBuf);
    let spoils: [Spoil; 4] = [
        |at| fs::remove_file(at).unwrap(),
        |at| fs::write(at, "").unwrap(),
        |at| fs::write(at, line("wmh:report/1", OPEN)).unwrap(),
        |at| {
            fs::remove_file(at).unwrap();
            fs::create_dir(at).unwrap();
        },
    ];
    for (which, spoil) in spoils.into_iter().enumerate() {
        let (place, mut writer, token) = answering_with_file();
        spoil(&file(&place, A));
        // 依頼も、読めなかったことを引き継ぐ
        let sent = to_b(&mut writer, 901, "依頼");
        let values = Computed::read(&place.direct()).unwrap();
        assert_eq!(values.message(&sent).to_string(), ONLY_CLAUDE, "{which}");
        end(&mut writer, A, token);
        assert_eq!(place.one(UNREAD), "1-1", "{which}");
    }
}

/// 応答中に見えた、書いている途中の行は、壊れているとしない。書き終えたら読む
#[test]
fn a_line_being_written_is_left_for_the_next_time() {
    let (place, mut writer, token) = answering_with_file();
    let whole = line("wmh:report/1", NO_CODEX);
    let (first, rest) = whole.split_at(20);
    append(&place, A, first);
    writer.take_in(A, false).unwrap();
    assert_eq!(
        (place.one(OPENED), place.one(UNREAD)),
        ("なし".into(), "0-0".into())
    );
    append(&place, A, rest);
    end(&mut writer, A, token);
    assert_eq!(
        (place.one(OPENED), place.one(UNREAD)),
        ("1wmh:report/1".into(), "0-0".into())
    );
}

/// 1行目の値は、会話に入っているTurnだけから決まる。抜いたTurnで読んだものは入らない
#[test]
fn the_first_line_is_the_value_of_what_is_in_the_talk() {
    let (place, mut writer, token) = answering_with_file();
    append(&place, A, &line("wmh:report/1", NO_CODEX));
    end(&mut writer, A, token);
    place.raw(&format!("UPDATE threads SET ai = '{NO_AGY}'"));
    for (left_out, want) in [(vec![], NEITHER), (vec![TurnNo(1)], NO_AGY)] {
        let left_out: TurnSet = left_out.into_iter().collect();
        writer.begin_values(A, Some(&left_out)).unwrap().unwrap();
        let head = fs::read_to_string(file(&place, A)).unwrap();
        assert_eq!(head, format!("{{\"ai\":{want}}}\n"));
    }
    assert_eq!(place.one(OPENED), "1wmh:report/1");
}

/// 作り直しと、いくつもの書き足しが重なっても、書けたと答えた分は、必ず残る
#[test]
fn acz_40_no_line_is_lost_while_the_file_is_made_anew() {
    const EACH: usize = 60;
    let (place, mut writer, mut token) = answering_with_file();
    let path = file(&place, A);
    let told: Vec<String> = std::thread::scope(|all| {
        let writing: Vec<_> = (0..4)
            .map(|who| {
                let path = &path;
                all.spawn(move || {
                    let mut told = vec![];
                    for at in 0..EACH {
                        let name = format!("wmh:report/{who}-{at}");
                        // 作り直しの間の、開けない一瞬は、開けるまでやり直す
                        let limit = Instant::now() + Duration::from_secs(120);
                        let mut file = loop {
                            match File::options().append(true).open(path) {
                                Ok(file) => break file,
                                Err(error) => assert!(Instant::now() < limit, "{error}"),
                            }
                            std::thread::yield_now();
                        };
                        let text = line(&name, NO_CODEX);
                        assert_eq!(file.write(text.as_bytes()).unwrap(), text.len());
                        told.push(name);
                    }
                    told
                })
            })
            .collect();
        while writing.iter().any(|one| !one.is_finished()) {
            end(&mut writer, A, token);
            say(&mut writer, A, "続けて");
            token = go(&mut writer, A);
        }
        writing
            .into_iter()
            .flat_map(|one| one.join().unwrap())
            .collect()
    });
    end(&mut writer, A, token);
    assert_eq!(told.len(), 4 * EACH);
    for name in told {
        let found = format!("SELECT count(*) FROM given_items WHERE ref = '{name}'");
        assert_eq!(place.one(&found), "1", "{name}");
    }
    assert_eq!(place.one(UNREAD), "0-0");
}

/// 消した文字列は、ファイルに残らず、起動し直しても戻らない。会話の値は残る
#[test]
fn acz_46_an_erased_reference_does_not_come_back_from_the_file() {
    let (place, mut writer, _) = answering_with_file();
    append(&place, A, &line("git:1@2:docs/made-up-secret.md", NO_CODEX));
    writer.take_in(A, false).unwrap();
    let wish = crate::tests::redact::wish("made-up-secret");
    writer.redact(wish).unwrap();
    let told = fs::read_to_string(file(&place, A)).unwrap();
    assert_eq!(told, format!("{{\"ai\":{NO_CODEX}}}\n"));
    drop(writer);
    place.open().unwrap().start_run(&[]).unwrap();
    let left = "SELECT count(*) FROM given_items WHERE ref LIKE '%made-up-secret%'";
    assert_eq!(place.one(left), "0");
    assert_eq!(stored(&place, A, 1), NO_CODEX);
}

/// 控えから戻したら、戻す前のTurnで読んだものを、戻った別のTurnに付けない
#[test]
fn what_was_opened_after_the_backup_is_not_put_on_an_older_turn() {
    let (place, mut writer, token) = answering_with_file();
    end(&mut writer, A, token);
    let backup = writer
        .start_backup(None, crate::BackupReason::Asked)
        .unwrap();
    let backup = backup.finish().unwrap();
    say(&mut writer, A, "続けて");
    go(&mut writer, A);
    append(&place, A, &line("wmh:report/1", NO_CODEX));
    drop(writer);
    let from = RestoreFrom::Here(backup.id.parse().unwrap());
    crate::tests::restore(&place.root, SystemSource, &from, None, false).unwrap();
    assert!(!file(&place, A).exists());
    place.open().unwrap().start_run(&[]).unwrap();
    assert_eq!(place.one(OPENED), "なし");
    let one: AiValue = stored(&place, A, 1).parse().unwrap();
    assert!(one.is_open());
}

/// 自分の会話を読んでも、会話自身の値は、読んだものの値に混ざらない。利用者が緩めれば戻る。抜いたTurnを読んだ分は残る
#[test]
fn acz_24_reading_its_own_talk_does_not_keep_what_a_person_loosens() {
    let own = |rest: &str| format!("acz:thread/{:026}{rest}", 1);
    // 現在地、今のTurn、待ちのTurn、会話の題（全部のTurnを合わせた値）、抜いたTurn
    for (reference, told, left) in [
        (own(""), NO_AGY, OPEN),
        (own("#turn=2"), NO_AGY, OPEN),
        (own("#turn=3"), NO_AGY, OPEN),
        (own(""), NEITHER, NO_CODEX),
        (own("#turn=1"), NEITHER, NO_CODEX),
        (own("#turn=1-2"), NEITHER, NO_CODEX),
        (own("#turn=1-5000"), NEITHER, NO_CODEX),
    ] {
        let (place, mut writer, token) = answering_with_file();
        append(&place, A, &line("wmh:report/1", NO_CODEX));
        end(&mut writer, A, token);
        follow::set(&mut writer, A, NO_AGY);
        say(&mut writer, A, "続けて");
        follow::answering_without(&mut writer, A, &[1]);
        writer.begin_values(A, None).unwrap().unwrap();
        say(&mut writer, A, "待つ");
        assert_eq!(follow::now(&place, A, 2), NO_AGY);
        append(&place, A, &line(&reference, told));
        for _ in 0..2 {
            writer.take_in(A, true).unwrap();
        }
        assert_eq!(stored(&place, A, 2), left, "{reference} {told}");
        follow::set(&mut writer, A, OPEN);
        assert_eq!(follow::now(&place, A, 2), left, "{reference} {told}");
        // 番号のない参照は、「送れない」の元になったTurnの行も残す
        let from = match (reference == own(""), left) {
            (true, NO_CODEX) => format!("2{} ", own("#turn=1")),
            _ => String::new(),
        };
        assert_eq!(
            place.one(OPENED),
            format!("1wmh:report/1 {from}2{reference}")
        );
    }
}

/// 自分の書いた依頼を読んだときも同じ。書いた時までに読んだものの分だけが残る
#[test]
fn acz_24_reading_its_own_letter_keeps_only_what_was_read_for_it() {
    let (place, mut writer, _) = answering_with_file();
    follow::set(&mut writer, A, NO_AGY);
    let early = to_b(&mut writer, 901, "一つ目");
    append(&place, A, &line(&format!("acz:message/{early}"), NO_AGY));
    writer.take_in(A, false).unwrap();
    assert_eq!(stored(&place, A, 1), OPEN);
    follow::set(&mut writer, A, OPEN);
    assert_eq!(follow::now(&place, A, 1), OPEN);
    append(&place, A, &line("wmh:report/1", NO_CODEX));
    let late = to_b(&mut writer, 902, "二つ目");
    append(&place, A, &line(&format!("acz:message/{late}"), NO_CODEX));
    writer.take_in(A, false).unwrap();
    let kept = format!("SELECT enforced_ai FROM given_items WHERE ref = 'acz:message/{late}'");
    assert_eq!(place.one(&kept), NO_CODEX);
}
