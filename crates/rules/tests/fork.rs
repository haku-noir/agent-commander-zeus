//! 分岐で写すTurnの試験。

use acz_rules::*;

fn turn(no: u64, state: TurnState, order: Option<u64>) -> Turn {
    let context = None;
    Turn {
        no: TurnNo(no),
        state,
        sending: order.map(|order| Sending { order, context }),
        undone: false,
    }
}

fn done(no: u64, order: u64) -> Turn {
    turn(no, TurnState::Completed(Body::default()), Some(order))
}

fn input() -> Input {
    Input {
        id: InputId(1),
        source: Source::User,
        resent_from: None,
    }
}

fn steered(no: u64, order: u64, fate: SteerFate) -> Turn {
    let (input, token) = (input(), Token(1));
    let steers = vec![Steer { input, token, fate }];
    let body = Body {
        steers,
        ..Body::default()
    };
    turn(no, TurnState::Completed(body), Some(order))
}

fn copied(turns: &[Turn], at: Option<u64>) -> Result<Vec<u64>, ForkRefusal> {
    let forked = fork(turns, at.map(TurnNo))?;
    assert_eq!(Some(&forked.at), forked.turns.last());
    Ok(forked.turns.iter().map(|no| no.0).collect())
}

/// 番号と応答した順は、違うことがある。どこまで写すかは、応答した順で決める。
#[test]
fn the_order_of_answers_decides_what_is_copied() {
    let turns = [done(1, 1), done(2, 3), done(3, 2), done(4, 4)];
    assert_eq!(copied(&turns, None), Ok(vec![1, 3, 2, 4]));
    assert_eq!(copied(&turns, Some(3)), Ok(vec![1, 3]));
    assert_eq!(copied(&turns, Some(2)), Ok(vec![1, 3, 2]));
}

#[test]
fn undone_and_unsent_turns_are_not_copied_and_cannot_be_the_point() {
    let inputs = Inputs::one(input());
    let waiting = TurnState::Waiting {
        inputs,
        prep: None,
        returned: false,
    };
    let body = Body::default();
    let why = Why::Stopped(Stopper::User);
    let turns = [
        done(1, 1),
        Turn {
            undone: true,
            ..done(2, 2)
        },
        turn(3, TurnState::Interrupted { body, why }, Some(3)),
        turn(4, TurnState::Withdrawn, None),
        turn(5, waiting, None),
    ];
    assert_eq!(copied(&turns, None), Ok(vec![1, 3]));
    for at in [2, 4, 5] {
        assert_eq!(copied(&turns, Some(at)), Err(ForkRefusal::CannotForkAt));
    }
    assert_eq!(copied(&turns, Some(6)), Err(ForkRefusal::NoSuchTurn));
    assert_eq!(copied(&turns[3..], None), Err(ForkRefusal::CannotForkAt));
}

#[test]
fn an_answering_or_undecided_talk_cannot_be_forked() {
    let sent = TurnState::Sent(Sent::Unreceived {
        inputs: Inputs::one(input()),
        tokens: Tokens::one(Token(1)),
        returned: false,
        carried: false,
    });
    let sent = turn(2, sent, Some(2));
    assert_eq!(
        copied(&[done(1, 1), sent], None),
        Err(ForkRefusal::Answering)
    );
    let inputs = Inputs::one(input());
    let unknown = turn(2, TurnState::Unknown { inputs }, Some(2));
    for turns in [
        [done(1, 1), unknown],
        [done(1, 1), steered(2, 2, SteerFate::Unknown)],
    ] {
        assert_eq!(copied(&turns, Some(1)), Err(ForkRefusal::Undecided));
    }
    let turns = [done(1, 1), steered(2, 2, SteerFate::Read)];
    assert_eq!(copied(&turns, None), Ok(vec![1, 2]));
}
