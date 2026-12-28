//! 控えと書き出しの、端末の口（11章「控え、復元、書き出し」）。利用者が `acz backup` と `acz export` で呼ぶ。
//! 答えは `acz-cli` の `backup` が作り、直に行うときと同じになる。戻す操作は、サーバーを止めて行うので、ここにない。
//!
//! 書き込みの口は実行係が持つので、写し始める時点を決めるところだけを、実行係を通して行う。写している間も、
//! 会話は続けられる。

use acz_cli::backup::{Ask, DATA_PATH, Holder, Reply, carry_out};
use acz_cli::sets::Lack;
use acz_store::{BackupInfo, Writer};
use axum::Router;
use axum::routing::post;

use super::Desk;
use super::http::{Body, Hub, Json, Refused, Terminal, blocking, record_internal};

pub fn router() -> Router<Hub> {
    Router::new().route(DATA_PATH, post(data))
}

struct ByRunner<'a>(&'a Desk);

impl Holder for ByRunner<'_> {
    fn writer<T>(&mut self, work: impl FnOnce(&mut Writer) -> T) -> Option<T> {
        self.0.talks.ask(|runner| runner.save(work).ok()).flatten()
    }

    fn join(&mut self, info: BackupInfo) -> (BackupInfo, Vec<Lack>) {
        self.0.daily.join(info)
    }
}

/// 終わるまで返さない。呼んだ側がいなくなっても、始めた控えと書き出しは、終わりまで行う。
async fn data(Terminal(desk): Terminal, Body(ask): Body<Ask>) -> Result<Json<Reply>, Refused> {
    let work = move || {
        let user = desk.read_apart(|reader| reader.user_actor())?;
        let mut holder = ByRunner(&desk);
        Ok::<_, Refused>(carry_out(ask, user.as_deref(), &mut holder, &|error| {
            if error.code() == "internal" {
                record_internal(&error.sort());
            }
        }))
    };
    blocking(work).await?.map(Json)
}
