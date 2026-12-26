-- 作業場所と役割。

-- id は約束のリポジトリID。最初のコミットの番号か、割り当てた番号。
-- audience と push_policy は、利用者が選ぶまでNULL
CREATE TABLE repositories (
    id          TEXT NOT NULL PRIMARY KEY CHECK (id <> ''),
    root_commit TEXT UNIQUE,
    audience    TEXT CHECK (audience IN ('public', 'private', 'local')),
    push_policy TEXT CHECK (push_policy IN ('deny', 'listed', 'confirm')),
    push_refs   TEXT CHECK (json_type(push_refs) = 'array'),
    frozen_at   TEXT,
    CONSTRAINT local_is_never_pushed CHECK (audience IS NOT 'local' OR push_policy IS 'deny'),
    CONSTRAINT listed_has_refs CHECK ((push_policy IS 'listed') = (push_refs IS NOT NULL))
) STRICT, WITHOUT ROWID;

-- 置き換えで、禁止や凍結の行が消えるのを防ぐ
CREATE TRIGGER repositories_no_replace BEFORE INSERT ON repositories
WHEN EXISTS (SELECT 1 FROM repositories WHERE id = NEW.id OR root_commit = NEW.root_commit)
BEGIN SELECT RAISE(ABORT, 'ACZ-25: リポジトリの設定は置き換えられない'); END;

CREATE TRIGGER repositories_keep BEFORE UPDATE ON repositories
WHEN NEW.id <> OLD.id OR EXISTS (
        SELECT 1 FROM repositories WHERE id <> OLD.id AND root_commit = NEW.root_commit)
BEGIN SELECT RAISE(ABORT, 'ACZ-25: リポジトリの設定は置き換えられない'); END;

-- made_from は、worktreeの元の作業場所。making は、会話がworktreeを作っている間（now）と、作りかけが残ったとき（left）。
-- 使えるようになるまで、片付けた形にしておく。path_key は、書き方の違いをそろえた照合キー
CREATE TABLE workspaces (
    id            TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    name          TEXT NOT NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('folder', 'git', 'worktree')),
    path          TEXT NOT NULL,
    path_key      TEXT NOT NULL UNIQUE,
    repository_id TEXT REFERENCES repositories (id),
    made_from     TEXT REFERENCES workspaces (id),
    rev           INTEGER NOT NULL DEFAULT 1,
    created_at    TEXT NOT NULL,
    archived_at   TEXT,
    making        TEXT CHECK (making IN ('now', 'left')),
    CONSTRAINT made_before_use CHECK (making IS NULL OR archived_at IS NOT NULL),
    CONSTRAINT git_has_repository CHECK ((kind = 'folder') = (repository_id IS NULL))
) STRICT, WITHOUT ROWID;

CREATE TABLE workspace_projects (
    workspace_id TEXT NOT NULL REFERENCES workspaces (id),
    project_ref  TEXT NOT NULL,
    PRIMARY KEY (workspace_id, project_ref)
) STRICT, WITHOUT ROWID;

CREATE TABLE profiles (
    id          TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    name        TEXT NOT NULL CHECK (name <> ''),
    rev         INTEGER NOT NULL DEFAULT 1,
    created_at  TEXT NOT NULL,
    archived_at TEXT
) STRICT, WITHOUT ROWID;

-- 起動するとき、名前で選ぶ
CREATE UNIQUE INDEX profiles_name ON profiles (name) WHERE archived_at IS NULL;

-- with_kbp は、KBPにつないだときだけ渡す、指示の続き。run は実行設定、context はContextの方針。中身の形は
-- turns/profiles.rs
CREATE TABLE profile_versions (
    profile_id   TEXT NOT NULL REFERENCES profiles (id),
    version      INTEGER NOT NULL CHECK (version >= 1),
    instructions TEXT NOT NULL,
    with_kbp     TEXT NOT NULL,
    run          TEXT NOT NULL CHECK (json_type(run) = 'object'),
    permissions  TEXT NOT NULL CHECK (json_type(permissions) = 'object'),
    skills       TEXT NOT NULL CHECK (json_type(skills) = 'array'),
    context      TEXT NOT NULL CHECK (json_type(context) = 'object'),
    at           TEXT NOT NULL,
    PRIMARY KEY (profile_id, version)
) STRICT, WITHOUT ROWID;

CREATE TRIGGER profile_versions_grow BEFORE INSERT ON profile_versions
WHEN NEW.version <= (SELECT max(version) FROM profile_versions WHERE profile_id = NEW.profile_id)
BEGIN SELECT RAISE(ABORT, 'profile_versions: 版は増えるだけ'); END;

CREATE TRIGGER profile_versions_no_update BEFORE UPDATE ON profile_versions
WHEN NOT EXISTS (SELECT 1 FROM erase_gate)
     OR (NEW.profile_id, NEW.version, NEW.at) IS NOT (OLD.profile_id, OLD.version, OLD.at)
BEGIN SELECT RAISE(ABORT, 'profile_versions: 保存した版は変えられない'); END;

CREATE TRIGGER profile_versions_no_delete BEFORE DELETE ON profile_versions
BEGIN SELECT RAISE(ABORT, 'profile_versions: 保存した版は消せない'); END;

-- workspace_id がNULLなら、全体の指示
CREATE TABLE shared_instructions (
    workspace_id TEXT REFERENCES workspaces (id),
    version      INTEGER NOT NULL CHECK (version >= 1),
    text         TEXT NOT NULL,
    at           TEXT NOT NULL
) STRICT;

CREATE UNIQUE INDEX shared_instructions_version
    ON shared_instructions (ifnull(workspace_id, ''), version);

CREATE TRIGGER shared_instructions_grow BEFORE INSERT ON shared_instructions
WHEN NEW.version <= (SELECT max(version) FROM shared_instructions
                     WHERE ifnull(workspace_id, '') = ifnull(NEW.workspace_id, ''))
BEGIN SELECT RAISE(ABORT, 'shared_instructions: 版は増えるだけ'); END;

CREATE TRIGGER shared_instructions_no_update BEFORE UPDATE ON shared_instructions
WHEN NOT EXISTS (SELECT 1 FROM erase_gate)
     OR (NEW.workspace_id, NEW.version, NEW.at) IS NOT (OLD.workspace_id, OLD.version, OLD.at)
BEGIN SELECT RAISE(ABORT, 'shared_instructions: 保存した版は変えられない'); END;

CREATE TRIGGER shared_instructions_no_delete BEFORE DELETE ON shared_instructions
BEGIN SELECT RAISE(ABORT, 'shared_instructions: 保存した版は消せない'); END;
