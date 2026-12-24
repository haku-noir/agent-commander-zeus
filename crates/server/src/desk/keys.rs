//! 会話の鍵（11章）。CLIを開くたびに作り、そのプロセスが終わったら無効にする。持つのは照合値だけで、DBにも置かない。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use acz_rules::ThreadId;
use sha2::{Digest, Sha256};

/// 推測できない、新しい鍵。
pub fn new_key() -> Result<String, getrandom::Error> {
    let mut random = [0; 32];
    getrandom::fill(&mut random)?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// 鍵の照合値。
pub fn digest(key: &str) -> [u8; 32] {
    Sha256::digest(key.as_bytes()).into()
}

type Known = Mutex<HashMap<[u8; 32], ThreadId>>;

fn locked(known: &Known) -> MutexGuard<'_, HashMap<[u8; 32], ThreadId>> {
    known.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Default)]
pub struct Keys(Arc<Known>);

/// 捨てると、その鍵だけが無効になる。
pub struct Held {
    known: Arc<Known>,
    digest: [u8; 32],
}

impl Drop for Held {
    fn drop(&mut self) {
        locked(&self.known).remove(&self.digest);
    }
}

impl Keys {
    pub fn give(&self, who: ThreadId) -> Result<(String, Held), getrandom::Error> {
        let key = new_key()?;
        let digest = digest(&key);
        locked(&self.0).insert(digest, who);
        let known = self.0.clone();
        Ok((key, Held { known, digest }))
    }

    /// どの会話かを、鍵だけから決める。
    pub fn who(&self, key: &str) -> Option<ThreadId> {
        locked(&self.0).get(&digest(key)).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 前のプロセスの終わりが、次のプロセスの鍵を無効にしない
    #[test]
    fn a_key_ends_alone() {
        let (keys, who) = (Keys::default(), ThreadId(7));
        let (old, held) = keys.give(who).unwrap();
        let (new, _next) = keys.give(who).unwrap();
        assert_ne!(old, new);
        assert_eq!((old.len(), keys.who(&old)), (64, Some(who)));
        drop(held);
        assert_eq!((keys.who(&old), keys.who(&new)), (None, Some(who)));
        assert_eq!(keys.who(""), None);
    }
}
