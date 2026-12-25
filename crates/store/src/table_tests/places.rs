//! 作業場所と役割。

use super::Db;

#[test]
fn repositories_keep_their_policy() {
    let db = Db::new();
    db.accept(
        "INSERT INTO repositories VALUES ('r1', 'c1', 'private', 'confirm', NULL, NULL);
         INSERT INTO repositories VALUES ('r2', 'c2', 'local', 'deny', NULL, '@1');
         INSERT INTO repositories VALUES ('r3', NULL, NULL, NULL, NULL, NULL);
         UPDATE repositories SET push_policy = 'listed', push_refs = '[\"main\"]' WHERE id = 'r1'",
    );
    // ACZ-25：禁止と凍結の行は、置き換えでも消えない
    db.refuse_all(&[
        (
            "ACZ-25",
            "INSERT OR REPLACE INTO repositories VALUES ('r2', 'c2', 'public', 'confirm', NULL, NULL)",
        ),
        (
            "ACZ-25",
            "INSERT OR REPLACE INTO repositories VALUES ('r9', 'c2', 'public', 'confirm', NULL, NULL)",
        ),
        (
            "ACZ-25",
            "UPDATE OR REPLACE repositories SET root_commit = 'c2' WHERE id = 'r3'",
        ),
        ("ACZ-25", "UPDATE OR REPLACE repositories SET id = 'r2' WHERE id = 'r3'"),
        (
            "local_is_never_pushed",
            "UPDATE repositories SET push_policy = 'confirm' WHERE id = 'r2'",
        ),
        (
            "local_is_never_pushed",
            "UPDATE repositories SET audience = 'local' WHERE id = 'r3'",
        ),
        (
            "listed_has_refs",
            "UPDATE repositories SET push_refs = NULL WHERE id = 'r1'",
        ),
        ("CHECK", "UPDATE repositories SET audience = 'secret'"),
        ("CHECK", "UPDATE repositories SET push_policy = 'yes'"),
    ]);
}

#[test]
fn a_place_is_registered_once() {
    let db = Db::new();
    db.accept("INSERT INTO repositories (id) VALUES ('r')");
    let add = |id: &str, kind: &str, key: &str, repository: &str| {
        format!(
            "INSERT INTO workspaces (id, name, kind, path, path_key, repository_id, created_at)
             VALUES ('{id}', 'x', '{kind}', 'x', '{key}', {repository}, '@0')"
        )
    };
    db.accept(&add("#w2", "git", "k", "'r'"));
    db.refuse("UNIQUE", &add("#w3", "git", "k", "'r'"));
    db.refuse("git_has_repository", &add("#w3", "git", "k3", "NULL"));
    db.refuse("git_has_repository", &add("#w3", "folder", "k3", "'r'"));
    db.refuse("FOREIGN KEY", &add("#w3", "git", "k3", "'none'"));
    db.refuse("CHECK", &add("short", "git", "k3", "'r'"));
    db.accept("INSERT INTO workspace_projects VALUES ('#w', 'wmh:project/1')");
    db.refuse(
        "UNIQUE",
        "INSERT INTO workspace_projects VALUES ('#w', 'wmh:project/1')",
    );
}

#[test]
fn saved_versions_never_change() {
    let db = Db::new();
    db.accept(
        "INSERT INTO profile_versions VALUES ('#p', 2, '', '', '{}', '{}', '[]', '{}', '@1');
         INSERT INTO shared_instructions VALUES (NULL, 1, '全体', '@1');
         INSERT INTO shared_instructions VALUES (NULL, 2, '全体', '@1');
         INSERT INTO shared_instructions VALUES ('#w', 1, '作業場所', '@1')",
    );
    db.refuse_all(&[
        (
            "版は増えるだけ",
            "INSERT OR REPLACE INTO profile_versions VALUES ('#p', 2, 'x', '', '{}', '{}', '[]', '{}', '@1')",
        ),
        ("変えられない", "UPDATE profile_versions SET permissions = '{\"start\":1}'"),
        ("消せない", "DELETE FROM profile_versions"),
        (
            "版は増えるだけ",
            "INSERT OR REPLACE INTO shared_instructions VALUES (NULL, 1, 'x', '@1')",
        ),
        (
            "版は増えるだけ",
            "INSERT OR REPLACE INTO shared_instructions VALUES ('#w', 1, 'x', '@1')",
        ),
        ("変えられない", "UPDATE shared_instructions SET text = 'x'"),
        ("消せない", "DELETE FROM shared_instructions"),
        (
            "UNIQUE",
            "INSERT INTO profiles (id, name, created_at) VALUES ('#p2', 'リード', '@0')",
        ),
    ]);
    // 使わなくなったProfileの名前は、また使える
    db.accept(
        "UPDATE profiles SET archived_at = '@1';
         INSERT INTO profiles (id, name, created_at) VALUES ('#p2', 'リード', '@0')",
    );
}
