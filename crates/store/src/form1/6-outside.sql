-- WMHとKBPとのやり取りと、ほかの製品に知らせる変化（docs/DETAIL.md 11章）。

-- 画面での操作。送る前に保存し、結果が分かるまで同じ操作IDで送り直す（ACZ-29）。
-- missing は、相手を控えから戻して、結果が分からなくなったか、履歴から無くなったもの。利用者が選べば、送り直せる。
-- 送り直すと、result に、その時の相手の位置だけを置く。abandoned は、結果が分からないまま、会話と一緒に中身を消した
-- ものと、利用者が送らないと決めたもの。もう送らない。待ちのものは、空の中身にできない
CREATE TABLE outbox (
    op_id       TEXT NOT NULL PRIMARY KEY CHECK (length(op_id) = 26),
    product     TEXT NOT NULL CHECK (product IN ('wmh', 'kbp')),
    command     TEXT NOT NULL CHECK (command <> ''),
    input       TEXT NOT NULL CHECK (json_type(input) = 'object'),
    actor       TEXT NOT NULL,
    thread_id   TEXT REFERENCES threads (id),
    state       TEXT NOT NULL CHECK (state IN ('pending', 'done', 'conflict', 'refused', 'missing',
                    'abandoned')),
    result      TEXT CHECK (json_valid(result)),
    created_at  TEXT NOT NULL,
    finished_at TEXT,
    CONSTRAINT pending_is_unfinished CHECK (state <> 'pending' OR finished_at IS NULL),
    CONSTRAINT pending_has_input CHECK (state <> 'pending' OR input <> '{}'),
    CONSTRAINT finished_has_result CHECK (state = 'pending'
        OR (finished_at IS NOT NULL AND result IS NOT NULL))
) STRICT, WITHOUT ROWID;

CREATE TRIGGER outbox_no_replace BEFORE INSERT ON outbox
WHEN EXISTS (SELECT 1 FROM outbox WHERE op_id = NEW.op_id)
BEGIN SELECT RAISE(ABORT, 'ACZ-29: 送る操作は置き換えられない'); END;

CREATE TRIGGER outbox_keep BEFORE UPDATE ON outbox
WHEN (NEW.op_id, NEW.product, NEW.command, NEW.thread_id, NEW.created_at)
     IS NOT (OLD.op_id, OLD.product, OLD.command, OLD.thread_id, OLD.created_at)
     -- 名乗りには、KBPだけのときの利用者の名前が入る
     OR ((NEW.input <> OLD.input OR NEW.actor <> OLD.actor) AND NOT EXISTS (SELECT 1 FROM erase_gate))
BEGIN SELECT RAISE(ABORT, 'ACZ-29: 同じ操作IDの内容は変えられない'); END;

-- 済んだ操作は、相手の履歴から消えたと分かったとき（missing）だけ、利用者が選んで送り直せる
CREATE TRIGGER outbox_stay_done BEFORE UPDATE ON outbox
WHEN OLD.state = 'done' AND (NEW.state NOT IN ('done', 'missing')
        OR NEW.finished_at IS NOT OLD.finished_at
        OR (NEW.result IS NOT OLD.result AND NOT EXISTS (SELECT 1 FROM erase_gate)))
BEGIN SELECT RAISE(ABORT, 'ACZ-29: 済んだ操作は、待ちに戻せない'); END;

CREATE TRIGGER outbox_stay_abandoned BEFORE UPDATE ON outbox
WHEN OLD.state = 'abandoned' AND NEW.state <> OLD.state
BEGIN SELECT RAISE(ABORT, 'ACZ-29: 中身を消した操作は、送り直せない'); END;

CREATE TRIGGER outbox_no_delete BEFORE DELETE ON outbox
BEGIN SELECT RAISE(ABORT, 'ACZ-29: 送る操作は消せない'); END;

-- changes の、どこまで読んだか。入力にする読み方（inputs）と、Turnの準備で公開範囲と消去だけを
-- 読む読み方（visibility）と、送った操作が相手に残っているかを確かめ終えた所（sent）で、位置を別に持つ
CREATE TABLE feed_positions (
    product    TEXT NOT NULL CHECK (product IN ('wmh', 'kbp')),
    purpose    TEXT NOT NULL CHECK (purpose IN ('inputs', 'visibility', 'sent', 'erasing')),
    -- erasing は消された写しを確認中の印。position には空文字を入れる
    -- visibility では、まだ取っていないか、changes を扱えない製品なら NULL
    position   TEXT CHECK (position IS NOT NULL OR purpose = 'visibility'),
    updated_at TEXT NOT NULL,
    -- 参照を全部開き直した時の、このDBの世代。今と違えば、控えから戻した後に、まだ読み終えていない
    generation TEXT,
    PRIMARY KEY (product, purpose)
) STRICT, WITHOUT ROWID;

-- 復元後（0）か公開範囲の変更後（1）に、確かめ直せていない参照。持つ会話の送信だけを止める。
CREATE TABLE unsure_refs (
    id      TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    product TEXT NOT NULL CHECK (product IN ('wmh', 'kbp')),
    ref     TEXT NOT NULL UNIQUE,
    at      TEXT NOT NULL,
    changed INTEGER NOT NULL DEFAULT 0 CHECK (changed IN (0, 1))
) STRICT, WITHOUT ROWID;

-- 届けた知らせの鍵。about は、決まったこと（ruling）か、それが履歴から消えたこと（vanished）か。
-- thread_id がNULLなら、届ける相手のThreadがなく、利用者にだけ示した。対象は、版と箇所を付けずに書く
CREATE TABLE delivered (
    op_id      TEXT NOT NULL,
    target_ref TEXT NOT NULL CHECK ((target_ref GLOB 'wmh:question/?*' OR target_ref GLOB 'wmh:report/?*'
                   OR target_ref GLOB 'wmh:goal/?*' OR target_ref GLOB 'wmh:task/?*'
                   OR target_ref GLOB 'kbp:proposal/?*') AND target_ref NOT GLOB '*[@#]*'),
    thread_id  TEXT REFERENCES threads (id),
    about      TEXT NOT NULL CHECK (about IN ('ruling', 'vanished')),
    at         TEXT NOT NULL
) STRICT;

CREATE UNIQUE INDEX delivered_key ON delivered (op_id, target_ref, about, ifnull(thread_id, ''));

CREATE TRIGGER delivered_once BEFORE INSERT ON delivered
WHEN EXISTS (SELECT 1 FROM delivered WHERE (op_id, target_ref, about, thread_id)
             IS (NEW.op_id, NEW.target_ref, NEW.about, NEW.thread_id))
BEGIN SELECT RAISE(ABORT, 'ACZ-30: もう届けてある'); END;

CREATE TRIGGER delivered_no_update BEFORE UPDATE ON delivered
BEGIN SELECT RAISE(ABORT, 'ACZ-30: 届けた記録は変えられない'); END;

CREATE TRIGGER delivered_no_delete BEFORE DELETE ON delivered
BEGIN SELECT RAISE(ABORT, 'ACZ-30: 届けた記録は消せない'); END;

-- Threadが、利用者の答えや判断を待っている対象。使い道は二つ：
-- 1. 問いの答えを待つ間は、催促しない（ACZ-50）。問いかどうかは、参照の種類から分かる。
-- 2. 相手が控えから戻ったら（resync）、終わっていない行の対象を読み直す。
-- 対象は、版と箇所を付けずに書く。担当が新しいThreadへ移ったら、終わっていない行の thread_id を移す。
-- 届け先を決めるときは、終わった行も見る。受入の取り消しのように、後から変わる判断があるため
CREATE TABLE awaited (
    id         TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    thread_id  TEXT NOT NULL REFERENCES threads (id),
    target_ref TEXT NOT NULL CHECK ((target_ref GLOB 'wmh:question/?*' OR target_ref GLOB 'wmh:report/?*'
                   OR target_ref GLOB 'wmh:goal/?*' OR target_ref GLOB 'wmh:task/?*'
                   OR target_ref GLOB 'kbp:proposal/?*') AND target_ref NOT GLOB '*[@#]*'),
    asked_at   TEXT NOT NULL,
    ended_at   TEXT
) STRICT, WITHOUT ROWID;

CREATE UNIQUE INDEX awaited_once ON awaited (thread_id, target_ref) WHERE ended_at IS NULL;

CREATE TRIGGER awaited_insert BEFORE INSERT ON awaited
WHEN EXISTS (SELECT 1 FROM awaited WHERE id = NEW.id OR (ended_at IS NULL AND NEW.ended_at IS NULL
        AND (thread_id, target_ref) = (NEW.thread_id, NEW.target_ref)))
BEGIN SELECT RAISE(ABORT, 'awaited: もう待っている対象'); END;

CREATE TRIGGER awaited_move BEFORE UPDATE ON awaited
WHEN EXISTS (SELECT 1 FROM awaited WHERE id <> OLD.id AND ended_at IS NULL AND NEW.ended_at IS NULL
        AND (thread_id, target_ref) = (NEW.thread_id, NEW.target_ref))
BEGIN SELECT RAISE(ABORT, 'awaited: もう待っている対象'); END;

CREATE TRIGGER awaited_keep BEFORE UPDATE ON awaited
WHEN OLD.ended_at IS NOT NULL
     OR (NEW.id, NEW.target_ref, NEW.asked_at) IS NOT (OLD.id, OLD.target_ref, OLD.asked_at)
BEGIN SELECT RAISE(ABORT, 'awaited: 待っている対象は変えられず、終わったら戻せない'); END;

CREATE TRIGGER awaited_no_delete BEFORE DELETE ON awaited
BEGIN SELECT RAISE(ABORT, 'awaited: 待っている対象は消せない'); END;

-- acz changes が返す変化。seq と meta の世代が、位置になる。redacted は、消した所がThreadに関わるときだけ
-- 出す。消した記録そのものは erasures に置く。first_turn は、変わったか、消した、最初のTurn。題だけを
-- 消したときのように、Turnに関わらなければNULL。控えから戻すときは、もうない会話とTurnの分も、番号のない行で書き足す
-- （crates/store/src/retold.rs）。会話がなくてもよいので、外部キーでなく、下のトリガーで見る
CREATE TABLE changes (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT CHECK (seq >= 1),
    type       TEXT NOT NULL CHECK (type IN ('visibility', 'redacted', 'lost')),
    thread_id  TEXT NOT NULL,
    first_turn INTEGER,
    source     TEXT,
    actor      TEXT,
    op_id      TEXT NOT NULL,
    at         TEXT NOT NULL,
    FOREIGN KEY (thread_id, first_turn) REFERENCES turns (thread_id, number),
    CONSTRAINT lost_has_no_turn CHECK (type <> 'lost' OR first_turn IS NULL)
) STRICT;

CREATE TRIGGER changes_have_talk BEFORE INSERT ON changes
WHEN NOT EXISTS (SELECT 1 FROM threads WHERE id = NEW.thread_id)
     AND (NEW.type = 'lost' OR NEW.first_turn IS NOT NULL OR NOT EXISTS (SELECT 1 FROM erase_gate))
BEGIN SELECT RAISE(ABORT, 'changes: 会話がない'); END;

CREATE TRIGGER changes_have_turn BEFORE INSERT ON changes
WHEN NEW.type = 'visibility' AND NEW.first_turn IS NULL AND NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, 'changes: 変わったTurnの番号がない'); END;

CREATE TRIGGER changes_no_replace BEFORE INSERT ON changes
WHEN EXISTS (SELECT 1 FROM changes WHERE seq = NEW.seq)
BEGIN SELECT RAISE(ABORT, 'changes: 知らせる変化は追記だけ'); END;

CREATE TRIGGER changes_at_the_end AFTER INSERT ON changes
WHEN NEW.seq < (SELECT max(seq) FROM changes)
BEGIN SELECT RAISE(ABORT, 'changes: 知らせる変化は追記だけ'); END;

CREATE TRIGGER changes_no_update BEFORE UPDATE ON changes
WHEN NOT EXISTS (SELECT 1 FROM erase_gate)
     OR (NEW.seq, NEW.type, NEW.thread_id, NEW.first_turn, NEW.actor, NEW.op_id, NEW.at)
        IS NOT (OLD.seq, OLD.type, OLD.thread_id, OLD.first_turn, OLD.actor, OLD.op_id, OLD.at)
BEGIN SELECT RAISE(ABORT, 'changes: 知らせる変化は追記だけ'); END;

CREATE TRIGGER changes_no_delete BEFORE DELETE ON changes
BEGIN SELECT RAISE(ABORT, 'changes: 知らせる変化は追記だけ'); END;
