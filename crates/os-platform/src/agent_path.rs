use std::env;
use std::ffi::OsStr;
use std::path::PathBuf;

/// 起動時の PATH を優先し、インストール済みの開発ツールを子プロセスだけに補う。
pub fn agent_search_path() -> Option<String> {
    let path = env::var_os("PATH")?;
    let cargo = || {
        let home = env::var_os("CARGO_HOME").map(PathBuf::from);
        let home = home.or_else(|| env::home_dir().map(|home| home.join(".cargo")));
        home.map(|root| root.join("bin"))
    };
    // OSに問い合わせるので、数秒かかることがある
    let resources = || {
        let app = super::find_app_package_location("OpenAI.Codex");
        app.map(|root| root.join("app").join("resources"))
    };
    extend_path(&path, &[(&cargo, "cargo"), (&resources, "rg")])
}

type Find<'a> = &'a dyn Fn() -> Option<PathBuf>;

/// もう `path` にあるものは、探さない。
fn extend_path(path: &OsStr, tools: &[(Find<'_>, &str)]) -> Option<String> {
    let mut dirs: Vec<_> = env::split_paths(path).collect();
    let original = dirs.len();
    for (find, tool) in tools {
        let exe = format!("{tool}{}", env::consts::EXE_SUFFIX);
        let has = |dir: &PathBuf| dir.is_absolute() && dir.join(&exe).is_file();
        if !dirs.iter().any(has) {
            dirs.extend(find().filter(has));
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
            &[
                (&|| panic!("もうあるものを探した"), "rg"),
                (&|| Some(second.clone()), "missing"),
                (&|| Some(".".into()), "other")
            ]
        ),
        None
    );
    let base = temp.path().as_os_str();
    let result = extend_path(
        base,
        &[
            (&|| Some(first.clone()), "rg"),
            (&|| Some(second.clone()), "rg"),
        ],
    )
    .unwrap();
    assert_eq!(
        env::split_paths(&result).collect::<Vec<_>>(),
        [temp.path(), first.as_path()]
    );
}
