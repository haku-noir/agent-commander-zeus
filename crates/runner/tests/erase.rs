//! 秘密を消すときに、会話の持ち主がメモリに持つ分も消えること（ACZ-46）。文字列はすべて架空。

mod common;

use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use acz_rules::ThreadId;
use acz_runner::Cleared;
use acz_store::{Redacted, Secrets, Ulid, Wish};
use common::check::after_the_kill;
use common::halt::{self, crash_at};
use common::play::*;
use common::puppet::{Did, Stage};
use common::*;

const WORD: &str = "hidden-word-77";
const SAID: &str = "SELECT ifnull(group_concat(text, ''), '') FROM (
    SELECT * FROM events WHERE kind = 'agent' ORDER BY thread_id, seq)";

fn wish(op: u128) -> Wish {
    Wish {
        op: Ulid::from_number(1 << 100 | op),
        secrets: Secrets::new([WORD.to_string()]).unwrap(),
        reason: None,
        by: Some("wmh:actor/1".into()),
        continues: None,
        accept_unreachable: false,
        shown: None,
        attachments: vec![],
    }
}

#[track_caller]
fn redact(play: &Play, wish: Wish) -> Cleared {
    play.runner.redact(wish).unwrap().unwrap()
}

/// データのどのファイルにも、文字列がない。実行係を終えてから見る
#[track_caller]
fn assert_gone(place: &Place) {
    fn look(folder: &Path, found: &mut Vec<String>) {
        for file in std::fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            if path.is_dir() {
                look(&path, found);
            } else {
                let bytes = std::fs::read(&path).unwrap_or_default();
                if bytes
                    .windows(WORD.len())
                    .any(|part| part == WORD.as_bytes())
                {
                    found.push(path.display().to_string());
                }
            }
        }
    }
    let mut found = vec![];
    look(&place.dir.path().join("cosmos"), &mut found);
    assert!(found.is_empty(), "{found:?}\n{}", place.picture());
}

/// 試験が通すまで、決めた所で待たせる
fn door() -> (Receiver<()>, Sender<()>, impl Fn() + Send + Sync + 'static) {
    let ((came, coming), (open, opened)) = (channel(), channel::<()>());
    let opened = Mutex::new(opened);
    let wait = move || {
        let _ = came.send(());
        let _ = opened.lock().unwrap().recv();
    };
    (coming, open, wait)
}

/// 応答の途中の、まだ保存していない語も消える。「どこにもない」と答えた後に、戻ってこない
#[test]
fn acz_46_a_word_still_in_memory_does_not_come_back() {
    let play = play();
    let (stage, first) = play.answering();
    stage.text(first, &format!("鍵は {WORD}"));
    // 語の途中かもしれない終わりだけが、メモリに残っている
    play.place.until(SAID, "鍵は ");
    let done = redact(&play, wish(1));
    assert!(!done.is_pending(), "{done:?}");
    assert!(matches!(&done.done, Some(Redacted::Done(done)) if done.places.len() == 1));
    assert_eq!(done.memory.answering, [A], "この後に、また書くことはある");
    stage.text(first, " です。");
    stage.completed(first);
    play.until_states("completed");
    play.place.until(SAID, "鍵は ［消去］ です。");
    assert_gone(&play.finish());
}

/// 消す前に見る件数にも入る
#[test]
fn a_word_still_in_memory_is_counted() {
    let play = play();
    let (stage, first) = play.answering();
    stage.text(first, &format!("鍵は {WORD}"));
    play.place.until(SAID, "鍵は ");
    let (look, memory) = play.runner.look_for(&wish(0).secrets).unwrap().unwrap();
    assert_eq!((look.total, memory.answering), (1, vec![A]));
    stage.completed(first);
    play.until_states("completed");
    play.finish();
}

/// 鍵の途中に見える終わりは、割って保存しない。残したままなら、消し終えたとも、どこにもないとも答えない
#[test]
fn a_piece_of_a_key_is_kept_and_told_as_pending() {
    let play = play();
    let (stage, first) = play.answering();
    let key = ["ghp_", &"a1".repeat(12)].concat();
    stage.text(first, &format!("きれいな文 {}", &key[..7]));
    play.place.until(SAID, "きれいな文 ");
    let done = redact(&play, wish(1));
    assert!(done.is_pending() && done.done.is_none(), "{done:?}");
    assert_eq!(done.memory.held, [A]);
    let operations = "SELECT count(*) FROM requests WHERE operation = 'redact'";
    assert_eq!(play.place.one(operations), "0", "同じIDで、もう一度行える");

    // 見つかったものは消す。まだ持っている会話があるので、終わったことにはしない
    stage.text(
        first,
        &format!("{} 続き {WORD} と {}", &key[7..], &key[..7]),
    );
    play.place
        .until(SAID, &format!("きれいな文 [伏せた値] 続き {WORD} と "));
    let done = redact(&play, wish(1));
    assert!(done.is_pending() && done.done.is_some(), "{done:?}");
    stage.completed(first);
    play.until_states("completed");
    let next = Wish {
        continues: Some(wish(1).op),
        ..wish(2)
    };
    let done = redact(&play, next);
    assert!(!done.is_pending(), "{done:?}");
    let ended = "SELECT count(*) FROM erasures WHERE finished_at IS NULL";
    assert_eq!(play.place.one(ended), "0");
    assert_gone(&play.finish());
}

/// 文字列の途中で消すと、続きが後から届いて、二つの行にまたがって残る。防げないので、応答中と示す。もう一度
/// 消せば、つないで見つける
#[test]
fn the_rest_that_comes_later_is_warned_of_and_found_next_time() {
    let play = play();
    let (stage, first) = play.answering();
    stage.text(first, &format!("鍵は {}", &WORD[..9]));
    play.place.until(SAID, "鍵は ");
    let done = redact(&play, wish(1));
    assert!(matches!(done.done, Some(Redacted::Nothing(_))), "{done:?}");
    assert_eq!(done.memory.answering, [A]);
    stage.text(first, &format!("{} です。", &WORD[9..]));
    play.place.until(SAID, &format!("鍵は {WORD} です。"));
    let done = redact(&play, wish(2));
    assert!(!done.is_pending(), "{done:?}");
    stage.completed(first);
    play.until_states("completed");
    assert_eq!(
        play.place.one(SAID),
        "鍵は ［消去］［消去］ です。",
        "行ごとに置く"
    );
    assert_gone(&play.finish());
}

/// 答えない持ち主がいれば、待つのをやめて、どの会話かを示す
#[test]
fn a_talk_that_does_not_answer_is_named() {
    let (coming, open, wait) = door();
    let play = play_with(|setup| {
        setup.waits.pour = Duration::from_millis(300);
        setup.scene.before_write = Box::new(move || {
            wait();
            Ok(())
        });
    });
    // 途中で落ちても、実行係より先に捨てて、待っている持ち主を通す
    let open = open;
    say(&play.runner, A, "一");
    coming.recv_timeout(LIMIT).unwrap();
    let done = redact(&play, wish(1));
    assert!(done.is_pending() && done.done.is_none(), "{done:?}");
    assert_eq!(done.memory.silent, [A]);
    drop(open);
    let stage = play.stage();
    let first = stage.sent("一");
    stage.completed(first);
    play.until_states("completed");
    // 混んだPCでは、待つ上限の短い間に、答えが間に合わないことがある
    let end = std::time::Instant::now() + LIMIT;
    let mut done = redact(&play, wish(1));
    while !done.memory.silent.is_empty() && std::time::Instant::now() < end {
        done = redact(&play, wish(1));
    }
    assert!(matches!(done.done, Some(Redacted::Nothing(_))), "{done:?}");
    play.finish();
}

/// 消す前に読んだ文章で作った準備は、捨てて作り直す。`opening` なら、CLIを開いている間に消す
fn a_preparation_is_made_again(opening: bool) {
    let (coming, open, wait) = door();
    let (wait, asked) = (Arc::new(wait), Arc::new(Mutex::new(0)));
    let count = asked.clone();
    let play = play_with(|setup| {
        setup.scene.prepare = Box::new(move |_, open| {
            *count.lock().unwrap() += 1;
            if !opening {
                wait();
            }
            Ok(open)
        });
    });
    let open = open;
    let gate = opening.then(|| play.puppet.hold_opening());
    say(&play.runner, A, &format!("鍵は {WORD} です"));
    match &gate {
        Some(gate) => gate.wait_opening(),
        None => coming.recv_timeout(LIMIT).unwrap(),
    }
    let done = redact(&play, wish(1));
    assert!(!done.is_pending(), "{done:?}");
    drop(open);
    if let Some(gate) = gate {
        gate.open();
    }
    let stage = play.stage();
    let first = stage.sent("鍵は ［消去］ です");
    stage.began(first);
    stage.completed(first);
    play.until_states("completed");
    assert_eq!(*asked.lock().unwrap(), 2);
    assert_eq!(play.place.one(HOLDS), "");
    assert_eq!(play.place.one(NOTICES), "");
    assert_gone(&play.finish());
}

#[test]
fn what_was_read_before_is_not_sent() {
    a_preparation_is_made_again(false);
}

#[test]
fn what_was_read_before_is_not_sent_after_opening() {
    a_preparation_is_made_again(true);
}

/// いくつもの会話が応答し、入力も届いている間に、続けて消す。頼む前に届いた分は、一つも戻らない
#[test]
fn acz_46_nothing_comes_back_while_many_talks_go_on() {
    const TALKS: u128 = 5;
    // 保存を詰め込みすぎると、DBの順番待ちだけで、書き出しを待つ上限を超える
    let play = play_with(|setup| setup.waits.flush = Duration::from_millis(400));
    let mut stages: Vec<(Stage, _)> = vec![];
    for who in 1..=TALKS {
        say(&play.runner, ThreadId(who), "一");
        let stage = play.stage();
        let Did::Sent(token, _) = stage.did() else {
            panic!("送るはず")
        };
        stage.named(&format!("n{who}"));
        stage.began(token);
        stages.push((stage, token));
    }
    for round in 0..2 {
        for (stage, token) in &stages {
            stage.text(*token, &format!("前{round} {WORD}"));
        }
        let shown =
            format!("SELECT count(DISTINCT thread_id) FROM events WHERE instr(text, '前{round} ')");
        play.place.until(&shown, &TALKS.to_string());
        let going = std::sync::atomic::AtomicBool::new(true);
        let going = &going;
        std::thread::scope(|scope| {
            for (at, (stage, token)) in stages.iter().enumerate() {
                let (signals, token) = (stage.signals.clone(), *token);
                let runner = &play.runner;
                scope.spawn(move || {
                    let mut n = 0;
                    while going.load(std::sync::atomic::Ordering::SeqCst) {
                        // 語の続きにならないように、空白から始める
                        let item = acz_provider_traits::link::Item::Text(format!(" 途中{n} き"));
                        let (of, late) = (Some(token), false);
                        let output = acz_provider_traits::link::Signal::Output { of, late, item };
                        signals.send(output).unwrap();
                        if at == 0 && n % 20 == 0 {
                            say(runner, ThreadId(TALKS + 1), "別の入力");
                        }
                        n += 1;
                        std::thread::sleep(Duration::from_millis(25));
                    }
                });
            }
            let mut done = redact(&play, wish(round + 1));
            // ディスクが混むと、書き出しの保存だけで、待つ上限を超えることがある。利用者と同じく、続きとして
            // 行い直す。ほかのわけで残ったのなら、行い直さない
            let end = std::time::Instant::now() + 6 * LIMIT;
            for again in 1.. {
                if done.memory.silent.is_empty() || std::time::Instant::now() > end {
                    break;
                }
                assert!(
                    done.is_pending(),
                    "答えない会話があれば、終わったことにしない"
                );
                let next = Wish {
                    continues: Some(wish(round + 1).op),
                    ..wish(100 * again + round)
                };
                done = redact(&play, next);
            }
            going.store(false, std::sync::atomic::Ordering::SeqCst);
            assert!(!done.is_pending(), "{done:?}");
            assert!(done.memory.answering.len() >= TALKS as usize);
        });
    }
    for (stage, token) in &stages {
        stage.completed(*token);
    }
    let left =
        "SELECT count(*) FROM turns WHERE state = 'sent' AND CAST(thread_id AS INTEGER) <= 5";
    play.place.until(left, "0");
    play.runner.close();
    assert_gone(&play.place);
}

/// 落とすために、子プロセスとして動かす。
#[test]
fn child() {
    halt::child(|_, place, halt| {
        let clock = Clock::halting(1_900_000_000_000, &halt);
        let play = play_halting(place, &halt, &clock, None);
        let (stage, first) = play.answering();
        stage.text(first, &format!("鍵は {WORD}"));
        play.place.until(SAID, "鍵は ");
        halt.at("asked_to_erase");
        redact(&play, wish(1));
        halt.at("erased");
        stage.completed(first);
        play.until_states("completed");
        play.finish();
    });
}

/// ACZ-46。書き出してから消し終えるまでの、どの保存で落ちても、もう一度行えば、どこにも残らない
#[test]
fn acz_46_a_kill_while_erasing_is_finished_by_doing_it_again() {
    // 会話の側と、消す側の、保存の一つずつ
    let sides = ["save:main", "save:talk"].map(|side| {
        std::thread::spawn(move || {
            let mut reached = 0;
            for n in 1.. {
                let place = Place::new();
                if !crash_at(&place, "erase", &format!("{side}#{n}")) {
                    break;
                }
                reached = n;
                finish_erasing(place);
            }
            reached
        })
    });
    let reached = sides.map(|side| side.join().unwrap());
    assert!(reached.iter().all(|n| *n >= 3), "{reached:?}");
    for point in ["asked_to_erase", "erased"] {
        let place = Place::new();
        assert!(crash_at(&place, "erase", point));
        finish_erasing(place);
    }
}

#[track_caller]
fn finish_erasing(place: Place) {
    after_the_kill(&place);
    let mut writer = place.writer();
    let done = writer.redact(wish(1)).unwrap();
    assert!(
        !matches!(&done, Redacted::Done(done) if done.pending),
        "{done:?}"
    );
    drop(writer);
    assert_gone(&place);
}
