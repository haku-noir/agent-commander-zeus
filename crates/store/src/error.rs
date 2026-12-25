use crate::id::IdError;

/// 保存の操作を断った理由
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("ほかの操作がデータを使っている")]
    Busy,
    /// 読むだけの口が、DBを入れ替えている間に当たった
    #[error("控えから戻している途中です")]
    Restoring,
    #[error("データがまだない。初めの設定を行うか、データの根元の指定を確かめてください")]
    Missing,
    #[error(
        "データが失われたか、壊れているおそれがある。今あるファイルを消さずに、控えから戻してください"
    )]
    Damaged,
    #[error("データが既にある")]
    AlreadyExists,
    #[error("ACZのデータではないファイルがある")]
    NotAcz,
    #[error("データの形（{found}）が、この版で扱える形（{known}）より新しい")]
    TooNew { found: u32, known: u32 },
    #[error("データの形が古い。サーバーを一度起動すると、新しい形になる")]
    OldForm,
    #[error("SQLite {0} は使えない。3.51.3以降が要る")]
    OldSqlite(String),
    #[error("この場所では、書き込みの記録（WAL）を使えない")]
    NoWal,
    #[error("同じ操作IDで、内容が違う")]
    OpMismatch,
    #[error("ツールの結果の全文を読めない。失われたか、壊れている")]
    ResultLost,
    #[error("番号を使い切った")]
    NumbersUsedUp,
    #[error(
        "PCの時計が、控えを作った時刻か、2026年より前になっているので、番号を決められない。時計を合わせてから、もう一度戻してください"
    )]
    ClockBehind,
    #[error(
        "控えを作る間と書き出す間は、掃除も消去もできず、掃除と消去の間は、控えも書き出しも作れない"
    )]
    BackupRunning,
    #[error("この番号の控えはない")]
    NoBackup,
    #[error("控えを使えない: {0}")]
    BackupUnusable(#[from] crate::backup::BackupFault),
    #[error("使える控えは、期限が来るまで消さない")]
    BackupUsable,
    #[error("データを読んでいるものがあるので、移せない。閉じてから、もう一度戻してください")]
    InUse,
    #[error(
        "控えの後に消したものと、送れなくしたものを、すべては確かめられない（{0}）。承知の上なら続けられる"
    )]
    LossNotAccepted(crate::restore::Unsure),
    #[error("控えから戻せない: {0}")]
    NotRestored(&'static str),
    #[error("IDを作れない: {0}")]
    Id(#[from] IdError),
    /// なくなったのでも、壊れたのでもないかもしれない。ほかのプロセスが開いているか、権限がない
    #[error(
        "データのファイルを、今は読めない。使っているものを閉じてから、もう一度行ってください: {0}"
    )]
    CannotRead(std::io::Error),
    #[error("保存の入出力に失敗した: {0}")]
    Io(#[from] std::io::Error),
    #[error("DBの操作に失敗した: {0}")]
    Sql(rusqlite::Error),
    #[error("保存した内容を読めない: {0}")]
    Broken(#[from] serde_json::Error),
}

impl StoreError {
    /// 製品間の約束の、断る記号
    pub fn code(&self) -> &'static str {
        match self {
            Self::Busy | Self::Restoring | Self::BackupRunning | Self::InUse => "busy",
            Self::NoBackup => "not_found",
            Self::Missing | Self::OldForm | Self::ClockBehind | Self::CannotRead(_) => {
                "unavailable"
            }
            Self::AlreadyExists | Self::BackupUsable | Self::LossNotAccepted(_) => "blocked",
            Self::NotAcz | Self::TooNew { .. } | Self::OldSqlite(_) | Self::NoWal => "unsupported",
            Self::OpMismatch => "op_mismatch",
            Self::Damaged
            | Self::ResultLost
            | Self::NumbersUsedUp
            | Self::NotRestored(_)
            | Self::BackupUnusable(_)
            | Self::Id(_)
            | Self::Io(_)
            | Self::Sql(_)
            | Self::Broken(_) => "internal",
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked, NotADatabase};
        match error.sqlite_error_code() {
            Some(DatabaseBusy | DatabaseLocked) => Self::Busy,
            Some(NotADatabase) => Self::NotAcz,
            _ => Self::Sql(error),
        }
    }
}
