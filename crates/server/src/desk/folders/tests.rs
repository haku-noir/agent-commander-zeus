//! フォルダの一覧。選べない所を、別の書き方やリンクですり抜けないこと。

use std::path::{Path, PathBuf};
use std::process::Command;

use acz_os_platform::{is_network_place, real_place};

use super::*;

struct Place(tempfile::TempDir);

impl Place {
    fn new() -> Self {
        let place = Self(tempfile::tempdir().unwrap());
        for name in ["Products-Data-Folder/inside", "plain/child"] {
            std::fs::create_dir_all(place.at(name)).unwrap();
        }
        std::fs::write(place.at("plain/a-file.txt"), "中身").unwrap();
        place
    }

    fn at(&self, name: &str) -> PathBuf {
        let root = real_place(self.0.path()).unwrap();
        name.split('/').fold(root, |at, part| at.join(part))
    }

    fn products(&self) -> Vec<PathBuf> {
        vec![self.at("Products-Data-Folder")]
    }

    /// `name` に、`to` を指すリンクを作る。Windows ではジャンクション。
    fn link(&self, to: &str, name: &str) {
        let (to, name) = (self.at(to), self.at(name));
        #[cfg(windows)]
        {
            let done = Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .args([&name, &to])
                .output()
                .unwrap();
            assert!(done.status.success(), "mklink");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, name).unwrap();
    }

    /// 選べる場所か。
    fn chosen(&self, path: &Path) -> bool {
        match follow(path) {
            Followed::At(real) => !is_within(&real, &self.products()),
            _ => false,
        }
    }
}

fn names(found: &[Folder]) -> Vec<(&str, bool, Option<Why>)> {
    let each = found.iter();
    each.map(|one| (one.name.as_str(), one.link, one.why))
        .collect()
}

#[test]
fn only_folders_are_named_and_links_are_shown_as_links() {
    let place = Place::new();
    place.link("plain", "to-plain");
    place.link("Products-Data-Folder", "to-data");
    place.link("Products-Data-Folder/inside", "to-inside");
    // リンクを経るリンク
    place.link("to-data", "to-to-data");

    let (found, cut) = list(&place.at(""), &place.products()).unwrap();
    let products = Some(Why::Products);
    assert_eq!(
        names(&found),
        [
            ("plain", false, None),
            ("Products-Data-Folder", false, products),
            ("to-data", true, products),
            ("to-inside", true, products),
            ("to-plain", true, None),
            ("to-to-data", true, products),
        ]
    );
    assert!(!cut);
    let (found, _) = list(&place.at("plain"), &place.products()).unwrap();
    assert_eq!(names(&found), [("child", false, None)]);
    for name in ["to-data", "to-inside", "to-to-data", "to-data/inside"] {
        assert!(!place.chosen(&place.at(name)), "{name}");
    }
    assert!(place.chosen(&place.at("to-plain/child")));
}

#[test]
fn links_that_go_round_or_nowhere_are_not_followed_for_ever() {
    let place = Place::new();
    std::fs::create_dir(place.at("b")).unwrap();
    place.link("b", "a");
    std::fs::remove_dir(place.at("b")).unwrap();
    place.link("a", "b");
    assert!(!matches!(follow(&place.at("a")), Followed::At(_)));
    assert_eq!(follow(&place.at("missing")), Followed::Missing);
    let (found, _) = list(&place.at(""), &place.products()).unwrap();
    for name in ["a", "b"] {
        let one = found.iter().find(|one| one.name == name);
        assert!(one.is_none_or(|one| one.why.is_some()), "{name}");
    }
}

/// Windows は、大文字と小文字を区別せず、末尾の点と空白を除き、短い名前でも開く
#[cfg(windows)]
#[test]
fn another_spelling_does_not_slip_past_what_cannot_be_chosen() {
    use std::os::windows::process::CommandExt;

    let place = Place::new();
    let root = place.at("").to_string_lossy().into_owned();
    let mut spellings = vec![
        "PRODUCTS-DATA-FOLDER".to_string(),
        "products-data-folder".into(),
        "Products-Data-Folder.".into(),
        "Products-Data-Folder ".into(),
        "Products-Data-Folder. . ".into(),
        "Products-Data-Folder\\inside".into(),
        "Products-Data-Folder.\\inside".into(),
        "Products-Data-Folder::$INDEX_ALLOCATION".into(),
    ];
    // 短い名前を作らない設定の場所では、確かめられない
    let asked = format!(
        "/d /c for %I in (\"{}\") do @echo %~snxI",
        place.at("Products-Data-Folder").display()
    );
    let short = Command::new("cmd").raw_arg(asked).output().unwrap().stdout;
    let short = String::from_utf8_lossy(&short).trim().to_owned();
    println!("短い名前: {short}");
    if short.contains('~') {
        spellings.push(short);
    }
    for spelling in &spellings {
        for path in [
            format!("{root}\\{spelling}"),
            format!("{}/{spelling}", root.replace('\\', "/")),
            format!(r"\\?\{root}\{spelling}"),
        ] {
            assert!(!place.chosen(Path::new(&path)), "{path}");
        }
    }
    assert!(place.chosen(Path::new(&format!("{root}\\PLAIN"))));
}

/// ネットワークの場所は、書き方だけで分かり、開かない
#[cfg(windows)]
#[test]
fn a_network_place_is_told_from_how_it_is_written() {
    for path in [
        r"\\server\share",
        r"\\server\share\folder",
        "//server/share",
        r"\\?\UNC\server\share",
        r"\??\UNC\server\share",
        r"\\.\pipe\name",
        r"\\?\GLOBALROOT\Device\Mup\server",
    ] {
        assert!(is_network_place(Path::new(path)), "{path}");
        assert_eq!(follow(Path::new(path)), Followed::Network, "{path}");
    }
    let place = Place::new();
    let here = place.at("plain").to_string_lossy().into_owned();
    for path in [here.clone(), format!(r"\\?\{here}")] {
        assert!(!is_network_place(Path::new(&path)), "{path}");
    }
    assert!(!is_network_place(Path::new(
        r"\\?\Volume{00000000-0000-0000-0000-000000000000}\x"
    )));
    // シンボリックリンクは、権限がなければ作れない
    match std::os::windows::fs::symlink_dir(r"\\server.invalid\share", place.at("far")) {
        Ok(()) => {
            assert_eq!(follow(&place.at("far")), Followed::Network);
            assert_eq!(follow(&place.at("far/sub")), Followed::Network);
            let (found, _) = list(&place.at(""), &place.products()).unwrap();
            let far = found.iter().find(|one| one.name == "far").unwrap();
            assert_eq!((far.link, far.why), (true, Some(Why::Network)));
        }
        Err(error) => println!("シンボリックリンクを作れないので、確かめない: {error}"),
    }
}

#[test]
fn too_many_folders_are_cut_and_said_to_be() {
    let place = Place::new();
    for n in 0..=MOST {
        std::fs::create_dir(place.at("plain").join(format!("{n:05}"))).unwrap();
    }
    let (found, cut) = list(&place.at("plain"), &[]).unwrap();
    assert_eq!((found.len(), cut), (MOST, true));
    assert_eq!(found[0].name, "00000");
}
