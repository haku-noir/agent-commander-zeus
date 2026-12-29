//! 組を戻したときの相手の履歴。ACZ自身の復元では巻き戻さない（ACZ-43、44）。
use std::path::PathBuf;

use acz_rules::PeerRestore;
use serde::{Deserialize, Serialize};

use crate::sealed::{self, Found};
use crate::{DataRoot, RestoreHold, StoreError, SystemSource, Ulid, digest, time_ms};

#[derive(Serialize, Deserialize)]
struct Entry {
    op: String,
    id: String,
    at: String,
    /// 相手の成功を確かめるまでは未確定。別の操作で前の控えを選べない。
    restored_at: Option<String>,
    previous_place_sha256: Option<[u8; 32]>,
}

#[derive(Serialize, Deserialize)]
struct History {
    product: String,
    entries: Vec<Entry>,
}

/// 消去が届かない記録に、相手が返した場所の名前は残さない。
pub fn peer_place(place: &str) -> [u8; 32] {
    digest::of(place.replace('\\', "/").as_bytes())
}

fn path(root: &DataRoot, product: &str) -> Result<PathBuf, StoreError> {
    match product {
        "wmh" | "kbp" => Ok(root.backup().join(format!("peer-{product}.json"))),
        _ => Err(StoreError::NotAcz),
    }
}

impl History {
    fn read(root: &DataRoot, product: &str) -> Result<Self, StoreError> {
        match sealed::read::<Self>(&path(root, product)?)? {
            Found::Good(history) if history.product == product => Ok(history),
            Found::Missing => Ok(Self {
                product: product.into(),
                entries: vec![],
            }),
            _ => Err(StoreError::Damaged),
        }
    }

    fn save(&self, root: &DataRoot) -> Result<(), StoreError> {
        sealed::write(&path(root, &self.product)?, self)
    }
}

/// 新しい順。同じ操作の続きに限り、結果の分からない自分の分を飛ばせる。
pub fn peer_restores(
    root: &DataRoot,
    product: &str,
    op: Option<Ulid>,
) -> Result<Vec<PeerRestore>, StoreError> {
    let history = History::read(root, product)?;
    let mut all = vec![];
    for one in history.entries.iter().rev() {
        let number = one.op.parse::<Ulid>().map_err(|_| StoreError::Damaged)?;
        let Some(at) = &one.restored_at else {
            if op == Some(number) {
                continue;
            }
            return Err(StoreError::Restoring);
        };
        all.push(PeerRestore {
            id: one
                .id
                .parse::<Ulid>()
                .map_err(|_| StoreError::Damaged)?
                .number(),
            at: time_ms(&one.at).ok_or(StoreError::Damaged)?,
            restored_at: time_ms(at).ok_or(StoreError::Damaged)?,
            previous_place: one.previous_place_sha256,
        });
    }
    Ok(all)
}

impl RestoreHold {
    /// 相手を呼ぶ前に記録できることを確かめる。済んだ操作の時刻は動かさない。
    pub fn begin_peer(
        &self,
        product: &str,
        op: Ulid,
        id: &str,
        at: &str,
    ) -> Result<(), StoreError> {
        let root = &self.root;
        let mut history = History::read(root, product)?;
        let op = op.to_string();
        if let Some(one) = history.entries.iter().find(|one| one.op == op) {
            return if one.id == id && one.at == at {
                Ok(())
            } else {
                Err(StoreError::OpMismatch)
            };
        }
        if id.parse::<Ulid>().is_err() || time_ms(at).is_none() {
            return Err(StoreError::Damaged);
        }
        history.entries.push(Entry {
            op,
            id: id.into(),
            at: at.into(),
            restored_at: None,
            previous_place_sha256: None,
        });
        history.save(root)
    }

    /// 成功なら直後の時刻と写しの場所を確定する。明らかに行われなかったときだけ取り消す。
    pub fn finish_peer(
        &self,
        product: &str,
        op: Ulid,
        result: Result<Option<&str>, ()>,
    ) -> Result<(), StoreError> {
        let now = SystemSource.now();
        let mut history = History::read(&self.root, product)?;
        let op = op.to_string();
        let index = history
            .entries
            .iter()
            .position(|one| one.op == op)
            .ok_or(StoreError::Damaged)?;
        let one = &mut history.entries[index];
        if one.restored_at.is_some() {
            return Ok(());
        }
        if let Ok(place) = result {
            one.restored_at = Some(now);
            one.previous_place_sha256 = place.map(peer_place);
        } else {
            history.entries.remove(index);
        }
        history.save(&self.root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r17b_uncertain_call_is_not_a_success_or_an_empty_history() {
        let dir = tempfile::tempdir().unwrap();
        let root = DataRoot::new(dir.path().into()).unwrap();
        let hold = RestoreHold::take(&root).unwrap();
        let op = Ulid::from_number(1);
        let id = Ulid::from_number(2).to_string();
        let at = "2020-01-01T00:00:00.000Z";
        hold.begin_peer("wmh", op, &id, at).unwrap();
        assert!(peer_restores(&root, "wmh", None).is_err());
        assert!(peer_restores(&root, "kbp", None).unwrap().is_empty());
        assert!(peer_restores(&root, "wmh", Some(op)).unwrap().is_empty());
        hold.finish_peer("wmh", op, Err(())).unwrap();
        assert!(peer_restores(&root, "wmh", None).unwrap().is_empty());
        hold.begin_peer("wmh", op, &id, at).unwrap();
        hold.finish_peer("wmh", op, Ok(Some("backups/a"))).unwrap();
        hold.begin_peer("wmh", op, &id, at).unwrap();
        hold.finish_peer("wmh", op, Ok(None)).unwrap();
        let all = peer_restores(&root, "wmh", None).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].previous_place, Some(peer_place("backups\\a")));
        assert!(hold.begin_peer("wmh", op, &op.to_string(), at).is_err());
        let file = path(&root, "wmh").unwrap();
        std::fs::write(&file, "壊れた").unwrap();
        assert!(peer_restores(&root, "wmh", None).is_err());
        assert!(hold.begin_peer("wmh", op, &id, at).is_err());
        assert_eq!(std::fs::read_to_string(file).unwrap(), "壊れた");
    }
}
