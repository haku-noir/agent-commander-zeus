-- 会話とやり取り。状態の名前は docs/DETAIL.md 4章と5章。
--
-- source_ai、source_checked_at、enforced_ai は、WMHとKBPの参照の値。意味と、【注意】source_ai を
-- enforced_ai へ丸ごと写さないことは、4-given.sql の given_items と同じ。参照がなければ、三つともNULL。
--
-- 値の列（ai、source_ai、enforced_ai）は、必ず Rust の AiValue で書き、読む。ここで見るのは大まかな形
-- だけで、鍵の重なりは分からない。重なると、読む道具によって違う値になる

-- 会話や秘密を消す間だけ、追記だけの決まりを外す口。使い方：
--   BEGIN IMMEDIATE;
--   INSERT INTO erase_gate DEFAULT VALUES;   -- 開ける
--   （文字列を「［消去］」に置き換えるか、消す。erasures に記録する）
--   DELETE FROM erase_gate;                  -- 閉める
--   COMMIT;
-- blocker は id が2の行を指すが、id は1しか入らないので、行がある間は外部キーに反したままになる。
-- 確かめるのは確定のとき（DEFERRED）なので、途中は書けるが、閉め忘れると確定できない。
-- 外部キーを切った接続では効かないので、Writer は開くときに残りを消す。
CREATE TABLE erase_gate (
    id      INTEGER PRIMARY KEY CHECK (id = 1),
    blocker INTEGER NOT NULL DEFAULT 2 CHECK (blocker = 2)
            REFERENCES erase_gate (id) DEFERRABLE INITIALLY DEFERRED
) STRICT;

-- 分岐で、終わったTurnを新しい会話へ写す間だけ、番号の決まりと入力を入れる決まりを外す口。使い方は
-- erase_gate と同じで、開けたまま確定できない。開けられるのは、分岐元があり、消していない、Turnのまだない
-- 会話に対してだけで、外れるのはその会話の分だけ。Writer は開くときに残りを消す
CREATE TABLE fork_gate (
    id        INTEGER PRIMARY KEY CHECK (id = 1),
    thread_id TEXT NOT NULL REFERENCES threads (id),
    blocker   INTEGER NOT NULL DEFAULT 2 CHECK (blocker = 2)
              REFERENCES fork_gate (id) DEFERRABLE INITIALLY DEFERRED
) STRICT;

-- provider、model、effort は、このThreadだけの一時的な指定。
-- 消したThreadは、番号と日時を残すために行を残し、題を空ける
-- 消したThreadには、中身の行を足せない（各表の *_not_erased）。消した後に届いた出力が、書き戻さないため。
-- どの表に要るかは、消すときに空にする表（reapply.rs の EMPTIED）で決まる
-- left_out は、プロバイダを替えるときに、会話から抜くと決めたTurn（turns.included と同じ書き方）。NULLは、
-- 選んでいないことで、最後に送ったTurnの included から分かる。替えた先で送ったTurnが読まれたら、NULLに戻す
-- continued_by は、担当を続けるか替えるかして、この続きをする新しいThread（7章）。担当を外すのと同じ
-- 保存で書く。担当のないThreadにも続きはあるので、thread_actors ではなく、ここに置く
CREATE TABLE threads (
    id           TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    title        TEXT,
    workspace_id TEXT NOT NULL REFERENCES workspaces (id),
    profile_id   TEXT NOT NULL REFERENCES profiles (id),
    provider     TEXT,
    model        TEXT,
    effort       TEXT,
    started_by   TEXT REFERENCES threads (id),
    forked_from  TEXT,
    forked_turn  INTEGER,
    continued_by TEXT REFERENCES threads (id),
    left_out     TEXT CHECK (left_out IS NULL OR (json_valid(left_out) AND json_type(left_out) = 'array')),
    ai           TEXT NOT NULL CHECK ((json_valid(ai)
                      AND ifnull(json_extract(ai, '$.all') IN ('allow', 'deny'), 0)
                      AND ifnull(json_type(ai, '$.except'), 'object') = 'object')),
    rev          INTEGER NOT NULL DEFAULT 1,
    created_at   TEXT NOT NULL,
    archived_at  TEXT,
    deleted_at   TEXT,
    FOREIGN KEY (forked_from, forked_turn) REFERENCES turns (thread_id, number),
    CONSTRAINT fork_has_turn CHECK ((forked_from IS NULL) = (forked_turn IS NULL)),
    CONSTRAINT deleted_has_no_title CHECK (deleted_at IS NULL OR title IS NULL)
) STRICT, WITHOUT ROWID;

CREATE TRIGGER threads_no_replace BEFORE INSERT ON threads
WHEN EXISTS (SELECT 1 FROM threads WHERE id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'threads: 置き換えられない'); END;

CREATE TRIGGER fork_gate_for_a_new_fork BEFORE INSERT ON fork_gate
WHEN NOT EXISTS (SELECT 1 FROM threads WHERE id = NEW.thread_id
        AND forked_from IS NOT NULL AND deleted_at IS NULL)
     OR EXISTS (SELECT 1 FROM turns WHERE thread_id = NEW.thread_id)
BEGIN SELECT RAISE(ABORT, 'ACZ-16: この口は、作ったばかりの分岐した会話にだけ開ける'); END;

CREATE TRIGGER fork_gate_no_update BEFORE UPDATE ON fork_gate
BEGIN SELECT RAISE(ABORT, 'ACZ-16: 分岐の口は変えられない'); END;

CREATE TRIGGER threads_keep_origin BEFORE UPDATE ON threads
WHEN (NEW.id, NEW.started_by, NEW.forked_from, NEW.forked_turn, NEW.created_at)
     IS NOT (OLD.id, OLD.started_by, OLD.forked_from, OLD.forked_turn, OLD.created_at)
BEGIN SELECT RAISE(ABORT, 'ACZ-16: 起動元と分岐元は変えられない'); END;

-- 届けた知らせは、続きをたどって数える。続く先を、まだ続いていない、ほかの続きでもないThreadに
-- 限れば、輪にも合流にもならない
CREATE TRIGGER threads_continue BEFORE UPDATE ON threads
WHEN NEW.continued_by IS NOT OLD.continued_by AND (
        OLD.continued_by IS NOT NULL OR NEW.continued_by = OLD.id OR EXISTS (
            SELECT 1 FROM threads WHERE continued_by = NEW.continued_by
            OR (id = NEW.continued_by AND continued_by IS NOT NULL)))
BEGIN SELECT RAISE(ABORT, 'threads: 続きをするThreadは一度だけ決め、輪や合流にしない'); END;

CREATE TRIGGER threads_start_open BEFORE INSERT ON threads
WHEN NEW.continued_by IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'threads: 続きをするThreadは、作った後に決める'); END;

CREATE TRIGGER threads_no_delete BEFORE DELETE ON threads
BEGIN SELECT RAISE(ABORT, 'ACZ-6: Threadの行は消せない'); END;

-- 担当との結び付き。保管と削除で外し（detached_at）、空いていれば同じ担当だけを付け直せる
CREATE TABLE thread_actors (
    thread_id   TEXT NOT NULL PRIMARY KEY REFERENCES threads (id),
    actor       TEXT NOT NULL CHECK (actor <> ''),
    attached_at TEXT NOT NULL,
    detached_at TEXT
) STRICT, WITHOUT ROWID;

CREATE UNIQUE INDEX thread_actors_one_thread ON thread_actors (actor) WHERE detached_at IS NULL;

CREATE TRIGGER thread_actors_insert BEFORE INSERT ON thread_actors
WHEN EXISTS (SELECT 1 FROM thread_actors WHERE thread_id = NEW.thread_id
             OR (actor = NEW.actor AND detached_at IS NULL AND NEW.detached_at IS NULL))
BEGIN SELECT RAISE(ABORT, 'ACZ-37: 担当は、一つのThreadに一人、同時に一つのThreadだけ'); END;

CREATE TRIGGER thread_actors_update BEFORE UPDATE ON thread_actors
WHEN (NEW.thread_id, NEW.actor) IS NOT (OLD.thread_id, OLD.actor)
     OR (NEW.detached_at IS NULL AND EXISTS (
            SELECT 1 FROM thread_actors
            WHERE actor = NEW.actor AND detached_at IS NULL AND thread_id <> OLD.thread_id))
BEGIN SELECT RAISE(ABORT, 'ACZ-37: 付けた担当は替えられず、使われている担当は付けられない'); END;

CREATE TRIGGER thread_actors_no_delete BEFORE DELETE ON thread_actors
BEGIN SELECT RAISE(ABORT, 'ACZ-37: 担当の記録は消せない'); END;

-- 1行が、プロバイダ側の会話一本。再開しても同じ行を使い、プロセスだけを書き換える。
-- *_version は、指示欄に入れた版。instructed_from は、作業場所の指示が、どこのものか（元の作業場所のことがある）。pid_started は、OSが返す開始時刻をそのまま持つ
CREATE TABLE sessions (
    id                  TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    thread_id           TEXT NOT NULL REFERENCES threads (id),
    provider            TEXT NOT NULL,
    provider_session_id TEXT,
    workspace_id        TEXT NOT NULL REFERENCES workspaces (id),
    profile_id          TEXT,
    profile_version     INTEGER,
    shared_version      INTEGER,
    workspace_version   INTEGER,
    instructed_from     TEXT REFERENCES workspaces (id),
    pid                 INTEGER,
    pid_started         INTEGER,
    needs_context       INTEGER NOT NULL DEFAULT 1 CHECK (needs_context IN (0, 1)),
    -- 最後にCLIを開いた時に、指示欄へ入れた版。[Profile, 全体の指示, 作業場所の指示]。圧縮の後の欄にある版
    opened              TEXT CHECK (opened IS NULL OR json_type(opened) = 'array'),
    created_at          TEXT NOT NULL,
    ended_at            TEXT,
    end_reason          TEXT,
    UNIQUE (provider, provider_session_id),
    FOREIGN KEY (profile_id, profile_version) REFERENCES profile_versions (profile_id, version),
    CONSTRAINT instructions_have_a_place CHECK ((workspace_version IS NULL) = (instructed_from IS NULL)),
    CONSTRAINT process_is_whole CHECK ((pid IS NULL) = (pid_started IS NULL)),
    CONSTRAINT end_has_reason CHECK ((ended_at IS NULL) = (end_reason IS NULL)),
    CONSTRAINT ended_has_no_process CHECK (ended_at IS NULL OR pid IS NULL)
) STRICT, WITHOUT ROWID;

CREATE UNIQUE INDEX sessions_one_process ON sessions (thread_id) WHERE pid IS NOT NULL;

CREATE TRIGGER sessions_insert BEFORE INSERT ON sessions
WHEN EXISTS (SELECT 1 FROM sessions WHERE id = NEW.id
        OR (provider, provider_session_id) = (NEW.provider, NEW.provider_session_id)
        OR (thread_id = NEW.thread_id AND pid IS NOT NULL AND NEW.pid IS NOT NULL))
BEGIN SELECT RAISE(ABORT, 'sessions: 同じ会話か、プロセスのあるSessionが、もうある'); END;

CREATE TRIGGER sessions_update BEFORE UPDATE ON sessions
WHEN (NEW.id, NEW.thread_id, NEW.provider) IS NOT (OLD.id, OLD.thread_id, OLD.provider)
     OR EXISTS (SELECT 1 FROM sessions WHERE id <> OLD.id
        AND ((provider, provider_session_id) = (NEW.provider, NEW.provider_session_id)
             OR (thread_id = NEW.thread_id AND pid IS NOT NULL AND NEW.pid IS NOT NULL)))
BEGIN SELECT RAISE(ABORT, 'sessions: 同じ会話か、プロセスのあるSessionが、もうある'); END;

-- 終わったSessionへは戻らない。控えから戻した後に、前の会話を続けないため。プロバイダ側のIDを空けると、
-- 同じ会話を新しいSessionで続けられるので、行のどこも変えられない。例外は、秘密を消すときの理由だけ
CREATE TRIGGER sessions_stay_ended BEFORE UPDATE ON sessions
WHEN OLD.ended_at IS NOT NULL AND (NOT EXISTS (SELECT 1 FROM erase_gate)
     OR (NEW.id, NEW.thread_id, NEW.provider, NEW.provider_session_id, NEW.workspace_id, NEW.profile_id, NEW.profile_version,
         NEW.shared_version, NEW.workspace_version, NEW.instructed_from, NEW.pid, NEW.pid_started, NEW.needs_context, NEW.opened, NEW.created_at, NEW.ended_at)
     IS NOT (OLD.id, OLD.thread_id, OLD.provider, OLD.provider_session_id, OLD.workspace_id, OLD.profile_id, OLD.profile_version,
         OLD.shared_version, OLD.workspace_version, OLD.instructed_from, OLD.pid, OLD.pid_started, OLD.needs_context, OLD.opened, OLD.created_at, OLD.ended_at))
BEGIN SELECT RAISE(ABORT, 'ACZ-43: 終わったSessionは続けられない'); END;

-- CLIが終わったら、もう何も書かれない。最後のTurnが出したものを、もう一度尋ねる
CREATE TRIGGER sessions_ask_outside AFTER UPDATE OF pid ON sessions
WHEN OLD.pid IS NOT NULL AND NEW.pid IS NULL
BEGIN
    UPDATE turns SET wmh_links = iif(wmh_links IS NULL, NULL, 'wanted'),
        kbp_links = iif(kbp_links IS NULL, NULL, 'wanted')
    WHERE thread_id = NEW.thread_id AND state IN ('completed', 'interrupted')
        AND answer_order = (SELECT max(answer_order) FROM turns WHERE thread_id = NEW.thread_id);
END;

CREATE TRIGGER sessions_no_delete BEFORE DELETE ON sessions
BEGIN SELECT RAISE(ABORT, 'sessions: 記録は消せない'); END;

-- 控えから戻して失われた番号の範囲
CREATE TABLE lost_turns (
    thread_id TEXT NOT NULL REFERENCES threads (id),
    first     INTEGER NOT NULL CHECK (first >= 1),
    last      INTEGER NOT NULL,
    at        TEXT NOT NULL,
    PRIMARY KEY (thread_id, first),
    CHECK (last >= first)
) STRICT, WITHOUT ROWID;

-- 使った番号より後の範囲か、一度も送らないまま入力を外した番号の一つだけ。後の方は、控えで待ちだった
-- Turn。控えの後に送られていれば、その番号を指す参照は、失われた内容を指している。turns に行が残って
-- いても、ここにある番号は `lost` を返す
CREATE TRIGGER lost_turns_insert BEFORE INSERT ON lost_turns
WHEN EXISTS (SELECT 1 FROM lost_turns WHERE thread_id = NEW.thread_id
        AND last >= NEW.first AND (first <= NEW.last OR NEW.first <> NEW.last))
     OR (EXISTS (SELECT 1 FROM turns WHERE thread_id = NEW.thread_id AND number >= NEW.first)
        AND NOT (NEW.first = NEW.last AND EXISTS (SELECT 1 FROM turns
            WHERE thread_id = NEW.thread_id AND number = NEW.first AND why IS 'withdrawn')))
BEGIN SELECT RAISE(ABORT, 'ACZ-42: 失われた番号は、使った番号より後か、送らなかった番号だけ'); END;

CREATE TRIGGER lost_turns_no_update BEFORE UPDATE ON lost_turns
BEGIN SELECT RAISE(ABORT, 'ACZ-42: 失われた番号の記録は変えられない'); END;

CREATE TRIGGER lost_turns_no_delete BEFORE DELETE ON lost_turns
BEGIN SELECT RAISE(ABORT, 'ACZ-42: 失われた番号の記録は消せない'); END;

-- prep_id は準備中の印で、その準備のID。tokens は入力の番号で、読まれなかった差し込みを
-- まとめたTurn（T6）では二つ以上になる。returned は、何も出さずに終わって戻した回数（T8）。
-- resumed は、計画した停止か利用上限で止めたTurnの続きを始めたか、もう始めないと決まったか。
-- answer_order は応答した順で、Threadごとに増える。番号の順とは違うことがある（T6、T14）。
-- included は、送ったときに会話に入っていた、前のTurnの番号の範囲。`[[1,12],[15,15]]` のように、両端を
-- 含めて、小さい順に、続いた番号は一つにまとめて書く（acz-rules の TurnSet）。NULLなら記録がなく、
-- 先に応答したTurnはすべて入っていたとする。自分から始まる応答（T14）では、必ず書く。
-- 値の引き継ぎと巻き戻しは、番号ではなく、answer_order と included による。
-- 二つとも、送信済みにするときに付け、後から変えない。待ちに戻したら（T8）空け、送り直すときに付け直す
-- why の withdrawn は、一度も送らないまま、入力をすべて取り下げたもの（T15）。safety は、プロバイダの
-- 安全の仕組みによる打ち切り。end_note は、終わったTurnに添えるわけ。打ち切りと失敗の文か、完了と言い切れない
-- わけで、終わらせるのと同じ保存で書く
--
-- ai は、Turnが読んだものの値（9章）。送ったときに書き、後で読んだものと、元が後から厳しくなった分だけ、厳しくする。
-- 【注意】会話自身の値（threads.ai）は含まない。使うときに合わせる。ai_start は、そのうちの、入力まで
-- の分。渡したものと開いたものを含まない。途中で書いた依頼、返信、現在地の値は、ここから数える。ai だけだと、
-- 書いた後に開いたものまで混ざる。どちらも、書くのは values.rs だけ
CREATE TABLE turns (
    thread_id       TEXT NOT NULL REFERENCES threads (id),
    number          INTEGER NOT NULL CHECK (number >= 1),
    state           TEXT NOT NULL
                    CHECK (state IN ('waiting', 'sent', 'completed', 'interrupted', 'unknown')),
    why             TEXT CHECK (why IN ('stopped', 'usage_limit', 'safety', 'failed', 'process_exit',
                        'planned_stop', 'silent_twice', 'server_crash', 'decided', 'withdrawn')),
    stopped_by      TEXT REFERENCES threads (id),
    prep_id         TEXT CHECK (length(prep_id) = 26),
    returned        INTEGER NOT NULL DEFAULT 0 CHECK (returned IN (0, 1)),
    tokens          TEXT CHECK (json_type(tokens) = 'array' AND json_array_length(tokens) >= 1),
    created_at      TEXT NOT NULL,
    sent_at         TEXT,
    received_at     TEXT,
    ended_at        TEXT,
    session_id      TEXT REFERENCES sessions (id),
    model           TEXT,
    actual_model    TEXT,
    effort          TEXT,
    profile_id      TEXT,
    profile_version INTEGER,
    resumed         INTEGER NOT NULL DEFAULT 0 CHECK (resumed IN (0, 1)),
    answer_order    INTEGER CHECK (answer_order >= 1),
    included        TEXT CHECK (json_valid(included) AND json_type(included) = 'array'),
    undone          INTEGER NOT NULL DEFAULT 0 CHECK (undone IN (0, 1)),
    end_note        TEXT,
    ai              TEXT CHECK (ai IS NULL
                        OR (json_valid(ai)
                        AND ifnull(json_extract(ai, '$.all') IN ('allow', 'deny'), 0)
                        AND ifnull(json_type(ai, '$.except'), 'object') = 'object')),
    ai_start        TEXT CHECK (ai_start IS NULL
                        OR (json_valid(ai_start)
                        AND ifnull(json_extract(ai_start, '$.all') IN ('allow', 'deny'), 0)
                        AND ifnull(json_type(ai_start, '$.except'), 'object') = 'object')),
    -- このTurnが、WMHとKBPに何を出したかを尋ねたか（awaited）。wanted は、まだ分からない。hidden は、送れないものが
    -- あって、何を待っているかが分からない。つないでいなければNULL
    wmh_links       TEXT CHECK (wmh_links IN ('wanted', 'seen', 'hidden')),
    kbp_links       TEXT CHECK (kbp_links IN ('wanted', 'seen', 'hidden')),
    PRIMARY KEY (thread_id, number),
    UNIQUE (thread_id, answer_order),
    FOREIGN KEY (profile_id, profile_version) REFERENCES profile_versions (profile_id, version),
    CONSTRAINT only_waiting_prepares CHECK (prep_id IS NULL OR state = 'waiting'),
    CONSTRAINT state_has_its_times CHECK ((sent_at IS NULL) = (answer_order IS NULL)
        AND (sent_at IS NOT NULL OR included IS NULL) AND CASE state
        WHEN 'waiting' THEN sent_at IS NULL AND received_at IS NULL AND ended_at IS NULL
                            AND tokens IS NULL
        WHEN 'sent' THEN sent_at IS NOT NULL AND ended_at IS NULL AND tokens IS NOT NULL
        WHEN 'completed' THEN sent_at IS NOT NULL AND received_at IS NOT NULL
                              AND ended_at IS NOT NULL
        WHEN 'interrupted' THEN ended_at IS NOT NULL AND (sent_at IS NULL) = (why IS 'withdrawn')
        WHEN 'unknown' THEN sent_at IS NOT NULL AND received_at IS NULL AND ended_at IS NULL
        END),
    -- まとめたTurnも、受領するのは一つの番号で、残りは「差し込み中」に変える（T5）
    CONSTRAINT received_one_token CHECK (received_at IS NULL OR json_array_length(tokens) = 1),
    CONSTRAINT interrupted_has_why CHECK ((state = 'interrupted') = (why IS NOT NULL)),
    CONSTRAINT stopper_only_when_stopped CHECK (stopped_by IS NULL OR why IS 'stopped'),
    CONSTRAINT resumed_after_a_stop CHECK (resumed = 0 OR ifnull(why IN ('planned_stop', 'usage_limit'), 0)),
    CONSTRAINT note_after_the_end CHECK (end_note IS NULL
        OR (state IN ('completed', 'interrupted') AND octet_length(end_note) BETWEEN 1 AND 2048)),
    CONSTRAINT only_ended_is_undone CHECK (undone = 0 OR state IN ('completed', 'interrupted'))
) STRICT, WITHOUT ROWID;

-- 送信済みか準備中のTurnは、合わせて一つまで（ACZ-4、T2）
CREATE UNIQUE INDEX turns_one_active ON turns (thread_id)
    WHERE state = 'sent' OR prep_id IS NOT NULL;

-- 実行係が、始めてよいThreadを、見るたびに探す
CREATE INDEX turns_waiting ON turns (thread_id, number) WHERE state = 'waiting';

-- 催促を決めるたびに見る
CREATE INDEX turns_wmh_links ON turns (thread_id) WHERE wmh_links IN ('wanted', 'hidden');
CREATE INDEX turns_kbp_links ON turns (thread_id) WHERE kbp_links IN ('wanted', 'hidden');

-- 分岐で写すときは、応答した順に足すので、番号は増えるとは限らない（主キーが、使い回しを断る）
CREATE TRIGGER turns_new_number BEFORE INSERT ON turns
WHEN NOT EXISTS (SELECT 1 FROM fork_gate WHERE thread_id = NEW.thread_id) AND NEW.number <= max(
        ifnull((SELECT max(number) FROM turns WHERE thread_id = NEW.thread_id), 0),
        ifnull((SELECT max(last) FROM lost_turns WHERE thread_id = NEW.thread_id), 0))
BEGIN SELECT RAISE(ABORT, 'ACZ-6: Turnの番号は使い回せない'); END;

CREATE TRIGGER turns_insert_active BEFORE INSERT ON turns
WHEN (NEW.state = 'sent' OR NEW.prep_id IS NOT NULL) AND EXISTS (
        SELECT 1 FROM turns WHERE thread_id = NEW.thread_id
        AND (state = 'sent' OR prep_id IS NOT NULL))
BEGIN SELECT RAISE(ABORT, 'ACZ-4: 送信済みか準備中のTurnが、もうある'); END;

CREATE TRIGGER turns_update_active BEFORE UPDATE ON turns
WHEN (NEW.state = 'sent' OR NEW.prep_id IS NOT NULL) AND EXISTS (
        SELECT 1 FROM turns WHERE thread_id = NEW.thread_id AND number <> OLD.number
        AND (state = 'sent' OR prep_id IS NOT NULL))
BEGIN SELECT RAISE(ABORT, 'ACZ-4: 送信済みか準備中のTurnが、もうある'); END;

CREATE TRIGGER turns_keep_number BEFORE UPDATE ON turns
WHEN (NEW.thread_id, NEW.number, NEW.created_at) IS NOT (OLD.thread_id, OLD.number, OLD.created_at)
BEGIN SELECT RAISE(ABORT, 'ACZ-6: Turnの番号は変えられない'); END;

-- 受領した後は、待ちに戻せない（T8）。終わったTurnは、取り消しの印と値のほかは変えられない
CREATE TRIGGER turns_step BEFORE UPDATE ON turns
WHEN (NEW.state <> OLD.state AND NOT CASE OLD.state
        WHEN 'waiting' THEN NEW.state IN ('sent', 'interrupted')
        WHEN 'sent' THEN NEW.state <> 'waiting' OR OLD.received_at IS NULL
        WHEN 'unknown' THEN NEW.state = 'interrupted'
        ELSE 0 END)
     OR (OLD.received_at IS NOT NULL AND NEW.received_at IS NOT OLD.received_at)
     OR (OLD.state IN ('completed', 'interrupted')
        AND (NEW.why, NEW.stopped_by, NEW.tokens, NEW.sent_at, NEW.received_at, NEW.ended_at)
            IS NOT (OLD.why, OLD.stopped_by, OLD.tokens, OLD.sent_at, OLD.received_at, OLD.ended_at))
BEGIN SELECT RAISE(ABORT, 'ACZ-6: この状態の変え方はない'); END;

CREATE TRIGGER turns_keep_note BEFORE UPDATE ON turns
WHEN OLD.state IN ('completed', 'interrupted') AND NEW.end_note IS NOT OLD.end_note
     AND NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, 'ACZ-6: 終わったTurnのわけは変えられない'); END;

CREATE TRIGGER turns_unknown_first BEFORE UPDATE ON turns
WHEN OLD.state = 'waiting' AND NEW.state = 'sent' AND EXISTS (
        SELECT 1 FROM turns WHERE thread_id = OLD.thread_id AND state = 'unknown')
BEGIN SELECT RAISE(ABORT, 'ACZ-8: 不明のTurnを決めるまで、次を送れない'); END;

CREATE TRIGGER turns_send_something BEFORE UPDATE ON turns
WHEN OLD.state = 'waiting' AND NEW.state = 'sent' AND NOT EXISTS (
        SELECT 1 FROM turn_inputs WHERE thread_id = OLD.thread_id AND turn = OLD.number
        AND withdrawn_at IS NULL)
BEGIN SELECT RAISE(ABORT, 'ACZ-2: 取り下げていない入力がない'); END;

-- 残りを変え忘れると、読まれていない入力が、読まれたように見える
CREATE TRIGGER turns_receive_rest BEFORE UPDATE ON turns
WHEN OLD.received_at IS NULL AND NEW.received_at IS NOT NULL AND EXISTS (
        SELECT 1 FROM turn_inputs WHERE thread_id = OLD.thread_id AND turn = OLD.number
        AND delivery = 'with_turn' AND token NOT IN (SELECT value FROM json_each(NEW.tokens)))
BEGIN SELECT RAISE(ABORT, 'ACZ-3: 受領していない入力を、「差し込み中」に変えていない'); END;

-- まとめたTurnの入力は、受領の前だけ、番号を持ったまま with_turn になる
CREATE TRIGGER turns_cut_carried BEFORE UPDATE ON turns
WHEN OLD.state = 'sent' AND OLD.received_at IS NULL AND NEW.state = 'interrupted' AND EXISTS (
        SELECT 1 FROM turn_inputs WHERE thread_id = OLD.thread_id AND turn = OLD.number
        AND delivery = 'with_turn' AND token IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'ACZ-3: 読まれたか分からない入力を、「不明」に変えていない'); END;

CREATE TRIGGER turns_send_without_token BEFORE UPDATE ON turns
WHEN OLD.state = 'waiting' AND NEW.state = 'sent' AND EXISTS (
        SELECT 1 FROM turn_inputs WHERE thread_id = OLD.thread_id AND turn = OLD.number
        AND token IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'ACZ-2: 前に送ったときの番号が、入力に残っている'); END;

CREATE TRIGGER turns_withdraw_all BEFORE UPDATE ON turns
WHEN OLD.state = 'waiting' AND NEW.why = 'withdrawn' AND EXISTS (
        SELECT 1 FROM turn_inputs WHERE thread_id = OLD.thread_id AND turn = OLD.number
        AND withdrawn_at IS NULL)
BEGIN SELECT RAISE(ABORT, 'ACZ-3: 取り下げていない入力が残っている'); END;

CREATE TRIGGER turns_resume_once BEFORE UPDATE ON turns
WHEN NEW.resumed < OLD.resumed
BEGIN SELECT RAISE(ABORT, 'ACZ-2: 続きを始めた印は戻せない'); END;

-- 使えるのは、同じThreadの、終わっていないSessionだけ。付けるときと、送ると決めるときに見る
CREATE TRIGGER turns_insert_session BEFORE INSERT ON turns
WHEN NEW.session_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM sessions WHERE id = NEW.session_id AND thread_id = NEW.thread_id
        AND ended_at IS NULL)
BEGIN SELECT RAISE(ABORT, 'ACZ-43: このSessionは使えない'); END;

CREATE TRIGGER turns_update_session BEFORE UPDATE ON turns
WHEN NEW.session_id IS NOT NULL
     AND (NEW.session_id IS NOT OLD.session_id OR (OLD.state <> 'sent' AND NEW.state = 'sent'))
     AND NOT EXISTS (
        SELECT 1 FROM sessions WHERE id = NEW.session_id AND thread_id = NEW.thread_id
        AND ended_at IS NULL)
BEGIN SELECT RAISE(ABORT, 'ACZ-43: このSessionは使えない'); END;

CREATE TRIGGER turns_insert_order BEFORE INSERT ON turns
WHEN NEW.answer_order <= (SELECT max(answer_order) FROM turns WHERE thread_id = NEW.thread_id)
BEGIN SELECT RAISE(ABORT, 'ACZ-24: 応答した順は増えるだけ'); END;

CREATE TRIGGER turns_update_order BEFORE UPDATE ON turns
WHEN OLD.answer_order IS NULL
     AND NEW.answer_order <= (SELECT max(answer_order) FROM turns WHERE thread_id = OLD.thread_id)
BEGIN SELECT RAISE(ABORT, 'ACZ-24: 応答した順は増えるだけ'); END;

CREATE TRIGGER turns_insert_included BEFORE INSERT ON turns
WHEN EXISTS (
        SELECT 1 FROM json_each(NEW.included) AS one WHERE NOT CASE
            WHEN one.type <> 'array' OR json_array_length(one.value) <> 2 THEN 0
            WHEN json_type(one.value, '$[0]') <> 'integer'
                 OR json_type(one.value, '$[1]') <> 'integer' THEN 0
            ELSE one.value ->> 0 <= one.value ->> 1
                -- 次の範囲は、間を空けて始まる
                AND ifnull(json_extract(NEW.included, '$[' || (one.key + 1) || '][0]') > (one.value ->> 1) + 1, 1)
                -- 範囲の番号が、すべて条件に合う
                AND (one.value ->> 1) - (one.value ->> 0) + 1 = (
                    SELECT count(*) FROM turns WHERE thread_id = NEW.thread_id
                    AND number BETWEEN one.value ->> 0 AND one.value ->> 1 AND answer_order < NEW.answer_order)
            END)
BEGIN SELECT RAISE(ABORT, 'turns: included は、先に応答したTurnの番号の範囲だけ'); END;

CREATE TRIGGER turns_update_included BEFORE UPDATE ON turns
WHEN NEW.included IS NOT OLD.included AND EXISTS (
        SELECT 1 FROM json_each(NEW.included) AS one WHERE NOT CASE
            WHEN one.type <> 'array' OR json_array_length(one.value) <> 2 THEN 0
            WHEN json_type(one.value, '$[0]') <> 'integer'
                 OR json_type(one.value, '$[1]') <> 'integer' THEN 0
            ELSE one.value ->> 0 <= one.value ->> 1
                -- 次の範囲は、間を空けて始まる
                AND ifnull(json_extract(NEW.included, '$[' || (one.key + 1) || '][0]') > (one.value ->> 1) + 1, 1)
                -- 範囲の番号が、すべて条件に合う
                AND (one.value ->> 1) - (one.value ->> 0) + 1 = (
                    SELECT count(*) FROM turns WHERE thread_id = NEW.thread_id
                    AND number BETWEEN one.value ->> 0 AND one.value ->> 1 AND answer_order < NEW.answer_order)
            END)
BEGIN SELECT RAISE(ABORT, 'turns: included は、先に応答したTurnの番号の範囲だけ'); END;

CREATE TRIGGER turns_self_started BEFORE INSERT ON turns
WHEN NEW.received_at IS NOT NULL AND NEW.included IS NULL
BEGIN SELECT RAISE(ABORT, 'ACZ-24: 自分から始まる応答にも、会話に入っていたTurnを書く'); END;

CREATE TRIGGER turns_keep_value BEFORE UPDATE ON turns
WHEN (OLD.ai IS NOT NULL AND NEW.ai IS NULL)
     OR (OLD.ai_start IS NOT NULL AND NEW.ai_start IS NULL)
     OR (OLD.state <> 'waiting' AND NEW.state <> 'waiting'
         AND (NEW.answer_order, NEW.included) IS NOT (OLD.answer_order, OLD.included))
BEGIN SELECT RAISE(ABORT, 'ACZ-24: 決めた値は空にできず、応答した順と会話の中身は変えられない'); END;

-- 応答が終わったら、WMHとKBPに出したものを尋ねる。どの終わり方でも漏れないように、ここで印を付ける。前のTurnも
-- 尋ね直す。応答の後に裏の処理が書いたものは、次のTurnが始まるまで、前のTurnを発端にするため
CREATE TRIGGER turns_ask_outside AFTER UPDATE OF state ON turns
WHEN NEW.state <> OLD.state AND NEW.state IN ('completed', 'interrupted') AND NEW.answer_order IS NOT NULL
BEGIN
    UPDATE turns SET
        wmh_links = iif(EXISTS (SELECT 1 FROM settings WHERE key = 'linked_products'
            AND instr(value, '"wmh"') > 0), 'wanted', wmh_links),
        kbp_links = iif(EXISTS (SELECT 1 FROM settings WHERE key = 'linked_products'
            AND instr(value, '"kbp"') > 0), 'wanted', kbp_links)
    WHERE thread_id = NEW.thread_id AND state IN ('completed', 'interrupted')
        AND answer_order IN (NEW.answer_order, (SELECT max(answer_order) FROM turns
            WHERE thread_id = NEW.thread_id AND answer_order < NEW.answer_order));
END;

CREATE TRIGGER turns_no_delete BEFORE DELETE ON turns
BEGIN SELECT RAISE(ABORT, 'ACZ-6: Turnの行は消せない'); END;

-- 止めている理由。「不明の判断待ち」は、不明のTurnがあることから分かるので置かない。
-- peer は、止めたThread（stopped。利用者ならNULL）か、往復の相手（round_trip）
CREATE TABLE thread_holds (
    thread_id TEXT NOT NULL REFERENCES threads (id),
    reason    TEXT NOT NULL CHECK (reason IN ('stopped', 'recovery', 'usage_limit', 'confirm_send',
                  'materials', 'too_large', 'cannot_start', 'round_trip', 'frozen', 'actor_pending')),
    peer      TEXT REFERENCES threads (id),
    until     TEXT,
    tries     INTEGER CHECK (tries >= 1),
    at        TEXT NOT NULL,
    CONSTRAINT hold_peer CHECK (CASE reason WHEN 'round_trip' THEN peer IS NOT NULL
                                WHEN 'stopped' THEN 1 ELSE peer IS NULL END),
    CONSTRAINT hold_until CHECK (CASE reason WHEN 'materials' THEN until IS NOT NULL
                                 WHEN 'usage_limit' THEN 1 ELSE until IS NULL END),
    CONSTRAINT hold_tries CHECK ((reason = 'materials') = (tries IS NOT NULL))
) STRICT;

CREATE UNIQUE INDEX thread_holds_once ON thread_holds (thread_id, reason, ifnull(peer, ''));

CREATE TRIGGER thread_holds_not_erased BEFORE INSERT ON thread_holds
WHEN EXISTS (SELECT 1 FROM threads WHERE id = NEW.thread_id AND deleted_at IS NOT NULL)
     AND NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, '消した会話に、中身は足せない'); END;

-- 依頼、質問、連絡と、その返信。from_turn は書いたTurn、written_reads はそれまでに読んだものの数。
-- 約束の状態の accepted は、stage が open で、accepted_at があるもの。
-- holder は番を持つ側。段階から決まるので、別には持たない
-- from_thread と from_turn は、書いた人の記録で、変わらない。値をたどるときに使う。
-- reply_thread は、返信を受ける今のThread。初めは from_thread と同じで、送った側の担当が新しいThreadへ
-- 移ったら変わる。acz-rules の「送り手」には、こちらを渡す。受けた側が移ったら、to_thread が変わる
CREATE TABLE messages (
    id              TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    kind            TEXT NOT NULL CHECK (kind IN ('request', 'question', 'notice', 'reply')),
    from_thread     TEXT NOT NULL,
    from_turn       INTEGER NOT NULL,
    reply_thread    TEXT NOT NULL REFERENCES threads (id),
    to_thread       TEXT NOT NULL REFERENCES threads (id),
    reply_to        TEXT REFERENCES messages (id),
    reply_as        TEXT CHECK (reply_as IN ('accept', 'question', 'answer', 'decline', 'result')),
    task_ref        TEXT,
    task_version    INTEGER,
    source_ai       TEXT CHECK (source_ai IS NULL
                        OR (json_valid(source_ai)
                        AND ifnull(json_extract(source_ai, '$.all') IN ('allow', 'deny'), 0)
                        AND ifnull(json_type(source_ai, '$.except'), 'object') = 'object')),
    source_checked_at TEXT,
    enforced_ai     TEXT CHECK (enforced_ai IS NULL
                        OR (json_valid(enforced_ai)
                        AND ifnull(json_extract(enforced_ai, '$.all') IN ('allow', 'deny'), 0)
                        AND ifnull(json_type(enforced_ai, '$.except'), 'object') = 'object')),
    body            TEXT NOT NULL,
    written_reads   INTEGER NOT NULL CHECK (written_reads >= 0),
    stage           TEXT NOT NULL CHECK (stage IN ('open', 'asked', 'closed')),
    holder          TEXT GENERATED ALWAYS AS (
                        CASE stage WHEN 'open' THEN to_thread WHEN 'asked' THEN reply_thread END),
    ending          TEXT CHECK (ending IN ('notice', 'result', 'answer', 'declined', 'withdrawn',
                        'user_dropped', 'thread_gone')),
    confirm         INTEGER NOT NULL DEFAULT 0 CHECK (confirm IN (0, 1)),
    confirmed_at    TEXT,
    accepted_at     TEXT,
    reminded_at     TEXT,
    silence_told_at TEXT,
    halted_turn     INTEGER,
    rev             INTEGER NOT NULL DEFAULT 1,
    created_at      TEXT NOT NULL,
    closed_at       TEXT,
    FOREIGN KEY (from_thread, from_turn) REFERENCES turns (thread_id, number),
    CONSTRAINT to_another_thread CHECK (reply_thread <> to_thread),
    CONSTRAINT reply_is_whole CHECK ((kind = 'reply') = (reply_to IS NOT NULL)
                                     AND (kind = 'reply') = (reply_as IS NOT NULL)),
    CONSTRAINT source_value_has_time CHECK ((source_ai IS NULL) = (source_checked_at IS NULL)),
    CONSTRAINT read_value_is_enforced CHECK (source_ai IS NULL OR enforced_ai IS NOT NULL),
    CONSTRAINT value_has_ref CHECK (task_ref IS NOT NULL OR enforced_ai IS NULL),
    CONSTRAINT task_has_version CHECK ((task_ref IS NULL) = (task_version IS NULL)),
    CONSTRAINT task_note_is_short CHECK (kind <> 'request' OR task_ref IS NULL
                                         OR octet_length(body) <= 4096),
    CONSTRAINT closed_is_whole CHECK ((stage = 'closed') = (closed_at IS NOT NULL)
        AND (stage = 'closed' AND kind <> 'reply') = (ending IS NOT NULL)),
    CONSTRAINT stage_fits_kind CHECK (CASE kind
        WHEN 'request' THEN ifnull(ending NOT IN ('notice', 'answer'), 1)
        WHEN 'question' THEN stage <> 'asked' AND ifnull(ending NOT IN ('notice', 'result'), 1)
        WHEN 'notice' THEN ending IS 'notice'
        WHEN 'reply' THEN stage = 'closed' END),
    CONSTRAINT only_request_is_accepted CHECK (kind = 'request'
        OR (accepted_at IS NULL AND confirm = 0)),
    CONSTRAINT confirm_comes_first CHECK (CASE
        WHEN confirm = 0 THEN confirmed_at IS NULL
        WHEN confirmed_at IS NULL THEN accepted_at IS NULL AND ending IS NOT 'result'
        ELSE 1 END),
    CONSTRAINT remind_before_silence CHECK (silence_told_at IS NULL OR reminded_at IS NOT NULL)
) STRICT, WITHOUT ROWID;

-- 実行係が、見るたびに全部読む（M3、M4、M7）
CREATE INDEX messages_open ON messages (to_thread, reply_thread, kind, stage, confirm, confirmed_at,
    accepted_at, reminded_at, silence_told_at, halted_turn) WHERE stage <> 'closed';

CREATE TRIGGER messages_no_replace BEFORE INSERT ON messages
WHEN EXISTS (SELECT 1 FROM messages WHERE id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'messages: 置き換えられない'); END;

CREATE TRIGGER messages_first_reply_thread BEFORE INSERT ON messages
WHEN NEW.reply_thread IS NOT NEW.from_thread
BEGIN SELECT RAISE(ABORT, 'messages: 初めの返信先は、書いたThread'); END;

-- 返信できる人は、担当が移ることもあるので、acz-rules が決める
CREATE TRIGGER messages_reply_target BEFORE INSERT ON messages
WHEN NEW.kind = 'reply' AND NOT EXISTS (
        SELECT 1 FROM messages WHERE id = NEW.reply_to AND kind IN ('request', 'question'))
BEGIN SELECT RAISE(ABORT, 'messages: 返信の先は、依頼か質問だけ'); END;

-- 宛先と返信先だけは、担当を新しいThreadへ移すとき、終わる前なら変えられる（7章）
CREATE TRIGGER messages_keep_content BEFORE UPDATE ON messages
WHEN (NEW.id, NEW.kind, NEW.from_thread, NEW.from_turn, NEW.reply_to, NEW.reply_as,
      NEW.task_version, NEW.written_reads, NEW.confirm, NEW.created_at)
     IS NOT (OLD.id, OLD.kind, OLD.from_thread, OLD.from_turn, OLD.reply_to,
      OLD.reply_as, OLD.task_version, OLD.written_reads, OLD.confirm, OLD.created_at)
     OR (OLD.stage = 'closed'
         AND (NEW.to_thread, NEW.reply_thread) IS NOT (OLD.to_thread, OLD.reply_thread))
     OR ((NEW.body, NEW.task_ref) IS NOT (OLD.body, OLD.task_ref)
         AND NOT EXISTS (SELECT 1 FROM erase_gate))
BEGIN SELECT RAISE(ABORT, 'ACZ-9: 送ったメッセージは変えられない'); END;

-- 催促と「返信なし」の印（M3、M4）は、番が替わったときだけ戻る
CREATE TRIGGER messages_keep_marks BEFORE UPDATE ON messages
WHEN CASE NEW.stage WHEN 'open' THEN NEW.to_thread WHEN 'asked' THEN NEW.reply_thread END
     IS CASE OLD.stage WHEN 'open' THEN OLD.to_thread WHEN 'asked' THEN OLD.reply_thread END
     AND ((OLD.reminded_at IS NOT NULL AND NEW.reminded_at IS NOT OLD.reminded_at
              -- 巻き戻しか取り下げで、番を持つ側の会話に催促が残らないときは、付け直せる
              AND NOT (NEW.reminded_at IS NULL AND EXISTS (
                  SELECT 1 FROM turn_inputs AS i
                  JOIN turns AS t ON t.thread_id = i.thread_id AND t.number = i.turn
                  WHERE i.message_id = OLD.id AND i.kind = 'reminder'
                      AND i.thread_id = CASE OLD.stage WHEN 'open' THEN OLD.to_thread
                                                        ELSE OLD.reply_thread END
                      AND (t.undone = 1 OR i.withdrawn_at IS NOT NULL))))
          OR (OLD.silence_told_at IS NOT NULL AND NEW.silence_told_at IS NOT OLD.silence_told_at))
BEGIN SELECT RAISE(ABORT, 'ACZ-13: 番が替わるまで、催促の印は消せない'); END;

CREATE TRIGGER messages_keep_value BEFORE UPDATE ON messages
WHEN (OLD.source_ai IS NOT NULL AND NEW.source_ai IS NULL)
     OR (OLD.enforced_ai IS NOT NULL AND NEW.enforced_ai IS NULL)
BEGIN SELECT RAISE(ABORT, 'ACZ-23: 確かめた値は消せない'); END;

CREATE TRIGGER messages_stay_closed BEFORE UPDATE ON messages
WHEN OLD.stage = 'closed' AND (NEW.stage, NEW.ending, NEW.closed_at, NEW.accepted_at)
     IS NOT (OLD.stage, OLD.ending, OLD.closed_at, OLD.accepted_at)
BEGIN SELECT RAISE(ABORT, 'messages: 終わった段階は変えられない'); END;

CREATE INDEX messages_task ON messages (task_ref) WHERE task_ref IS NOT NULL;

CREATE TRIGGER messages_no_delete BEFORE DELETE ON messages
BEGIN SELECT RAISE(ABORT, 'ACZ-9: メッセージの行は消せない'); END;

-- 進みのない往復の数。a と b は小さい順
CREATE TABLE thread_pairs (
    a     TEXT NOT NULL REFERENCES threads (id),
    b     TEXT NOT NULL REFERENCES threads (id),
    count INTEGER NOT NULL CHECK (count >= 0),
    PRIMARY KEY (a, b),
    CONSTRAINT pair_in_order CHECK (a < b)
) STRICT, WITHOUT ROWID;

-- Turnに入れる入力。ほかのThreadから届いたものと、それについての知らせは message_id で本文を指す。
-- halted は「止まった」の知らせで、about_turn は止まったTurn。undelivered は、利用者が返信を送らないと
-- 決めたことの知らせ。push は、確認を求めたpushがどう終わったかの知らせで、approval_id がその確認を指す。
-- 文は、渡すときの状態から作る。origin_ref はWMHとKBPの参照。
-- steer は差し込み。結果は、差し込み中（saving）、読まれた（read）、分からない（unknown）、分からないものを
-- 送り直した（resent）。read と resent は終わりで、もう変えられない。
-- token は入力の番号で、差し込みと、まとめたTurnの入力が持つ。
-- 読まれずに終わったら、番号を残したまま with_turn にして、送信済みの新しいTurnへ移す（T6）。
-- まとめたTurnの一部だけが受領されたら、残りを、そのTurnへの「差し込み中」に変える（T5）。先に入力を
-- 変えてから、Turnに受領の時刻を付け、tokens を受領した番号だけにする。
-- carried は、その残りか。新しく差し込んだものは0。完了の知らせに番号がないとき、残りは続きのTurnへ
-- 移すが、新しいものは、読まれたかを確かめてから決める。
-- まとめたTurnが、受領の前に中断したら（T7）、どれも不明の差し込みに変えてから、Turnを中断にする。
-- 読まれたかが分からないため。Turnごと不明にするとき（T10、T11）は、with_turn のまま残す。
-- 不明の差し込みも、書いていないと分かれば、番号を空けて待ちのTurnへ戻す（T13）。
-- **書いたかどうかは、DBでは分からない。書いたものを戻すと二度届くが、ここでは断れない。** 断れるのは、
-- 引き継いだもの（もう届いている）だけなので、使っていない書く権利があることを、判断の規則が確かめる。
-- まとめたTurnが待ちに戻ったら（T8）、番号を空ける。
-- 送り直し（T11）は、新しい行を作り、resent_from で元を指す。元は、読まれたかもしれない。
-- 担当を新しいThreadへ移すときは、元を取り下げ、移した先の新しい行が moved_from で元を指す。元はまだ
-- 送っていないので、送り直しとは分ける。元が送り直しだったなら、resent_from はそのまま写す
CREATE TABLE turn_inputs (
    id            TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    thread_id     TEXT NOT NULL,
    turn          INTEGER NOT NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('user', 'request', 'question', 'reply', 'notice',
                      'withdrawn', 'wmh', 'kbp', 'resume', 'reminder', 'silent', 'halted', 'closed',
                      'undelivered', 'push')),
    body          TEXT,
    attachments   TEXT NOT NULL DEFAULT '[]' CHECK (json_type(attachments) = 'array'),
    from_thread   TEXT REFERENCES threads (id),
    message_id    TEXT REFERENCES messages (id),
    about_turn    INTEGER,
    approval_id   TEXT REFERENCES approvals (id),
    origin_ref    TEXT,
    source_ai     TEXT CHECK (source_ai IS NULL
                      OR (json_valid(source_ai)
                      AND ifnull(json_extract(source_ai, '$.all') IN ('allow', 'deny'), 0)
                      AND ifnull(json_type(source_ai, '$.except'), 'object') = 'object')),
    source_checked_at TEXT,
    enforced_ai   TEXT CHECK (enforced_ai IS NULL
                      OR (json_valid(enforced_ai)
                      AND ifnull(json_extract(enforced_ai, '$.all') IN ('allow', 'deny'), 0)
                      AND ifnull(json_type(enforced_ai, '$.except'), 'object') = 'object')),
    -- WMHとKBPから届いた文を、読み始めた時刻。そこで消された時刻と比べ、確かに後で読んだ文だけを残す。created_at は
    -- 保存した時刻なので、読んだ後に消されたかが分からない
    read_at       TEXT,
    written_turn  INTEGER,
    written_reads INTEGER CHECK (written_reads >= 0),
    delivery      TEXT NOT NULL DEFAULT 'with_turn' CHECK (delivery IN ('with_turn', 'steer')),
    token         TEXT,
    steer_state   TEXT CHECK (steer_state IN ('saving', 'read', 'unknown', 'resent')),
    carried       INTEGER NOT NULL DEFAULT 0 CHECK (carried IN (0, 1)),
    resent_from   TEXT REFERENCES turn_inputs (id),
    moved_from    TEXT UNIQUE REFERENCES turn_inputs (id),
    created_at    TEXT NOT NULL,
    withdrawn_at  TEXT,
    FOREIGN KEY (thread_id, turn) REFERENCES turns (thread_id, number),
    FOREIGN KEY (from_thread, written_turn) REFERENCES turns (thread_id, number),
    CONSTRAINT input_sender CHECK ((from_thread IS NOT NULL)
        = (kind IN ('request', 'question', 'reply', 'notice', 'withdrawn'))),
    CONSTRAINT input_message CHECK ((message_id IS NOT NULL)
        = (kind NOT IN ('user', 'wmh', 'kbp', 'resume', 'push'))),
    -- 利用者の発言が指すのは、`acz ask` の問いへの答えだけ
    CONSTRAINT input_approval CHECK (CASE kind
        WHEN 'push' THEN approval_id IS NOT NULL
        WHEN 'user' THEN 1
        ELSE approval_id IS NULL END),
    CONSTRAINT input_about CHECK ((about_turn IS NOT NULL) = (kind = 'halted')),
    CONSTRAINT source_value_has_time CHECK ((source_ai IS NULL) = (source_checked_at IS NULL)),
    CONSTRAINT read_value_is_enforced CHECK (source_ai IS NULL OR enforced_ai IS NOT NULL),
    CONSTRAINT value_has_ref CHECK (origin_ref IS NOT NULL OR enforced_ai IS NULL),
    CONSTRAINT input_origin CHECK ((origin_ref IS NOT NULL) = (kind IN ('wmh', 'kbp'))),
    CONSTRAINT user_input_has_body CHECK (kind <> 'user' OR body IS NOT NULL),
    CONSTRAINT written_is_whole CHECK ((written_turn IS NULL) = (written_reads IS NULL)
        AND (written_turn IS NULL OR from_thread IS NOT NULL)),
    CONSTRAINT steer_is_whole CHECK ((delivery = 'steer') = (steer_state IS NOT NULL)
        AND (delivery = 'with_turn' OR token IS NOT NULL)),
    CONSTRAINT only_steer_is_carried CHECK (carried = 0 OR delivery = 'steer'),
    CONSTRAINT not_steerable CHECK (delivery <> 'steer' OR kind NOT IN ('request', 'reply', 'push')),
    CONSTRAINT steer_is_not_withdrawn CHECK (withdrawn_at IS NULL OR delivery = 'with_turn')
) STRICT, WITHOUT ROWID;

-- Threadの判断には、本文のほかを全部読む。本文は大きいので、索引だけで足りるようにする
CREATE INDEX turn_inputs_turn ON turn_inputs (thread_id, turn, kind, from_thread, message_id, about_turn,
    approval_id, delivery, token, steer_state, carried, resent_from, withdrawn_at);
CREATE INDEX turn_inputs_message ON turn_inputs (message_id) WHERE message_id IS NOT NULL;
-- 元の値を開き直したとき、同じ元のものをすべて直す
CREATE INDEX turn_inputs_origin ON turn_inputs (origin_ref) WHERE origin_ref IS NOT NULL;
CREATE INDEX turn_inputs_approval ON turn_inputs (approval_id) WHERE approval_id IS NOT NULL;
CREATE INDEX turn_inputs_resent ON turn_inputs (resent_from) WHERE resent_from IS NOT NULL;

-- 依頼は、一つのTurnに一件まで
CREATE UNIQUE INDEX turn_inputs_one_request ON turn_inputs (thread_id, turn)
    WHERE kind = 'request' AND withdrawn_at IS NULL;

-- 送り直しは、一つの入力から一度だけ
CREATE UNIQUE INDEX turn_inputs_resent_once ON turn_inputs (resent_from) WHERE moved_from IS NULL;

CREATE TRIGGER turn_inputs_no_replace BEFORE INSERT ON turn_inputs
WHEN EXISTS (SELECT 1 FROM turn_inputs WHERE id = NEW.id OR moved_from = NEW.moved_from
        OR (resent_from = NEW.resent_from AND moved_from IS NULL AND NEW.moved_from IS NULL)
        OR (NEW.kind = 'request' AND NEW.withdrawn_at IS NULL AND kind = 'request'
            AND withdrawn_at IS NULL AND (thread_id, turn) = (NEW.thread_id, NEW.turn)))
BEGIN SELECT RAISE(ABORT, 'ACZ-3: 同じ入力か、二件目の依頼は入れられない'); END;

CREATE TRIGGER turn_inputs_not_erased BEFORE INSERT ON turn_inputs
WHEN EXISTS (SELECT 1 FROM threads WHERE id = NEW.thread_id AND deleted_at IS NOT NULL)
     AND NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, '消した会話に、中身は足せない'); END;

-- 会話を消すと、その会話の許可も消える。ほかの会話の入力から指すと、消せなくなる。例外は、問いへの答えで、担当を
-- 続けるか替えた後は、続きをする会話へ届ける。前の会話を消すときは、指されている問いの行だけ、中身を空けて残す
CREATE TRIGGER turn_inputs_own_push BEFORE INSERT ON turn_inputs
WHEN NEW.approval_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM approvals AS a WHERE id = NEW.approval_id
            AND kind = iif(NEW.kind = 'user', 'ask', 'push')
            AND (thread_id = NEW.thread_id OR (NEW.kind = 'user' AND EXISTS (
                SELECT 1 FROM threads WHERE id = a.thread_id AND continued_by IS NOT NULL))))
BEGIN SELECT RAISE(ABORT, 'ACZ-48: pushの結果と問いの答えは、求めた会話か、その続きにだけ届ける'); END;

CREATE TRIGGER turn_inputs_moved BEFORE INSERT ON turn_inputs
WHEN NEW.moved_from IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM turn_inputs WHERE id = NEW.moved_from AND withdrawn_at IS NOT NULL
        AND resent_from IS NEW.resent_from)
BEGIN SELECT RAISE(ABORT, 'ACZ-2: 移せるのは取り下げた入力だけで、送り直しかどうかは変えられない'); END;

-- 終わったTurnに入れると、送られないまま消えたのと同じになる
CREATE TRIGGER turn_inputs_put BEFORE INSERT ON turn_inputs
WHEN NOT EXISTS (SELECT 1 FROM fork_gate WHERE thread_id = NEW.thread_id)
     AND NOT EXISTS (SELECT 1 FROM turns WHERE (thread_id, number) = (NEW.thread_id, NEW.turn)
        AND CASE NEW.delivery
            WHEN 'with_turn' THEN state = 'waiting' AND prep_id IS NULL AND NEW.token IS NULL
            ELSE NEW.steer_state = 'saving' AND NEW.carried = 0 AND state = 'sent'
                 AND received_at IS NOT NULL END)
BEGIN SELECT RAISE(ABORT, 'ACZ-3: 入れられるのは準備中でない待ちのTurn、差し込めるのは応答中のTurnだけ'); END;

-- 動かせるのは、結果の決まっていない差し込みだけ。断られたか、書いていなければ、準備中でない待ちの
-- Turnへ（T13）、読まれずに終わったら、送信済みの新しいTurnへ（T6）。終わったTurnから待ちへ動かせるのは、
-- 不明のものだけ。ほかの形を許すと、同じ入力が二度届く
CREATE TRIGGER turn_inputs_move BEFORE UPDATE ON turn_inputs
WHEN NEW.thread_id <> OLD.thread_id OR (NEW.turn <> OLD.turn AND NOT EXISTS (
        SELECT 1 FROM turns AS was, turns AS now
        WHERE (was.thread_id, was.number) = (OLD.thread_id, OLD.turn)
        AND (now.thread_id, now.number) = (NEW.thread_id, NEW.turn)
        AND OLD.delivery = 'steer' AND NEW.delivery = 'with_turn' -- 結果は、次のトリガーが見る
        AND now.prep_id IS NULL
        AND ((was.state, now.state) IN (VALUES ('sent', 'waiting'), ('completed', 'sent'))
             OR OLD.steer_state = 'unknown')))
BEGIN SELECT RAISE(ABORT, 'ACZ-2: この入力は、別のTurnへ動かせない'); END;

CREATE TRIGGER turn_inputs_settle BEFORE UPDATE ON turn_inputs
WHEN (NEW.delivery, NEW.token, NEW.steer_state, NEW.carried)
     IS NOT (OLD.delivery, OLD.token, OLD.steer_state, OLD.carried)
     AND NOT CASE
        -- 待ちに戻ったので、番号を空ける（T8）
        WHEN OLD.delivery = 'with_turn' AND NEW.delivery = 'with_turn' THEN NEW.token IS NULL
            AND EXISTS (SELECT 1 FROM turns WHERE (thread_id, number) = (NEW.thread_id, NEW.turn)
                AND state = 'waiting')
        -- まとめたTurnの、受領されなかった残り（T5）と、受領の前に中断した分（T7）。番号があるのは、
        -- まとめたTurnへ移した入力だけ
        WHEN OLD.delivery = 'with_turn' THEN NEW.steer_state IN ('saving', 'unknown')
            AND NEW.token IS OLD.token AND NEW.carried = 1
            AND EXISTS (SELECT 1 FROM turns WHERE (thread_id, number) = (NEW.thread_id, NEW.turn)
                AND state = 'sent' AND received_at IS NULL)
        -- 断られたか、書いていないので待ちへ（T13）、または、番号を残してまとめたTurnへ（T6）
        WHEN NEW.delivery = 'with_turn' THEN
            (OLD.steer_state = 'saving' OR (OLD.steer_state = 'unknown' AND OLD.carried = 0))
            AND EXISTS (SELECT 1 FROM turns WHERE (thread_id, number) = (NEW.thread_id, NEW.turn)
                AND CASE state WHEN 'waiting' THEN NEW.token IS NULL
                    ELSE OLD.steer_state = 'saving' AND received_at IS NULL AND NEW.token IS OLD.token
                         AND NEW.token IN (SELECT value FROM json_each(tokens)) END)
        WHEN (NEW.token, NEW.carried) IS NOT (OLD.token, OLD.carried) THEN 0
        WHEN OLD.steer_state = 'saving' THEN ifnull(NEW.steer_state IN ('read', 'unknown'), 0)
        WHEN OLD.steer_state = 'unknown' THEN ifnull(NEW.steer_state IN ('read', 'resent'), 0)
        ELSE 0 END
BEGIN SELECT RAISE(ABORT, 'ACZ-2: 決まった差し込みの結果は変えられない'); END;

CREATE TRIGGER turn_inputs_withdraw BEFORE UPDATE ON turn_inputs
WHEN NEW.withdrawn_at IS NOT OLD.withdrawn_at AND (OLD.withdrawn_at IS NOT NULL OR NOT EXISTS (
        SELECT 1 FROM turns WHERE (thread_id, number) = (OLD.thread_id, OLD.turn)
        AND state = 'waiting'))
BEGIN SELECT RAISE(ABORT, 'ACZ-2: 取り下げは、待ちの間に一度だけ。取り消せない'); END;

CREATE TRIGGER turn_inputs_keep_content BEFORE UPDATE ON turn_inputs
WHEN (NEW.id, NEW.kind, NEW.from_thread, NEW.message_id, NEW.about_turn, NEW.approval_id,
      NEW.written_turn, NEW.written_reads, NEW.read_at, NEW.created_at)
     IS NOT (OLD.id, OLD.kind, OLD.from_thread, OLD.message_id, OLD.about_turn, OLD.approval_id,
      OLD.written_turn, OLD.written_reads, OLD.read_at, OLD.created_at)
     OR ((NEW.body, NEW.attachments, NEW.origin_ref, NEW.resent_from, NEW.moved_from)
         IS NOT (OLD.body, OLD.attachments, OLD.origin_ref, OLD.resent_from, OLD.moved_from)
         AND NOT EXISTS (SELECT 1 FROM erase_gate))
     -- 元の入力を消すときに、指すのをやめることだけができる
     OR ifnull(NEW.resent_from <> OLD.resent_from OR (OLD.resent_from IS NULL AND NEW.resent_from IS NOT NULL), 0)
     OR ifnull(NEW.moved_from <> OLD.moved_from OR (OLD.moved_from IS NULL AND NEW.moved_from IS NOT NULL), 0)
BEGIN SELECT RAISE(ABORT, 'ACZ-9: 受け付けた入力は変えられない'); END;

CREATE TRIGGER turn_inputs_keep_value BEFORE UPDATE ON turn_inputs
WHEN (OLD.source_ai IS NOT NULL AND NEW.source_ai IS NULL)
     OR (OLD.enforced_ai IS NOT NULL AND NEW.enforced_ai IS NULL)
BEGIN SELECT RAISE(ABORT, 'ACZ-23: 確かめた値は消せない'); END;

CREATE TRIGGER turn_inputs_no_delete BEFORE DELETE ON turn_inputs
WHEN NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, 'ACZ-3: 受け付けた入力は消せない'); END;

-- 会話の記録。追記だけ（ACZ-9）。text は発言かツールの結果の全文、data はツールの名前や引数など。
-- 16 KBを超えるツールの結果は text を空け、先頭、末尾、大きさ、全文の照合値を持つ。
-- 全文は results/ にあり、照合値がファイルの名前になる
CREATE TABLE events (
    seq           INTEGER PRIMARY KEY AUTOINCREMENT CHECK (seq >= 1),
    id            TEXT NOT NULL UNIQUE CHECK (length(id) = 26),
    thread_id     TEXT NOT NULL,
    turn          INTEGER NOT NULL,
    kind          TEXT NOT NULL CHECK (kind <> ''),
    at            TEXT NOT NULL,
    text          TEXT,
    data          TEXT CHECK (json_type(data) = 'object'),
    result_head   TEXT,
    result_tail   TEXT,
    result_size   INTEGER,
    result_digest BLOB,
    FOREIGN KEY (thread_id, turn) REFERENCES turns (thread_id, number),
    CONSTRAINT large_result_is_whole CHECK (CASE WHEN result_digest IS NULL
        THEN result_head IS NULL AND result_tail IS NULL AND result_size IS NULL
        ELSE kind = 'tool_result' AND text IS NULL AND length(result_digest) = 32
             AND ifnull(result_size > 16384, 0) AND ifnull(octet_length(result_head) <= 4096, 0)
             AND ifnull(octet_length(result_tail) <= 4096, 0) END),
    CONSTRAINT small_result_fits CHECK (kind <> 'tool_result' OR text IS NULL
        OR octet_length(text) <= 16384)
) STRICT;

CREATE INDEX events_turn ON events (thread_id, turn);
CREATE INDEX events_result ON events (result_digest) WHERE result_digest IS NOT NULL;

CREATE TRIGGER events_no_replace BEFORE INSERT ON events
WHEN EXISTS (SELECT 1 FROM events WHERE id = NEW.id OR seq = NEW.seq)
BEGIN SELECT RAISE(ABORT, 'ACZ-9: 会話の記録は追記だけ'); END;

CREATE TRIGGER events_not_erased BEFORE INSERT ON events
WHEN EXISTS (SELECT 1 FROM threads WHERE id = NEW.thread_id AND deleted_at IS NOT NULL)
     AND NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, '消した会話に、中身は足せない'); END;

CREATE TRIGGER events_at_the_end AFTER INSERT ON events
WHEN NEW.seq < (SELECT max(seq) FROM events)
BEGIN SELECT RAISE(ABORT, 'ACZ-9: 会話の記録は追記だけ'); END;

CREATE TRIGGER events_no_update BEFORE UPDATE ON events
WHEN NOT EXISTS (SELECT 1 FROM erase_gate)
     OR (NEW.seq, NEW.id, NEW.thread_id, NEW.turn, NEW.kind, NEW.at)
        IS NOT (OLD.seq, OLD.id, OLD.thread_id, OLD.turn, OLD.kind, OLD.at)
BEGIN SELECT RAISE(ABORT, 'ACZ-9: 会話の記録は追記だけ'); END;

CREATE TRIGGER events_no_delete BEFORE DELETE ON events
WHEN NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, 'ACZ-9: 会話の記録は追記だけ'); END;

-- 現在地の版。reflected は、反映した記録の通し番号。
-- written_turn と written_reads は、中身の値の元で、どのTurnの、どこまで読んで書かれたか。エージェントの版では、
-- 書いたTurn。利用者の版では、直す前の版のものを写す。空けると、エージェントの書いた送れない内容が、送れるものに
-- 見える。初めから利用者だけが書いた版ではNULL。
-- written_thread は、担当を続けるか替えて、前の会話から写した版で、書いた会話を指す。NULLなら、この会話
-- content の上限は、渡すときの文で8 KB（acz-rules の NOTE_LIMIT）。ここでは、JSONにした分の余裕を見る
CREATE TABLE notes (
    thread_id     TEXT NOT NULL REFERENCES threads (id),
    version       INTEGER NOT NULL CHECK (version >= 1),
    content       TEXT NOT NULL CHECK (json_type(content) = 'object'),
    author        TEXT NOT NULL CHECK (author IN ('user', 'agent')),
    written_thread TEXT,
    written_turn  INTEGER,
    written_reads INTEGER CHECK (written_reads >= 0),
    reflected     INTEGER NOT NULL CHECK (reflected >= 0),
    at            TEXT NOT NULL,
    PRIMARY KEY (thread_id, version),
    FOREIGN KEY (written_thread, written_turn) REFERENCES turns (thread_id, number),
    CONSTRAINT note_of_another_has_turn CHECK (written_thread IS NULL OR written_turn IS NOT NULL),
    CONSTRAINT note_is_short CHECK (octet_length(content) <= 32768),
    CONSTRAINT agent_note_has_turn CHECK ((author <> 'agent' OR written_turn IS NOT NULL)
        AND (written_turn IS NULL) = (written_reads IS NULL))
) STRICT, WITHOUT ROWID;

CREATE TRIGGER notes_grow BEFORE INSERT ON notes
WHEN NEW.version <= (SELECT max(version) FROM notes WHERE thread_id = NEW.thread_id)
BEGIN SELECT RAISE(ABORT, 'ACZ-21: 現在地の版は増えるだけ'); END;

-- written_thread がなければ、この会話のTurn。空いた参照は、外部キーでは確かめられない
CREATE TRIGGER notes_own_turn BEFORE INSERT ON notes
WHEN NEW.written_thread IS NULL AND NEW.written_turn IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM turns WHERE (thread_id, number) = (NEW.thread_id, NEW.written_turn))
BEGIN SELECT RAISE(ABORT, 'ACZ-24: 現在地の値の元のTurnがない'); END;

CREATE TRIGGER notes_not_erased BEFORE INSERT ON notes
WHEN EXISTS (SELECT 1 FROM threads WHERE id = NEW.thread_id AND deleted_at IS NOT NULL)
     AND NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, '消した会話に、中身は足せない'); END;

CREATE TRIGGER notes_no_update BEFORE UPDATE ON notes
WHEN NOT EXISTS (SELECT 1 FROM erase_gate)
     OR (NEW.thread_id, NEW.version) IS NOT (OLD.thread_id, OLD.version)
BEGIN SELECT RAISE(ABORT, 'ACZ-9: 保存した現在地は変えられない'); END;

CREATE TRIGGER notes_no_delete BEFORE DELETE ON notes
WHEN NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, 'ACZ-9: 保存した現在地は消せない'); END;

-- 値が変わり、渡した先をまだ見直していない所（9章「後からたどれるようにする」）。値の列が変わると、下のトリガーが、
-- 同じ保存で書く。見直すのは crates/store/src/follow.rs で、終えた会話の行を消す。
--   turn    Turnの番号。0は、会話の値（threads.ai）
--   old_ai  変わる前の値。acz changes に知らせたら空ける。元だけが変わって、Turnの値をまだ合わせていないときも空
CREATE TABLE value_moves (
    thread_id TEXT NOT NULL REFERENCES threads (id),
    turn      INTEGER NOT NULL CHECK (turn >= 0),
    old_ai    TEXT CHECK (old_ai IS NULL
                  OR (json_valid(old_ai)
                  AND ifnull(json_extract(old_ai, '$.all') IN ('allow', 'deny'), 0)
                  AND ifnull(json_type(old_ai, '$.except'), 'object') = 'object')),
    op_id     TEXT CHECK (length(op_id) = 26),
    actor     TEXT,
    PRIMARY KEY (thread_id, turn)
) STRICT, WITHOUT ROWID;

CREATE TRIGGER turns_value_moved AFTER UPDATE OF ai, ai_start ON turns
WHEN OLD.ai IS NOT NULL AND (NEW.ai, NEW.ai_start) IS NOT (OLD.ai, OLD.ai_start)
BEGIN
    INSERT INTO value_moves (thread_id, turn, old_ai) VALUES (NEW.thread_id, NEW.number, OLD.ai)
        ON CONFLICT DO UPDATE SET old_ai = ifnull(old_ai, excluded.old_ai);
END;

CREATE TRIGGER threads_value_moved AFTER UPDATE OF ai ON threads
WHEN NEW.ai IS NOT OLD.ai
BEGIN
    INSERT INTO value_moves (thread_id, turn, old_ai) VALUES (NEW.id, 0, OLD.ai)
        ON CONFLICT DO UPDATE SET old_ai = ifnull(old_ai, excluded.old_ai);
END;

CREATE TRIGGER turn_inputs_value_moved AFTER UPDATE OF enforced_ai ON turn_inputs
WHEN NEW.enforced_ai IS NOT OLD.enforced_ai
BEGIN
    INSERT INTO value_moves (thread_id, turn) VALUES (NEW.thread_id, NEW.turn) ON CONFLICT DO NOTHING;
END;

-- 付いているTaskの値。届いた先は、書いたTurnからたどる
CREATE TRIGGER messages_value_moved AFTER UPDATE OF enforced_ai ON messages
WHEN NEW.enforced_ai IS NOT OLD.enforced_ai
BEGIN
    INSERT INTO value_moves (thread_id, turn) VALUES (NEW.from_thread, NEW.from_turn) ON CONFLICT DO NOTHING;
END;

CREATE INDEX messages_from ON messages (from_thread, from_turn);
