//! 消した結果の、ほかの製品に返す形（製品間の約束の3章、`contracts/ACZ-IO.md` の `redact`）と、その残し方。
//!
//! 同じ操作IDの送り直しに、最初と同じものを返すために、消した記録（`erasures`）に残す。見つけた所と件数は、ACZの
//! 決めた言葉と番号だけなので `result` に、場所の名前が入る「届かない所」は、後の消去で消せる `outside` に分ける。

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::needle::Secrets;
use super::table::Place;
use super::{Look, Sent};
use crate::id::{ms_of, rfc3339};
use crate::{StoreError, Ulid};

/// 見つけた所の種類。並びは、返す順
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Title,
    Input,
    Utterance,
    /// 道具の呼び出しと、その許可の記録
    ToolCall,
    ToolResult,
    /// Turnで変わったファイルの名前
    FileName,
    Note,
    Message,
    Handover,
    Attachment,
    /// 許可で尋ねた内容と答え
    Approval,
    /// WMHとKBPへ送った操作の内容と結果
    Outside,
    Notice,
    /// Profileと共通の指示
    Instructions,
    Setting,
    /// 終わった理由、消した理由
    Reason,
}

impl Field {
    /// 表と列から決める。`kind` は、会話の記録の種類
    pub(super) fn of(table: &str, column: &str, kind: Option<&str>) -> Self {
        match (table, column) {
            ("threads", "title") => Self::Title,
            ("turn_inputs", _) => Self::Input,
            ("events", _) => match kind {
                Some("agent" | "nested") => Self::Utterance,
                Some("tool_call" | "ruled" | "ask_gone") => Self::ToolCall,
                Some("tool_result") => Self::ToolResult,
                _ => Self::Notice,
            },
            ("turn_files", _) => Self::FileName,
            ("notes", _) => Self::Note,
            ("messages", _) => Self::Message,
            ("given_texts" | "given_items" | "unsure_refs", _) => Self::Handover,
            ("attachments", _) => Self::Attachment,
            ("approvals" | "push_grants", _) => Self::Approval,
            ("outbox" | "changes", _) => Self::Outside,
            ("notifications", _) => Self::Notice,
            ("profiles" | "profile_versions" | "shared_instructions", _) => Self::Instructions,
            ("turns", "end_note")
            | (_, "end_reason")
            | ("erasures" | "erasures_elsewhere", "reason") => Self::Reason,
            _ => Self::Setting,
        }
    }
}

/// 見つけた所
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spot {
    /// 設定のように、開ける参照がなければ `None`
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    pub field: Field,
    pub count: u64,
}

/// ACZの消去が届かない所の種類
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BeyondKind {
    /// プロバイダの側に残った会話
    ProviderHistory,
    /// 作業フォルダのファイル
    WorkspaceFile,
    /// 前に書き出したもの
    Export,
    /// 使えないので、中を調べられない控え
    UnusableBackup,
    /// 壊れて移したDB
    Broken,
}

impl BeyondKind {
    const ALL: [(Self, &'static str); 5] = [
        (Self::ProviderHistory, "provider_history"),
        (Self::WorkspaceFile, "workspace_file"),
        (Self::Export, "export"),
        (Self::UnusableBackup, "unusable_backup"),
        (Self::Broken, "broken"),
    ];

    /// なくなれば、消去が終わるもの。残っている間は、`pending` が真になる
    fn is_waited_for(self) -> bool {
        matches!(self, Self::UnusableBackup | Self::Broken)
    }

    fn name(self) -> &'static str {
        let mut all = Self::ALL.into_iter();
        all.find(|(kind, _)| *kind == self).expect("全部ある").1
    }
}

/// 届かない所
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Beyond {
    pub kind: BeyondKind,
    pub place: String,
    /// 最後に送った時刻か、書き出した時刻か、控えを作った時刻
    pub at: Option<String>,
}

/// 返す `data`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Told {
    pub found: Vec<Spot>,
    pub erased: bool,
    /// まだ消し切れていないか、確かめ切れていない
    pub pending: bool,
    pub backups_erased: u64,
    pub outside: Vec<Beyond>,
}

/// `erasures.result` の形
#[derive(Serialize, Deserialize)]
struct Kept {
    found: Vec<Spot>,
    pending: bool,
    backups_erased: u64,
}

impl From<&Look> for Told {
    fn from(look: &Look) -> Self {
        Self {
            found: spots(&look.places),
            outside: beyond(look),
            ..Self::default()
        }
    }
}

/// 同じ会話の同じ所をまとめる
pub(super) fn spots(places: &[Place]) -> Vec<Spot> {
    let mut all: Vec<Spot> = vec![];
    for place in places {
        let spot = Spot {
            reference: place.reference.clone(),
            field: place.field,
            count: place.count,
        };
        add(&mut all, spot);
    }
    all.sort_by_cached_key(order);
    all
}

fn add(all: &mut Vec<Spot>, spot: Spot) {
    let same = |one: &&mut Spot| (&one.reference, one.field) == (&spot.reference, spot.field);
    match all.iter_mut().find(same) {
        Some(one) => one.count += spot.count,
        None => all.push(spot),
    }
}

/// 種類、対象、Turnの順
fn order(spot: &Spot) -> (Field, bool, String, u64) {
    let reference = spot.reference.clone().unwrap_or_default();
    let (thread, turn) = reference.split_once("#turn=").unwrap_or((&reference, "0"));
    let turn = turn.parse().unwrap_or(0);
    let nowhere = spot.reference.is_none();
    (spot.field, nowhere, thread.to_owned(), turn)
}

/// 届かない所
pub(super) fn beyond(look: &Look) -> Vec<Beyond> {
    let of = |kind, place: &str, at: Option<&str>| Beyond {
        kind,
        place: place.to_owned(),
        at: at.map(str::to_owned),
    };
    let sent = |one: &Sent| of(BeyondKind::ProviderHistory, &one.provider, Some(&one.at));
    let exports = look.exports.iter();
    let broken = look.broken.iter();
    let mut all: Vec<_> = look.sent.iter().map(sent).collect();
    all.extend(look.files.iter().cloned());
    all.extend(look.unusable.iter().map(|one| {
        let made = one.id.parse::<Ulid>().ok();
        let made = made.map(|id| rfc3339(id.time_ms()));
        of(BeyondKind::UnusableBackup, &one.id, made.as_deref())
    }));
    all.extend(exports.map(|one| of(BeyondKind::Export, &one.place, Some(&one.at))));
    all.extend(broken.map(|one| of(BeyondKind::Broken, &format!("broken-{}", one.id), None)));
    sort(&mut all);
    all
}

fn sort(all: &mut [Beyond]) {
    all.sort_by(|a, b| (a.kind, &a.place).cmp(&(b.kind, &b.place)));
}

impl Told {
    /// 前の回の分と合わせる。途中で止まったときに、前に見つけた数を失わないため
    pub(super) fn after(mut self, before: Self) -> Self {
        before
            .found
            .into_iter()
            .for_each(|one| add(&mut self.found, one));
        self.found.sort_by_cached_key(order);
        // 前の回に直した控えには、もう見つからない。初めに見つけた数が、いちばん多い
        self.backups_erased = self.backups_erased.max(before.backups_erased);
        self.reaching(before.outside)
    }

    /// 前の操作の続きとして行うとき。届かない所は、前の回に見つけたものも要る
    pub(super) fn reaching(mut self, before: Vec<Beyond>) -> Self {
        // 使えない控えなどは、今もあるものだけを、探すたびに挙げる
        for one in before.into_iter().filter(|one| !one.kind.is_waited_for()) {
            let same = |now: &&mut Beyond| (now.kind, &now.place) == (one.kind, &one.place);
            match self.outside.iter_mut().find(same) {
                Some(now) => now.at = now.at.take().max(one.at),
                None => self.outside.push(one),
            }
        }
        self
    }

    /// 場所の名前に入った、消した文字列を伏せる。残す前にも、返す前にも通す
    pub(super) fn masked(mut self, secrets: &Secrets) -> Self {
        for one in &mut self.outside {
            one.place = secrets.masked(&one.place);
        }
        sort(&mut self.outside);
        self
    }

    /// 残す形。`result` と `outside`
    pub(super) fn columns(&self) -> Result<(String, String), StoreError> {
        let result = serde_json::to_string(&Kept {
            found: self.found.clone(),
            pending: self.pending,
            backups_erased: self.backups_erased,
        })?;
        // 種類は項目の名前にする。後の消去で、名前の中の文字だけが消えるように
        let outside = self.outside.iter().map(|one| {
            let mut item = Map::new();
            item.insert(one.kind.name().into(), json!(one.place));
            item.insert("at".into(), json!(one.at));
            Value::Object(item)
        });
        Ok((result, Value::Array(outside.collect()).to_string()))
    }

    /// 残してあるもの。控えから戻して失われていれば `None`
    pub(super) fn read(conn: &Connection, op: &str) -> Result<Option<Self>, StoreError> {
        let sql = "SELECT result, outside FROM erasures WHERE op_id = ?1 AND result IS NOT NULL";
        let mut read = conn.prepare_cached(sql)?;
        let found: Option<(String, Option<String>)> = read
            .query_row([op], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((result, outside)) = found else {
            return Ok(None);
        };
        let kept: Kept = serde_json::from_str(&result)?;
        let outside: Vec<Map<String, Value>> =
            serde_json::from_str(outside.as_deref().unwrap_or("[]"))?;
        let outside = outside.into_iter().filter_map(|one| {
            let mut kinds = BeyondKind::ALL.into_iter();
            let (kind, place) = kinds.find_map(|(kind, name)| Some((kind, one.get(name)?)))?;
            // 後の消去で時刻に当たっていれば、時刻ではなくなっている
            let at = one.get("at").and_then(Value::as_str);
            Some(Beyond {
                kind,
                place: place.as_str().unwrap_or_default().to_owned(),
                at: at.filter(|at| ms_of(at).is_some()).map(str::to_owned),
            })
        });
        Ok(Some(Self {
            found: kept.found,
            erased: true,
            pending: kept.pending,
            backups_erased: kept.backups_erased,
            outside: outside.collect(),
        }))
    }
}
