//! 欠けた組で使う、同じ製品の前の控え（11章、ACZ-43、ACZ-44）。

/// ACZが一つの製品を戻した記録。時刻はすべてUTCミリ秒。
#[derive(Debug, Clone, Copy)]
pub struct PeerRestore {
    pub id: u128,
    pub at: u64,
    pub restored_at: u64,
    pub previous_place: Option<[u8; 32]>,
}

/// 候補なら時刻と同時刻での優先度を返す。履歴は新しい順。
/// 新たに選び直した戻し先は、それより古い履歴で取り消さない。
pub fn earlier_key(
    history: &[PeerRestore],
    set: u64,
    id: u128,
    at: u64,
    place: Option<[u8; 32]>,
) -> Option<(u64, bool)> {
    if at > set {
        return None;
    }
    for past in history {
        if set <= past.restored_at {
            continue;
        }
        if id == past.id {
            return Some((at, true));
        }
        if (past.at < at && at <= past.restored_at)
            || (place.is_some() && place == past.previous_place)
            || (at == past.restored_at && at == past.at)
        {
            return None;
        }
    }
    Some((at, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: PeerRestore = PeerRestore {
        id: 1,
        at: 10,
        restored_at: 30,
        previous_place: Some([1; 32]),
    };

    #[test]
    fn r17b_only_later_sets_skip_discarded_backups() {
        let key = |set, at| earlier_key(&[FIRST], set, 2, at, None);
        assert_eq!(key(31, 10), Some((10, false)));
        assert_eq!(key(31, 11), None);
        assert_eq!(key(31, 30), None);
        assert_eq!(key(31, 31), Some((31, false)));
        assert_eq!(key(31, 32), None);
        assert_eq!(key(30, 30), Some((30, false)));
        assert_eq!(key(25, 20), Some((20, false)));
        assert_eq!(earlier_key(&[FIRST], 32, 2, 31, Some([1; 32])), None);
        assert!(earlier_key(&[FIRST], 30, 2, 30, Some([1; 32])).is_some());
        let same = PeerRestore { at: 30, ..FIRST };
        assert_eq!(earlier_key(&[same], 31, 2, 30, None), None);
        assert_eq!(
            earlier_key(&[same], 31, 1, 30, Some([1; 32])),
            Some((30, true))
        );
    }

    #[test]
    fn r17b_each_restore_applies_from_newest_to_oldest() {
        let next = PeerRestore {
            id: 4,
            at: 40,
            restored_at: 60,
            previous_place: None,
        };
        let key = |last, id, at| earlier_key(&[last, FIRST], 70, id, at, None);
        assert!(key(next, 2, 20).is_none());
        assert!(key(next, 3, 35).is_some());
        assert!(key(next, 4, 40).is_some());
        assert!(key(next, 5, 50).is_none());
        assert!(key(next, 6, 61).is_some());
        // さらに古い控えへ戻した。前の戻し先も捨てた期間に入る。
        let outer = PeerRestore {
            id: 7,
            at: 5,
            ..next
        };
        assert!(key(outer, 1, 10).is_none());
        assert!(key(outer, 7, 5).is_some());
        // 捨てた期間の控えを意図して選び直した。
        let inner = PeerRestore {
            id: 2,
            at: 20,
            ..next
        };
        assert!(key(inner, 2, 20).is_some());
        assert!(key(inner, 3, 15).is_none());
        assert!(earlier_key(&[inner, FIRST], 35, 2, 20, None).is_none());
    }
}
