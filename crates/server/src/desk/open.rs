//! 画面を開く人の確かめ方（11章）。端末の鍵 → 一度だけ使えるリンク → ブラウザの鍵。別の端末は、覚えたブラウザが
//! 出した8桁の番号 → ブラウザの鍵。
//!
//! リンクの中の符号は `#` より後ろに置く。ブラウザは、そこをサーバーにも `Referer` にも送らない。

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use acz_cli::terminal::{LINKS_PATH, OpenLink};
use acz_store::Ulid;
use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::post;
use serde::{Deserialize, Serialize};

use super::changes::Change;
use super::http::{Body, Hub, Json, Refused, Terminal, bearer, blocking, waiting};
use super::keys::{digest, new_key};

/// リンクを使える時間。
const OPEN_FOR: Duration = Duration::from_secs(60);
/// 札を使える時間。受け取って、すぐつなぐ。
const TICKET_FOR: Duration = Duration::from_secs(20);
/// ブラウザの名前の長さ（文字）。
const LONGEST_NAME: usize = 100;
/// 番号を使える時間。
const NUMBER_FOR: Duration = Duration::from_secs(120);
/// 番号を間違えられる回数。これに届くと、使えなくする。
const TRIES: u8 = 5;

/// 一度だけ使える符号。照合値と、切れる時刻と、受け取ったブラウザだけを、メモリに持つ。実行係を始め直すと、
/// すべて使えなくなる。
pub struct Codes {
    all: Mutex<HashMap<[u8; 32], Code>>,
    lasts: Duration,
}

struct Code {
    until: Instant,
    /// 札を受け取ったブラウザ。端末で作るリンクは、ない。
    owner: Option<Ulid>,
}

impl Codes {
    /// 画面を開くリンク。
    pub fn links() -> Self {
        Self::lasting(OPEN_FOR)
    }

    /// 変化の知らせにつなぐ札。
    pub fn tickets() -> Self {
        Self::lasting(TICKET_FOR)
    }

    fn lasting(lasts: Duration) -> Self {
        let all = Mutex::default();
        Self { all, lasts }
    }

    pub fn seconds(&self) -> u64 {
        self.lasts.as_secs()
    }

    pub fn give(&self, now: Instant) -> Result<String, getrandom::Error> {
        self.add(None, now)
    }

    /// ブラウザ `owner` に渡す。
    pub fn give_to(&self, owner: Ulid, now: Instant) -> Result<String, getrandom::Error> {
        self.add(Some(owner), now)
    }

    fn add(&self, owner: Option<Ulid>, now: Instant) -> Result<String, getrandom::Error> {
        let code = new_key()?;
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, one| now < one.until);
        let until = now + self.lasts;
        all.insert(digest(&code), Code { until, owner });
        Ok(code)
    }

    /// 使えれば真。同じものは、二度使えない。
    pub fn take(&self, code: &str, now: Instant) -> bool {
        self.used(code, now).is_some()
    }

    /// 使えれば、受け取ったブラウザ。同じものは、二度使えない。
    pub fn take_owned(&self, code: &str, now: Instant) -> Option<Ulid> {
        self.used(code, now)?.owner
    }

    fn used(&self, code: &str, now: Instant) -> Option<Code> {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.remove(&digest(code)).filter(|one| now < one.until)
    }

    /// `owner` に渡して、まだ使われていないものを、使えなくする。
    pub fn revoke(&self, owner: Ulid) {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, one| one.owner != Some(owner));
    }
}

/// 端末を足すための番号。一度に一つだけ。照合値だけを、メモリに持つ。
#[derive(Default)]
pub struct Numbers(Mutex<Option<Number>>);

struct Number {
    /// 番号を出したブラウザ。
    by: Ulid,
    state: Held,
}

enum Held {
    Waiting {
        digest: [u8; 32],
        until: Instant,
        wrong: u8,
    },
    /// 使われた。足した端末の名前は、保存してから入る。
    Used(Option<String>),
    /// 間違いが重なって、使えなくした。
    Burned,
}

/// 番号を出した画面に見せる様子。
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Numbered {
    Waiting { seconds: u64 },
    Used { name: String },
    Burned,
    Expired,
}

/// 番号を入れた結果。
#[derive(Debug, PartialEq, Eq)]
pub enum Entered {
    /// 合っていた。番号を出したブラウザ。
    Right(Ulid),
    Wrong,
    /// この間違いで、使えなくなった。
    Burned,
}

/// 番号の形。8桁の数字。
pub fn is_number(code: &str) -> bool {
    code.len() == 8 && code.bytes().all(|byte| byte.is_ascii_digit())
}

/// どこが違っても、同じ時間で比べる。
fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0, |differ, (a, b)| differ | (a ^ b)) == 0
}

fn eight_digits() -> Result<String, getrandom::Error> {
    // 偏らないように、1億の倍数の範囲に入るまで引き直す
    loop {
        let mut random = [0; 4];
        getrandom::fill(&mut random)?;
        let drawn = u32::from_le_bytes(random);
        if drawn < 4_200_000_000 {
            return Ok(format!("{:08}", drawn % 100_000_000));
        }
    }
}

impl Numbers {
    /// 新しい番号。前の番号は、使えなくなる。
    pub fn issue(&self, by: Ulid, now: Instant) -> Result<String, getrandom::Error> {
        let number = eight_digits()?;
        let state = Held::Waiting {
            digest: digest(&number),
            until: now + NUMBER_FOR,
            wrong: 0,
        };
        *self.lock() = Some(Number { by, state });
        Ok(number)
    }

    pub fn seconds() -> u64 {
        NUMBER_FOR.as_secs()
    }

    /// 確かめて、合っていれば使い切る。一つの錠の中で行うので、同時に届いても、合うのは一度だけ。
    pub fn enter(&self, number: &str, now: Instant) -> Entered {
        let mut held = self.lock();
        let Some(Number { by, state }) = held.as_mut() else {
            return Entered::Wrong;
        };
        let Held::Waiting {
            digest: known,
            until,
            wrong,
        } = state
        else {
            return Entered::Wrong;
        };
        if now >= *until {
            return Entered::Wrong;
        }
        if same(known, &digest(number)) {
            *state = Held::Used(None);
            return Entered::Right(*by);
        }
        *wrong += 1;
        if *wrong >= TRIES {
            *state = Held::Burned;
            return Entered::Burned;
        }
        Entered::Wrong
    }

    /// `by` の番号で足した端末の名前を残す。
    pub fn named(&self, by: Ulid, name: &str) {
        let mut held = self.lock();
        if let Some(number) = held.as_mut().filter(|number| number.by == by)
            && let Held::Used(found) = &mut number.state
        {
            *found = Some(name.into());
        }
    }

    /// `me` が出した番号の様子。ほかのブラウザのものは、見せない。
    pub fn of(&self, me: Ulid, now: Instant) -> Option<Numbered> {
        let held = self.lock();
        let number = held.as_ref().filter(|number| number.by == me)?;
        Some(match &number.state {
            Held::Waiting { until, .. } if now >= *until => Numbered::Expired,
            Held::Waiting { until, .. } => Numbered::Waiting {
                seconds: (*until - now).as_secs(),
            },
            Held::Used(None) => Numbered::Waiting { seconds: 0 },
            Held::Used(Some(name)) => Numbered::Used { name: name.clone() },
            Held::Burned => Numbered::Burned,
        })
    }

    /// `browser` が出した番号を、忘れる。
    pub fn forget(&self, browser: Ulid) {
        let mut held = self.lock();
        if held.as_ref().is_some_and(|number| number.by == browser) {
            *held = None;
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Number>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// 端末からの口。Tailscaleの口には出さない。
pub fn terminal() -> Router<Hub> {
    Router::new().route(LINKS_PATH, post(link))
}

pub fn router() -> Router<Hub> {
    Router::new().route("/api/v1/browsers", post(remember))
}

async fn link(terminal: Terminal) -> Result<Json<OpenLink>, Refused> {
    let code = terminal.0.links.give(Instant::now());
    let code = code.map_err(|_| Refused::internal())?;
    Ok(Json(OpenLink {
        link: format!("{}/#open={code}", terminal.0.here.url),
        seconds: terminal.0.links.seconds(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Remember {
    pub code: String,
    /// 設定の画面の一覧に出す。
    name: String,
}

impl Remember {
    /// 一覧に出す名前。
    pub fn name(&self) -> Result<String, Refused> {
        let name: String = self.name.trim().chars().take(LONGEST_NAME).collect();
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(Refused::invalid("ブラウザの名前が正しくない"));
        }
        Ok(name)
    }
}

#[derive(Serialize)]
pub(super) struct Remembered {
    /// 準備の状態では、まだ決まらないので、空。
    pub id: String,
    /// この返事でだけ渡す。サーバーには、照合値しか残らない。
    pub key: String,
}

/// リンクの符号か番号を、ブラウザの鍵に替える。鍵なしで呼べる、ただ一つの変更の口。
async fn remember(
    State(hub): State<Hub>,
    headers: HeaderMap,
    Body(ask): Body<Remember>,
) -> Result<Json<Remembered>, Refused> {
    let desk = hub.desk(waiting()).await?;
    if bearer(&headers).is_some_and(|key| desk.keys.who(key).is_some()) {
        return Err(Refused::needs_person());
    }
    let name = ask.name()?;
    // 番号を出したブラウザ。リンクなら、ない
    let by = if is_number(&ask.code) {
        match desk.numbers.enter(&ask.code, Instant::now()) {
            Entered::Right(by) => Some(by),
            Entered::Wrong => return Err(Refused::used_number()),
            Entered::Burned => {
                desk.changes.tell(Change::Browsers);
                return Err(Refused::used_number());
            }
        }
    } else if desk.links.take(&ask.code, Instant::now()) {
        None
    } else {
        return Err(Refused::used_link());
    };
    let key = new_key().map_err(|_| Refused::internal())?;
    let digest = digest(&key);
    let save = move || {
        let save = |runner: &acz_runner::Runner| {
            runner.save(|writer| match by {
                Some(by) => writer.add_browser_by(by, &name, &digest),
                None => writer.add_browser(&name, &digest).map(Some),
            })
        };
        let id = super::talks::settled(desk.talks.ask(save))?;
        let id = id.ok_or_else(Refused::used_number)?;
        if let Some(by) = by {
            desk.numbers.named(by, &name);
        }
        desk.changes.tell(Change::Browsers);
        Ok::<_, Refused>(id.to_string())
    };
    let id = blocking(save).await??;
    Ok(Json(Remembered { id, key }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ACZ-54
    #[test]
    fn acz_54_a_link_is_used_once_and_only_for_a_minute() {
        let (links, now) = (Codes::links(), Instant::now());
        let (a, b) = (links.give(now).unwrap(), links.give(now).unwrap());
        assert!(links.take(&a, now + Duration::from_secs(59)));
        assert!(!links.take(&a, now), "二度目");
        assert!(!links.take(&b, now + OPEN_FOR), "切れた後");
        assert!(!links.take(&b, now), "切れた後に一度試したもの");
        assert!(!links.take("", now));
        // 切れたものは、次に作るときに忘れる
        links.give(now).unwrap();
        links.give(now + OPEN_FOR).unwrap();
        assert_eq!(links.all.lock().unwrap().len(), 1);
        let tickets = Codes::tickets();
        let ticket = tickets.give(now).unwrap();
        assert!(!tickets.take(&ticket, now + TICKET_FOR));
    }

    /// ACZ-53：外したブラウザの札は、使えない
    #[test]
    fn acz_53_the_tickets_of_a_browser_are_revoked_together() {
        let (tickets, now) = (Codes::tickets(), Instant::now());
        let (gone, kept) = (Ulid::from_number(1), Ulid::from_number(2));
        let (a, b) = (
            tickets.give_to(gone, now).unwrap(),
            tickets.give_to(kept, now).unwrap(),
        );
        tickets.revoke(gone);
        assert_eq!(tickets.take_owned(&a, now), None);
        assert_eq!(tickets.take_owned(&b, now), Some(kept));
    }

    /// ACZ-54
    #[test]
    fn acz_54_a_number_lasts_two_minutes_and_is_used_once() {
        let (numbers, now) = (Numbers::default(), Instant::now());
        let (me, other) = (Ulid::from_number(1), Ulid::from_number(2));
        let number = numbers.issue(me, now).unwrap();
        assert!(is_number(&number), "{number}");
        assert_eq!(numbers.of(other, now), None);
        assert_eq!(
            numbers.of(me, now),
            Some(Numbered::Waiting { seconds: 120 })
        );
        assert_eq!(numbers.enter(&number, now + NUMBER_FOR), Entered::Wrong);
        assert_eq!(numbers.of(me, now + NUMBER_FOR), Some(Numbered::Expired));
        let at = now + Duration::from_secs(119);
        assert_eq!(numbers.enter(&number, at), Entered::Right(me));
        assert_eq!(numbers.enter(&number, at), Entered::Wrong, "二度目");
        numbers.named(me, "架空の端末");
        let name = "架空の端末".to_string();
        assert_eq!(numbers.of(me, at), Some(Numbered::Used { name }));
        numbers.forget(me);
        assert_eq!(numbers.of(me, at), None);
    }

    /// ACZ-54：5回目の間違いで使えなくする。出し直せば、前の番号も間違いの数も消える
    #[test]
    fn acz_54_the_fifth_wrong_number_ends_it() {
        let (numbers, now) = (Numbers::default(), Instant::now());
        let me = Ulid::from_number(1);
        let number = numbers.issue(me, now).unwrap();
        let other = if number == "00000000" {
            "00000001"
        } else {
            "00000000"
        };
        for _ in 0..4 {
            assert_eq!(numbers.enter(other, now), Entered::Wrong);
        }
        assert_eq!(numbers.enter(other, now), Entered::Burned);
        assert_eq!(numbers.enter(&number, now), Entered::Wrong);
        assert_eq!(numbers.of(me, now), Some(Numbered::Burned));
        let first = numbers.issue(me, now).unwrap();
        let second = numbers.issue(me, now).unwrap();
        if first != second {
            assert_eq!(numbers.enter(&first, now), Entered::Wrong);
        }
        assert_eq!(numbers.enter(&second, now), Entered::Right(me));
    }

    /// ACZ-54：同時に入れても、合うのは一度だけ
    #[test]
    fn acz_54_one_of_many_at_once_is_right() {
        let numbers = Numbers::default();
        for _ in 0..200 {
            let now = Instant::now();
            let number = numbers.issue(Ulid::from_number(1), now).unwrap();
            let line = std::sync::Barrier::new(4);
            let right = std::thread::scope(|scope| {
                let all: Vec<_> = (0..4)
                    .map(|_| scope.spawn(|| (line.wait(), numbers.enter(&number, now)).1))
                    .collect();
                let got = all.into_iter().map(|one| one.join().unwrap());
                got.filter(|one| matches!(one, Entered::Right(_))).count()
            });
            assert_eq!(right, 1);
        }
    }
}
