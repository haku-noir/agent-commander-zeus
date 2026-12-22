//! 役割プロファイルの解決。
//!
//! 役割（何をするか）と実体（どのプロバイダの、どのモデルと努力度を使うか）を分けて持つ。
//! 実体は 3 か所から重ねて決める。後のものが、書かれている欄だけを上書きする。
//!
//! 1. サーバーの設定（`acz.toml`）の `[profiles.*]`
//! 2. 全体の既定（設定の `profiles_file` が指す `model-profiles.toml`）
//! 3. プロジェクトごとの上書き（`<プロジェクト>/.acz/profiles.toml`）
//!
//! ファイルは、解決のたびに読む。書き換えれば、再起動なしで次の起動から効く。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::config::Profile;

/// プロファイルのファイルの中身。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ProfilesFile {
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
}

impl Profile {
    /// 上書きの側に書かれている欄だけを、取り込む。
    pub fn overlay(&mut self, over: &Profile) {
        fn take<T: Clone>(slot: &mut Option<T>, over: &Option<T>) {
            if over.is_some() {
                *slot = over.clone();
            }
        }
        take(&mut self.provider, &over.provider);
        take(&mut self.model, &over.model);
        take(&mut self.effort, &over.effort);
        take(&mut self.fallback, &over.fallback);
    }
}

/// 重ねて決めた、プロファイルの表。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedProfiles {
    pub profiles: BTreeMap<String, Profile>,
    /// 読めなかったファイルなど、知らせておくこと。
    pub warnings: Vec<String>,
}

/// プロファイルの出どころ。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileSource {
    /// サーバーの設定に書かれた分。
    base: BTreeMap<String, Profile>,
    /// 全体の既定のファイル。
    global_file: Option<PathBuf>,
}

fn read_file(path: &Path, what: &str, warnings: &mut Vec<String>) -> Option<ProfilesFile> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        // 無いファイルは、書かれていないものとして扱う。
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            warnings.push(format!("{what}を読めません: {error}"));
            return None;
        }
    };
    match toml::from_str::<ProfilesFile>(&text) {
        Ok(file) => Some(file),
        Err(error) => {
            // 読めないファイルは、丸ごと使わない（一部だけを信じない）。
            warnings.push(format!("{what}を解釈できません: {}", error.message()));
            None
        }
    }
}

impl ProfileSource {
    pub fn new(base: BTreeMap<String, Profile>, global_file: Option<PathBuf>) -> Self {
        Self { base, global_file }
    }

    /// プロファイルの表を決める。`project_dir` は、プロジェクトの作業フォルダ。
    pub fn resolve(&self, project_dir: Option<&Path>) -> ResolvedProfiles {
        let mut resolved = ResolvedProfiles {
            profiles: self.base.clone(),
            ..ResolvedProfiles::default()
        };
        let project_file = project_dir.map(|dir| dir.join(".acz").join("profiles.toml"));
        let layers = [
            (self.global_file.as_deref(), "全体のプロファイル"),
            (project_file.as_deref(), "プロジェクトのプロファイル"),
        ];
        for (path, what) in layers {
            let Some(file) = path.and_then(|path| read_file(path, what, &mut resolved.warnings))
            else {
                continue;
            };
            for (name, profile) in &file.profiles {
                resolved
                    .profiles
                    .entry(name.clone())
                    .or_default()
                    .overlay(profile);
            }
        }
        resolved
    }
}
