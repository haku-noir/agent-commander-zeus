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
-- 待ちに戻したTurn（T8）をもう一度送るときは、前の回の行を残し、続きの番号から足す。
-- count は、まとめて省いた件数。title は、相手から最後に読んだ題。
--
-- 送ってよいかの値は、二つに分けて持つ。messages と turn_inputs の同じ名前の列も、同じ決まりにする。
--   source_ai    相手（WMHかKBP）から最後に読んだ値。読み直すたびに、そのまま置き換える。
--                source_checked_at は、それを確かめた時刻。
--   enforced_ai  ACZが使う値。送ってよいかは、必ずこちらで決める。
-- 【注意】source_ai を enforced_ai へ丸ごと写さない。相手が控えから戻ると、読んだ値は緩んでいる
-- ことがあり、写すと、守っていた「送れない」が消える。enforced_ai に反映するのは、前の source_ai と
-- 比べて、相手の側で変わったプロバイダだけ。どう反映するかは acz-rules が決める。
-- enforced_ai がNULLなら、値を確かめたことがなく、どのプロバイダにも送れない（ACZ-23）。
-- 会話の値のファイルを読めないときのように、source_ai がないまま enforced_ai だけを厳しくすることはある
CREATE TABLE given_items (
    thread_id         TEXT NOT NULL,
    turn              INTEGER NOT NULL,
    position          INTEGER NOT NULL CHECK (position >= 1),
    how               TEXT NOT NULL CHECK (how IN ('given', 'omitted', 'opened')),
    section           TEXT,
    ref               TEXT,
    text_id           TEXT REFERENCES given_texts (id),
    range             TEXT,
    bytes             INTEGER CHECK (bytes >= 0),
    count             INTEGER NOT NULL DEFAULT 1 CHECK (count >= 1),
    reason            TEXT,
    title             TEXT,
    source_ai         TEXT CHECK (source_ai IS NULL
                          OR (json_valid(source_ai)
                          AND ifnull(json_extract(source_ai, '$.all') IN ('allow', 'deny'), 0)
                          AND ifnull(json_type(source_ai, '$.except'), 'object') = 'object')),
    source_checked_at TEXT,
    enforced_ai       TEXT CHECK (enforced_ai IS NULL
                          OR (json_valid(enforced_ai)
                          AND ifnull(json_extract(enforced_ai, '$.all') IN ('allow', 'deny'), 0)
                          AND ifnull(json_type(enforced_ai, '$.except'), 'object') = 'object')),
    PRIMARY KEY (thread_id, turn, position),
    FOREIGN KEY (thread_id, turn) REFERENCES turns (thread_id, number),
    CONSTRAINT given_points_somewhere CHECK (how = 'omitted' OR ref IS NOT NULL
        OR text_id IS NOT NULL),
    CONSTRAINT omitted_has_reason CHECK (how <> 'omitted' OR reason IS NOT NULL),
    CONSTRAINT only_omitted_is_counted CHECK (how = 'omitted' OR count = 1),
    CONSTRAINT source_value_has_time CHECK ((source_ai IS NULL) = (source_checked_at IS NULL)),
    CONSTRAINT read_value_is_enforced CHECK (source_ai IS NULL OR enforced_ai IS NOT NULL)
) STRICT, WITHOUT ROWID;

CREATE INDEX given_items_ref ON given_items (ref) WHERE ref IS NOT NULL;
CREATE INDEX given_items_text ON given_items (text_id) WHERE text_id IS NOT NULL;

CREATE TRIGGER given_items_no_replace BEFORE INSERT ON given_items
WHEN EXISTS (SELECT 1 FROM given_items
             WHERE (thread_id, turn, position) = (NEW.thread_id, NEW.turn, NEW.position))
BEGIN SELECT RAISE(ABORT, 'ACZ-24: 渡したものの一覧は置き換えられない'); END;

CREATE TRIGGER given_items_not_erased BEFORE INSERT ON given_items
WHEN EXISTS (SELECT 1 FROM threads WHERE id = NEW.thread_id AND deleted_at IS NOT NULL)
     AND NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, '消した会話に、中身は足せない'); END;

-- 値と題は、確かめ直すたびに変わる。何を渡したかは変わらない
CREATE TRIGGER given_items_keep BEFORE UPDATE ON given_items
WHEN (NEW.thread_id, NEW.turn, NEW.position, NEW.how, NEW.count)
     IS NOT (OLD.thread_id, OLD.turn, OLD.position, OLD.how, OLD.count)
     OR ((NEW.ref, NEW.text_id) IS NOT (OLD.ref, OLD.text_id) AND NOT EXISTS (SELECT 1 FROM erase_gate))
     OR (OLD.source_ai IS NOT NULL AND NEW.source_ai IS NULL)
     OR (OLD.enforced_ai IS NOT NULL AND NEW.enforced_ai IS NULL)
BEGIN SELECT RAISE(ABORT, 'ACZ-24: 何を渡したかと、確かめた値は消せない'); END;

CREATE TRIGGER given_items_value_moved AFTER UPDATE OF enforced_ai ON given_items
WHEN NEW.enforced_ai IS NOT OLD.enforced_ai
BEGIN
    INSERT INTO value_moves (thread_id, turn) VALUES (NEW.thread_id, NEW.turn) ON CONFLICT DO NOTHING;
END;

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

CREATE TRIGGER turn_files_not_erased BEFORE INSERT ON turn_files
WHEN EXISTS (SELECT 1 FROM threads WHERE id = NEW.thread_id AND deleted_at IS NOT NULL)
     AND NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, '消した会話に、中身は足せない'); END;

-- 送れないものを含むTurnのうち、利用者が見て、このプロバイダに渡してよいとしたもの。turns は、
-- turns.included と同じ書き方の、番号の範囲の列。見ていないTurnが間にあれば、範囲を分ける。
-- 許した後に新しく送れなくなったら、行は残し、ended_at と理由を付けて外す
CREATE TABLE clearances (
    id         TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    thread_id  TEXT NOT NULL REFERENCES threads (id),
    provider   TEXT NOT NULL,
    turns      TEXT NOT NULL CHECK (json_valid(turns) AND json_type(turns) = 'array'
                   AND json_array_length(turns) >= 1),
    actor      TEXT NOT NULL,
    at         TEXT NOT NULL,
    ended_at   TEXT,
    end_reason TEXT,
    CONSTRAINT clearance_end_has_reason CHECK ((ended_at IS NULL) = (end_reason IS NULL))
) STRICT, WITHOUT ROWID;

CREATE TRIGGER clearances_no_replace BEFORE INSERT ON clearances
WHEN EXISTS (SELECT 1 FROM clearances WHERE id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'ACZ-24: 許した範囲は置き換えられない'); END;

CREATE TRIGGER clearances_not_erased BEFORE INSERT ON clearances
WHEN EXISTS (SELECT 1 FROM threads WHERE id = NEW.thread_id AND deleted_at IS NOT NULL)
     AND NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, '消した会話に、中身は足せない'); END;

CREATE TRIGGER clearances_answered_turns BEFORE INSERT ON clearances
WHEN EXISTS (
        SELECT 1 FROM json_each(NEW.turns) AS one WHERE NOT CASE
            WHEN one.type <> 'array' OR json_array_length(one.value) <> 2 THEN 0
            WHEN json_type(one.value, '$[0]') <> 'integer'
                 OR json_type(one.value, '$[1]') <> 'integer' THEN 0
            ELSE one.value ->> 0 <= one.value ->> 1
                -- 次の範囲は、間を空けて始まる
                AND ifnull(json_extract(NEW.turns, '$[' || (one.key + 1) || '][0]') > (one.value ->> 1) + 1, 1)
                -- 範囲の番号が、すべて条件に合う
                AND (one.value ->> 1) - (one.value ->> 0) + 1 = (
                    SELECT count(*) FROM turns WHERE thread_id = NEW.thread_id
                    AND number BETWEEN one.value ->> 0 AND one.value ->> 1 AND answer_order IS NOT NULL)
            END)
BEGIN SELECT RAISE(ABORT, 'clearances: turns は、送ったことのあるTurnの番号の範囲だけ'); END;

-- 会話の値を利用者が厳しくしたら、新しく送れなくなるプロバイダの許しは終える。緩めただけでは終えない
CREATE TRIGGER clearances_end_with_thread_value AFTER UPDATE OF ai ON threads
BEGIN
    UPDATE clearances SET ended_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), end_reason = '会話の値が厳しくなった'
    WHERE thread_id = NEW.id AND ended_at IS NULL
        AND ifnull(json_extract(OLD.ai, '$.except."' || provider || '"'), json_extract(OLD.ai, '$.all')) = 'allow'
        AND ifnull(json_extract(NEW.ai, '$.except."' || provider || '"'), json_extract(NEW.ai, '$.all')) IS NOT 'allow';
END;

CREATE TRIGGER clearances_only_end BEFORE UPDATE ON clearances
WHEN (NEW.id, NEW.thread_id, NEW.provider, NEW.turns, NEW.actor, NEW.at)
        IS NOT (OLD.id, OLD.thread_id, OLD.provider, OLD.turns, OLD.actor, OLD.at)
     OR (OLD.ended_at IS NOT NULL AND (NEW.ended_at IS NOT OLD.ended_at OR NOT EXISTS (SELECT 1 FROM erase_gate)))
BEGIN SELECT RAISE(ABORT, 'ACZ-24: 許した範囲は変えられず、外したら戻せない'); END;

CREATE TRIGGER clearances_no_delete BEFORE DELETE ON clearances
WHEN NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, 'ACZ-24: 許しの記録は消せない'); END;
