//! 役割プロファイルの、段を重ねた解決の試験。

use std::collections::BTreeMap;
use std::path::PathBuf;

use acz_server::profiles::ProfileSource;
use acz_server::{Profile, ServerConfig};

fn profile(provider: &str) -> Profile {
    Profile {
        provider: Some(provider.into()),
        ..Profile::default()
    }
}

#[test]
fn the_config_accepts_a_profiles_file_and_fallbacks() {
    let config = ServerConfig::from_toml(
        r#"
profiles_file = "model-profiles.toml"

[profiles.reviewer]
provider = "agy"
fallback = ["codex:default"]
"#,
    )
    .unwrap();
    assert_eq!(
        config.profiles_file,
        Some(PathBuf::from("model-profiles.toml"))
    );
    assert_eq!(
        config.profiles["reviewer"].fallback.as_deref(),
        Some(&["codex:default".to_string()][..])
    );
}

#[test]
fn profiles_are_layered_from_the_config_the_global_file_and_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let global = dir.path().join("model-profiles.toml");
    std::fs::write(
        &global,
        r#"
[profiles.implementer]
provider = "codex"
model = "global-model"
effort = "medium"
fallback = ["claude:sonnet"]

[profiles.reviewer]
provider = "agy"
model = "review-model"
"#,
    )
    .unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(project.join(".acz")).unwrap();
    std::fs::write(
        project.join(".acz").join("profiles.toml"),
        r#"
[profiles.implementer]
model = "project-model"

[profiles.local_only]
provider = "claude"
"#,
    )
    .unwrap();
    // サーバーの設定に書いた分。ファイルに無い役割は、そのまま残る。
    let base = BTreeMap::from([
        (
            "implementer".to_string(),
            Profile {
                provider: Some("claude".into()),
                model: Some("config-model".into()),
                effort: Some("low".into()),
                ..Profile::default()
            },
        ),
        ("legacy".to_string(), profile("claude")),
    ]);
    let source = ProfileSource::new(base.clone(), Some(global.clone()));

    // プロジェクトを指定しなければ、設定に全体のファイルを重ねたもの。
    let global_only = source.resolve(None);
    let implementer = &global_only.profiles["implementer"];
    assert_eq!(implementer.provider.as_deref(), Some("codex"));
    assert_eq!(implementer.model.as_deref(), Some("global-model"));
    assert_eq!(implementer.effort.as_deref(), Some("medium"));
    assert_eq!(
        global_only.profiles["legacy"].provider.as_deref(),
        Some("claude")
    );
    assert!(!global_only.profiles.contains_key("local_only"));

    // プロジェクトの上書きは、書かれた欄だけを変える。
    let layered = source.resolve(Some(&project));
    let implementer = &layered.profiles["implementer"];
    assert_eq!(implementer.provider.as_deref(), Some("codex"));
    assert_eq!(implementer.model.as_deref(), Some("project-model"));
    assert_eq!(implementer.effort.as_deref(), Some("medium"));
    assert_eq!(
        implementer.fallback.as_deref(),
        Some(&["claude:sonnet".to_string()][..])
    );
    assert_eq!(
        layered.profiles["reviewer"].model.as_deref(),
        Some("review-model")
    );
    assert_eq!(
        layered.profiles["local_only"].provider.as_deref(),
        Some("claude")
    );
    assert!(layered.warnings.is_empty());

    // ファイルが無ければ、設定の分だけで動く（これまでの書き方のまま使える）。
    let config_only = ProfileSource::new(base, None).resolve(Some(dir.path()));
    assert_eq!(
        config_only.profiles["implementer"].model.as_deref(),
        Some("config-model")
    );
    assert!(config_only.warnings.is_empty());

    // 読めないファイルは、丸ごと使わずに、知らせる。
    std::fs::write(&global, "profiles = [壊れている").unwrap();
    let broken = source.resolve(Some(&project));
    assert_eq!(broken.warnings.len(), 1, "{:?}", broken.warnings);
    assert_eq!(
        broken.profiles["implementer"].provider.as_deref(),
        Some("claude")
    );
    assert_eq!(
        broken.profiles["implementer"].model.as_deref(),
        Some("project-model")
    );
}
