use crate::overrides::RuleOverrides;
use crate::paths::{Located, Location, Locator, PathResolver};
use crate::{Decision, FileOp, RuleHit, ask, data_denied, rule};

pub(crate) fn evaluate<R: PathResolver>(
    locator: &Locator<'_, R>,
    overrides: &RuleOverrides,
    op: FileOp,
    path: &str,
) -> Decision {
    let located = locator.locate(path);
    let mut hits = path_hits(&located, op, path);
    hits.extend(locator.ward_hits(&located, op));
    if op == FileOp::Search {
        search_hits(locator, &located, path, &mut hits);
    }
    Decision::from_hits(overrides.adjust_path_hits(&located, hits))
}

/// 1 つのパスへの操作に当たる規則を集める。シェルの引数の判定でも使う。
pub(crate) fn path_hits(located: &Located, op: FileOp, raw: &str) -> Vec<RuleHit> {
    let mut hits = Vec::new();
    let modifies = matches!(op, FileOp::Write | FileOp::Delete);

    let db = located.is_db_file()
        || (op == FileOp::Search
            && located
                .real
                .as_ref()
                .and_then(|path| path.file_name())
                .is_some_and(|name| Located::db_name(&name.to_string_lossy())));
    if located.in_data || (modifies && located.read_only) {
        hits.push(data_denied(raw));
    } else if db && located.location != Location::Inside {
        hits.push(ask(
            rule::EXTERNAL_DB_ACCESS,
            format!("worktree の外にある DB 実体への直接の操作: {raw}"),
        ));
    }

    match located.location {
        Location::Unresolvable => hits.push(ask(
            rule::PATH_UNRESOLVABLE,
            format!("パスを解決できない: {raw}"),
        )),
        Location::LinkEscape => hits.push(ask(
            rule::LINK_ESCAPE,
            format!("リンクをたどると worktree の外に出る: {raw}"),
        )),
        Location::Outside if modifies => hits.push(ask(
            rule::WRITE_OUTSIDE_WORKTREE,
            format!("worktree の外への書き込み・削除: {raw}"),
        )),
        Location::Outside | Location::Inside => {}
    }

    if is_protected_file(raw) {
        hits.push(ask(
            rule::PROTECTED_FILE,
            format!("秘密を含みうるファイル: {raw}"),
        ));
    }
    hits
}

fn search_hits<R: PathResolver>(
    locator: &Locator<'_, R>,
    located: &Located,
    raw: &str,
    hits: &mut Vec<RuleHit>,
) {
    let paths = || located.lexical.iter().chain(&located.real);
    let mut add = |rule, detail: &str| {
        if !hits.iter().any(|hit| hit.rule == rule) {
            hits.push(RuleHit {
                hard: rule == rule::DATA_ACCESS,
                // 中身が、確かめを通らずに読めてしまう。
                always: rule == rule::DATA_ACCESS,
                ..ask(rule, format!("{detail}: {raw}"))
            });
        }
    };
    // データ領域を中に含む、広い検索。領域の中を指す検索は、`path_hits` で拒否している。
    if !located.in_data && paths().any(|p| locator.search_overlaps_data(p)) {
        add(
            rule::DATA_ACCESS,
            "守っている場所を含む検索（場所を絞れば、確認は要らない）",
        );
    }
    if paths().any(|p| locator.search_overlaps_no_push(p)) {
        add(rule::NO_PUSH_SEARCH, "外へ出せないリポジトリと重なる検索");
    }
    let home = locator.search_includes_home(located);
    if home || broad_search(raw) || paths().any(|p| broad_search(&p.to_string_lossy())) {
        add(rule::BROAD_SEARCH, "検索範囲が広すぎる");
    }
    if home || paths().any(|p| protected_search(&p.to_string_lossy())) {
        add(rule::PROTECTED_FILE, "秘密を含みうる場所の検索");
    }
    if raw.trim().is_empty()
        || raw.contains(['*', '?'])
        || raw.split(['/', '\\']).any(|part| part == "..")
    {
        add(rule::PATH_UNRESOLVABLE, "検索の起点が不明");
    }
}

// 実行 OS と異なるパス表記も、ホームが不明なときも字面で判定する。
fn broad_search(raw: &str) -> bool {
    let lower = raw.replace('\\', "/").to_ascii_lowercase();
    let path = lower.strip_prefix("//?/").unwrap_or(&lower);
    let path = if path.as_bytes().get(1) == Some(&b':') {
        &path[2..]
    } else {
        path
    };
    if !path.starts_with('/') {
        return false;
    }
    let mut parts = path.split('/').filter(|p| !p.is_empty() && *p != ".");
    let first = parts.next();
    parts.next().is_none() || (matches!(first, Some("home" | "users")) && parts.next().is_none())
}

fn protected_search(raw: &str) -> bool {
    let lower = raw.replace('\\', "/").to_ascii_lowercase();
    let path = lower.trim_end_matches('/');
    let padded = format!("/{path}/");
    is_protected_file(path)
        || path.ends_with("/.config")
        || [
            "/.ssh/",
            "/.aws/",
            "/.gnupg/",
            "/.claude/",
            "/.codex/",
            "/.gemini/",
            "/.config/gh/",
            "/.config/gcloud/",
            "/.docker/",
            "/.cargo/",
        ]
        .iter()
        .any(|dir| padded.contains(dir))
}

/// 秘密を含みうるファイルか。`.env`、鍵、各 CLI の認証情報の置き場所。
pub(crate) fn is_protected_file(raw: &str) -> bool {
    let lower = raw.replace('\\', "/").to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or_default();

    let is_env = name == ".env"
        || (name.starts_with(".env.") && !name.ends_with(".example") && !name.ends_with(".sample"));
    let is_key = [".pem", ".key", ".pfx", ".p12"]
        .iter()
        .any(|ext| name.ends_with(ext))
        || ["id_rsa", "id_ed25519", "id_ecdsa"].contains(&name);
    let auth_names = [
        ".credentials.json",
        "credentials.json",
        "auth.json",
        "oauth_creds.json",
        ".netrc",
        ".npmrc",
        ".pypirc",
    ];
    let auth_dirs = [
        "/.ssh/",
        "/.aws/",
        "/.gnupg/",
        "/.claude/",
        "/.codex/",
        "/.gemini/",
        "/.config/gh/",
        "/.config/gcloud/",
        "/.docker/",
        "/.cargo/credentials",
    ];
    let padded = format!("/{lower}");
    let in_auth_dir = auth_dirs.iter().any(|dir| padded.contains(dir));
    let is_auth_store = match name {
        ".netrc" | ".npmrc" | ".pypirc" => true,
        _ => {
            in_auth_dir
                && (auth_names.contains(&name)
                    || padded.contains("/.ssh/")
                    || padded.contains("/.aws/")
                    || padded.contains("/.gnupg/")
                    || padded.contains("/.cargo/credentials"))
        }
    };
    is_env || is_key || is_auth_store
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_names() {
        assert!(is_protected_file(".env"));
        assert!(is_protected_file("config/.env.production"));
        assert!(!is_protected_file(".env.example"));
        assert!(is_protected_file("certs/server.pem"));
        assert!(is_protected_file("D:\\work\\.ssh\\config"));
        assert!(is_protected_file("home/.claude/.credentials.json"));
        assert!(!is_protected_file("docs/.claude/notes.md"));
        assert!(!is_protected_file("src/keyboard.rs"));
    }
}
