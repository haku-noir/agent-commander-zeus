//! 起動する実行ファイルを決める。

use std::path::PathBuf;

use acz_provider_traits::ProviderError;

/// Windows のアプリのパッケージの名前と、その中の実行ファイルの場所。
const APP_PACKAGE: &str = "OpenAI.Codex";
const APP_PACKAGE_EXECUTABLE: &[&str] = &["app", "resources", "codex.exe"];

pub(super) fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        dir.join(name).is_file()
            || dir
                .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
                .is_file()
    })
}

/// 設定に書かれていればそれを使う。無ければ PATH の `codex`、それも無ければ、アプリの
/// パッケージの中の実行ファイルを探す（`find_package` はパッケージの置き場所を返す関数）。
pub(super) fn resolve_program(
    set: Option<&str>,
    codex_on_path: bool,
    find_package: impl FnOnce(&str) -> Option<PathBuf>,
) -> Result<String, ProviderError> {
    if let Some(program) = set {
        return Ok(program.into());
    }
    if codex_on_path {
        return Ok("codex".into());
    }
    let packaged = find_package(APP_PACKAGE).map(|root| {
        APP_PACKAGE_EXECUTABLE
            .iter()
            .fold(root, |path, part| path.join(part))
    });
    match packaged {
        Some(path) if path.is_file() => Ok(path.to_string_lossy().into_owned()),
        _ => Err(ProviderError::Spawn(
            "codex の実行ファイルが見つかりません。設定で場所を指定してください".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_is_resolved_in_a_fixed_order() {
        let never = |_: &str| -> Option<PathBuf> { panic!("設定があれば探さない") };
        assert_eq!(
            resolve_program(Some("custom-codex"), true, never).unwrap(),
            "custom-codex"
        );

        assert_eq!(resolve_program(None, true, |_| None).unwrap(), "codex");

        // PATH に無ければ、アプリのパッケージの中を探す。
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("app").join("resources");
        std::fs::create_dir_all(&executable).unwrap();
        std::fs::write(executable.join("codex.exe"), "").unwrap();
        let found = resolve_program(None, false, |name| {
            assert_eq!(name, "OpenAI.Codex");
            Some(dir.path().to_path_buf())
        })
        .unwrap();
        assert!(found.ends_with("codex.exe"), "{found}");

        let empty = tempfile::tempdir().unwrap();
        assert!(resolve_program(None, false, |_| Some(empty.path().to_path_buf())).is_err());
        assert!(resolve_program(None, false, |_| None).is_err());
    }
}
