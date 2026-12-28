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
        "控えの後に消したものと、送れなくしたものを、すべては確かめられない（{0}）。分からない分は、WMHとKBPにも知らせられない。承知の上なら続けられる"
    )]
    LossNotAccepted(crate::restore::Unsure),
    #[error("控えから戻せない: {0}")]
    NotRestored(&'static str),
    /// 控えは読めたが、控えの後のことを当て直す所で、DBの決まりに反した。利用者には直せない。わけの種類だけを持つ
    #[error(
        "控えは壊れていないが、控えの後に消したものや厳しくしたものを当て直す所で、ACZの中の決まりに反した（{0}）。ACZの側の誤りで、空きや権限を直しても戻せない"
    )]
    Contradicted(String),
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
            | Self::Contradicted(_)
            | Self::BackupUnusable(_)
            | Self::Id(_)
            | Self::Io(_)
            | Self::Sql(_)
            | Self::Broken(_) => "internal",
        }
    }
}

impl StoreError {
    /// ディスクの空きが足りない
    pub fn is_out_of_space(&self) -> bool {
        match self {
            Self::Io(error) => error.kind() == std::io::ErrorKind::StorageFull,
            Self::Sql(rusqlite::Error::SqliteFailure(failed, _)) => {
                failed.code == rusqlite::ErrorCode::DiskFull
            }
            _ => false,
        }
    }

    /// サーバーの記録に残す、わけの種類。型の名前と、当たった決まりの名前だけ。中身、値、場所は入れない。
    /// SQLiteの文には値が入り得るので、記号と、決まりの番号だけを取り出す
    pub fn sort(&self) -> String {
        let kind = format!("Store.{}", bare(self));
        match self {
            Self::Sql(rusqlite::Error::SqliteFailure(failed, message)) => {
                let rule = message.as_deref().and_then(rule_in).unwrap_or_default();
                let (code, extended) = (bare(&failed.code), failed.extended_code);
                format!("{kind}.{code}({extended}) {rule}")
                    .trim_end()
                    .to_owned()
            }
            Self::Sql(error) => format!("{kind}.{}", bare(error)),
            Self::Io(error) | Self::CannotRead(error) => format!("{kind}.{:?}", error.kind()),
            Self::BackupUnusable(fault) => format!("{kind}.{}", bare(fault)),
            _ => kind,
        }
    }
}

/// 型の、枝の名前だけ。持っている値は出さない
pub(crate) fn bare(value: &impl std::fmt::Debug) -> String {
    let shown = format!("{value:?}");
    let name = shown.chars().take_while(|c| c.is_ascii_alphanumeric());
    name.collect()
}

/// 文の中の、決まりの番号（`ACZ-12` の形）
pub(crate) fn rule_in(text: &str) -> Option<String> {
    let from = &text[text.find("ACZ-")?..];
    let digits = from[4..].chars().take_while(char::is_ascii_digit).count();
    (digits > 0).then(|| from[..4 + digits].to_owned())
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

#[cfg(test)]
mod tests {
    use acz_rules::{Broken, ThreadId, TurnNo};

    use super::*;
    use crate::{Mismatch, TurnError};

    /// 記録に残すのは、種類と決まりの名前だけ。値も、SQLiteの文も出ない
    #[test]
    fn the_sort_of_a_fault_carries_no_words() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE t (word TEXT CONSTRAINT \"ACZ-43 架空の秘密\" CHECK (word <> '架空の秘密'))",
        )
        .unwrap();
        let failed = conn.execute("INSERT INTO t VALUES ('架空の秘密')", []);
        let sorted = StoreError::from(failed.unwrap_err()).sort();
        assert_eq!(sorted, "Store.Sql.ConstraintViolation(275) ACZ-43");

        let gone = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "架空の場所");
        assert_eq!(StoreError::from(gone).sort(), "Store.Io.PermissionDenied");
        let wrong = conn.execute("INSERT INTO 架空の秘密 VALUES (1)", []);
        let sorted = StoreError::from(wrong.unwrap_err()).sort();
        assert!(!sorted.contains("架空"), "{sorted}");

        let table = Mismatch::Table("架空の秘密: ACZ-4".into());
        assert_eq!(TurnError::Mismatch(table).sort(), "Mismatch.Table ACZ-4");
        let table = Mismatch::Table("架空の秘密".into());
        assert_eq!(TurnError::Mismatch(table).sort(), "Mismatch.Table");
        let row = Mismatch::Row("架空の秘密".into());
        assert_eq!(TurnError::Mismatch(row).sort(), "Mismatch.Row");
        let two = Broken::TwoSent(TurnNo(3), TurnNo(4));
        let thread = Mismatch::Thread(ThreadId(7), two);
        assert_eq!(
            TurnError::Mismatch(thread).sort(),
            "Mismatch.Thread.TwoSent"
        );
    }
}
