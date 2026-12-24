//! pushの口（10章）。仲介役が受け始めてよいかも、ここで決める。

use std::sync::Arc;

use acz_broker::{Books, Broker};
use acz_cli::push::{
    LIST_PATH, OFFER_PATH, PushAnswer, PushList, PushListed, PushOffer, RefAnswer,
};
use acz_rules::RestartKind;
use acz_store::Writer;
use axum::Router;
use axum::routing::post;
use tokio::sync::watch;
use tokio::time::{Instant, timeout_at};

use super::changes::Change;
use super::http::{Agent, Body, Hub, Json, Refused, blocking};
use super::talks::Talks;

/// 仲介役のDBの口。実行係と同じ、ただ一つの書く口を使う。
impl Books for Talks {
    fn with<T>(&self, work: impl FnOnce(&mut Writer) -> T) -> Option<T> {
        let done = self.ask(|runner| runner.save(work).ok())?;
        // 登録、検査の終わり、送った結果のどれか。変えていなくても、読み直せば分かる
        self.changes.tell(Change::Approvals);
        done
    }
}

#[derive(Clone)]
enum Taking {
    /// 前に落ちたときの、送りかけと調べかけを片付けている。
    Starting,
    Open,
    Closed(String),
}

/// 受け始めてよいか。
#[derive(Clone)]
struct Door(Arc<watch::Sender<Taking>>);

impl Door {
    /// `first` を裏で行い、済んだら開ける。待たずに返す。
    fn open_after(
        first: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) -> std::io::Result<Self> {
        let door = Self(Arc::new(watch::Sender::new(Taking::Starting)));
        let told = door.0.clone();
        let work = move || {
            let next = match first() {
                Ok(()) => Taking::Open,
                Err(why) => {
                    Taking::Closed(format!("始めたときに、前のpushを確かめられなかった: {why}"))
                }
            };
            told.send_if_modified(|now| {
                // 先に閉じていれば、開け直さない
                let starting = matches!(now, Taking::Starting);
                if starting {
                    *now = next;
                }
                starting
            });
        };
        std::thread::Builder::new()
            .name("acz-push-recover".into())
            .spawn(work)?;
        Ok(door)
    }

    fn close(&self, why: &str) {
        self.0.send_replace(Taking::Closed(why.into()));
    }

    /// 開くまで、`until` まで待つ。だめなら、そのわけ。
    async fn pass(&self, until: Instant) -> Result<(), String> {
        let mut taking = self.0.subscribe();
        let ready = taking.wait_for(|now| !matches!(now, Taking::Starting));
        let now = match timeout_at(until, ready).await {
            Ok(Ok(now)) => now.clone(),
            Ok(Err(_)) | Err(_) => Taking::Starting,
        };
        match now {
            Taking::Open => Ok(()),
            Taking::Closed(why) => Err(why),
            Taking::Starting => {
                Err("サーバーを始めている途中なので、少し待ってから、もう一度行う".into())
            }
        }
    }
}

pub struct Pushes {
    broker: Broker<Talks>,
    door: Door,
}

impl Pushes {
    /// 前の片付けを裏で始める。終わるまで、pushも許可も受けない。始めた後のものと、見分けられなくなるため。
    /// 片付けが長引いても、ほかの操作は待たせない。
    pub fn start(broker: Broker<Talks>, kind: RestartKind) -> std::io::Result<Self> {
        let mine = broker.clone();
        let door = Door::open_after(move || mine.recover(kind).map(|_| ()))?;
        Ok(Self { broker, door })
    }

    /// これから届くpushを断る。
    pub fn close(&self, why: &str) {
        self.door.close(why);
    }

    /// 受けてよくなるまで、`until` まで待つ。だめなら、そのわけ。
    pub async fn taken(&self, until: Instant) -> Result<Broker<Talks>, String> {
        self.door.pass(until).await.map(|()| self.broker.clone())
    }
}

pub fn router() -> Router<Hub> {
    Router::new()
        .route(LIST_PATH, post(list))
        .route(OFFER_PATH, post(offer))
}

async fn list(agent: Agent, Body(ask): Body<PushList>) -> Result<Json<PushListed>, Refused> {
    Ok(Json(match agent.desk.pushes.taken(agent.until).await {
        Ok(broker) => blocking(move || broker.list(&ask)).await?,
        Err(why) => PushListed {
            refused: Some(why),
            ..PushListed::default()
        },
    }))
}

async fn offer(agent: Agent, Body(offer): Body<PushOffer>) -> Result<Json<PushAnswer>, Refused> {
    let who = agent.who;
    Ok(Json(match agent.desk.pushes.taken(agent.until).await {
        Ok(broker) => blocking(move || broker.offer(who, &offer)).await?,
        Err(why) => PushAnswer {
            results: offer
                .refs
                .into_iter()
                .map(|r| RefAnswer {
                    to: r.to,
                    ok: false,
                    why: why.clone(),
                })
                .collect(),
            // 仲介役に渡していないので、送っていないと言い切れる
            ..PushAnswer::default()
        },
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::*;

    fn soon() -> Instant {
        Instant::now() + Duration::from_millis(50)
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(120)
    }

    /// 片付けが終わらなくても、始まりは止まらない。待っていたpushは、終わったら受ける
    #[tokio::test]
    async fn pushes_wait_for_the_recovery_and_nothing_else_does() {
        let (finish, finished) = channel::<()>();
        let door = Door::open_after(move || finished.recv().map_err(|e| e.to_string())).unwrap();
        assert!(
            door.pass(soon())
                .await
                .unwrap_err()
                .contains("始めている途中")
        );
        let waiting = door.clone();
        let waiting = tokio::spawn(async move { waiting.pass(later()).await });
        finish.send(()).unwrap();
        assert_eq!(waiting.await.unwrap(), Ok(()));
        door.close("止める");
        assert_eq!(door.pass(later()).await, Err("止める".into()));
    }

    #[tokio::test]
    async fn a_failed_recovery_and_a_stop_keep_the_door_closed() {
        let door = Door::open_after(|| Err("読めない".into())).unwrap();
        assert!(door.pass(later()).await.unwrap_err().contains("読めない"));

        let (finish, finished) = channel::<()>();
        let (tell, told) = channel::<()>();
        let door = Door::open_after(move || {
            let _held = tell;
            finished.recv().map_err(|e| e.to_string())
        });
        let door = door.unwrap();
        door.close("止める");
        finish.send(()).unwrap();
        // 片付けのスレッドが、先へ進むのを待つ
        assert!(told.recv().is_err());
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(door.pass(later()).await, Err("止める".into()));
    }
}
