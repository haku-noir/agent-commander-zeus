//! 試験で、本物の `claude`、`codex`、`agy` の代わりに動く偽の CLI。
//!
//! 環境変数 [`SCRIPT_ENV`] の台本（JSON Lines）か、作業フォルダの [`SCRIPT_FILE`] のとおりに動く。
//! どちらもなければ、わけを示して終わる。本物のプロバイダも、外部のサービスも呼ばない。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

pub mod about;
pub mod harness;
pub mod peer;
mod script;

/// 台本の場所。
pub const SCRIPT_ENV: &str = "ACZ_FAKE_SCRIPT";
/// 環境変数がなければ、今いるフォルダの、この名前の台本を使う。環境変数を選んで渡すサーバーから起動されるときは、
/// 作業フォルダに置く。
pub const SCRIPT_FILE: &str = "fake-cli.jsonl";
/// 記録を置くフォルダ。指定しなければ、台本の場所に `.records` を付けたもの。
pub const RECORD_ENV: &str = "ACZ_FAKE_RECORD_DIR";
/// 会話の番号を決めておくときの頭。`<頭>-<何回目に開いたか>` になる。指定しなければ、ほかのどの会話とも重ならない
/// 番号を付ける。
pub const SESSION_ENV: &str = "ACZ_FAKE_SESSION";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Codex,
    Acp,
}

/// 偽の CLI の本体。
pub fn run(provider: Provider) {
    // agy の利用枠を読むための `usage` は、台本に関係なく同じ答えを返す。
    if provider == Provider::Acp && std::env::args().nth(1).as_deref() == Some("usage") {
        return script::print_usage();
    }
    if let Some(exit) = about::answer(provider) {
        std::process::exit(exit);
    }
    // 場所を変えても、記録の置き場所が替わらないようにする
    let here = std::env::current_dir().map(|dir| dir.join(SCRIPT_FILE));
    let here = here.ok().filter(|script| script.is_file());
    let script = std::env::var_os(SCRIPT_ENV).or(here.map(Into::into));
    match script.filter(|path| !path.is_empty()) {
        Some(path) => script::run(provider, Path::new(&path)),
        None => {
            eprintln!(
                "台本がありません。環境変数 {SCRIPT_ENV} で場所を渡すか、作業フォルダに {SCRIPT_FILE} を置いてください"
            );
            std::process::exit(2);
        }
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

/// 試験の実行ファイルは `<target>/<profile>/deps/` にある。`<target>` と `<target>/<profile>` を返す。
/// `<target>` には、cargo が印のファイルを置く。
fn output_of(test: &Path) -> Option<(&Path, &Path)> {
    let deps = test.parent().filter(|dir| dir.ends_with("deps"))?;
    let profile = deps.parent()?;
    let target = profile.parent()?;
    let marked = target.join("CACHEDIR.TAG").is_file();
    marked.then_some((target, profile))
}

/// ほかのクレートの試験から、偽の CLI の実行ファイルの場所を得る。
///
/// `cargo test --workspace` では先に作られている。クレートを一つだけ試すときのように、
/// 無いか古ければ、ここで作る。
///
/// 試験の実行ファイルを別の場所に写して動かすと落ちる。写した先の親を出力先とみなして作り始めると、関係のない
/// フォルダを汚し、`rustup` が共用の道具を入れ替えることがある。
pub fn binary(name: &str) -> String {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    binary_of(env!("CARGO_PKG_NAME"), package, name)
}

/// 同じワークスペースの、別のクレート（`package`、その場所が `folder`）の実行ファイル。
pub fn binary_of(package: &str, folder: &Path, name: &str) -> String {
    static CHECK: Mutex<()> = Mutex::new(());
    let _one = CHECK.lock().unwrap_or_else(|p| p.into_inner());

    let test = std::env::current_exe().expect("試験の実行ファイルの場所");
    let (target, profile) = output_of(&test)
        .unwrap_or_else(|| panic!("cargo の出力先でない所で動いている: {}", test.display()));
    let path: PathBuf = profile.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let source = newest_source(&folder.join("src"));
    let built = path.metadata().and_then(|m| m.modified()).ok();
    if built.is_none() || built < source {
        let mut cargo = std::process::Command::new(env!("CARGO"));
        cargo
            .args(["build", "-p", package, "--bins"])
            .arg("--target-dir")
            .arg(target)
            .current_dir(folder);
        if profile.ends_with("release") {
            cargo.arg("--release");
        }
        let status = cargo.status().expect("cargo を起動する");
        assert!(status.success(), "{package} を作れませんでした");
    }
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_cargos_own_output_is_built_into() {
        let own = std::env::current_exe().unwrap();
        assert!(output_of(&own).is_some());
        let dir = tempfile::tempdir().unwrap();
        let copied = dir.path().join("scratch/mine/test.exe");
        assert_eq!(output_of(&copied), None);
        let looks_alike = dir.path().join("debug/deps/test.exe");
        assert_eq!(output_of(&looks_alike), None);
        std::fs::write(dir.path().join("CACHEDIR.TAG"), "").unwrap();
        assert!(output_of(&looks_alike).is_some());
        assert_eq!(output_of(&copied), None);
    }
}
