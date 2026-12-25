//! Turnの集まり。続いた番号は範囲にまとめるので、長い会話でも大きくならない。

use alloc::vec::Vec;

use crate::turn::TurnNo;

/// 中身は、小さい順で重ならない、両端を含む範囲。同じ集まりなら `==` になる。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnSet(Vec<(TurnNo, TurnNo)>);

impl TurnSet {
    /// 保存してあった範囲から作る。順番や重なりは整える。前後が逆の範囲は空とみなす。
    pub fn from_ranges(ranges: impl IntoIterator<Item = (TurnNo, TurnNo)>) -> Self {
        let mut all: Vec<_> = ranges.into_iter().filter(|(a, b)| a <= b).collect();
        all.sort_unstable();
        let mut merged: Vec<(TurnNo, TurnNo)> = Vec::new();
        for (first, last) in all {
            match merged.last_mut() {
                Some(before) if first.0 <= before.1.0.saturating_add(1) => {
                    before.1 = before.1.max(last);
                }
                _ => merged.push((first, last)),
            }
        }
        Self(merged)
    }

    pub fn ranges(&self) -> &[(TurnNo, TurnNo)] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, no: TurnNo) -> bool {
        self.0.iter().any(|(a, b)| (*a..=*b).contains(&no))
    }

    pub fn iter(&self) -> impl Iterator<Item = TurnNo> {
        self.0.iter().flat_map(|(a, b)| (a.0..=b.0).map(TurnNo))
    }

    /// `first` から `last` までの分。
    pub fn within(&self, first: TurnNo, last: TurnNo) -> Self {
        let ranges = self.0.iter().map(|(a, b)| (*a.max(&first), *b.min(&last)));
        Self(ranges.filter(|(a, b)| a <= b).collect())
    }

    pub fn and(&self, other: &Self) -> Self {
        Self::from_ranges(self.0.iter().chain(&other.0).copied())
    }

    /// `other` に入っていないもの。
    pub fn minus(&self, other: &Self) -> Self {
        let mut left = Vec::new();
        for (first, last) in &self.0 {
            // まだ残るかを見ていない、最初の番号。最大の番号まで見終えたら `None`
            let mut at = Some(first.0);
            for (a, b) in &other.0 {
                let Some(from) = at.filter(|from| b.0 >= *from && a.0 <= last.0) else {
                    continue;
                };
                if a.0 > from {
                    left.push((TurnNo(from), TurnNo(a.0 - 1)));
                }
                at = b.0.checked_add(1);
            }
            left.extend(at.map(|from| (TurnNo(from), *last)));
        }
        Self::from_ranges(left)
    }
}

impl FromIterator<TurnNo> for TurnSet {
    fn from_iter<I: IntoIterator<Item = TurnNo>>(iter: I) -> Self {
        Self::from_ranges(iter.into_iter().map(|no| (no, no)))
    }
}
