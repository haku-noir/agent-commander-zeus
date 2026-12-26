//! 控えから戻した結果の知らせ。戻したDBと一緒に書き戻すので、返事が届く前に止まっても残る。

use serde::{Deserialize, Serialize};

use crate::reapply::Reapplied;
use crate::restore::{LostResult, LostTurns, Restored, Unsure};

/// `notifications.kind`
pub const RESTORED: &str = "restored";

/// 一つの種類について、並べる数の上限。残りは、数だけを示す
pub const NOTE_ITEMS: usize = 20;

/// 数と、初めのいくつか
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counted<T> {
    pub count: u64,
    pub first: Vec<T>,
}

impl<T: Clone> Counted<T> {
    fn new(all: &[T]) -> Self {
        Self {
            count: all.len() as u64,
            first: all.iter().take(NOTE_ITEMS).cloned().collect(),
        }
    }
}

/// `notifications.body` に、JSONで入れるもの
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreNote {
    /// 戻した控えの番号と、作った時刻
    pub backup: String,
    pub backup_at: String,
    /// 控えの後に消したものと送れなくしたものが、すべては分からないまま戻した
    pub unsure: Option<Unsure>,
    pub skipped: bool,
    /// 当て直したもの。種類と表ごとに分ける
    pub reapplied: Vec<Counted<Reapplied>>,
    pub changed: Vec<String>,
    pub repositories: Counted<String>,
    pub lost_turns: Counted<LostTurns>,
    /// 控えの後に作ったので、残っていない会話
    #[serde(default)]
    pub lost_threads: Counted<String>,
    pub lost_results: Counted<LostResult>,
}

impl RestoreNote {
    pub(crate) fn new(restored: &Restored) -> Self {
        let mut groups: Vec<Vec<Reapplied>> = vec![];
        for one in &restored.reapplied {
            match groups.iter_mut().find(|group| group[0].alike(one)) {
                Some(group) => group.push(one.clone()),
                None => groups.push(vec![one.clone()]),
            }
        }
        Self {
            backup: restored.backup.id.clone(),
            backup_at: restored.backup.at.clone(),
            unsure: restored.unsure,
            skipped: restored.skipped,
            reapplied: groups.iter().map(|group| Counted::new(group)).collect(),
            changed: restored.changed.clone(),
            repositories: Counted::new(&restored.repositories),
            lost_turns: Counted::new(&restored.lost_turns),
            lost_threads: Counted::new(&restored.lost_threads),
            lost_results: Counted::new(&restored.lost_results),
        }
    }
}
