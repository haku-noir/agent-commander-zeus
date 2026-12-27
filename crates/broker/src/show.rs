//! 送る前の確認で見せる、伏せた差分。どこにも保存しない。

use std::path::Path;

use acz_guard::{Push, ShowLimits, Shown, show};
use acz_workspace_git::{Destination, Outside, Reading};
use serde_json::Value;

use crate::meet::Refused;
use crate::scan::asked;
use crate::{Books, Broker};

impl<B: Books> Broker<B> {
    /// `remote` と `subject` は、保存した確認のもの。調べて送る番号から作り、枝の今の先は読まない。
    ///
    /// 2つ目は、送り先に尋ねられず、送り先にあるコミットも混じり得ること。
    pub fn diff(&self, remote: &str, subject: &Value) -> Result<(Shown, bool), String> {
        self.shown(remote, subject).map_err(|why| why.to_string())
    }

    fn shown(&self, remote: &str, subject: &Value) -> Result<(Shown, bool), Refused> {
        let inner = &self.0;
        let asked = asked(subject)?;
        let reading = Reading::open(&inner.rooms, Path::new(&asked.place))?;
        let to = Destination::read(remote, Path::new("")).map_err(Refused::Destination)?;
        let mut known = inner.sent_to(&to)?;
        known.extend(asked.before);
        let mut partial = false;
        if inner.is_known(&to)? {
            let outside = Outside::new(&reading, inner.config.clone());
            match outside.refs(&to, inner.limits.ask_remote) {
                Ok(now) => known.extend(now.into_iter().map(|(_, oid)| oid)),
                Err(_) => partial = true,
            }
        }
        let push = Push {
            refs: &asked.refs,
            known: &known,
        };
        let shown = show(&reading, push, &inner.finder()?, ShowLimits::default())?;
        Ok((shown, partial))
    }
}
