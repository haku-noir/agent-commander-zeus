use serde::{Deserialize, Serialize};

/// ファイルシステムの種類。worktree の作り方を選ぶために使う。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsKind {
    Ntfs,
    Refs,
    Apfs,
    Btrfs,
    Xfs,
    Unknown,
}

impl FsKind {
    /// OS が返すファイルシステム名から種類を決める。
    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "ntfs" => FsKind::Ntfs,
            "refs" => FsKind::Refs,
            "apfs" => FsKind::Apfs,
            "btrfs" => FsKind::Btrfs,
            "xfs" => FsKind::Xfs,
            _ => FsKind::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsCapabilities {
    pub kind: FsKind,
    /// ブロックを共有する複製（コピーオンライト）を使える見込みがあるか。
    /// XFS は作り方によって使えないので、実際に使う前に試す必要がある。
    pub copy_on_write: bool,
}

impl FsCapabilities {
    pub fn of(kind: FsKind) -> Self {
        let copy_on_write = matches!(
            kind,
            FsKind::Refs | FsKind::Apfs | FsKind::Btrfs | FsKind::Xfs
        );
        Self {
            kind,
            copy_on_write,
        }
    }
}

/// Linux の `/proc/self/mountinfo` の内容から、パスが載っているファイルシステム名を探す。
/// いちばん長く一致するマウント先を採る。
pub fn fs_name_from_mountinfo(mountinfo: &str, path: &str) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for line in mountinfo.lines() {
        let (left, right) = line.split_once(" - ")?;
        let mount_point = left.split(' ').nth(4)?;
        let fs_type = right.split(' ').next()?;
        let matches = path == mount_point
            || mount_point == "/"
            || path
                .strip_prefix(mount_point)
                .is_some_and(|rest| rest.starts_with('/'));
        if matches
            && best
                .as_ref()
                .is_none_or(|(len, _)| mount_point.len() >= *len)
        {
            best = Some((mount_point.len(), fs_type.to_string()));
        }
    }
    best.map(|(_, name)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTINFO: &str = "\
22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw
30 22 8:2 / /srv rw,relatime shared:2 - btrfs /dev/sda2 rw
31 30 8:3 / /srv/dev/fast rw,relatime shared:3 - xfs /dev/sda3 rw";

    #[test]
    fn names_map_to_kinds() {
        assert_eq!(FsKind::from_name("NTFS"), FsKind::Ntfs);
        assert_eq!(FsKind::from_name("ReFS"), FsKind::Refs);
        assert_eq!(FsKind::from_name("apfs"), FsKind::Apfs);
        assert_eq!(FsKind::from_name("ext4"), FsKind::Unknown);
    }

    #[test]
    fn the_longest_mount_point_wins() {
        let name = |path| fs_name_from_mountinfo(MOUNTINFO, path);
        assert_eq!(name("/etc/hosts").as_deref(), Some("ext4"));
        assert_eq!(name("/srv/dev/repo").as_deref(), Some("btrfs"));
        assert_eq!(name("/srv/dev/fast/repo").as_deref(), Some("xfs"));
        assert_eq!(name("/srv/dev/faster").as_deref(), Some("btrfs"));
    }

    #[test]
    fn copy_on_write_is_off_for_plain_filesystems() {
        assert!(!FsCapabilities::of(FsKind::Ntfs).copy_on_write);
        assert!(!FsCapabilities::of(FsKind::Unknown).copy_on_write);
        assert!(FsCapabilities::of(FsKind::Refs).copy_on_write);
    }
}
