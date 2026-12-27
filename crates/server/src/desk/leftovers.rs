//! 消した会話の一時ファイル（`sky/scratch/<会話>/`、`sky/run/<会話>/`）を片付ける（docs/DETAIL.md 11章「会話を消すとき」）。
//!
//! DBで消した後に行う。間で落ちたか、使用中で消せなければ、始めたときと1時間ごとに、また試す。
//!
//! - **触れるのは、DBが「消した」と答える会話の分だけ。** 知らない名前のフォルダは、そのままにする。
//! - 中のリンクは、たどらずに、リンクだけを外す。エージェントは、外の本物を指すリンクを作れるため。

use std::fs;
use std::io::{ErrorKind, Result};
use std::path::Path;

use acz_store::{DataRoot, Reader, Ulid};

use super::http::record_internal;

const KINDS: [&str; 2] = ["scratch", "run"];

fn remove(place: &Path) -> Result<()> {
    let kind = match fs::symlink_metadata(place) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        kind => kind?.file_type(),
    };
    if !kind.is_symlink() {
        return match kind.is_dir() {
            true => fs::remove_dir_all(place),
            false => fs::remove_file(place),
        };
    }
    // フォルダを指すリンクは、フォルダとして外す
    fs::remove_dir(place).or_else(|_| fs::remove_file(place))
}

/// `sky/<種類>` 自身が、よそを指していないか
fn is_ours(sky: &Path, kind: &str) -> bool {
    let real = |place: &Path| place.canonicalize().ok();
    let here = real(sky).map(|sky| sky.join(kind));
    here.is_some() && real(&sky.join(kind)) == here
}

/// 会話 `who` の分を消す。残らなければ真
pub(super) fn clear(data: &DataRoot, who: Ulid) -> bool {
    let sky = data.sky();
    let mut clean = true;
    for kind in KINDS {
        let place = sky.join(kind).join(who.to_string());
        if fs::symlink_metadata(&place).is_ok() {
            clean &= is_ours(&sky, kind) && remove(&place).is_ok();
        }
    }
    clean
}

/// 消した会話の、残っている分を消す
pub(super) fn sweep(data: &DataRoot) {
    let erased = Reader::open(data).and_then(|reader| reader.erased_threads());
    let Ok(erased) = erased else {
        return record_internal("一時ファイルの片付け：DBを読めない");
    };
    let left = erased.into_iter().filter(|who| !clear(data, *who)).count();
    if left > 0 {
        record_internal(&format!(
            "一時ファイルの片付け：{left}件の会話の分が残っている"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 中身を消し、外を指すリンクの先には触れない。読み取り専用のファイルも消す。よその分と、よそを指す `scratch` には触れない
    #[test]
    fn only_what_is_ours_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataRoot::new(dir.path().join("cosmos")).unwrap();
        let (who, other) = (Ulid::from_number(1), Ulid::from_number(2));
        let outside = dir.path().join("外");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("本物"), "本物").unwrap();
        for one in [who, other] {
            for kind in KINDS {
                let place = data.sky().join(kind).join(one.to_string());
                fs::create_dir_all(place.join("深い/所")).unwrap();
                let file = place.join("深い/所/固い");
                fs::write(&file, "x").unwrap();
                let mut rights = fs::metadata(&file).unwrap().permissions();
                rights.set_readonly(true);
                fs::set_permissions(&file, rights).unwrap();
            }
        }
        let own = data.sky().join("scratch").join(who.to_string());
        link(&outside, &own.join("深い").join("リンク"));
        assert!(clear(&data, who));
        assert!(clear(&data, who), "なければ、済んでいる");
        assert!(!own.exists());
        assert!(outside.join("本物").exists());
        let kept = data.sky().join("run").join(other.to_string());
        assert!(kept.join("深い/所/固い").exists());

        // 会話のフォルダ自身がリンクなら、リンクだけを外す
        link(&outside, &own);
        assert!(clear(&data, who) && outside.join("本物").exists());
        // `scratch` がよそを指していれば、消さずに、残っていると答える
        let scratch = data.sky().join("scratch");
        fs::rename(&scratch, dir.path().join("元")).unwrap();
        fs::create_dir_all(outside.join(who.to_string())).unwrap();
        link(&outside, &scratch);
        assert!(!clear(&data, who) && outside.join(who.to_string()).exists());
        let moved = dir.path().join("元").join(other.to_string());
        assert!(clear(&data, other) && !kept.exists() && moved.exists());
    }

    fn link(to: &Path, at: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, at).unwrap();
        #[cfg(windows)]
        {
            let mut make = std::process::Command::new("cmd");
            make.args(["/C", "mklink", "/J"]).arg(at).arg(to);
            acz_os_platform::configure_background(&mut make);
            assert!(make.output().unwrap().status.success());
        }
    }
}
