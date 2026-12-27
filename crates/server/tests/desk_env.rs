//! エージェントのプロセスに渡す環境変数（11章）。

mod common;

use acz_fake_provider::harness::Script;
use acz_server::desk::env::{Withheld, pick};
use common::live::{House, Kind};

fn vars(all: &[(&str, &str)]) -> Vec<(String, String)> {
    all.iter()
        .map(|(n, v)| (n.to_string(), v.to_string()))
        .collect()
}

/// 試験の土台が、偽の `ssh` を置かない試験を、PCの外へ出さない。
#[test]
fn a_house_without_a_stand_in_cannot_reach_out_by_ssh() {
    let house = House::empty(Kind::Claude, &Script::new(), "");
    assert_eq!(house.git_setting("core.sshCommand"), "false");
}

#[test]
fn only_what_is_listed_is_handed_over() {
    let key = ["ghp_", &"a1".repeat(18)].concat();
    let all = vars(&[
        ("Path", "a;b"),
        ("SYSTEMROOT", "w"),
        ("ProgramFiles(x86)", "p"),
        ("CARGO_HOME", "c"),
        ("RUSTFLAGS", "-Dwarnings"),
        ("LC_ALL", "ja_JP.UTF-8"),
        ("https_proxy", "http://proxy.example.test:8080"),
        ("GIT_AUTHOR_NAME", "架空の人"),
        ("=C:", "x"),
        // 一覧にない
        ("DATABASE_URL", "db://reader:open-sesame@db.example.test/x"),
        ("GOOGLE_CLOUD_PROJECT", "made-up"),
        ("GIT_DIR", "x"),
        // 一覧にあっても、鍵らしい名前と、鍵の入った値
        ("CARGO_REGISTRY_TOKEN", "x"),
        ("NPM_CONFIG__AUTH", "x"),
        ("NODE_OPTIONS", &format!("--token={key}")),
        (
            "HTTP_PROXY",
            "http://someone:open-sesame@proxy.example.test",
        ),
        (
            "PIP_INDEX_URL",
            "https://made-up-user@pkg.example.test/simple",
        ),
        // ACZが決めるもの
        ("ACZ_TOKEN", "x"),
        ("wmh_actor", "x"),
        ("GIT_CONFIG_COUNT", "1"),
    ]);
    let picked = pick(all, &[]);
    let names: Vec<&str> = picked.vars.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "CARGO_HOME",
            "GIT_AUTHOR_NAME",
            "LC_ALL",
            "Path",
            "ProgramFiles(x86)",
            "RUSTFLAGS",
            "SYSTEMROOT",
            "https_proxy"
        ]
    );
    use Withheld::*;
    let why = |name: &str| picked.withheld.iter().find(|(n, _)| n == name).unwrap().1;
    for (name, want) in [
        ("DATABASE_URL", NotListed),
        ("GOOGLE_CLOUD_PROJECT", NotListed),
        ("GIT_DIR", NotListed),
        ("CARGO_REGISTRY_TOKEN", SecretName),
        ("NPM_CONFIG__AUTH", SecretName),
        ("NODE_OPTIONS", SecretValue),
        ("HTTP_PROXY", SecretValue),
        ("PIP_INDEX_URL", SecretValue),
        ("ACZ_TOKEN", Ours),
        ("wmh_actor", Ours),
        ("GIT_CONFIG_COUNT", Ours),
    ] {
        assert_eq!(why(name), want, "{name}");
    }
    assert_eq!(picked.withheld.len(), 11);
    // 渡さなかったものの値も、渡したものの値も、出さない
    let shown = format!(
        "{picked:?}{}",
        serde_json::to_string(&picked.withheld).unwrap()
    );
    for value in ["open-sesame", key.as_str(), "架空の人"] {
        assert!(!shown.contains(value), "{shown}");
    }
}

/// 利用者が名指ししたものは渡す。ACZが決めるものだけは、名指ししても渡さない
#[test]
fn the_person_can_add_names() {
    let all = vars(&[
        ("MY_TOOL_KEY", "x"),
        ("MY_HOME", "y"),
        ("ACZ_TOKEN", "z"),
        ("OTHER", "o"),
    ]);
    let added = ["my_tool_key", "MY_HOME", "ACZ_TOKEN"].map(String::from);
    let picked = pick(all, &added);
    assert_eq!(picked.vars, vars(&[("MY_HOME", "y"), ("MY_TOOL_KEY", "x")]));
    let left = [
        ("ACZ_TOKEN", Withheld::Ours),
        ("OTHER", Withheld::NotListed),
    ];
    assert_eq!(picked.withheld, left.map(|(n, w)| (n.to_string(), w)));
}
