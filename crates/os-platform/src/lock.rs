use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use crate::PlatformError;

/// プロセスをまたぐ排他ロック。値を捨てると外れる。
#[derive(Debug)]
pub struct FileLock {
    file: File,
    path: PathBuf,
}

impl FileLock {
    /// ロックを取る。ほかのプロセスが持っていれば待たずに `LockHeld` を返す。
    pub fn try_acquire(path: &Path) -> Result<Self, PlatformError> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self {
                file,
                path: path.to_path_buf(),
            }),
            Err(TryLockError::WouldBlock) => Err(PlatformError::LockHeld),
            Err(TryLockError::Error(err)) => Err(err.into()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_holder_is_refused_until_the_first_lets_go() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.lock");

        let first = FileLock::try_acquire(&path).unwrap();
        assert!(matches!(
            FileLock::try_acquire(&path),
            Err(PlatformError::LockHeld)
        ));
        drop(first);
        FileLock::try_acquire(&path).unwrap();
    }
}
