//! pushの扱い（10章、ACZ-25、ACZ-26、ACZ-34、ACZ-41）。
//!
//! 受けたとき、検査が終わったとき、利用者が許可するときに、その時の設定で、同じ関数に聞く。間に設定が
//! 変わっていれば、答えも変わる。

use alloc::string::String;
use alloc::vec::Vec;

/// 公開の区分。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audience {
    Public,
    Private,
    /// このPCだけ。禁止と同じに扱う。
    Local,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushPolicy {
    Deny,
    /// 決めたブランチとタグだけ。`refs/heads/main` のように、名前の全体で書く。
    Listed(Vec<String>),
    Confirm,
}

/// 登録したリポジトリの設定。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryRule {
    /// 利用者がまだ選んでいなければ `None`。
    pub audience: Option<Audience>,
    /// 決めていなければ `None`。確認する。
    pub policy: Option<PushPolicy>,
    pub frozen: bool,
}

/// pushする元が、どのリポジトリに当たるか。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Repositories {
    /// 設定を読めない。
    Unreadable,
    /// 履歴が途中までしかなく、登録した作業場所とも結び付かない。
    Unidentified,
    /// 当たったものの全部。根が二つ以上あれば、複数になる。空なら、登録がない。
    Found(Vec<RepositoryRule>),
}

/// 送り先の参照が、どう変わるか。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushStep {
    New,
    /// 早送り。
    Forward,
    /// 強制と言って、置き換える。
    Forced,
    Delete,
    /// 強制と言わずに、早送りでない置き換えをする。送り先の番号が手元にないときも含む。
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushRef {
    /// 送り先での名前の全体。
    pub name: String,
    pub step: PushStep,
    /// 今効いているまとめての許しが、この会話、リポジトリ、送り先、ブランチに当たる。送ると保存する前は、偽。
    pub granted: bool,
}

/// 差分の検査。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checked {
    NotYet,
    /// 見つけたものも、調べていない部分もない。
    Clean,
    /// どちらかがある。`seen` は、利用者がその全部に、確かめた印を付けたか。
    Found {
        seen: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushFacts {
    pub repositories: Repositories,
    /// 送るコミットに、当たったリポジトリのものではない根があるか、履歴の切れ目がある。
    pub mixed: bool,
    /// 送り先を読み替えられずに、フックで受けた。
    pub by_hook: bool,
    /// まだ送ったことのないホスト。
    pub first_host: bool,
    pub refs: Vec<PushRef>,
    pub checked: Checked,
}

/// 断るわけ。`at` は、`refs` の何番目か。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushDenied {
    Unreadable,
    Unidentified,
    Frozen,
    Forbidden,
    NotListed { at: usize },
    NotForward { at: usize },
    Nothing,
}

/// 許可の前に、利用者がすること。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushNeed {
    ChooseAudience,
    /// 見つけたものと調べていない部分に、確かめた印を付ける。
    ConfirmFindings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushRuling {
    Deny(PushDenied),
    /// 差分を調べてから、もう一度聞く。
    Inspect,
    /// 1回ずつの確認。`needs` が空のときだけ、許可できる。
    Ask {
        needs: Vec<PushNeed>,
    },
    /// まとめて許した範囲なので、そのまま送る。
    Send,
}

/// 送らなかったか、送れたか分からないわけ。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendWhy {
    /// 登録したときの番号から、送り先が動いていた。
    Moved,
    NotForward,
    /// 送り先の番号が、手元にない。
    Foreign,
    /// 送るコミットが、もうない。
    Gone,
    /// 送り先が、別の所に替わったか、使えなくなった。
    Replaced,
    Refused,
    Unreachable,
    TooLong,
    /// 途中で落ち、送り先を見ると届いていなかった。
    NotArrived,
}

/// 送り先の参照の一つ。`T` は番号で、`None` は「ない」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RefNow<T> {
    /// 登録したとき。初めてのホストで、まだ尋ねていなければ `None`。
    pub registered: Option<Option<T>>,
    /// 送るもの。削除なら `None`。
    pub after: Option<T>,
    /// 今。
    pub now: Option<T>,
}

/// 送る直前に、もう一度確かめる。
///
/// 真なら送る。偽なら、もう同じ番号なので、送るものがない。`forward` は、今の番号から早送りになるか。今の番号が
/// 手元になければ `None`。
///
/// 初めてのホストでは、履歴の全部を見せて確かめてある。早送りなら、送るのは見せたものの一部になる。置き換えと
/// 削除は、失われるものを見せていないので、送らない。
pub fn check_before_send<T: PartialEq + Copy>(
    step: PushStep,
    tag: bool,
    at: RefNow<T>,
    forward: Option<bool>,
) -> Result<bool, SendWhy> {
    if at.now == at.after {
        return Ok(false);
    }
    match at.registered {
        Some(registered) if registered != at.now => return Err(SendWhy::Moved),
        Some(_) => {}
        None if at.now.is_none() => return Ok(true),
        None if matches!(step, PushStep::Forced | PushStep::Delete) => return Err(SendWhy::Moved),
        None => {}
    }
    match step {
        PushStep::Forced | PushStep::Delete => Ok(true),
        PushStep::Rejected => Err(SendWhy::NotForward),
        PushStep::New | PushStep::Forward if at.now.is_none() => Ok(true),
        PushStep::New | PushStep::Forward => match forward {
            None => Err(SendWhy::Foreign),
            Some(true) if !tag => Ok(true),
            Some(_) => Err(SendWhy::NotForward),
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrival {
    Arrived,
    /// 送り先は、登録したときのまま。
    NotArrived,
    Unclear,
}

/// 送れたか分からないとき、送り先の今の番号から決める。
pub fn arrival<T: PartialEq + Copy>(refs: &[RefNow<T>]) -> Arrival {
    // 初めてのホストでは、「ない」ことだけが、届いていないと言える証拠になる。
    let before = |r: &RefNow<T>| r.registered.unwrap_or(None) == r.now;
    if refs.iter().all(|r| r.now == r.after) {
        Arrival::Arrived
    } else if refs.iter().all(before) {
        Arrival::NotArrived
    } else {
        Arrival::Unclear
    }
}

pub fn decide_push(facts: &PushFacts) -> PushRuling {
    match rule(facts) {
        Ok(ruling) => ruling,
        Err(why) => PushRuling::Deny(why),
    }
}

/// まとめて許せるpushか。非公開の一つのリポジトリの、普通のブランチへの、置き換えのないものだけ。
///
/// 初めてのホストでも、許すことはできる。効くのは、一度送って、知っているホストになってから。
pub fn may_grant(facts: &PushFacts) -> bool {
    let Repositories::Found(found) = &facts.repositories else {
        return false;
    };
    // 二つ以上に当たるのは、別のリポジトリの履歴が混じったもの。
    let [only] = &found[..] else {
        return false;
    };
    let ordinary = |r: &PushRef| {
        r.name.starts_with("refs/heads/") && matches!(r.step, PushStep::New | PushStep::Forward)
    };
    only.audience == Some(Audience::Private)
        && !facts.refs.is_empty()
        && facts.refs.iter().all(ordinary)
        && !(facts.mixed || facts.by_hook)
}

fn rule(facts: &PushFacts) -> Result<PushRuling, PushDenied> {
    let found = match &facts.repositories {
        Repositories::Unreadable => return Err(PushDenied::Unreadable),
        Repositories::Unidentified => return Err(PushDenied::Unidentified),
        Repositories::Found(found) => found,
    };
    // 当たったものの中で、最も厳しい設定を使う。
    if found.iter().any(|r| r.frozen) {
        return Err(PushDenied::Frozen);
    }
    let forbids = |r: &RepositoryRule| {
        r.audience == Some(Audience::Local) || r.policy == Some(PushPolicy::Deny)
    };
    if found.iter().any(forbids) {
        return Err(PushDenied::Forbidden);
    }
    if facts.refs.is_empty() {
        return Err(PushDenied::Nothing);
    }
    let lists = found.iter().filter_map(|r| match &r.policy {
        Some(PushPolicy::Listed(names)) => Some(names),
        _ => None,
    });
    for names in lists {
        if let Some(at) = facts.refs.iter().position(|r| !names.contains(&r.name)) {
            return Err(PushDenied::NotListed { at });
        }
    }
    let refused = |r: &PushRef| {
        // 今あるタグの置き換えは、早送りでも、強制と言わなければ行わない。
        let moves_tag = r.name.starts_with("refs/tags/") && r.step == PushStep::Forward;
        r.step == PushStep::Rejected || moves_tag
    };
    if let Some(at) = facts.refs.iter().position(refused) {
        return Err(PushDenied::NotForward { at });
    }
    if facts.checked == Checked::NotYet {
        return Ok(PushRuling::Inspect);
    }

    let together = may_grant(facts)
        && facts.refs.iter().all(|r| r.granted)
        && facts.checked == Checked::Clean
        && !facts.first_host;
    if together {
        return Ok(PushRuling::Send);
    }

    let mut needs = Vec::new();
    if found.is_empty() || found.iter().any(|r| r.audience.is_none()) {
        needs.push(PushNeed::ChooseAudience);
    }
    // 非公開と決まったもの以外は、見つけたものを確かめるまで許可できない。
    let private = |r: &RepositoryRule| r.audience == Some(Audience::Private);
    let open = found.is_empty() || !found.iter().all(private);
    if open && facts.checked == (Checked::Found { seen: false }) {
        needs.push(PushNeed::ConfirmFindings);
    }
    Ok(PushRuling::Ask { needs })
}
