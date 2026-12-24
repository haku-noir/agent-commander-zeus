//! エージェントのプロセスに渡す環境変数と、仲介役が本当に働くかの確かめ。

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use acz_os_platform::configure_background;
use acz_store::DataRoot;
use acz_workspace_git::has_hook;

/// `helper` は、`git-remote-acz` の絶対の場所。Gitが名前で探すので、`PATH` の先頭にも、そのフォルダを置く。
///
/// 送り先の読み替えの接頭辞は、空にする。`https://` などを書くと、合った分が消えて、元の送り先が分からなくなる。
pub fn agent_environment(helper: &Path) -> Vec<(String, String)> {
    // Gitは、シェルを通してフックを動かす。
    let helper = helper.to_string_lossy().replace('\\', "/");
    let command = format!("'{}' --hook", helper.replace('\'', r"'\''"));
    let settings = [
        ("url.acz::.pushInsteadOf", String::new()),
        ("hook.acz.event", "pre-push".into()),
        ("hook.acz.command", command),
    ];
    let mut all = vec![
        ("GIT_CONFIG_COUNT".to_string(), settings.len().to_string()),
        // 確認の前に、Git LFSが実体を送らないようにする。
        ("GIT_LFS_SKIP_PUSH".to_string(), "1".to_string()),
    ];
    for (at, (name, value)) in settings.into_iter().enumerate() {
        all.push((format!("GIT_CONFIG_KEY_{at}"), name.into()));
        all.push((format!("GIT_CONFIG_VALUE_{at}"), value));
    }
    all
}

/// このPCで働くもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Equipment {
    /// `git-remote-acz` が動く。働かなければ、pushを実行の段階で尋ねる（`EvalContext::push_broker` を偽にする）。
    pub helper: bool,
    /// 送る直前のフックも動く。働かなければ、`pushurl` のあるリポジトリのpushを受けられない。
    pub hook: bool,
}

/// サーバーを始めるときに、一度だけ確かめる。どこにも通信しない。
pub fn check_equipment(data: &DataRoot, helper: &Path) -> Equipment {
    let room = data.sky().join("push").join("equipment.git");
    Equipment {
        helper: answers(helper),
        hook: has_hook(&room, &agent_environment(helper), "pre-push", "acz"),
    }
}

fn answers(helper: &Path) -> bool {
    let mut command = Command::new(helper);
    command
        .args(["check", "check"])
        .env("GIT_DIR", ".")
        // 何も尋ねずに終わるので、つながらない所でよい。
        .env("ACZ_URL", "http://127.0.0.1:1")
        .env("ACZ_TOKEN", "check")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    configure_background(&mut command);
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    let asked = child.stdin.take();
    let asked = asked.map(|mut input| input.write_all(b"capabilities\n\n"));
    let told = child.wait_with_output();
    matches!(asked, Some(Ok(())))
        && told.is_ok_and(|told| told.status.success() && told.stdout == b"option\npush\n\n")
}
