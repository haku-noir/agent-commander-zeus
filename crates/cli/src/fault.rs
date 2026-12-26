//! 内部の異常でも、答えのないまま終わらせない。`--json` で呼んだ側は、標準出力が空だと、何が起きたか分からない。

use std::io::Write;
use std::panic::{AssertUnwindSafe, PanicHookInfo, catch_unwind, set_hook};
use std::path::Path;
use std::process::ExitCode;

use crate::reply::{SPACE, denied};
use crate::terminal::Refused;

const SAY: &str = "内部の異常で終わった。変える操作なら、標準エラーの `op:` の番号を `--op` に付けて送り直すと、一度だけ行う";

/// 起きた所だけを書く。異常の文には、渡された文章や、データの中身が混じり得る。
fn tell(info: &PanicHookInfo<'_>) {
    let at = info.location().map(|at| {
        let file = Path::new(at.file()).file_name().unwrap_or_default();
        format!("（{}:{}）", file.to_string_lossy(), at.line())
    });
    let at = at.unwrap_or_default();
    let _ = writeln!(std::io::stderr(), "内部の異常{at}");
}

/// このプロセスの異常の文を出さず、起きた所だけを書く。サーバーは、初めに呼ぶ
pub fn quiet_panics() {
    set_hook(Box::new(tell));
}

/// `run` を行う。異常に終わったら、`internal` で断る。
pub fn guarded(args: &[String], run: impl FnOnce() -> ExitCode) -> ExitCode {
    quiet_panics();
    if let Ok(done) = catch_unwind(AssertUnwindSafe(run)) {
        return done;
    }
    let why = Refused("internal", SAY.into());
    let exit = why.exit();
    // 標準出力へ書けないための異常もあるので、ここでは、書けなくても異常にしない
    let _ = writeln!(std::io::stderr(), "internal: {SAY}");
    if args.iter().any(|arg| arg == "--json") {
        let answer = denied(Some(SPACE), &why.into());
        let _ = writeln!(std::io::stdout(), "{answer}");
    }
    exit.into()
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    const CHILD: &str = "ACZ_TEST_FAULT";

    #[test]
    fn child() {
        if std::env::var_os(CHILD).is_some() {
            let _ = guarded(&["--json".into()], || panic!("架空の秘密"));
        }
    }

    /// 答えは一つの断りになり、異常の文は、どこにも出ない
    #[test]
    fn a_fault_is_answered_without_its_words() {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "fault::tests::child", "--nocapture"]);
        let out = command.env(CHILD, "1").output().unwrap();
        let (told, erred) = (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        let answer = told.lines().find_map(|line| {
            let at = line.find('{')?;
            serde_json::from_str::<serde_json::Value>(&line[at..]).ok()
        });
        let answer = answer.unwrap_or_else(|| panic!("{told}"));
        assert_eq!(answer["error"]["code"], "internal");
        assert!(erred.contains("fault.rs:"), "{erred}");
        assert!(!told.contains("架空の秘密") && !erred.contains("架空の秘密"));
    }
}
