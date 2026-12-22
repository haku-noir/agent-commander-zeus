-- DBの形の1番目。決まりは docs/DETAIL.md 3章。
-- `INSERT OR REPLACE` は、削除のトリガーを動かさずに前の行を消す。書き換えない表には、
-- 書く前に同じ鍵の行を調べるトリガーも置く。

-- 1行だけ。generation はDBの世代で、控えから戻すと変わる
CREATE TABLE meta (
    id         INTEGER PRIMARY KEY CHECK (id = 1),
    generation TEXT NOT NULL CHECK (length(generation) = 26)
) STRICT;

-- 受けた操作ID。断った操作は残さない。result は、変わった対象の参照と状態だけで、本文は入れない
CREATE TABLE requests (
    op_id     TEXT NOT NULL PRIMARY KEY CHECK (length(op_id) = 26),
    operation TEXT NOT NULL CHECK (operation <> ''),
    digest    BLOB NOT NULL CHECK (length(digest) = 32),
    result    TEXT NOT NULL CHECK (json_valid(result)),
    at        TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TRIGGER requests_no_replace BEFORE INSERT ON requests
WHEN EXISTS (SELECT 1 FROM requests WHERE op_id = NEW.op_id)
BEGIN SELECT RAISE(ABORT, 'requests: 記録した操作IDは変えられない'); END;

CREATE TRIGGER requests_no_update BEFORE UPDATE ON requests
BEGIN SELECT RAISE(ABORT, 'requests: 記録した操作IDは変えられない'); END;

CREATE TRIGGER requests_no_delete BEFORE DELETE ON requests
BEGIN SELECT RAISE(ABORT, 'requests: 記録した操作IDは消せない'); END;
