//! DBへ書く口は一つだけ。鍵は、一回の読み書きの間だけ持つ。持ったまま、接続、準備、画面を呼ばない。

use std::sync::Mutex;

use acz_rules::{Refusal, Rule};
use acz_store::{Mismatch, StoreError, TurnError, Writer};

/// 続けられないわけ。
#[derive(Debug)]
pub(crate) enum End {
    /// この会話のDBの中身が食い違う。ほかの会話は続けられる。
    Broken(Mismatch),
    /// この会話で、起きないはずのことが起きた。ほかの会話は続けられる。
    Odd(String),
    /// 保存できない。確定したかも分からないので、起動し直す。
    Fatal(String),
}

pub(crate) enum Fault {
    /// 規則が断った。何も変わっていない。
    Refused(Rule, Refusal),
    End(End),
}

pub(crate) struct Db(Mutex<Writer>);

impl Db {
    pub fn new(writer: Writer) -> Self {
        Self(Mutex::new(writer))
    }

    /// 鍵を持ったまま落ちたことがあれば `None`。書きかけの状態が分からないので、もう使わない。
    pub fn raw<T>(&self, work: impl FnOnce(&mut Writer) -> T) -> Option<T> {
        self.0.lock().ok().map(|mut writer| work(&mut writer))
    }

    pub fn ask<T>(
        &self,
        work: impl FnOnce(&mut Writer) -> Result<T, TurnError>,
    ) -> Result<T, Fault> {
        let Some(done) = self.raw(work) else {
            let why = "DBを使っている間に落ちた".into();
            return Err(Fault::End(End::Fatal(why)));
        };
        done.map_err(|error| match error {
            TurnError::Refused(rule, why) => Fault::Refused(rule, why),
            TurnError::Mismatch(found) => Fault::End(End::Broken(found)),
            TurnError::Store(error) => Fault::End(End::Fatal(error.to_string())),
            // 会話の消去だけが返す。消去は `Runner::save` で行い、誤りは呼んだ側に返る
            error @ TurnError::Unsettled(_) => Fault::End(End::Fatal(error.to_string())),
        })
    }

    /// 頼まれた操作。断られたこと、操作IDの内容が違うこと、ないものを指すことは、頼んだ側の誤りなので、
    /// そのまま返す。ここで止めると、一つの誤った頼みで、応答中の会話やほかの会話まで止まる。
    pub fn requested<T>(
        &self,
        work: impl FnOnce(&mut Writer) -> Result<T, TurnError>,
    ) -> Result<Result<T, TurnError>, End> {
        match self.raw(work) {
            None => Err(End::Fatal("DBを使っている間に落ちた".into())),
            Some(Err(TurnError::Store(StoreError::OpMismatch))) => {
                Ok(Err(TurnError::Store(StoreError::OpMismatch)))
            }
            Some(Err(TurnError::Store(error))) => Err(End::Fatal(error.to_string())),
            Some(done) => Ok(done),
        }
    }

    /// 規則に聞かない読み書き。
    pub fn with<T>(
        &self,
        work: impl FnOnce(&mut Writer) -> Result<T, TurnError>,
    ) -> Result<T, End> {
        self.ask(work).map_err(|fault| match fault {
            Fault::End(end) => end,
            Fault::Refused(rule, why) => End::Fatal(format!("{rule:?} で断られた: {why:?}")),
        })
    }
}
