use std::env;
use std::ffi::OsStr;
use std::path::PathBuf;

/// 起動時の PATH を優先し、インストール済みの開発ツールを子プロセスだけに補う。
pub fn agent_search_path() -> Option<String> {
    let path = env::var_os("PATH")?;
    let cargo = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join(".cargo")))
        .map(|root| root.join("bin"));
    let resources = super::find_app_package_location("OpenAI.Codex")
        .map(|root| root.join("app").join("resources"));
    extend_path(&path, [(cargo, "cargo"), (resources, "rg")])
}

fn extend_path(
    path: &OsStr,
    tools: impl IntoIterator<Item = (Option<PathBuf>, &'static str)>,
) -> Option<String> {
    let mut dirs: Vec<_> = env::split_paths(path).collect();
    let original = dirs.len();
    for (dir, tool) in tools {
        let Some(dir) = dir else { continue };
        let exe = format!("{tool}{}", env::consts::EXE_SUFFIX);
        if dir.is_absolute()
            && dir.join(&exe).is_file()
            && !dirs
                .iter()
                .any(|d| d.is_absolute() && d.join(&exe).is_file())
        {
            dirs.push(dir);
        }
    }
    if dirs.len() == original {
        return None;
    }
    env::join_paths(dirs).ok()?.into_string().ok()
}

#[test]
fn keeps_precedence_and_skips_missing_or_relative_directories() {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    for dir in [&first, &second] {
        std::fs::create_dir(dir).unwrap();
        std::fs::write(dir.join(format!("rg{}", env::consts::EXE_SUFFIX)), []).unwrap();
    }
    let path = first.as_os_str();
    assert_eq!(
        extend_path(
            path,
            [
                (Some(second.clone()), "rg"),
                (Some(second.clone()), "missing"),
                (Some(".".into()), "rg")
            ]
        ),
        None
    );
    let base = temp.path().as_os_str();
    let result = extend_path(base, [(Some(first.clone()), "rg"), (Some(second), "rg")]).unwrap();
    assert_eq!(
        env::split_paths(&result).collect::<Vec<_>>(),
        [temp.path(), first.as_path()]
    );
}
