-- 許可と確認（docs/DETAIL.md 10章）。

-- pushをまとめて許した範囲。branch は、refs/heads/main のように、名前の全体。
-- thread_id がNULLなら、どの会話からのpushにも効く
CREATE TABLE push_grants (
    id            TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    repository_id TEXT NOT NULL REFERENCES repositories (id),
    remote        TEXT NOT NULL CHECK (remote <> ''),
    branch        TEXT NOT NULL CHECK (branch <> ''),
    thread_id     TEXT REFERENCES threads (id),
    granted_at    TEXT NOT NULL,
    expires_at    TEXT NOT NULL,
    revoked_at    TEXT,
    CONSTRAINT grant_is_short CHECK (
        ifnull(unixepoch(expires_at) - unixepoch(granted_at) BETWEEN 1 AND 28800, 0))
) STRICT, WITHOUT ROWID;

CREATE TRIGGER push_grants_only_private BEFORE INSERT ON push_grants
WHEN (SELECT audience FROM repositories WHERE id = NEW.repository_id) IS NOT 'private'
BEGIN SELECT RAISE(ABORT, 'ACZ-41: まとめて許せるのは、非公開のリポジトリだけ'); END;

CREATE TRIGGER push_grants_no_replace BEFORE INSERT ON push_grants
WHEN EXISTS (SELECT 1 FROM push_grants WHERE id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'push_grants: 置き換えられない'); END;

-- 延ばすときと、範囲を変えるときは、選び直して新しい行にする
CREATE TRIGGER push_grants_only_revoke BEFORE UPDATE ON push_grants
WHEN (NEW.id, NEW.repository_id, NEW.thread_id, NEW.granted_at, NEW.expires_at)
     IS NOT (OLD.id, OLD.repository_id, OLD.thread_id, OLD.granted_at, OLD.expires_at)
     OR ((NEW.remote, NEW.branch) IS NOT (OLD.remote, OLD.branch) AND NOT EXISTS (SELECT 1 FROM erase_gate))
     OR (OLD.revoked_at IS NOT NULL AND NEW.revoked_at IS NOT OLD.revoked_at)
BEGIN SELECT RAISE(ABORT, 'ACZ-41: 許した範囲と時間は変えられず、取り消しは戻せない'); END;

-- 非公開でなくなるか、禁止か凍結になったら、効いている許しを終わらせる。元へ戻しても、前の許しは戻らない
CREATE TRIGGER push_grants_end_when_tightened AFTER UPDATE ON repositories
WHEN NEW.audience IS NOT 'private' OR NEW.push_policy IS 'deny' OR NEW.frozen_at IS NOT NULL
BEGIN
    UPDATE push_grants SET revoked_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
    WHERE repository_id = NEW.id AND revoked_at IS NULL
    AND expires_at > strftime('%Y-%m-%dT%H:%M:%fZ', 'now');
END;

-- run は実行の許可、tool は道具の分類、external は公開と課金、ask は会話の中だけの確認（acz ask）。
-- subject は尋ねた内容。まとめての許しで送ったpushも、grant_id を付けて残す。許しはブランチごとなので、
-- ブランチごとに一行にする。一度に送ったものは、subject.together に、その全部のIDを持つ
-- deletes_ref は、ブランチかタグの削除を含むpush。削除だけなら、送るコミットはない。まとめての許しは
-- 効かず、必ず1回ずつ確かめる。
-- handed は、決めたことをプロバイダに返せたか。yes なら返した、no なら返せず使われなかった、unknown なら
-- 返せたか分からない。決めてから返すまでの間はNULLで、その間に落ちたら、次に始めるときに unknown にする。
-- 返す相手のプロセスが待っているもの（run、tool、external）だけが持つ
-- findings は、見つけたものの種類（kind）、場所（place）、確かめた印（seen）だけ。値は入れない。pushでNULLなら、
-- まだ調べている。その間は、許可できない
-- send_why は、送らなかったか、送れたか分からないわけ。相手の返した文は、鍵の一部を含み得るので残さない。
--   moved：登録したときの番号から、送り先が動いていた。not_forward：早送りでない。
--   foreign：送り先の番号が、手元にない。gone：送るコミットが、もうない。refused：相手が断った。
--   replaced：送り先が、別の所に替わったか、使えなくなった。
--   unreachable：送り先につながらないか、認証できない。too_long：時間の上限を過ぎた。
--   not_arrived：途中で落ち、送り先を見ると届いていなかった
CREATE TABLE approvals (
    id            TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    thread_id     TEXT NOT NULL,
    turn          INTEGER NOT NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('run', 'tool', 'external', 'push', 'ask')),
    subject       TEXT NOT NULL CHECK (json_type(subject) = 'object'),
    state         TEXT NOT NULL CHECK (state IN ('waiting', 'allowed', 'denied', 'withdrawn')),
    answer        TEXT,
    repository_id TEXT REFERENCES repositories (id),
    remote        TEXT,
    commits       TEXT CHECK (json_type(commits) = 'array' AND json_array_length(commits) >= 1),
    deletes_ref   INTEGER NOT NULL DEFAULT 0 CHECK (deletes_ref IN (0, 1)),
    findings      TEXT CHECK (json_type(findings) = 'array'),
    grant_id      TEXT REFERENCES push_grants (id),
    send_state    TEXT CHECK (send_state IN ('sending', 'sent', 'failed', 'unknown')),
    send_why      TEXT CHECK (send_why IN ('moved', 'not_forward', 'foreign', 'gone', 'refused', 'replaced',
                      'unreachable', 'too_long', 'not_arrived')),
    handed        TEXT CHECK (handed IN ('yes', 'no', 'unknown')),
    created_at    TEXT NOT NULL,
    decided_at    TEXT,
    FOREIGN KEY (thread_id, turn) REFERENCES turns (thread_id, number),
    CONSTRAINT decided_has_time CHECK ((state = 'waiting') = (decided_at IS NULL)),
    CONSTRAINT push_is_whole CHECK (CASE kind
        WHEN 'push' THEN repository_id IS NOT NULL AND remote IS NOT NULL
                         AND (findings IS NOT NULL OR state <> 'allowed')
                         AND (commits IS NOT NULL OR deletes_ref = 1)
        ELSE repository_id IS NULL AND remote IS NULL AND commits IS NULL AND findings IS NULL
             AND grant_id IS NULL AND deletes_ref = 0 END),
    CONSTRAINT deletion_is_asked_each_time CHECK (deletes_ref = 0 OR grant_id IS NULL),
    CONSTRAINT handed_after_an_answer CHECK (handed IS NULL
        OR (state IN ('allowed', 'denied') AND kind IN ('run', 'tool', 'external'))),
    CONSTRAINT only_allowed_push_is_sent CHECK (send_state IS NULL
        OR (kind = 'push' AND state = 'allowed')),
    CONSTRAINT unsent_has_why CHECK (CASE WHEN send_state IS 'failed' THEN send_why IS NOT NULL
        ELSE send_why IS NULL OR send_state IS 'unknown' END)
) STRICT, WITHOUT ROWID;

CREATE TRIGGER approvals_no_replace BEFORE INSERT ON approvals
WHEN EXISTS (SELECT 1 FROM approvals WHERE id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'approvals: 置き換えられない'); END;

-- まとめての許しで送る行は、その許しが効いている範囲の中だけ
CREATE TRIGGER approvals_within_grant BEFORE INSERT ON approvals
WHEN NEW.grant_id IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM push_grants AS g JOIN repositories AS r ON r.id = g.repository_id
    WHERE g.id = NEW.grant_id AND (g.repository_id, g.remote) = (NEW.repository_id, NEW.remote)
    AND (g.thread_id IS NULL OR g.thread_id = NEW.thread_id) AND g.revoked_at IS NULL
    AND g.granted_at <= NEW.decided_at AND NEW.decided_at < g.expires_at
    AND r.audience = 'private' AND r.frozen_at IS NULL
    AND NEW.state = 'allowed' AND NEW.findings = '[]'
    AND json_array_length(NEW.subject, '$.refs') = 1 AND NEW.subject ->> '$.refs[0].name' = g.branch)
BEGIN SELECT RAISE(ABORT, 'ACZ-41: まとめての許しの範囲の外'); END;

CREATE TRIGGER approvals_not_erased BEFORE INSERT ON approvals
WHEN EXISTS (SELECT 1 FROM threads WHERE id = NEW.thread_id AND deleted_at IS NOT NULL)
     AND NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, '消した会話に、中身は足せない'); END;

CREATE TRIGGER approvals_findings_insert BEFORE INSERT ON approvals
WHEN EXISTS (SELECT 1 FROM json_each(NEW.findings) AS found, json_each(found.value) AS field
             WHERE CASE field.key
                 WHEN 'kind' THEN field.type <> 'text'
                 WHEN 'place' THEN field.type <> 'text'
                 WHEN 'seen' THEN field.type NOT IN ('true', 'false')
                 ELSE 1 END)
BEGIN SELECT RAISE(ABORT, 'ACZ-33: 見つけた値は残せない'); END;

CREATE TRIGGER approvals_findings_update BEFORE UPDATE ON approvals
WHEN EXISTS (SELECT 1 FROM json_each(NEW.findings) AS found, json_each(found.value) AS field
             WHERE CASE field.key
                 WHEN 'kind' THEN field.type <> 'text'
                 WHEN 'place' THEN field.type <> 'text'
                 WHEN 'seen' THEN field.type NOT IN ('true', 'false')
                 ELSE 1 END)
BEGIN SELECT RAISE(ABORT, 'ACZ-33: 見つけた値は残せない'); END;

CREATE TRIGGER approvals_keep BEFORE UPDATE ON approvals
WHEN (NEW.id, NEW.thread_id, NEW.turn, NEW.kind, NEW.repository_id, NEW.commits, NEW.grant_id,
      NEW.deletes_ref, NEW.created_at)
     IS NOT (OLD.id, OLD.thread_id, OLD.turn, OLD.kind, OLD.repository_id, OLD.commits, OLD.grant_id,
      OLD.deletes_ref, OLD.created_at)
     OR ((NEW.subject, NEW.remote) IS NOT (OLD.subject, OLD.remote)
         AND NOT EXISTS (SELECT 1 FROM erase_gate))
BEGIN SELECT RAISE(ABORT, 'ACZ-31: 尋ねた内容と、送るコミットは変えられない'); END;

-- 決めるのも、送り始めるのも一度だけ。送れたか分からなければ、送り先を見て決める
CREATE TRIGGER approvals_once BEFORE UPDATE ON approvals
WHEN (OLD.state <> 'waiting' AND (NEW.state, NEW.decided_at) IS NOT (OLD.state, OLD.decided_at))
     OR (OLD.handed IS NOT NULL AND NEW.handed IS NOT OLD.handed)
     -- 調べ終えたことと、確かめた印は、決める前にだけ変えられる
     OR (OLD.findings IS NOT NULL AND NEW.findings IS NULL)
     OR (OLD.state <> 'waiting' AND NEW.findings IS NOT OLD.findings
         AND NOT EXISTS (SELECT 1 FROM erase_gate))
     OR (NEW.send_state IS NOT OLD.send_state AND NOT CASE
            WHEN OLD.send_state IS NULL THEN NEW.send_state = 'sending'
            WHEN OLD.send_state = 'sending' THEN ifnull(NEW.send_state IN ('sent', 'failed', 'unknown'), 0)
            WHEN OLD.send_state = 'unknown' THEN ifnull(NEW.send_state IN ('sent', 'failed'), 0)
            ELSE 0 END)
BEGIN SELECT RAISE(ABORT, 'ACZ-31: 決めたことは変えられず、送るのは一度だけ'); END;

CREATE TRIGGER approvals_no_delete BEFORE DELETE ON approvals
WHEN NOT EXISTS (SELECT 1 FROM erase_gate)
BEGIN SELECT RAISE(ABORT, 'ACZ-31: 許可の記録は消せない'); END;

-- 値の見直しで、問いの答えの届いた先を探す
CREATE INDEX approvals_asked ON approvals (thread_id, turn) WHERE kind = 'ask';
-- 答えを待つ許可を、判断のたびに探す
CREATE INDEX approvals_waiting ON approvals (thread_id, turn) WHERE state = 'waiting';

-- 検査で探す語。personal は利用者の名前など、video はほかの人の動画に由来するもの
CREATE TABLE scan_words (
    id       TEXT NOT NULL PRIMARY KEY CHECK (length(id) = 26),
    kind     TEXT NOT NULL CHECK (kind IN ('personal', 'video')),
    word     TEXT NOT NULL UNIQUE CHECK (trim(word) <> ''),
    added_at TEXT NOT NULL
) STRICT, WITHOUT ROWID;

-- MCPの道具の分類。external は「外へ書く・課金がある」で、毎回確認する
CREATE TABLE tool_classes (
    tool       TEXT NOT NULL PRIMARY KEY CHECK (tool <> ''),
    class      TEXT NOT NULL CHECK (class IN ('read', 'external')),
    decided_at TEXT NOT NULL
) STRICT, WITHOUT ROWID;

-- エージェントに読ませない場所と、送ってよいかの値
CREATE TABLE path_rules (
    path_key TEXT NOT NULL PRIMARY KEY,
    path     TEXT NOT NULL CHECK (path <> ''),
    ai       TEXT NOT NULL CHECK ((json_valid(ai)
                      AND ifnull(json_extract(ai, '$.all') IN ('allow', 'deny'), 0)
                      AND ifnull(json_type(ai, '$.except'), 'object') = 'object')),
    added_at TEXT NOT NULL
) STRICT, WITHOUT ROWID;
