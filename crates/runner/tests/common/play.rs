//! 操り人形の接続で動かす、一つの場面。

use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use acz_provider_traits::link::Token;
use acz_runner::Runner;

use super::puppet::{Puppet, Stage, puppet};
use super::*;

pub const EVENTS: &str = "SELECT group_concat(turn || kind || ifnull(':' || trim(text), ''), ' ')
                      FROM (SELECT * FROM events ORDER BY seq)";
pub const HOLDS: &str = "SELECT group_concat(reason) FROM thread_holds";
pub const NOTICES: &str =
    "SELECT group_concat(kind) FROM (SELECT * FROM notifications ORDER BY id)";

pub struct Play {
    pub place: Place,
    pub puppet: Puppet,
    pub stages: Receiver<Stage>,
    pub runner: Runner,
    pub seen: Seen,
}

pub fn play_with(change: impl FnOnce(&mut Setup)) -> Play {
    play_in(Place::new(), change)
}

pub fn play_in(place: Place, change: impl FnOnce(&mut Setup)) -> Play {
    let (puppet, stages) = puppet();
    let scene = Plain::new(open_as("puppet", &place, vec![]));
    let mut setup = Setup::new("puppet", Arc::new(puppet.clone()), scene);
    change(&mut setup);
    let (runner, seen) = setup.start(&place);
    Play {
        place,
        puppet,
        stages,
        runner,
        seen,
    }
}

pub fn play() -> Play {
    play_with(|_| {})
}

impl Play {
    #[track_caller]
    pub fn stage(&self) -> Stage {
        let got = self.stages.recv_timeout(Duration::from_secs(20));
        got.unwrap_or_else(|_| panic!("接続が開かない\n{}", self.place.picture()))
    }

    /// 最初の入力を送り、受領まで進める。
    #[track_caller]
    pub fn answering(&self) -> (Stage, Token) {
        say(&self.runner, A, "一");
        let stage = self.stage();
        let token = stage.sent("一");
        stage.named("n1");
        stage.began(token);
        self.until_states("sent");
        self.place
            .until("SELECT count(received_at) FROM turns", "1");
        (stage, token)
    }

    #[track_caller]
    pub fn until_states(&self, want: &str) {
        self.place.until(&states(A), want);
    }

    #[track_caller]
    pub fn finish(self) -> Place {
        self.place.assert_nothing_is_stuck();
        assert_eq!(self.runner.failure(), None);
        self.runner.close();
        self.place.assert_no_rescue();
        let ended = "SELECT run_ended_at IS NOT NULL FROM meta";
        assert_eq!(self.place.one(ended), "1", "落ちずに終えた");
        self.place
    }
}

/// 試験が進める時計。
#[derive(Clone)]
pub struct Clock(pub Arc<std::sync::atomic::AtomicU64>);

impl Clock {
    pub fn new(at: i64) -> Self {
        Self(Arc::new(at.cast_unsigned().into()))
    }

    pub fn set(&self, at: i64) {
        let at = at.cast_unsigned();
        self.0.store(at, std::sync::atomic::Ordering::SeqCst);
    }
}

impl acz_store::Source for Clock {
    fn now_ms(&mut self) -> u64 {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn random(&mut self) -> Result<[u8; 10], acz_store::IdError> {
        acz_store::Source::random(&mut acz_store::SystemSource)
    }
}
