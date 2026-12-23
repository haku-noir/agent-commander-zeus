-- DBの形の1番目。決まりは docs/DETAIL.md 3章。
-- `INSERT OR REPLACE` は、削除のトリガーを動かさずに前の行を消す。書き換えない表には、
-- 書く前に同じ鍵の行を調べるトリガーも置く。

-- 1行だけ。generation はDBの世代で、控えから戻すと変わる。
-- mark_series と mark は最後の印の世代と番号、turn_ceiling と number_ceiling は使ってよい番号の上限
-- （Turnと、更新番号）。mark_series は、初めて開くまではNULL。
-- どれも backup/ に先に書き、同じ確定でここにも残す。合えば、手で古いものに替えられたDBではない。
-- run_started_at と run_ended_at は、実行係を始めた時刻と、落ちずに終えた時刻。始めたまま終わりがなければ、
-- 落ちている。crashed_at は、前に始めたときに落ちていたと分かった時刻。落ちた時刻そのものは分からない
CREATE TABLE meta (
    id             INTEGER PRIMARY KEY CHECK (id = 1),
    generation     TEXT NOT NULL CHECK (length(generation) = 26),
    mark_series    TEXT CHECK (length(mark_series) = 26),
    mark           INTEGER NOT NULL DEFAULT 0 CHECK (mark >= 0),
    turn_ceiling   INTEGER NOT NULL DEFAULT 0 CHECK (turn_ceiling >= 0),
    number_ceiling INTEGER NOT NULL DEFAULT 0 CHECK (number_ceiling >= 0),
    run_started_at TEXT,
    run_ended_at   TEXT CHECK (run_ended_at IS NULL OR run_started_at IS NOT NULL),
    crashed_at     TEXT CHECK (crashed_at IS NULL OR run_started_at IS NOT NULL)
) STRICT;

-- 秘密を消す間（erase_gate を開けている間）だけ、文字列の列を置き換えられる。文字列の列を足したら、
-- 置き換えられるようにするか、秘密が入らない訳を table_tests/erasing.rs に書く。

-- 受けた操作ID。断った操作は残さない。result は、変わった対象の参照と状態だけで、本文は入れない。
-- digest は内容の照合値。秘密を消すときは、すべての行で空にする。どれが秘密に関わるか分からず、短い
-- 文字列は照合値から当てられるため。空なら、内容を比べずに、最初の結果を返す
CREATE TABLE requests (
    op_id     TEXT NOT NULL PRIMARY KEY CHECK (length(op_id) = 26),
    operation TEXT NOT NULL CHECK (operation <> ''),
    digest    BLOB CHECK (length(digest) = 32),
    result    TEXT NOT NULL CHECK (json_valid(result)),
    at        TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TRIGGER requests_no_replace BEFORE INSERT ON requests
WHEN EXISTS (SELECT 1 FROM requests WHERE op_id = NEW.op_id)
BEGIN SELECT RAISE(ABORT, 'requests: 記録した操作IDは変えられない'); END;

CREATE TRIGGER requests_with_digest BEFORE INSERT ON requests
WHEN NEW.digest IS NULL
BEGIN SELECT RAISE(ABORT, 'requests: 照合値のない操作IDは記録しない'); END;

CREATE TRIGGER requests_no_update BEFORE UPDATE ON requests
WHEN NEW.digest IS NOT NULL OR NOT EXISTS (SELECT 1 FROM erase_gate)
     OR (NEW.op_id, NEW.operation, NEW.result, NEW.at) IS NOT (OLD.op_id, OLD.operation, OLD.result, OLD.at)
BEGIN SELECT RAISE(ABORT, 'requests: 記録した操作IDは変えられない'); END;

CREATE TRIGGER requests_no_delete BEFORE DELETE ON requests
BEGIN SELECT RAISE(ABORT, 'requests: 記録した操作IDは消せない'); END;
