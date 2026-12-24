//! 検査の結果。値は入らない。ファイルの名前は、値を含めば伏せた形でしか作れない。

use acz_workspace_git::Oid;

/// 見つけたものの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    AbsolutePath,
    Key,
    Database,
    /// エージェントの会話の記録。
    Conversation,
    /// 利用者の名前など。
    Personal,
    /// ほかの人の動画に由来するもの。
    Video,
    /// 作者欄の、許していないアドレス。
    AuthorAddress,
}

impl Kind {
    /// 保存と画面で使う名前。
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::AbsolutePath => "absolute_path",
            Kind::Key => "key",
            Kind::Database => "database",
            Kind::Conversation => "conversation",
            Kind::Personal => "personal",
            Kind::Video => "video",
            Kind::AuthorAddress => "author_address",
        }
    }
}

/// ファイルの名前。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Name {
    Shown(String),
    /// 名前そのものに、見つけたものが入っていた。
    Hidden,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// ファイルの中身。`line` は、送る版での行。ファイルの全体を指すときは `None`。
    File {
        name: Name,
        line: Option<usize>,
    },
    FileName {
        name: Name,
    },
    /// コミット文の行。1行目が題。
    Message {
        line: usize,
    },
    Author,
    Committer,
    /// 作者欄と本文のほかの、コミットの見出し。
    Header,
    TagMessage {
        line: usize,
    },
    Tagger,
    /// ブランチかタグの名前。`at` は、送るものの何番目か。
    RefName {
        at: usize,
    },
    /// コミットではないものを指す参照。
    Target {
        at: usize,
    },
    /// 上限を超えた残りの全部。
    Rest,
}

impl std::fmt::Display for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Name::Shown(name) => name,
            Name::Hidden => "（名前を伏せた）",
        })
    }
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Place::File {
                name,
                line: Some(line),
            } => write!(f, "{name}:{line}"),
            Place::File { name, line: None } => write!(f, "{name}"),
            Place::FileName { name } => write!(f, "ファイル名 {name}"),
            Place::Message { line: 1 } => write!(f, "コミット文の題"),
            Place::Message { line } => write!(f, "コミット文の{line}行目"),
            Place::Author => write!(f, "作者欄"),
            Place::Committer => write!(f, "記録者欄"),
            Place::Header => write!(f, "コミットの見出し"),
            Place::TagMessage { line } => write!(f, "タグの文の{line}行目"),
            Place::Tagger => write!(f, "タグの作者欄"),
            Place::RefName { at } => write!(f, "{}番目のブランチかタグの名前", at + 1),
            Place::Target { at } => write!(f, "{}番目のタグの指す先", at + 1),
            Place::Rest => write!(f, "残りの全部"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub kind: Kind,
    pub place: Place,
    /// 参照の名前など、コミットに属さないものは `None`。タグの文では、タグの番号。
    pub at: Option<Oid>,
}

/// 調べていないわけ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Binary,
    /// 1ファイルの上限を超えた。
    TooLarge,
    /// 合計の上限を超えた。残りのファイルの数。
    OverTotal {
        files: usize,
    },
    /// 実体が、別の場所にある（Git LFS）。
    StoredElsewhere,
    /// 別のリポジトリのコミットを指す。
    Submodule,
    /// 文字の種類が分からない。英数字だけを調べた。
    UnknownEncoding,
    /// 手元に実体がない（部分的な複製）。
    NotHere,
    /// コミットではないものを指すタグ。
    NotCommit,
}

impl Why {
    pub fn as_str(self) -> &'static str {
        match self {
            Why::Binary => "binary",
            Why::TooLarge => "too_large",
            Why::OverTotal { .. } => "over_total",
            Why::StoredElsewhere => "stored_elsewhere",
            Why::Submodule => "submodule",
            Why::UnknownEncoding => "unknown_encoding",
            Why::NotHere => "not_here",
            Why::NotCommit => "not_commit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unscanned {
    pub why: Why,
    pub place: Place,
    pub at: Option<Oid>,
    /// 分かれば、バイト数。
    pub size: Option<u64>,
}

/// 送るコミットの、一覧に出す一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub oid: Oid,
    /// コミット文の題。見つけたものがあれば伏せる。
    pub subject: Name,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scanned {
    /// 新しい順。多ければ、初めの [`crate::Limits::listed`] 件。
    pub sent: Vec<Sent>,
    pub commits: usize,
    pub findings: Vec<Finding>,
    /// 一覧に入れなかった、見つけたものの数。
    pub more_findings: usize,
    pub unscanned: Vec<Unscanned>,
    /// 一覧に入れなかった、調べていない部分の数。
    pub more_unscanned: usize,
}

impl Scanned {
    /// 見つけたものも、調べていない部分もない。まとめての許しは、このときだけ効く。
    pub fn is_clean(&self) -> bool {
        self.findings.is_empty()
            && self.unscanned.is_empty()
            && self.more_findings == 0
            && self.more_unscanned == 0
    }
}
