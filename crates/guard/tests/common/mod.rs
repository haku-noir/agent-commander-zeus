//! 一時フォルダに作る、架空のリポジトリ。どこにも送らない。
#![allow(dead_code)] // 試験ごとに、使うものが違う。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use acz_workspace_git::{Oid, Reading};

pub struct Repo {
    _dir: tempfile::TempDir,
    pub root: PathBuf,
    pub rooms: PathBuf,
}

pub const ALLOWED: &str = "dev@example.test";

impl Repo {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let rooms = dir.path().join("rooms");
        let repo = Self {
            _dir: dir,
            root,
            rooms,
        };
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("git");
        command
            .current_dir(&self.root)
            .args(["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.root.with_file_name("none"))
            .env("GIT_AUTHOR_NAME", "Dev")
            .env("GIT_AUTHOR_EMAIL", ALLOWED)
            .env("GIT_COMMITTER_NAME", "Dev")
            .env("GIT_COMMITTER_EMAIL", ALLOWED)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    pub fn git(&self, args: &[&str]) -> String {
        let out = self.command(args).output().unwrap();
        // 値が混じるので、引数の全部は出さない。
        assert!(out.status.success(), "git {}", args[0]);
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    pub fn write(&self, path: &str, bytes: impl AsRef<[u8]>) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    pub fn commit(&self, message: &str) -> Oid {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
        self.oid("HEAD")
    }

    pub fn oid(&self, name: &str) -> Oid {
        Oid::new(&self.git(&["rev-parse", name])).unwrap()
    }

    pub fn reading(&self) -> Reading {
        reading(&self.rooms, &self.root)
    }
}

pub fn reading(rooms: &Path, root: &Path) -> Reading {
    Reading::open(rooms, root).unwrap()
}
