//! 起動した `git` の控え。`tally` を付けた試験の組み立てだけに入り、製品には入らない。
//!
//! 一度のpushで起動する数が、知らないうちに増えないようにする。

use std::process::Command;
use std::sync::{Mutex, PoisonError};

static STARTED: Mutex<Vec<Vec<String>>> = Mutex::new(Vec::new());

pub(crate) fn note(command: &Command) {
    let words = command.get_args();
    let words = words.map(|word| word.to_string_lossy().into_owned());
    let mut started = STARTED.lock().unwrap_or_else(PoisonError::into_inner);
    started.push(words.collect());
}

/// 引数のどこかに `within` を含むものを、起動した順に取り出す。同時に動く、ほかの試験の分は残す。
pub fn take(within: &str) -> Vec<Vec<String>> {
    let mut started = STARTED.lock().unwrap_or_else(PoisonError::into_inner);
    let mine = |words: &mut Vec<String>| words.iter().any(|word| word.contains(within));
    started.extract_if(.., mine).collect()
}
