//! 試験で、本物の `claude`、`codex`、`agy` の代わりに動く偽の CLI。
//!
//! 環境変数 [`SCRIPT_ENV`] があれば、その台本（JSON Lines）のとおりに動く。なければ、指示の
//! 中の `scenario:<名前>` で振る舞いを選ぶ。本物のプロバイダも、外部のサービスも呼ばない。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

pub mod harness;
mod scenario;
mod script;

/// 台本の場所。
pub const SCRIPT_ENV: &str = "ACZ_FAKE_SCRIPT";
/// 記録を置くフォルダ。指定しなければ、台本の場所に `.records` を付けたもの。
pub const RECORD_ENV: &str = "ACZ_FAKE_RECORD_DIR";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Codex,
    Acp,
}

/// 偽の CLI の本体。
pub fn run(provider: Provider) {
    // 利用枠を読むための `usage` は、台本に関係なく同じ答えを返す。
    let usage = std::env::args().nth(1).as_deref() == Some("usage");
    match std::env::var_os(SCRIPT_ENV).filter(|path| !path.is_empty() && !usage) {
        Some(path) => script::run(provider, Path::new(&path)),
        None => match provider {
            Provider::Claude => scenario::claude::run(),
            Provider::Codex => scenario::codex::run(),
            Provider::Acp => scenario::acp::run(),
        },
    }
}

/// この下のソースの、いちばん新しい更新時刻。
fn newest_source(dir: &Path) -> Option<SystemTime> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                return newest_source(&path);
            }
            entry.metadata().ok()?.modified().ok()
        })
        .max()
}

/// ほかのクレートの試験から、偽の CLI の実行ファイルの場所を得る。
///
/// `cargo test --workspace` では先に作られている。クレートを一つだけ試すときのように、
/// 無いか古ければ、ここで作る。
pub fn binary(name: &str) -> String {
    static CHECK: Mutex<()> = Mutex::new(());
    let _one = CHECK.lock().unwrap_or_else(|p| p.into_inner());

    // 試験の実行ファイルは `<target>/<profile>/deps/` にある。
    let test = std::env::current_exe().expect("試験の実行ファイルの場所");
    let profile = test.parent().and_then(Path::parent).expect("target の下");
    let path: PathBuf = profile.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let source = newest_source(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
    let built = path.metadata().and_then(|m| m.modified()).ok();
    if built.is_none() || built < source {
        let mut cargo = std::process::Command::new(env!("CARGO"));
        cargo
            .args(["build", "-p", env!("CARGO_PKG_NAME"), "--bins"])
            .arg("--target-dir")
            .arg(profile.parent().expect("target"))
            .current_dir(env!("CARGO_MANIFEST_DIR"));
        if profile.ends_with("release") {
            cargo.arg("--release");
        }
        let status = cargo.status().expect("cargo を起動する");
        assert!(status.success(), "偽のプロバイダを作れませんでした");
    }
    path.to_string_lossy().into_owned()
}
