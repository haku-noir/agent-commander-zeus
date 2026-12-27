//! 場所と設定。どれも引数だけで決まり、環境やOSの場所には触れない。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use acz_store::{
    ConfigError, DataRoot, Given, Held, Origin, OsPlaces, Settings, claim_cosmos, holds, locate,
    settings,
};
use tempfile::TempDir;

struct Scene {
    dir: TempDir,
    given: Given,
}

/// すべての元に、違う場所を渡した状態
fn scene() -> Scene {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| Some(dir.path().join(name));
    let given = Given {
        data_argument: at("argument"),
        data_environment: at("environment"),
        config_environment: at("config"),
        os: OsPlaces {
            data: at("os-data"),
            config: at("os-config"),
        },
    };
    fs::create_dir(dir.path().join("config")).unwrap();
    fs::create_dir(dir.path().join("os-config")).unwrap();
    Scene { dir, given }
}

impl Scene {
    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.at(name), text).unwrap();
    }

    fn data(&self) -> (PathBuf, Origin) {
        let data = locate(&self.given).unwrap().data;
        (data.at.path().to_owned(), data.origin)
    }

    fn cosmos(&self, folder: &str, root: &Path) {
        let root = toml::Value::from(root.to_str().unwrap());
        self.write(
            &format!("{folder}/cosmos.toml"),
            &format!("later = 1\ndata_root = {root}\n"),
        );
    }

    fn settings(&self, text: &str) -> Result<Settings, ConfigError> {
        self.write("config/acz.toml", text);
        settings(&self.at("config"))
    }
}

#[test]
fn the_data_root_is_looked_for_in_order() {
    let mut s = scene();
    s.cosmos("config", &s.at("cosmos"));
    assert_eq!(s.data(), (s.at("argument"), Origin::Argument));
    s.given.data_argument = None;
    assert_eq!(s.data(), (s.at("environment"), Origin::Environment));
    s.given.data_environment = None;
    assert_eq!(s.data(), (s.at("cosmos"), Origin::CosmosFile));
    fs::remove_file(s.at("config/cosmos.toml")).unwrap();
    assert_eq!(s.data(), (s.at("os-data"), Origin::Os));
    s.given.os.data = None;
    let error = locate(&s.given).unwrap_err();
    assert!(matches!(error, ConfigError::NoPlace(_)));
    assert_eq!(error.code(), "invalid_input");
}

#[test]
fn cosmos_toml_is_read_from_the_chosen_config_folder() {
    let mut s = scene();
    (s.given.data_argument, s.given.data_environment) = (None, None);
    s.cosmos("os-config", &s.at("cosmos"));
    // ACZ_CONFIG で替えたら、OSの場所の cosmos.toml は使わない
    assert_eq!(s.data(), (s.at("os-data"), Origin::Os));
    s.given.config_environment = None;
    assert_eq!(s.data(), (s.at("cosmos"), Origin::CosmosFile));
    let config = locate(&s.given).unwrap().config;
    assert_eq!((config.at, config.origin), (s.at("os-config"), Origin::Os));
}

#[test]
fn a_doubtful_place_is_refused_instead_of_falling_through() {
    for bad in ["", "relative/place"] {
        let mut s = scene();
        s.given.data_argument = Some(bad.into());
        let error = locate(&s.given).unwrap_err();
        assert!(matches!(error, ConfigError::NotAbsolute(_)), "{bad:?}");
        let mut s = scene();
        s.given.config_environment = Some(bad.into());
        let error = locate(&s.given).unwrap_err();
        assert!(matches!(error, ConfigError::NotAbsolute(_)), "{bad:?}");
    }
    for text in [
        "",
        "other = 1",
        "data_root = 3",
        "data_root = 'relative'",
        "data_root =",
    ] {
        let mut s = scene();
        (s.given.data_argument, s.given.data_environment) = (None, None);
        s.write("config/cosmos.toml", text);
        assert_eq!(
            locate(&s.given).unwrap_err().code(),
            "invalid_input",
            "{text:?}"
        );
    }
    // ファイルがあるのに読めないときも、OSの場所へ進まない
    let mut s = scene();
    (s.given.data_argument, s.given.data_environment) = (None, None);
    fs::create_dir(s.at("config/cosmos.toml")).unwrap();
    assert_eq!(locate(&s.given).unwrap_err().code(), "unavailable");
}

#[test]
fn settings_start_from_the_first_values() {
    let s = scene();
    let first = settings(&s.at("config")).unwrap();
    assert_eq!(first, Settings::default());
    assert_eq!(first.port, 4420);
    assert_eq!(first.programs.wmh, None);
    assert_eq!(first.intervals.changes_viewing, Duration::from_secs(20));
    assert_eq!(first.intervals.changes_waiting, Duration::from_secs(60));
    assert_eq!(first.intervals.call_timeout, Duration::from_secs(10));
    assert_eq!(first.intervals.prepare_wait, Duration::from_secs(2));
    assert_eq!(first.intervals.rescan, Duration::from_secs(5));
    assert_eq!(first.deadlines.push_grant, Duration::from_secs(4 * 3600));
    let process = first.process;
    let seconds = [
        process.save_output,
        process.prepare_limit,
        process.stop_limit,
        process.exit_limit,
        process.keep_after_answer,
        process.close_unused,
        process.close_unknown,
        process.planned_stop,
    ];
    assert_eq!(
        seconds.map(|d| d.as_secs()),
        [1, 300, 15, 30, 10, 600, 86400, 600]
    );
    let push = first.push;
    let waits = [
        push.ask_remote,
        push.wait_scan,
        push.wait_send,
        push.send_limit,
    ];
    assert_eq!(waits.map(|d| d.as_secs()), [10, 20, 60, 600]);
    let sizes = [
        push.scans_at_once,
        push.file_mb,
        push.total_mb,
        push.read_mb,
    ];
    assert_eq!(sizes, [2, 5, 50, 2048]);
}

/// 断ったわけから、どの項目の、どの値が違うかが分かる
#[test]
fn a_refusal_names_the_item_and_its_value() {
    let s = scene();
    for (text, wanted) in [
        (
            "save_output_seconds = 0",
            &["save_output_seconds = 0", "0.05から60"][..],
        ),
        ("save_output_seconds = 61", &["save_output_seconds = 61"]),
        (
            "prepare_limit_seconds = 0.5",
            &["prepare_limit_seconds = 0.5", "1から3600"],
        ),
        (
            "stop_limit_seconds = 10",
            &["stop_limit_seconds = 10", "11から600"],
        ),
        ("exit_limit_seconds = 3601", &["exit_limit_seconds = 3601"]),
        (
            "keep_after_answer_seconds = 0",
            &["keep_after_answer_seconds = 0"],
        ),
        (
            "close_unused_seconds = 604801",
            &["close_unused_seconds = 604801"],
        ),
        (
            "planned_stop_seconds = -1",
            &["planned_stop_seconds = -1", "0から86400"],
        ),
        (
            "close_unknown_seconds = 604801",
            &["close_unknown_seconds = 604801"],
        ),
        (
            "close_unknown_seconds = 599",
            &[
                "close_unknown_seconds（599）",
                "close_unused_seconds（600）",
            ],
        ),
        (
            "planned_stop_seconds = '1分'",
            &["planned_stop_seconds = '1分'"],
        ),
        ("planned_stop = 1", &["planned_stop"]),
        (
            "keep_after_answer_seconds = 60\nclose_unused_seconds = 30",
            &[
                "close_unused_seconds（30）",
                "keep_after_answer_seconds（60）",
            ],
        ),
    ] {
        let error = s.settings(&format!("[process]\n{text}")).expect_err(text);
        let shown = error.to_string();
        for part in wanted {
            assert!(shown.contains(part), "{text}: {shown}");
        }
    }
    let read = s.settings("[process]\nplanned_stop_seconds = 0\nclose_unused_seconds = 10");
    assert_eq!(read.unwrap().process.planned_stop, Duration::ZERO);
}

#[test]
fn written_settings_replace_only_themselves() {
    let s = scene();
    let wmh = toml::Value::from(s.at("wmh").to_str().unwrap());
    let read = s
        .settings(&format!(
            "\u{feff}port = 5000\n[programs]\nwmh = {wmh}\n[intervals]\nrescan_seconds = 0.1\n\
             call_timeout_seconds = 3\n[deadlines]\npush_grant_seconds = 1\n\
             [push]\nfile_mb = 8\n[worktrees]\nroot = {wmh}\n"
        ))
        .unwrap();
    let mut wanted = Settings {
        port: 5000,
        ..Settings::default()
    };
    wanted.programs.wmh = Some(s.at("wmh"));
    wanted.intervals.rescan = Duration::from_millis(100);
    wanted.intervals.call_timeout = Duration::from_secs(3);
    wanted.deadlines.push_grant = Duration::from_secs(1);
    wanted.push.file_mb = 8;
    wanted.worktrees.root = Some(s.at("wmh"));
    assert_eq!(read, wanted);
}

#[test]
fn unknown_or_out_of_range_settings_are_refused() {
    let s = scene();
    for text in [
        "data_root = '/somewhere'",
        "[programs]\ngit = '/bin/git'",
        "[intervals]\nrescan = 5",
        "[deadlines]\nsession_key_seconds = 5",
        "[later]",
        "port = 0",
        "port = 65536",
        "[programs]\nclaude = 'claude'",
        "[intervals]\nrescan_seconds = 0",
        "[intervals]\nrescan_seconds = -1",
        "[intervals]\nrescan_seconds = nan",
        "[intervals]\nrescan_seconds = 3601",
        "[deadlines]\npush_grant_seconds = 28801",
        "[push]\nwait_scan_seconds = 0",
        "[push]\nwait_scan_seconds = 61",
        "[push]\nwait_send_seconds = 61",
        "[push]\nask_remote_seconds = 61",
        "[push]\nscans_at_once = 0",
        "[push]\nsend_limit_seconds = 9",
        "[push]\nfile_mb = 0",
        "[push]\nfile_mb = 1.5",
        "[push]\ntotal_mb = 1001",
        "[push]\nread_mb = 9",
        "[push]\nlisted = 5",
        "[worktrees]\nroot = 'relative'",
        "[worktrees]\nfolder = '/somewhere'",
        "port = ",
    ] {
        let error = s.settings(text).expect_err(text);
        assert!(matches!(error, ConfigError::Invalid(..)), "{text}: {error}");
    }
}

fn remote(port: &str, origin: &str, logins: &str) -> String {
    format!("[remote]\nport = {port}\norigin = '{origin}'\nallowed_logins = {logins}")
}

#[test]
fn the_remote_entrance_opens_only_when_written() {
    let s = scene();
    assert_eq!(s.settings("").unwrap().remote, None);
    let text = remote(
        "4421",
        "https://machine.example.test:8443",
        "['user@example.test']",
    );
    let found = s.settings(&text).unwrap().remote.unwrap();
    assert_eq!(found.port, 4421);
    assert_eq!(found.origin, "https://machine.example.test:8443");
    assert_eq!(found.allowed_logins, ["user@example.test"]);
}

#[test]
fn doubtful_remote_settings_are_refused() {
    let s = scene();
    let (origin, login) = ("https://machine.example.test", "['user@example.test']");
    s.settings(&remote("4421", origin, login)).unwrap();
    for text in [
        // ローカルの口と同じ番号
        remote("4420", origin, login),
        remote("4421", "http://machine.example.test", login),
        remote("4421", "https://", login),
        remote("4421", "https://machine.example.test/", login),
        remote("4421", "https://user@machine.example.test", login),
        remote("4421", "https://Machine.example.test", login),
        remote("4421", origin, "[]"),
        remote("4421", origin, "['']"),
        remote("4421", origin, "[' user@example.test']"),
        remote("4421", origin, "['user@example.test', 'USER@example.test']"),
        format!("{}\nlater = 1", remote("4421", origin, login)),
        "[remote]\nport = 4421".into(),
        "[remote]".into(),
    ] {
        let error = s.settings(&text).expect_err(&text);
        assert!(matches!(error, ConfigError::Invalid(..)), "{text}: {error}");
    }
}

#[test]
fn cosmos_toml_is_written_once_and_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    // Windowsの区切りと引用符を含む名前も、読み戻せる
    let root = DataRoot::new(dir.path().join("架空の 'data'")).unwrap();
    claim_cosmos(&config, &root).unwrap();
    let written = fs::read_to_string(config.join("cosmos.toml")).unwrap();
    claim_cosmos(&config, &root).unwrap();
    let other = DataRoot::new(dir.path().join("other")).unwrap();
    let refused = claim_cosmos(&config, &other).unwrap_err();
    assert!(matches!(refused, ConfigError::OtherPlace(_)), "{refused}");
    assert_eq!(
        fs::read_to_string(config.join("cosmos.toml")).unwrap(),
        written
    );
    assert_eq!(fs::read_dir(&config).unwrap().count(), 1);
    let given = Given {
        config_environment: Some(config.clone()),
        ..Given::default()
    };
    assert_eq!(locate(&given).unwrap().data.at, root);

    // 読めないものは、直さない
    fs::write(config.join("cosmos.toml"), "data_root = ").unwrap();
    assert!(claim_cosmos(&config, &root).is_err());
    assert_eq!(
        fs::read_to_string(config.join("cosmos.toml")).unwrap(),
        "data_root = "
    );
}

#[test]
fn a_place_that_had_a_database_is_told_apart_from_an_empty_one() {
    let dir = tempfile::tempdir().unwrap();
    let root = DataRoot::new(dir.path().to_owned()).unwrap();
    let sky = dir.path().join("main/sky");
    assert_eq!(holds(&root).unwrap(), Held::Nothing);
    // 鍵や、空のフォルダだけなら、まだ何もない
    fs::create_dir_all(sky.join("backup")).unwrap();
    fs::write(sky.join("lock"), "").unwrap();
    assert_eq!(holds(&root).unwrap(), Held::Nothing);
    fs::write(sky.join("backup/one"), "x").unwrap();
    assert_eq!(holds(&root).unwrap(), Held::Remains);
    fs::write(sky.join("acz.sqlite3-wal"), "x").unwrap();
    assert_eq!(holds(&root).unwrap(), Held::Database);
}
