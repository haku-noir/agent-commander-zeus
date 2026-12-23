//! DBを、判断の規則の型で読む。戻した後のDBが、規則の側でも食い違わないことを見るために使う。

use acz_rules::*;
use rusqlite::{Connection, Row};

type Rows<T> = Vec<T>;

fn rows<T>(
    conn: &Connection,
    sql: &str,
    key: &[&dyn rusqlite::ToSql],
    read: impl Fn(&Row<'_>) -> T,
) -> Rows<T> {
    let mut query = conn.prepare(sql).unwrap();
    let found = query.query_map(key, |row| Ok(read(row))).unwrap();
    found.map(Result::unwrap).collect()
}

fn get<T: rusqlite::types::FromSql>(row: &Row<'_>, name: &str) -> T {
    row.get(name).unwrap()
}

/// 番号の代わり。同じ文字列なら同じ値
fn number(id: &str) -> u128 {
    id.bytes().fold(7, |sum: u128, byte| {
        sum.wrapping_mul(257).wrapping_add(byte.into())
    })
}

fn who(id: &str) -> ThreadId {
    ThreadId(number(id))
}

fn strings(json: Option<String>) -> Vec<String> {
    json.map_or_else(Vec::new, |json| serde_json::from_str(&json).unwrap())
}

struct Put {
    input: Input,
    token: Option<Token>,
    steer: Option<String>,
    carried: bool,
}

fn put(row: &Row<'_>) -> Put {
    let message = MessageId(number(
        &get::<Option<String>>(row, "message_id").unwrap_or_default(),
    ));
    let from = who(&get::<Option<String>>(row, "from_thread").unwrap_or_default());
    let source = match get::<String>(row, "kind").as_str() {
        "user" => Source::User,
        "request" => Source::Thread(from, Mail::Request(message)),
        "question" => Source::Thread(from, Mail::Question(message)),
        "reply" => Source::Thread(from, Mail::Reply(message)),
        "notice" => Source::Thread(from, Mail::Notice(message)),
        "withdrawn" => Source::Thread(from, Mail::Withdrawn(message)),
        "wmh" => Source::Wmh,
        "kbp" => Source::Kbp,
        "resume" => Source::Acz(Own::Resume),
        "reminder" => Source::Acz(Own::Reminder(message)),
        "silent" => Source::Acz(Own::Silent(message)),
        "halted" => {
            let turn = TurnNo(get::<i64>(row, "about_turn") as u64);
            Source::Acz(Own::Halted(message, turn))
        }
        "closed" => Source::Acz(Own::Closed(message)),
        "undelivered" => Source::Acz(Own::Undelivered(message)),
        other => panic!("{other}"),
    };
    let mut input = Input::new(InputId(number(&get::<String>(row, "id"))), source);
    let resent: Option<String> = get(row, "resent_from");
    input.resent_from = resent.map(|id| InputId(number(&id)));
    Put {
        input,
        token: get::<Option<String>>(row, "token").map(|token| Token(number(&token))),
        steer: get(row, "steer_state"),
        carried: get(row, "carried"),
    }
}

fn turn(conn: &Connection, thread: &str, row: &Row<'_>) -> Turn {
    let no: i64 = get(row, "number");
    let puts = rows(
        conn,
        "SELECT * FROM turn_inputs WHERE thread_id = ?1 AND turn = ?2 AND withdrawn_at IS NULL ORDER BY id",
        &[&thread, &no],
        put,
    );
    let with_turn = || puts.iter().filter(|put| put.steer.is_none());
    let inputs = || {
        let all = with_turn().map(|put| put.input).collect();
        Inputs::from_vec(all).expect("入力のないTurn")
    };
    let mut body = Body {
        inputs: with_turn().map(|put| put.input).collect(),
        steers: vec![],
    };
    let mut saving = vec![];
    for put in puts.iter().filter(|put| put.steer.is_some()) {
        let (input, token) = (put.input, put.token.unwrap());
        let fate = match put.steer.as_deref().unwrap() {
            "saving" => {
                let carried = put.carried;
                saving.push(Saving {
                    input,
                    token,
                    carried,
                });
                continue;
            }
            "read" => SteerFate::Read,
            "unknown" => SteerFate::Unknown,
            _ => SteerFate::Resent,
        };
        body.steers.push(Steer { input, token, fate });
    }
    let tokens = strings(get(row, "tokens"));
    let tokens = Tokens::from_vec(tokens.iter().map(|token| Token(number(token))).collect());
    let returned = get(row, "returned");
    let why: Option<String> = get(row, "why");
    let received = get::<Option<String>>(row, "received_at").is_some();
    let state = match (get::<String>(row, "state").as_str(), why.as_deref()) {
        ("waiting", _) => TurnState::Waiting {
            inputs: inputs(),
            prep: get::<Option<String>>(row, "prep_id").map(|id| PrepId(number(&id) as _)),
            returned,
        },
        ("sent", _) if received => TurnState::Sent(Sent::Received {
            body,
            tokens: tokens.unwrap(),
            saving,
        }),
        ("sent", _) => TurnState::Sent(Sent::Unreceived {
            inputs: inputs(),
            tokens: tokens.unwrap(),
            returned,
            carried: with_turn().any(|put| put.token.is_some()),
        }),
        ("completed", _) => TurnState::Completed(body),
        ("unknown", _) => TurnState::Unknown { inputs: inputs() },
        (_, Some("withdrawn")) => TurnState::Withdrawn,
        (_, Some(why)) => TurnState::Interrupted {
            body,
            why: match why {
                "stopped" => Why::Stopped(Stopper::User),
                "server_crash" => Why::ServerCrash,
                "decided" => Why::Decided,
                _ => Why::Failed,
            },
        },
        other => panic!("{other:?}"),
    };
    let order: Option<i64> = get(row, "answer_order");
    let context: Option<String> = get(row, "included");
    let context = context.map(|text| {
        let ranges: Vec<(u64, u64)> = serde_json::from_str(&text).unwrap();
        TurnSet::from_ranges(ranges.into_iter().map(|(a, b)| (TurnNo(a), TurnNo(b))))
    });
    Turn {
        no: TurnNo(no as u64),
        state,
        sending: order.map(|order| Sending {
            order: order as u64,
            context,
        }),
        undone: get(row, "undone"),
    }
}

fn seat(conn: &Connection, id: &str, gone: bool) -> Seat {
    let turns = rows(
        conn,
        "SELECT * FROM turns WHERE thread_id = ?1 ORDER BY number",
        &[&id],
        |row| turn(conn, id, row),
    );
    let holds = rows(
        conn,
        "SELECT reason FROM thread_holds WHERE thread_id = ?1",
        &[&id],
        |row| match row.get::<_, String>(0).unwrap().as_str() {
            "recovery" => Hold::Recovery,
            "stopped" => Hold::Stopped(Stopper::User),
            other => panic!("{other}"),
        },
    );
    let sql = "SELECT max(ifnull((SELECT max(number) FROM turns WHERE thread_id = ?1), 0),
                          ifnull((SELECT max(last) FROM lost_turns WHERE thread_id = ?1), 0))";
    let last = rows(conn, sql, &[&id], |row| row.get::<_, i64>(0).unwrap())[0];
    let holds = holds.into_iter().collect();
    let thread = Thread::new(who(id), turns, TurnNo(last as u64 + 1), holds, gone);
    Seat {
        thread: thread.unwrap_or_else(|broken| panic!("{id}: {broken:?}")),
        asking: false,
    }
}

fn message(row: &Row<'_>) -> Message {
    let nudge = match (
        get::<Option<String>>(row, "reminded_at"),
        get::<Option<String>>(row, "silence_told_at"),
    ) {
        (_, Some(_)) => Nudge::SilentTold,
        (Some(_), None) => Nudge::Reminded,
        _ => Nudge::None,
    };
    let halted = get::<Option<i64>>(row, "halted_turn").is_some();
    let marks = Marks { nudge, halted };
    let accepted = get::<Option<String>>(row, "accepted_at").is_some();
    let confirm = get(row, "confirm") && get::<Option<String>>(row, "confirmed_at").is_none();
    Message {
        id: MessageId(number(&get::<String>(row, "id"))),
        kind: match get::<String>(row, "kind").as_str() {
            "request" => MessageKind::Request { confirm },
            "question" => MessageKind::Question,
            _ => MessageKind::Notice,
        },
        from: who(&get::<String>(row, "from_thread")),
        reply_to: who(&get::<String>(row, "reply_thread")),
        to: who(&get::<String>(row, "to_thread")),
        stage: match get::<String>(row, "stage").as_str() {
            "open" => Stage::Receiver { accepted, marks },
            "asked" => Stage::Sender { accepted, marks },
            _ => Stage::Done(match get::<String>(row, "ending").as_str() {
                "notice" => Ending::Notice,
                "result" => Ending::Result,
                "answer" => Ending::Answer,
                "declined" => Ending::Declined,
                "withdrawn" => Ending::Withdrawn,
                "user_dropped" => Ending::UserDropped,
                _ => Ending::ThreadGone,
            }),
        },
    }
}

/// すべてのThreadとメッセージを読む。食い違いがあれば落ちる
pub(super) fn board(conn: &Connection) -> Board {
    let sql =
        "SELECT id, deleted_at IS NOT NULL OR archived_at IS NOT NULL FROM threads ORDER BY id";
    let threads = rows(conn, sql, &[], |row| {
        (
            row.get::<_, String>(0).unwrap(),
            row.get::<_, bool>(1).unwrap(),
        )
    });
    let seats = threads
        .iter()
        .map(|(id, gone)| seat(conn, id, *gone))
        .collect();
    let messages = rows(
        conn,
        "SELECT * FROM messages WHERE kind <> 'reply'",
        &[],
        message,
    );
    Board::new(seats, messages, vec![], vec![]).unwrap_or_else(|broken| panic!("{broken:?}"))
}

/// 次に送れるThreadがないこと
pub(super) fn nothing_starts(board: &Board, threads: &[&str]) {
    for id in threads {
        let seat = board.seat(who(id)).unwrap();
        let next = next_step(&seat.thread, Time(0));
        assert!(matches!(next, NextStep::Wait(_)), "{id}: {next:?}");
    }
}
