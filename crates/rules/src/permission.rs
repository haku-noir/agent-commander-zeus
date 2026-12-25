//! 権限（7章、ACZ-15、ACZ-16）。

use alloc::collections::BTreeSet;
use alloc::string::String;

use crate::board::MessageKind;

/// 権限の要る操作。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Permit {
    /// 起動。最初の依頼を含む。
    Start,
    /// 依頼を送る。
    Instruct,
    Stop,
    /// 質問か連絡を送る。
    Contact,
    /// 取り込み。
    Merge,
}

/// 相手の範囲。操作する側から見た関係で表す。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Range {
    /// 起動元。
    Starter,
    /// 自分が起動した相手。
    Started,
    SameWorkspace,
    /// 自分のWorkspaceから作ったworktree。起動する場所に使う。
    DerivedWorktree,
    SameProject,
}

/// 起動する場所。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartPlace {
    SameWorkspace,
    /// 自分のWorkspaceから作ったworktree。
    DerivedWorktree,
}

/// 操作ごとの、相手の範囲の集まり。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Permissions(BTreeSet<(Permit, Range)>);

impl FromIterator<(Permit, Range)> for Permissions {
    fn from_iter<I: IntoIterator<Item = (Permit, Range)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denied {
    /// この相手に、この操作をする権限がない。
    NotAllowed(Permit),
    /// 起動する側より、相手の権限が広い。
    Exceeds(Permit, Range),
    /// 起動する側に渡していない環境変数か、使えない検索を、相手が使える。
    Wider,
}

impl Permissions {
    pub fn iter(&self) -> impl Iterator<Item = (Permit, Range)> {
        self.0.iter().copied()
    }

    pub fn has(&self, act: Permit, range: Range) -> bool {
        self.0.contains(&(act, range))
    }

    /// この関係の相手に、何かできるか。できなければ、相手がいることも伝えない。
    pub fn reaches(&self, relations: &[Range]) -> bool {
        self.0.iter().any(|(_, range)| relations.contains(range))
    }

    /// 相手との関係のどれかが、許された範囲に入っているか。断ったら、保存も配送もしない（ACZ-15）。
    ///
    /// 起動してよいかは、相手の権限も合わせて [`Reach::check_start`] で確かめる。
    pub fn check(&self, act: Permit, relations: &[Range]) -> Result<(), Denied> {
        if relations.iter().any(|r| self.has(act, *r)) {
            Ok(())
        } else {
            Err(Denied::NotAllowed(act))
        }
    }

    /// この権限の相手を、この場所に起動してよいか。すべての操作で、相手の範囲が自分の範囲に収まるときだけ。
    ///
    /// 何段重ねても、最初の起動元の権限を超えない（ACZ-16）。
    pub fn check_start(&self, place: StartPlace, started: &Permissions) -> Result<(), Denied> {
        let range = match place {
            StartPlace::SameWorkspace => Range::SameWorkspace,
            StartPlace::DerivedWorktree => Range::DerivedWorktree,
        };
        self.check(Permit::Start, &[range])?;
        for (act, range) in started.iter() {
            // 別のworktreeでの「同じWorkspace」は、自分の作業場所の外を指す。同じProjectに届くときだけ収まる。
            // 起動だけは除く。そのworktreeに起動できることは、上で自分の権限として確かめてあり、
            // 起動された側が広い権限の相手を作れないことも、この同じ確かめで守られるため。
            let elsewhere = place == StartPlace::DerivedWorktree
                && range == Range::SameWorkspace
                && act != Permit::Start;
            if !self.has(act, range) || (elsewhere && !self.has(act, Range::SameProject)) {
                return Err(Denied::Exceeds(act, range));
            }
        }
        Ok(())
    }
}

/// Profileが、その会話に許すことの全部。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reach {
    permissions: Permissions,
    /// 渡す環境変数の名前。大文字にそろえる。
    env: BTreeSet<String>,
    web_search: bool,
}

impl Reach {
    /// `env` は、決まった一覧のほかに渡す名前。設定で足したものと、Profileで足したもの。
    pub fn new<'a>(
        permissions: Permissions,
        env: impl IntoIterator<Item = &'a str>,
        web_search: bool,
    ) -> Self {
        Self {
            permissions,
            env: env.into_iter().map(str::to_ascii_uppercase).collect(),
            web_search,
        }
    }

    /// [`Permissions::check_start`] に加えて、渡す環境変数と検索も、起動する側に収まるか。任せた相手を通して、自分に
    /// 渡されていない鍵を使わせないため。
    pub fn check_start(&self, place: StartPlace, started: &Reach) -> Result<(), Denied> {
        self.permissions.check_start(place, &started.permissions)?;
        let fits = started.env.is_subset(&self.env) && (self.web_search || !started.web_search);
        fits.then_some(()).ok_or(Denied::Wider)
    }
}

/// メッセージを送るのに要る権限。返信、取り下げ、現在地などには要らない。
pub fn needed_to_send(kind: MessageKind) -> Permit {
    match kind {
        MessageKind::Request { .. } => Permit::Instruct,
        MessageKind::Question | MessageKind::Notice => Permit::Contact,
    }
}
