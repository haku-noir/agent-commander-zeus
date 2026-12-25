//! 現在地の変更（6章）。1件ずつ足す、直す、済ませる、全体を置き換える。
//!
//! 秘密らしい文字列の見分け方は、外から渡す。返す答えには、どの項目の何行目かだけを入れ、文は入れない。

use alloc::string::String;
use alloc::vec::Vec;

/// 現在地の上限（バイト）。渡すときの文（[`Note::words`]）で数える。
pub const NOTE_LIMIT: usize = 8 * 1024;
/// 項目の数の上限。短い項目を並べて、保存する形だけが大きくなるのを防ぐ。
pub const NOTE_MOST: usize = 200;

/// 欄。渡す順。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NoteKind {
    /// 目的。1件だけ。
    Goal,
    /// 決まったこと。添えるのは、記録先の参照。なければ「未記録」。
    Decided,
    /// 未決。添えるのは、誰の何を待っているか。
    Open,
    /// 次の一手。
    Next,
    /// 触れてはいけないこと。
    Avoid,
    /// 参照先。添えるのは、どんなときに開くか。
    See,
}

impl NoteKind {
    pub const ALL: [Self; 6] = [
        Self::Goal,
        Self::Decided,
        Self::Open,
        Self::Next,
        Self::Avoid,
        Self::See,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Goal => "目的",
            Self::Decided => "決まったこと",
            Self::Open => "未決",
            Self::Next => "次の一手",
            Self::Avoid => "触れてはいけないこと",
            Self::See => "参照先",
        }
    }

    /// 添えるものの見出し。添えられない欄なら `None`。
    pub fn about(self) -> Option<&'static str> {
        match self {
            Self::Decided => Some("記録先"),
            Self::Open => Some("待っているもの"),
            Self::See => Some("開くとき"),
            Self::Goal | Self::Next | Self::Avoid => None,
        }
    }

    /// 上限のために縮めてよい欄か。未決と、触れてはいけないことは、縮めない。
    fn may_shrink(self) -> bool {
        !matches!(self, Self::Open | Self::Avoid)
    }
}

/// 1件に書くこと。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteLine {
    pub kind: NoteKind,
    pub text: String,
    /// [`NoteKind::about`] のとおり。
    pub about: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteItem {
    /// 会話の中で使い回さない番号。
    pub id: u32,
    pub line: NoteLine,
}

/// 現在地の、一つの版の中身。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Note {
    /// 欄の順。同じ欄の中は、書いた順。
    items: Vec<NoteItem>,
    /// 使った番号の、最も大きいもの。
    last: u32,
}

/// 直すところ。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoteEdit {
    Add(NoteLine),
    /// 書いたところだけを直す。`about` の `Some(None)` は、添えたものを外す。
    Change {
        id: u32,
        text: Option<String>,
        about: Option<Option<String>>,
    },
    /// 終わったので外す。
    Done(u32),
    /// 全体を置き換える。番号を付けたものは、その番号のまま残る。
    Set(Vec<(Option<u32>, NoteLine)>),
}

/// 直せない所。文は入れない。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteSpot {
    /// 前からある項目なら、その番号。
    pub id: Option<u32>,
    /// 今回渡されたものなら、何番目か。0から。
    pub nth: Option<usize>,
    /// 添えたものの中か。偽なら文の中。
    pub about: bool,
    /// 何行目か。1から。
    pub line: usize,
}

/// 縮められる項目と、その大きさ。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteWeight {
    /// 今回足したものなら `None`。
    pub id: Option<u32>,
    pub kind: NoteKind,
    pub bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoteRefusal {
    /// 見ていた版が、今の版ではない（ACZ-21）。
    Stale,
    NoSuchItem(u32),
    /// 同じ番号を二度書いた。
    TwiceNamed(u32),
    /// 目的は1件だけ。
    SecondGoal,
    /// 文が空。
    Empty(NoteSpot),
    /// 使えない文字がある。添えるものでは、改行も使えない。
    BadCharacter(NoteSpot),
    /// 添えられない欄に、添えている。
    NothingToAdd(NoteSpot),
    /// 秘密らしい文字列がある所（ACZ-21）。
    Secret(Vec<NoteSpot>),
    TooMany,
    /// 上限を超えた。`shrink` は、縮められる項目を、大きい順に並べたもの。
    TooLong {
        bytes: usize,
        shrink: Vec<NoteWeight>,
    },
}

/// 確かめる途中の1件。今回渡されたものなら、何番目かを持つ。
struct Draft {
    nth: Option<usize>,
    old: bool,
    item: NoteItem,
}

impl Draft {
    fn spot(&self, about: bool, line: usize) -> NoteSpot {
        NoteSpot {
            id: self.old.then_some(self.item.id),
            nth: self.nth,
            about,
            line,
        }
    }

    /// 前後の空白を除き、改行をそろえる。
    fn tidy(&mut self) -> Result<(), NoteRefusal> {
        let line = &mut self.item.line;
        line.text = line.text.replace("\r\n", "\n").trim().into();
        let about = line.about.take().map(|about| String::from(about.trim()));
        line.about = about.filter(|about| !about.is_empty());

        let line = &self.item.line;
        if line.text.is_empty() {
            return Err(NoteRefusal::Empty(self.spot(false, 1)));
        }
        let odd = |c: char| c.is_control() && !matches!(c, '\n' | '\t');
        if let Some(at) = line.text.split('\n').position(|row| row.contains(odd)) {
            return Err(NoteRefusal::BadCharacter(self.spot(false, at + 1)));
        }
        if let Some(about) = &line.about {
            if line.kind.about().is_none() {
                return Err(NoteRefusal::NothingToAdd(self.spot(true, 1)));
            }
            if about.contains(char::is_control) {
                return Err(NoteRefusal::BadCharacter(self.spot(true, 1)));
            }
        }
        Ok(())
    }
}

impl NoteItem {
    /// 渡すときの1件。二行目からは字下げし、文の中の見出しが、欄の見出しに見えないようにする。
    fn words(&self) -> String {
        let line = &self.line;
        let text = line.text.replace('\n', "\n  ");
        let about = match (line.kind.about(), &line.about) {
            (Some(title), Some(about)) => alloc::format!("（{title}：{about}）"),
            (_, None) if line.kind == NoteKind::Decided => "（未記録）".into(),
            _ => String::new(),
        };
        alloc::format!("- [{}] {text}{about}\n", self.id)
    }
}

impl Note {
    /// 保存してあった中身から作る。`last` が小さすぎれば、今ある番号に合わせる。
    pub fn new(items: Vec<NoteItem>, last: u32) -> Self {
        let last = items.iter().map(|item| item.id).fold(last, u32::max);
        let mut items = items;
        items.sort_by_key(|item| item.line.kind);
        Self { items, last }
    }

    pub fn items(&self) -> &[NoteItem] {
        &self.items
    }

    pub fn last(&self) -> u32 {
        self.last
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 渡すときの文。空の欄は出さない。
    pub fn words(&self) -> String {
        let mut words = String::new();
        for kind in NoteKind::ALL {
            let mut of_kind = self.items.iter().filter(|i| i.line.kind == kind).peekable();
            if of_kind.peek().is_some() {
                words.push_str(&alloc::format!("### {}\n", kind.title()));
                of_kind.for_each(|item| words.push_str(&item.words()));
            }
        }
        words
    }

    pub fn bytes(&self) -> usize {
        self.words().len()
    }

    /// まだWMHに記録していない、決まったこと。会話を片付けるか、担当を替える前に知らせる。
    pub fn unrecorded(&self) -> impl Iterator<Item = &NoteItem> {
        let of = |item: &&NoteItem| item.line.kind == NoteKind::Decided;
        self.items
            .iter()
            .filter(of)
            .filter(|item| item.line.about.is_none())
    }
}

/// 今の版と直すところから、新しい版か、断る理由を返す。中身が変わらなければ `None`。
///
/// `seen_is_now` は、見ていた版が今の版か。`keys` は、文の中の、秘密らしい文字列のある行（1から）を返す。
/// 新しい版の全部を見るので、前からある項目に見つかっても断る。
pub fn change_note(
    now: &Note,
    seen_is_now: bool,
    edit: &NoteEdit,
    keys: &dyn Fn(&str) -> Vec<usize>,
) -> Result<Option<Note>, NoteRefusal> {
    if !seen_is_now {
        return Err(NoteRefusal::Stale);
    }
    let mut last = now.last;
    let mut drafts = drafts(now, edit, &mut last)?;
    for draft in &mut drafts {
        if draft.nth.is_some() {
            draft.tidy()?;
        }
    }
    let goals = drafts.iter().filter(|d| d.item.line.kind == NoteKind::Goal);
    if goals.count() > 1 {
        return Err(NoteRefusal::SecondGoal);
    }
    let found = secrets(&drafts, keys);
    if !found.is_empty() {
        return Err(NoteRefusal::Secret(found));
    }
    if drafts.len() > NOTE_MOST.max(now.items.len()) {
        return Err(NoteRefusal::TooMany);
    }
    let mut shrink: Vec<NoteWeight> = drafts
        .iter()
        .filter(|draft| draft.item.line.kind.may_shrink())
        .map(|draft| NoteWeight {
            id: draft.old.then_some(draft.item.id),
            kind: draft.item.line.kind,
            bytes: draft.item.words().len(),
        })
        .collect();
    let new = Note::new(drafts.into_iter().map(|draft| draft.item).collect(), last);
    let bytes = new.bytes();
    // 秘密を消した跡で上限を超えていても、縮める変更は受ける
    if bytes > NOTE_LIMIT.max(now.bytes()) {
        shrink.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.id.cmp(&b.id)));
        return Err(NoteRefusal::TooLong { bytes, shrink });
    }
    Ok((new.items != now.items).then_some(new))
}

fn drafts(now: &Note, edit: &NoteEdit, last: &mut u32) -> Result<Vec<Draft>, NoteRefusal> {
    let find = |id: u32| {
        let at = now.items.iter().position(|item| item.id == id);
        at.ok_or(NoteRefusal::NoSuchItem(id))
    };
    let mut kept: Vec<Draft> = now
        .items
        .iter()
        .map(|item| Draft {
            nth: None,
            old: true,
            item: item.clone(),
        })
        .collect();
    let mut fresh = |nth, line: &NoteLine| {
        *last = last.saturating_add(1);
        let item = NoteItem {
            id: *last,
            line: line.clone(),
        };
        Draft {
            nth: Some(nth),
            old: false,
            item,
        }
    };
    match edit {
        NoteEdit::Add(line) => kept.push(fresh(0, line)),
        NoteEdit::Change { id, text, about } => {
            let draft = &mut kept[find(*id)?];
            draft.nth = Some(0);
            let line = &mut draft.item.line;
            if let Some(text) = text {
                line.text.clone_from(text);
            }
            if let Some(about) = about {
                line.about.clone_from(about);
            }
        }
        NoteEdit::Done(id) => drop(kept.remove(find(*id)?)),
        NoteEdit::Set(all) => {
            let mut set: Vec<Draft> = Vec::new();
            for (nth, (id, line)) in all.iter().enumerate() {
                let Some(id) = *id else {
                    set.push(fresh(nth, line));
                    continue;
                };
                find(id)?;
                if set.iter().any(|draft| draft.old && draft.item.id == id) {
                    return Err(NoteRefusal::TwiceNamed(id));
                }
                let line = line.clone();
                set.push(Draft {
                    nth: Some(nth),
                    old: true,
                    item: NoteItem { id, line },
                });
            }
            return Ok(set);
        }
    }
    Ok(kept)
}

fn secrets(drafts: &[Draft], keys: &dyn Fn(&str) -> Vec<usize>) -> Vec<NoteSpot> {
    let mut found = Vec::new();
    for draft in drafts {
        let line = &draft.item.line;
        found.extend(keys(&line.text).into_iter().map(|at| draft.spot(false, at)));
        if let Some(about) = &line.about {
            found.extend(keys(about).into_iter().map(|at| draft.spot(true, at)));
        }
    }
    found
}
