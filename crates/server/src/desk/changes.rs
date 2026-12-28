//! 変わったことを、画面へ知らせる（WebSocket）。
//!
//! 流すのは、何が変わったかだけ。中身は画面が読み直す。取りこぼしても、読み直せば分かる。書いている途中の文章
//! だけは、その会話を開いている画面に流す。
//!
//! つながっている画面は、実行係を持たない。画面が残っていても、始め直しと停止を待たせない。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use acz_rules::ThreadId;
use acz_runner::{LinkState, News};
use acz_store::Ulid;
use axum::Router;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::response::Response;
use axum::routing::get;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};

use super::http::{Hub, Params, Refused, waiting};

/// 遅れた画面のために、残しておく数。あふれた画面には、すべて読み直すよう伝える。
const KEPT: usize = 1024;
/// 生きているかを確かめる間隔。
const BEAT: Duration = Duration::from_secs(30);
/// 一つを送り終えるまで。過ぎたら、その画面を閉じる。
const SENDING: Duration = Duration::from_secs(10);
/// 画面から受けるのは、開いている会話の番号だけ。
const LONGEST: usize = 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    /// つながった。ここから先の変化が届くので、今の全体を読む。
    Hello,
    /// 届いていないものがある。すべて読み直す。
    Resync,
    /// 会話の行、応答、記録のどれか。
    Thread {
        thread: String,
    },
    /// CLIの様子。開いていなければ `null`
    Link {
        thread: String,
        link: Option<Link>,
    },
    /// 応答の続き。鍵は伏せてある。その会話を開いている画面にだけ届く。
    Text {
        thread: String,
        turn: u64,
        text: String,
    },
    /// 許可か確認が増えたか、決まった。まとめての許しも。
    Approvals,
    /// WMHとKBPへ送る判断が増えたか、結果が分かった。
    Decisions,
    /// WMHかKBPの変化を読んだ。「あなたの番」が変わり得る
    Outside,
    Repositories,
    /// 長くかかる仕事が始まったか、進んだか、終わった。
    Works,
    /// 中身を消した。前に読んだものを捨てて、読み直す。
    Erased,
    /// 3製品から文字列を消す操作が、進んだか、終わった。
    Erasures,
    Notices,
    Workspaces,
    /// Profileか、共通の指示。
    Profiles,
    Settings,
    /// 覚えたブラウザか、端末を足す番号の様子。
    Browsers,
}

/// 停止を保存した後は、会話の `sent` がなくても、`stopping` の間は、CLIがまだ動いている。
#[derive(Debug, Clone, Serialize)]
pub struct Link {
    now: &'static str,
    /// 使っていないのに閉じないわけ。`working`、`booked`、`unknown`
    kept: Option<&'static str>,
    /// 裏で動いている処理の数。分からなければ `null`
    running: Option<u32>,
}

impl From<&LinkState> for Link {
    fn from(state: &LinkState) -> Self {
        use acz_runner::{Kept, Linked};
        Self {
            now: match state.now {
                Linked::Idle => "idle",
                Linked::Answering => "answering",
                Linked::Stopping => "stopping",
                Linked::Closing => "closing",
            },
            kept: state.kept().map(|kept| match kept {
                Kept::Working(_) => "working",
                Kept::Booked => "booked",
                Kept::Unknown => "unknown",
            }),
            running: state.left.running,
        }
    }
}

pub fn thread(who: ThreadId) -> String {
    Ulid::from_number(who.0).to_string()
}

/// 知らせを流す口。流す側は、画面の遅さに関わらず、待たない。
#[derive(Clone)]
pub struct Changes {
    told: broadcast::Sender<Arc<Change>>,
    /// 偽になったら、つながっている画面を閉じる。
    open: Arc<watch::Sender<bool>>,
    /// 外したブラウザ。その画面は閉じる。後からつないだものにも、同じに効く。
    gone: Arc<watch::Sender<HashSet<Ulid>>>,
}

impl Default for Changes {
    fn default() -> Self {
        Self {
            told: broadcast::Sender::new(KEPT),
            open: Arc::new(watch::Sender::new(true)),
            gone: Arc::default(),
        }
    }
}

impl Changes {
    pub fn tell(&self, change: Change) {
        // 誰も見ていなければ、捨ててよい
        let _ = self.told.send(Arc::new(change));
    }

    pub fn thread(&self, who: ThreadId) {
        self.tell(Change::Thread {
            thread: thread(who),
        });
    }

    /// 外したブラウザの画面を、すぐ閉じる。
    pub fn cut(&self, browser: Ulid) {
        self.gone.send_modify(|gone| {
            gone.insert(browser);
        });
    }

    /// つながっている画面があるか。
    pub fn is_watched(&self) -> bool {
        self.told.receiver_count() > 0
    }

    /// 実行係からの知らせ。
    pub fn hear(&self, news: &News) {
        match news {
            News::Changed { thread, .. } => self.thread(*thread),
            News::Text {
                thread: who,
                turn,
                text,
            } => self.tell(Change::Text {
                thread: thread(*who),
                turn: turn.0,
                text: text.clone(),
            }),
            News::Erased => self.tell(Change::Erased),
            News::Asked { .. } | News::AskGone { .. } => self.tell(Change::Approvals),
            News::Linked { thread: who, now } => self.tell(Change::Link {
                thread: thread(*who),
                link: now.as_ref().map(Link::from),
            }),
            News::Rescued { thread, .. } | News::OwnerFailed { thread, .. } => {
                self.thread(*thread);
                self.tell(Change::Notices);
            }
            // 会話の記録か、始め直しで分かる。利用枠は、まだ画面に出さない
            News::Loose { .. } | News::Quota { .. } | News::Fatal { .. } => {}
        }
    }

    /// つながっている画面を、すべて閉じる。画面は、つなぎ直して読み直す。
    pub fn close(&self) {
        self.open.send_replace(false);
    }
}

pub fn router() -> Router<Hub> {
    Router::new().route("/api/v1/changes", get(connect))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    ticket: String,
}

/// 見出しに鍵を付けられないので、先に受け取った札で確かめる。
async fn connect(
    State(hub): State<Hub>,
    Params(ask): Params<Ticket>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, Refused> {
    let desk = hub.desk(waiting()).await?;
    let owner = desk
        .tickets
        .take_owned(&ask.ticket, std::time::Instant::now());
    let changes = &desk.changes;
    let gone = changes.gone.subscribe();
    let owner = owner.filter(|owner| !gone.borrow().contains(owner));
    let owner = owner.ok_or_else(Refused::used_ticket)?;
    // 札を確かめた後は、実行係を持ち続けない
    let (heard, open) = (changes.told.subscribe(), changes.open.subscribe());
    drop(desk);
    let upgrade = upgrade.max_message_size(LONGEST).max_frame_size(LONGEST);
    Ok(upgrade.on_upgrade(move |line| serve(line, heard, open, (owner, gone))))
}

/// 画面が送る、ただ一つの形。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Watch {
    /// 文章の続きを受ける会話。`null` なら、受けない。
    watch: Option<String>,
}

async fn serve(
    mut line: WebSocket,
    mut heard: broadcast::Receiver<Arc<Change>>,
    mut open: watch::Receiver<bool>,
    (owner, mut gone): (Ulid, watch::Receiver<HashSet<Ulid>>),
) {
    const REMOVED: (u16, &str) = (close_code::POLICY, "外された");
    let mut watching = None;
    let mut alive = Instant::now();
    let mut beat = interval(BEAT);
    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut next = Some(text(&Change::Hello));
    let end = loop {
        if let Some(message) = next.take() {
            // 外した後に届いたものは、送らない
            if gone.borrow().contains(&owner) {
                break REMOVED;
            }
            tokio::select! {
                _ = open.wait_for(|open| !open) => break (close_code::RESTART, ""),
                _ = gone.wait_for(|gone| gone.contains(&owner)) => break REMOVED,
                sent = timeout(SENDING, line.send(message)) => match sent {
                    Ok(Ok(())) => {}
                    _ => return,
                },
            }
        }
        next = tokio::select! {
            _ = open.wait_for(|open| !open) => break (close_code::RESTART, ""),
            _ = gone.wait_for(|gone| gone.contains(&owner)) => break REMOVED,
            _ = beat.tick() => match alive.elapsed() > BEAT * 3 {
                true => return,
                false => Some(Message::Ping(vec![].into())),
            },
            change = heard.recv() => match change {
                Ok(change) => wanted(&change, watching.as_deref()).then(|| text(&change)),
                Err(broadcast::error::RecvError::Lagged(_)) => Some(text(&Change::Resync)),
                Err(broadcast::error::RecvError::Closed) => break (close_code::RESTART, ""),
            },
            said = line.recv() => {
                alive = Instant::now();
                match said {
                    Some(Ok(Message::Text(said))) => match serde_json::from_str::<Watch>(&said) {
                        Ok(asked) => watching = asked.watch,
                        Err(_) => break (close_code::POLICY, "読めない"),
                    },
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(Message::Binary(_))) => break (close_code::POLICY, "読めない"),
                    Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                }
                None
            }
        };
    };
    let frame = CloseFrame {
        code: end.0,
        reason: end.1.into(),
    };
    let _ = timeout(
        Duration::from_secs(1),
        line.send(Message::Close(Some(frame))),
    )
    .await;
}

fn wanted(change: &Change, watching: Option<&str>) -> bool {
    match change {
        Change::Text { thread, .. } => watching == Some(thread),
        _ => true,
    }
}

fn text(change: &Change) -> Message {
    // 文字と数だけなので、失敗しない
    Message::Text(serde_json::to_string(change).unwrap_or_default().into())
}
