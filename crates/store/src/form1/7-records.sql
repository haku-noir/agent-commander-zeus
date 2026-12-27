-- 記録と設定。

-- 秘密を消した記録。places は消した場所で、`events:12` のように表と番号だけを書き、中身は書かない。DBと
-- 控えのほかだけにあった消去では、空になる。finished_at は、控えを直し、全ファイルを確かめ終えた時刻。
-- 空なら、まだ残っているかもしれない。result は、見つけた所と件数。ACZの決めた言葉と番号だけで、中身は書かない。
-- outside は、消去が届かない所の一覧。場所の名前が入るので、後の消去で消す。どちらも、確かめ終えるまで書き直せる。
-- 控えから戻して、前のDBも読めなかったものは、空になる
CREATE TABLE erasures (
    op_id  TEXT NOT NULL PRIMARY KEY CHECK (length(op_id) = 26),
    places TEXT NOT NULL CHECK (json_valid(places) AND json_type(places) = 'array'),
    reason TEXT,
    actor  TEXT CHECK (actor <> ''),
    at     TEXT NOT NULL,
    finished_at TEXT,
    result  TEXT CHECK (json_valid(result) AND json_type(result) = 'object'),
    outside TEXT CHECK (json_valid(outside) AND json_type(outside) = 'array')
) STRICT, WITHOUT ROWID;

CREATE TRIGGER erasures_no_replace BEFORE INSERT ON erasures
WHEN EXISTS (SELECT 1 FROM erasures WHERE op_id = NEW.op_id)
BEGIN SELECT RAISE(ABORT, 'erasures: 消した記録は変えられない'); END;

CREATE TRIGGER erasures_no_update BEFORE UPDATE ON erasures
WHEN (NEW.op_id, NEW.places, NEW.actor, NEW.at) IS NOT (OLD.op_id, OLD.places, OLD.actor, OLD.at)
     OR (NEW.reason IS NOT OLD.reason AND NOT EXISTS (SELECT 1 FROM erase_gate))
     -- 終わったことと、その時の結果だけは、後から一度だけ書ける
     OR (OLD.finished_at IS NOT NULL
         AND (NEW.finished_at, NEW.result) IS NOT (OLD.finished_at, OLD.result))
     OR (OLD.finished_at IS NOT NULL AND NEW.outside IS NOT OLD.outside
         AND NOT EXISTS (SELECT 1 FROM erase_gate))
BEGIN SELECT RAISE(ABORT, 'erasures: 消した記録は変えられない'); END;

CREATE TRIGGER erasures_no_delete BEFORE DELETE ON erasures
BEGIN SELECT RAISE(ABORT, 'erasures: 消した記録は消せない'); END;

-- 同じ文字列を、WMH、KBP、ACZから消す操作の、製品ごとの様子。途中で落ちても、済んだものと残りを言うため。文字列も、その
-- 照合値も書かない。続きには、利用者がもう一度文字列を渡す。waiting は、まだ呼んでいない。unknown は、呼ぶ前に書き、
-- 答えが分かれば替える。changed と refused は、何も消していない。shown は、初めに見せた件数。見られなかった製品では空。
-- result には、見つけた所、場所の名前、わけが入るので、後の消去で消す
CREATE TABLE erasures_elsewhere (
    op_id      TEXT NOT NULL CHECK (length(op_id) = 26),
    product    TEXT NOT NULL CHECK (product IN ('wmh', 'kbp', 'acz')),
    state      TEXT NOT NULL CHECK (state IN ('waiting', 'unknown', 'done', 'pending', 'changed', 'refused')),
    shown      INTEGER CHECK (shown >= 0),
    reason     TEXT NOT NULL,
    result     TEXT CHECK (json_valid(result) AND json_type(result) = 'object'),
    at         TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (op_id, product)
) STRICT, WITHOUT ROWID;

CREATE TRIGGER erasures_elsewhere_no_update BEFORE UPDATE ON erasures_elsewhere
WHEN (NEW.op_id, NEW.product, NEW.shown, NEW.at) IS NOT (OLD.op_id, OLD.product, OLD.shown, OLD.at)
     OR (NEW.reason <> OLD.reason AND NOT EXISTS (SELECT 1 FROM erase_gate))
     OR (OLD.state = 'done' AND NEW.state <> 'done')
BEGIN SELECT RAISE(ABORT, 'erasures_elsewhere: 消した記録は変えられない'); END;

CREATE TRIGGER erasures_elsewhere_no_delete BEFORE DELETE ON erasures_elsewhere
BEGIN SELECT RAISE(ABORT, 'erasures_elsewhere: 消した記録は消せない'); END;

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

CREATE TRIGGER notifications_insert_once BEFORE INSERT ON notifications
WHEN EXISTS (SELECT 1 FROM notifications WHERE id = NEW.id OR once = NEW.once)
BEGIN SELECT RAISE(ABORT, 'notifications: もう一度だけの知らせを出してある'); END;

CREATE TRIGGER notifications_not_erased BEFORE INSERT ON notifications
WHEN EXISTS (SELECT 1 FROM threads WHERE id = NEW.thread_id AND deleted_at IS NOT NULL)
     AND NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, '消した会話に、中身は足せない'); END;

CREATE TRIGGER notifications_keep_once BEFORE UPDATE ON notifications
WHEN (NEW.id, NEW.once) IS NOT (OLD.id, OLD.once)
BEGIN SELECT RAISE(ABORT, 'notifications: 一度だけの印は変えられない'); END;

CREATE TRIGGER notifications_no_delete BEFORE DELETE ON notifications
WHEN OLD.once IS NOT NULL AND NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, 'notifications: 一度だけの知らせは消せない'); END;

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

CREATE TRIGGER attachments_not_erased BEFORE INSERT ON attachments
WHEN EXISTS (SELECT 1 FROM threads WHERE id = NEW.thread_id AND deleted_at IS NOT NULL)
     AND NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, '消した会話に、中身は足せない'); END;

CREATE TABLE settings (
    key        TEXT NOT NULL PRIMARY KEY CHECK (key <> ''),
    value      TEXT NOT NULL CHECK (json_valid(value)),
    updated_at TEXT NOT NULL
) STRICT, WITHOUT ROWID;
