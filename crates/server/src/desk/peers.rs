//! WMHとKBPを呼ぶ口。部品は `acz-cli` にあり（端末からも同じものを使う）、ここでは、担当の登録だけを足す。

use std::time::{Duration, Instant};

pub use acz_cli::peers::{
    Call, Connected, Failed, Link, Mark, Peers, Product, Reply, Setup, State, Version, is_for_now,
};
use acz_store::{Registration, Ulid};
use serde_json::{Value, json};

use super::actors::{Answer, Registry};

/// 呼び出しの上限より、短くはしない。上限そのものは、呼ぶ部品が持つ。
const LONG: Duration = Duration::from_secs(3600);

/// 担当の登録（7章）。種別は、いつも「エージェント」。
impl Registry for Peers {
    fn add(&self, ask: &Registration) -> Answer {
        let input = json!({ "name": ask.name, "kind": "agent" });
        self.add_actor(&ask.by, ask.op, &input)
    }
}

/// WMHに、担当を登録する。
pub(super) trait AddActor {
    fn add_actor(&self, by: &str, op: Ulid, input: &Value) -> Answer;
    /// つなぐ前にも、ACZ自身の担当を作る。
    fn add_actor_before_linking(&self, by: &str, op: Ulid, input: &Value) -> Answer;
}

impl AddActor for Peers {
    fn add_actor(&self, by: &str, op: Ulid, input: &Value) -> Answer {
        if !self.connected().is_linked("wmh") {
            return Answer::Unknown("WMHにつないでいない".into());
        }
        self.add_actor_before_linking(by, op, input)
    }

    fn add_actor_before_linking(&self, by: &str, op: Ulid, input: &Value) -> Answer {
        let done = self.call(
            Product::Wmh,
            Call {
                words: &["actor", "add"],
                by: Some(by),
                reader: None,
                op: Some(op),
                input: Some(input),
                until: Instant::now() + LONG,
            },
        );
        match done {
            Ok(reply) => match reply.data["items"][0]["ref"].as_str() {
                Some(actor) if acz_store::is_actor(actor) => Answer::Made(actor.into()),
                _ => Answer::Unknown("WMHの返事を読めない".into()),
            },
            Err(Failed::OtherVersion(message)) => Answer::Refused {
                code: "unsupported".into(),
                message,
            },
            Err(failed) if failed.is_for_now() => Answer::Unknown(failed.why().into()),
            Err(Failed::Refused { code, message }) => Answer::Refused { code, message },
            Err(failed) => Answer::Unknown(failed.why().into()),
        }
    }
}
