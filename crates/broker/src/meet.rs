//! 送る元と送り先を見分ける。

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use acz_cli::push::{OfferedRef, PushOffer, Where};
use acz_guard::{Finder, WordKind};
use acz_os_platform::workspace_path_key;
use acz_rules::{PushDenied, PushRef, PushStep, Repositories};
use acz_store::{PushFrom, push_step_name};
use acz_workspace_git::{
    BadDestination, Destination, Oid, Outside, ReadError, Reading, RemoteError, is_ref_name,
};
use serde_json::{Value, json};

use crate::{Books, Inner, denied, repositories_of, within};

/// 断ったわけ。エージェントに見せる文に、送り先と、名前と、見つけた値を入れない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refused {
    Rule(PushDenied),
    Destination(BadDestination),
    Remote(RemoteError),
    Read(ReadError),
    /// 3製品のデータの中への送り先。
    InData,
    /// 送り先での名前が、Gitの決まりに合わないか、二度ある。
    Name,
    /// 送るものが、手元にない。
    NoSource,
    /// `--force-with-lease` で書いた番号と、送り先の今の番号が違う。
    Lease,
    /// 送り先にないものを消そうとした。
    NothingToDelete,
    /// 探す語が使えない。
    Words,
    NoThread,
    Books,
    /// 調べている途中で、係が終わった。
    Broken,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Rule(why) => denied(*why),
            Self::Destination(BadDestination::HasCredential) => {
                "送り先に、合言葉か鍵が書いてある。書かずに、Gitの認証の仕組みに任せる"
            }
            Self::Destination(why) => return write!(f, "{why}"),
            Self::Remote(RemoteError::NotRepository) => {
                "このPCの中の送り先が、Gitのリポジトリではない"
            }
            Self::Remote(why) => return write!(f, "{why}"),
            Self::Read(why) => return write!(f, "送る元を調べられない：{why}"),
            Self::InData => "3製品のデータの中へは、pushできない",
            Self::Name => "送り先のブランチかタグの名前を使えない",
            Self::NoSource => "送るブランチかコミットが、手元にない",
            Self::Lease => "送り先が、`--force-with-lease` で書いた番号から動いている",
            Self::NothingToDelete => "消すブランチかタグが、送り先にない",
            Self::Words => "検査で探す語の設定を使えない。利用者が、設定の画面で直す",
            Self::NoThread => "この会話からは、確認を求められない",
            Self::Books => "ACZのデータを使えない。設定を確かめられないので、pushできない",
            Self::Broken => "差分を調べられなかった。もう一度行う",
        })
    }
}

impl From<ReadError> for Refused {
    fn from(error: ReadError) -> Self {
        Self::Read(error)
    }
}

/// 見分けた、送る元と送り先。
pub(crate) struct Met {
    pub reading: Reading,
    outside: Outside,
    pub to: Destination,
    pub finder: Finder,
    /// 送り先に尋ねてよい。このPCの中か、知っているホスト。
    pub may_ask: bool,
    ask_limit: Duration,
    place: String,
    /// このPCの中の送り先が、書き込む場所。
    places: Vec<PathBuf>,
    /// 同じpushの初めに、送り先が示した番号。
    now: Option<Vec<(String, Oid)>>,
}

/// 送り先について読んだもの。Gitは一回のpushで、番号を尋ね、すぐ後に送るものを渡すので、その間だけ使い回す。
///
/// 送る直前には使わない。[`crate::send`] が、送り先の場所も番号も読み直し、ここから登録したものと違えば送らない。
struct Seen {
    at: Where,
    /// ここまで使える。
    until: Instant,
    to: Destination,
    places: Vec<PathBuf>,
    now: Option<Vec<(String, Oid)>>,
}

/// 番号を尋ねた後、まだ送るものを渡していないpush。
#[derive(Default)]
pub(crate) struct Lately(Mutex<Vec<Seen>>);

impl Lately {
    /// Gitが、番号を聞いてから送るものを渡すまでに足りる時間。過ぎたら、読み直す。
    #[cfg(not(test))]
    pub const KEEP: Duration = Duration::from_secs(60);
    /// 混んだPCでの試験が、途中で過ぎないように。
    #[cfg(test)]
    pub const KEEP: Duration = Duration::from_secs(3600);

    fn put(&self, seen: Seen) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|one| Instant::now() < one.until && one.at != seen.at);
        all.push(seen);
    }

    /// 使える時間が、全部過ぎたことにする。
    #[cfg(test)]
    pub fn pass(&self) {
        let mut all = self.0.lock().unwrap();
        all.iter_mut().for_each(|one| one.until -= Self::KEEP);
    }

    /// 一度だけ使えるよう、取り除いて返す。
    fn take(&self, at: &Where) -> Option<Seen> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|one| Instant::now() < one.until);
        let found = all.iter().position(|one| one.at == *at)?;
        Some(all.swap_remove(found))
    }
}

/// 送るものの一つ。
#[derive(Clone)]
pub(crate) struct Moved {
    pub name: String,
    pub before: Option<Oid>,
    pub after: Option<Oid>,
    step: PushStep,
}

impl Moved {
    pub fn rule(&self) -> PushRef {
        PushRef {
            name: self.name.clone(),
            step: self.step,
            granted: false,
        }
    }
}

pub(crate) struct Pushing {
    pub refs: Vec<Moved>,
    pub up_to_date: Vec<String>,
    pub repositories: Repositories,
    pub mixed: bool,
    pub from: PushFrom,
    /// 当たったリポジトリの全部を指す番号。許可するときに、その時の設定で見直す。
    all: Vec<String>,
    /// 送り先が持っている番号。
    pub known: Vec<Oid>,
}

impl<B: Books> Inner<B> {
    pub fn finder(&self) -> Result<Finder, Refused> {
        let settings = self.books(|w| w.scan_settings())?;
        let words = settings.words.into_iter().map(|(video, word)| {
            let kind = if video {
                WordKind::Video
            } else {
                WordKind::Personal
            };
            (kind, word)
        });
        Finder::new(words, settings.addresses).map_err(|_| Refused::Words)
    }

    /// 番号を尋ねられた。答えは、すぐ後の [`Inner::meet_again`] に残す。初めてのホストなら、尋ねずに `None`。
    pub fn first_meet(&self, at: &Where) -> Result<Option<Vec<(String, Oid)>>, Refused> {
        let met = self.meet(at, None)?;
        let until = Instant::now() + Lately::KEEP;
        let now = met.may_ask.then(|| met.refs()).transpose()?;
        self.lately.put(Seen {
            at: at.clone(),
            until,
            to: met.to,
            places: met.places,
            now: now.clone(),
        });
        Ok(now)
    }

    /// 送るものを受けた。同じpushの [`Inner::first_meet`] で読んだものがあれば、使う。
    pub fn meet_again(&self, offer: &PushOffer) -> Result<Met, Refused> {
        // フックの前には、番号を尋ねない。残っているのは、別のpushのもの。
        let seen = match offer.by_hook {
            true => None,
            false => self.lately.take(&offer.at),
        };
        self.meet(&offer.at, seen)
    }

    /// 送り先とは、まだ通信しない。
    fn meet(&self, at: &Where, seen: Option<Seen>) -> Result<Met, Refused> {
        let finder = self.finder()?;
        // 場所の側に書いた鍵。普通の長い名前を断らないよう、形のはっきりしたものだけを見る。
        let no_key_in = |url: &str| match finder.finds_key(url) {
            true => Err(Refused::Destination(BadDestination::HasCredential)),
            false => Ok(()),
        };
        no_key_in(&at.url)?;
        let reading = Reading::open(&self.rooms, Path::new(&at.place))?;
        let outside = Outside::new(&reading, self.config.clone());
        let base = Path::new(&at.base);
        // 広げる前のものにも、鍵が書いてあれば断る。
        if let Ok(given) = Destination::read(&at.url, base) {
            self.no_key(&finder, &given)?;
        }
        let expand = || outside.expand(&at.url, base).map_err(Refused::Destination);
        let (to, seen) = match seen {
            Some(seen) => (seen.to, Some((seen.places, seen.now))),
            None => (expand()?, None),
        };
        self.no_key(&finder, &to)?;
        no_key_in(to.url())?;
        let (places, now) = match seen {
            Some(seen) => seen,
            None if to.host().is_some() => (vec![], None),
            None => (outside.places(&to).map_err(Refused::Remote)?, None),
        };
        if places.iter().any(|place| within(place, &self.data)) {
            return Err(Refused::InData);
        }
        Ok(Met {
            may_ask: self.is_known(&to)?,
            reading,
            outside,
            to,
            finder,
            ask_limit: self.limits.ask_remote,
            place: at.place.clone(),
            places,
            now,
        })
    }

    /// 名前の所に書いた鍵。形だけでは、ふつうの名前と分けられない。
    fn no_key(&self, finder: &Finder, to: &Destination) -> Result<(), Refused> {
        match to.user().is_some_and(|user| finder.holds_key(user)) {
            true => Err(Refused::Destination(BadDestination::HasCredential)),
            false => Ok(()),
        }
    }

    /// 前に送れたホストか、利用者が設定で足したホストか。`.git/config` に書いてあることは、数えない。
    pub fn is_known(&self, to: &Destination) -> Result<bool, Refused> {
        let Some(host) = to.host() else {
            return Ok(true);
        };
        if self.books(|w| w.push_hosts())?.iter().any(|h| h == host) {
            return Ok(true);
        }
        // 許可の後に見て、送らないと決めたホストも数える。数えないと、何度pushしても、今の番号が分からない。
        let reached = self.books(|w| w.reached_remotes())?;
        // 消去で伏せた送り先は、読めないだけ。
        Ok(reached.iter().any(|remote| {
            let remote = Destination::read(remote, Path::new(""));
            remote.is_ok_and(|remote| remote.host() == Some(host))
        }))
    }
}

impl<B: Books> Inner<B> {
    /// 前に送って、届いたと分かっている番号。
    pub fn sent_to(&self, to: &Destination) -> Result<Vec<Oid>, Refused> {
        let sent = self.books(|w| w.sent_pushes())?.into_iter();
        let sent = sent.filter(|(remote, _)| remote == to.url());
        let sent = sent.flat_map(|(_, commits)| commits);
        Ok(sent.filter_map(|oid| Oid::new(&oid)).collect())
    }

    /// 送り先が持っている番号。尋ねられなければ、前に送った番号だけ。少なければ、多く調べるだけになる。
    pub fn known(&self, outside: &Outside, to: &Destination) -> Result<Vec<Oid>, Refused> {
        let mut known = self.sent_to(to)?;
        if self.is_known(to)? {
            let now = outside.refs(to, self.limits.ask_remote);
            known.extend(now.unwrap_or_default().into_iter().map(|(_, oid)| oid));
        }
        Ok(known)
    }
}

/// `--force-with-lease` の書き方を、名前と番号に分ける。番号が空か0だけなら「ない」。
pub(crate) fn lease(text: &str) -> Option<(&str, Option<&str>)> {
    let (name, oid) = text.rsplit_once(':')?;
    let none = oid.bytes().all(|b| b == b'0');
    Some((name, (!none).then_some(oid)))
}

impl Met {
    fn refs(&self) -> Result<Vec<(String, Oid)>, Refused> {
        let refs = self.outside.refs(&self.to, self.ask_limit);
        refs.map_err(Refused::Remote)
    }

    /// 名前を、ここで一度だけ番号に直す。この後は、番号だけを使う。
    pub fn push<B: Books>(&self, inner: &Inner<B>, offer: &PushOffer) -> Result<Pushing, Refused> {
        let mut names = BTreeSet::new();
        let good = |one: &&OfferedRef| is_ref_name(&one.to) && names.insert(one.to.clone());
        let good = offer.refs.iter().take_while(good).count();
        // 断るわけは、初めの一つのもの。
        let from = offer.refs[..good].iter().map(|one| one.from.as_str());
        let sources: Vec<&str> = from.clone().filter(|from| !from.is_empty()).collect();
        let mut found = self.reading.resolve_all(&sources)?.into_iter();
        let after = from.map(|from| match from.is_empty() {
            true => Ok(None),
            false => found.next().flatten().map(Some).ok_or(Refused::NoSource),
        });
        let after = after.collect::<Result<Vec<_>, _>>()?;
        if good < offer.refs.len() {
            return Err(Refused::Name);
        }
        #[cfg(test)]
        inner.stop.at("resolved");
        let mut now = match (self.may_ask, &self.now) {
            (true, Some(now)) => now.clone(),
            (true, None) => self.refs()?,
            (false, _) => vec![],
        };
        // 送るものがないとは、今の番号を読まずに言わない。前に聞いた後で、送り先が動いたかもしれない。
        let same = |(one, after): (&OfferedRef, &Option<Oid>)| {
            let held = now.iter().find(|(name, _)| *name == one.to);
            held.map(|(_, oid)| oid) == after.as_ref()
        };
        if self.may_ask && self.now.is_some() && offer.refs.iter().zip(&after).any(same) {
            now = self.refs()?;
        }
        let held: HashMap<&str, &Oid> =
            now.iter().map(|(name, oid)| (name.as_str(), oid)).collect();
        for text in &offer.leases {
            let (name, wanted) = lease(text).ok_or(Refused::Lease)?;
            if self.may_ask && held.get(name).map(|oid| oid.as_str()) != wanted {
                return Err(Refused::Lease);
            }
        }
        let (mut refs, mut up_to_date) = (vec![], vec![]);
        for (one, after) in offer.refs.iter().zip(after) {
            let before = held.get(one.to.as_str()).map(|oid| (*oid).clone());
            if before == after && self.may_ask {
                match after {
                    Some(_) => up_to_date.push(one.to.clone()),
                    None => return Err(Refused::NothingToDelete),
                }
                continue;
            }
            // フックでは、強制と書いたか分からない。
            let forced = one.force || offer.by_hook || !offer.leases.is_empty();
            let step = match (&before, &after) {
                (_, None) => PushStep::Delete,
                (None, Some(_)) if forced && !self.may_ask => PushStep::Forced,
                (None, Some(_)) => PushStep::New,
                (Some(before), Some(after)) => match self.reading.is_forward(before, after)? {
                    // 強制と書いてあっても、早送りなら置き換えない。タグは、いつも置き換えになる。
                    Some(true) if !one.to.starts_with("refs/tags/") => PushStep::Forward,
                    _ if forced => PushStep::Forced,
                    _ => PushStep::Rejected,
                },
            };
            let name = one.to.clone();
            refs.push(Moved {
                name,
                before,
                after,
                step,
            });
        }

        let tips: Vec<Oid> = refs.iter().filter_map(|r| r.after.clone()).collect();
        let here = self.reading.local_tips()?;
        let (sending, all_here) = self.reading.roots_of_both(&tips, &here)?;
        let roots: Vec<String> = all_here.found.iter().map(Oid::to_string).collect();
        let homes = self.reading.homes()?;
        let homes = homes
            .iter()
            .map(|home| workspace_path_key(&home.to_string_lossy()));
        let homes: Vec<String> = homes.collect();
        let found = inner.books(|w| w.push_repositories(&roots, &homes))?;
        let covers = |root: &Oid| {
            let root = Some(root.as_str());
            found
                .iter()
                .any(|r| r.root.as_deref() == root || Some(r.id.as_str()) == root)
        };
        // 削除だけなら、送るコミットがないので、手元の履歴で見分ける。
        let own = match sending.found.is_empty() {
            true => &all_here.found,
            false => &sending.found,
        };
        let from = match (found.first(), own.first()) {
            (Some(known), _) => PushFrom::Known(known.id.clone()),
            (None, Some(root)) => PushFrom::New {
                root: root.to_string(),
                only: own.len() == 1,
            },
            (None, None) => return Err(Refused::Rule(PushDenied::Unidentified)),
        };
        // 当たったもののほかの根。登録がなければ、これから登録する一つのほか。
        let strange = match found.is_empty() {
            true => sending.found.len() > 1,
            false => !sending.found.iter().all(covers),
        };
        // 登録の前と後で同じ値になるよう、根があれば、IDではなく根を使う。
        let mut all: Vec<String> = found
            .iter()
            .map(|r| r.root.as_ref().unwrap_or(&r.id).clone())
            .collect();
        if let PushFrom::New { root, .. } = &from {
            all.push(root.clone());
        }
        let mut known = inner.sent_to(&self.to)?;
        known.extend(now.iter().map(|(_, oid)| oid.clone()));
        Ok(Pushing {
            repositories: repositories_of(all_here.cut, &found),
            mixed: sending.cut || strange,
            from,
            all,
            known,
            refs,
            up_to_date,
        })
    }
}

impl Pushing {
    pub fn commits(&self) -> Vec<String> {
        let all: BTreeSet<String> = self.tips().map(|(_, oid)| oid.to_string()).collect();
        all.into_iter().collect()
    }

    fn tips(&self) -> impl Iterator<Item = (String, Oid)> {
        let sent = self.refs.iter();
        sent.filter_map(|r| Some((r.name.clone(), r.after.clone()?)))
    }

    /// 調べるもの。削除では、何も送らない。
    pub fn to_scan(&self) -> Vec<(String, Oid)> {
        self.tips().collect()
    }

    /// 確認に残す内容。送るときと、検査をやり直すときに使う。
    pub fn subject(&self, offer: &PushOffer, met: &Met) -> Value {
        let refs = self.refs.iter().map(|r| {
            json!({
                "name": r.name,
                "before": r.before.as_ref().map(Oid::as_str),
                "after": r.after.as_ref().map(Oid::as_str),
                "step": push_step_name(r.step),
            })
        });
        // 尋ねていない送り先では、まだ確かめていない。送る前に確かめる。
        let leases = if met.may_ask {
            &[][..]
        } else {
            &offer.leases[..]
        };
        let places = met.places.iter().map(|p| p.to_string_lossy());
        json!({
            "place": met.place,
            "places": places.collect::<Vec<_>>(),
            "leases": leases,
            "repositories": self.all,
            "refs": refs.collect::<Vec<_>>(),
            "first_host": !met.may_ask,
            "by_hook": offer.by_hook,
            "mixed": self.mixed,
        })
    }
}
