//! 規則が、DB、時刻、ファイル、プロセス、環境変数に触れないことを守る。
//!
//! `std` を使うとビルドが通らない（`no_std`）。ここでは、その守りが外されていないことを確かめる。

/// 製品の依存として許すもの。増やすときは、入出力をしないことを確かめてから足す。
const ALLOWED: &[&str] = &[];

#[test]
fn dependencies_are_only_the_allowed_ones() {
    let manifest = include_str!("../Cargo.toml");
    let mut section = "";
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line;
            assert!(
                !section.contains("build-dependencies") && !section.starts_with("[dependencies."),
                "依存は [dependencies] にまとめて書く: {section}"
            );
        } else if section.contains("dependencies")
            && section != "[dev-dependencies]"
            && let Some((name, _)) = line.split_once(['=', '.'])
            && !line.starts_with('#')
        {
            assert!(ALLOWED.contains(&name.trim()), "許していない依存: {name}");
        }
    }
}

#[test]
fn sources_keep_no_std() {
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    let mut seen = 0;
    for entry in std::fs::read_dir(src).unwrap() {
        let path = entry.unwrap().path();
        assert!(path.is_file(), "フォルダを足したら、この試験も中まで見る");
        let text = std::fs::read_to_string(&path).unwrap();
        for line in text.lines().filter(|l| !l.trim_start().starts_with("//")) {
            for bad in ["extern crate std", "std::", "env!", "include_"] {
                assert!(!line.contains(bad), "{}: {line}", path.display());
            }
        }
        seen += 1;
    }
    assert!(seen > 0);
    let lib = include_str!("../src/lib.rs");
    assert!(lib.contains("\n#![no_std]\n") && lib.contains("\n#![forbid(unsafe_code)]\n"));
}
