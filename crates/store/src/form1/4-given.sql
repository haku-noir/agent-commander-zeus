-- 渡したもの。送ってよいかの値を、後からたどるために使う（docs/DETAIL.md 9章）。

-- ほかに原本がない文章。同じ内容は一度だけ持つ
CREATE TABLE given_texts (
    id     TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    digest BLOB NOT NULL UNIQUE CHECK (length(digest) = 32),
    text   TEXT NOT NULL,
    at     TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TRIGGER given_texts_no_replace BEFORE INSERT ON given_texts
WHEN EXISTS (SELECT 1 FROM given_texts WHERE id = NEW.id OR digest = NEW.digest)
BEGIN SELECT RAISE(ABORT, 'given_texts: 同じ文章は一度だけ持つ'); END;

CREATE TRIGGER given_texts_no_update BEFORE UPDATE ON given_texts
WHEN NOT EXISTS (SELECT 1 FROM erase_gate) OR NEW.id <> OLD.id
BEGIN SELECT RAISE(ABORT, 'ACZ-9: 渡した文章は変えられない'); END;

CREATE TRIGGER given_texts_no_delete BEFORE DELETE ON given_texts
WHEN NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, 'ACZ-9: 渡した文章は消せない'); END;

-- how は、渡した（given）、省いた（omitted）、エージェントが開いた（opened）。position はTurnの中の順番。
-- count は、まとめて省いた件数。ai がNULLなら、値を確かめたことがない。
-- title と checked_at は、最後に確かめたときのもの
CREATE TABLE given_items (
    thread_id  TEXT NOT NULL,
    turn       INTEGER NOT NULL,
    position   INTEGER NOT NULL CHECK (position >= 1),
    how        TEXT NOT NULL CHECK (how IN ('given', 'omitted', 'opened')),
    section    TEXT,
    ref        TEXT,
    text_id    TEXT REFERENCES given_texts (id),
    range      TEXT,
    bytes      INTEGER CHECK (bytes >= 0),
    count      INTEGER NOT NULL DEFAULT 1 CHECK (count >= 1),
    reason     TEXT,
    title      TEXT,
    ai         TEXT CHECK (ai IS NULL OR ifnull(json_extract(ai, '$.all') IN ('allow', 'deny'), 0)),
    checked_at TEXT,
    PRIMARY KEY (thread_id, turn, position),
    FOREIGN KEY (thread_id, turn) REFERENCES turns (thread_id, number),
    CONSTRAINT given_points_somewhere CHECK (how = 'omitted' OR ref IS NOT NULL
        OR text_id IS NOT NULL),
    CONSTRAINT omitted_has_reason CHECK (how <> 'omitted' OR reason IS NOT NULL),
    CONSTRAINT only_omitted_is_counted CHECK (how = 'omitted' OR count = 1),
    CONSTRAINT value_has_time CHECK ((ai IS NULL) = (checked_at IS NULL))
) STRICT, WITHOUT ROWID;

CREATE TRIGGER given_items_no_replace BEFORE INSERT ON given_items
WHEN EXISTS (SELECT 1 FROM given_items
             WHERE (thread_id, turn, position) = (NEW.thread_id, NEW.turn, NEW.position))
BEGIN SELECT RAISE(ABORT, 'ACZ-24: 渡したものの一覧は置き換えられない'); END;

-- 値と題は、確かめ直すたびに変わる。何を渡したかは変わらない
CREATE TRIGGER given_items_keep BEFORE UPDATE ON given_items
WHEN (NEW.thread_id, NEW.turn, NEW.position, NEW.how, NEW.ref, NEW.text_id, NEW.count)
     IS NOT (OLD.thread_id, OLD.turn, OLD.position, OLD.how, OLD.ref, OLD.text_id, OLD.count)
     OR (OLD.ai IS NOT NULL AND NEW.ai IS NULL)
BEGIN SELECT RAISE(ABORT, 'ACZ-24: 何を渡したかと、確かめた値は消せない'); END;

CREATE TRIGGER given_items_no_delete BEFORE DELETE ON given_items
WHEN NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, 'ACZ-24: 渡したものの一覧は消せない'); END;

-- Turnで変わったファイルの名前
CREATE TABLE turn_files (
    thread_id TEXT NOT NULL,
    turn      INTEGER NOT NULL,
    path      TEXT NOT NULL,
    PRIMARY KEY (thread_id, turn, path),
    FOREIGN KEY (thread_id, turn) REFERENCES turns (thread_id, number)
) STRICT, WITHOUT ROWID;

-- 送れないものを含むTurnのうち、利用者が見て、このプロバイダに渡してよいとした範囲
CREATE TABLE clearances (
    id         TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    thread_id  TEXT NOT NULL,
    provider   TEXT NOT NULL,
    first_turn INTEGER NOT NULL,
    last_turn  INTEGER NOT NULL,
    actor      TEXT NOT NULL,
    at         TEXT NOT NULL,
    FOREIGN KEY (thread_id, first_turn) REFERENCES turns (thread_id, number),
    FOREIGN KEY (thread_id, last_turn) REFERENCES turns (thread_id, number),
    CHECK (last_turn >= first_turn)
) STRICT, WITHOUT ROWID;
