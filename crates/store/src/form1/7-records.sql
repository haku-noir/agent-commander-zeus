-- 記録と設定。

-- 覚えたブラウザ。鍵そのものは置かず、照合値だけを持つ。外すと行を消す
CREATE TABLE browsers (
    id           TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    name         TEXT NOT NULL,
    key_digest   BLOB NOT NULL UNIQUE CHECK (length(key_digest) = 32),
    added_at     TEXT NOT NULL,
    last_used_at TEXT NOT NULL
) STRICT, WITHOUT ROWID;

-- 使用量。プロバイダが知らせなかった項目はNULL
CREATE TABLE usage_records (
    id            TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    thread_id     TEXT NOT NULL,
    turn          INTEGER NOT NULL,
    provider      TEXT NOT NULL,
    model         TEXT,
    input_tokens  INTEGER CHECK (input_tokens >= 0),
    cached_tokens INTEGER CHECK (cached_tokens >= 0),
    output_tokens INTEGER CHECK (output_tokens >= 0),
    at            TEXT NOT NULL,
    FOREIGN KEY (thread_id, turn) REFERENCES turns (thread_id, number)
) STRICT, WITHOUT ROWID;

-- 利用者への知らせ。once は、一度だけ知らせるものの鍵（待ちの輪など）
CREATE TABLE notifications (
    id        TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    kind      TEXT NOT NULL CHECK (kind <> ''),
    thread_id TEXT REFERENCES threads (id),
    body      TEXT NOT NULL,
    once      TEXT UNIQUE,
    at        TEXT NOT NULL,
    read_at   TEXT
) STRICT, WITHOUT ROWID;

-- 添付。実体は attachments/ に、id の名前で置く
CREATE TABLE attachments (
    id         TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    thread_id  TEXT NOT NULL REFERENCES threads (id),
    name       TEXT NOT NULL,
    media_type TEXT NOT NULL,
    bytes      INTEGER NOT NULL CHECK (bytes >= 0),
    digest     BLOB NOT NULL CHECK (length(digest) = 32),
    at         TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE settings (
    key        TEXT NOT NULL PRIMARY KEY CHECK (key <> ''),
    value      TEXT NOT NULL CHECK (json_valid(value)),
    updated_at TEXT NOT NULL
) STRICT, WITHOUT ROWID;
