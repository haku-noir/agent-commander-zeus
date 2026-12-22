//! SQLite のスキーマ。版は `PRAGMA user_version` で管理する。

pub(crate) const MIGRATIONS: &[&str] = &[V1];

const V1: &str = r#"
CREATE TABLE projects (
    project_id      TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    root_path       TEXT NOT NULL,
    -- 表記の違いをそろえた場所。同じ場所のワークスペースは 1 つだけにする。
    root_key        TEXT NOT NULL UNIQUE,
    config_json     TEXT NOT NULL DEFAULT '{}',
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL,
    archived_at     INTEGER
);

CREATE TABLE threads (
    thread_id               TEXT PRIMARY KEY,
    project_id              TEXT NOT NULL REFERENCES projects(project_id),
    parent_thread_id        TEXT REFERENCES threads(thread_id),
    role                    TEXT NOT NULL
        CHECK (role IN ('coordinator', 'worker', 'reviewer', 'free')),
    title                   TEXT NOT NULL,
    cwd                     TEXT NOT NULL,
    status                  TEXT NOT NULL
        CHECK (status IN ('active', 'idle', 'archived')),
    created_at              INTEGER NOT NULL,
    updated_at              INTEGER NOT NULL,
    deleted_at              INTEGER,
    rate_limit_action       TEXT
        CHECK (rate_limit_action IS NULL
               OR rate_limit_action IN ('manual', 'auto_resume', 'auto_fallback')),
    auto_resume_weekly_limit_percent INTEGER NOT NULL DEFAULT 85
        CHECK (typeof(auto_resume_weekly_limit_percent) = 'integer'
               AND auto_resume_weekly_limit_percent BETWEEN 0 AND 100),
    resume_attempts         INTEGER NOT NULL DEFAULT 0 CHECK (resume_attempts BETWEEN 0 AND 3),
    resume_generation       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_threads_project ON threads(project_id);
CREATE INDEX idx_threads_parent ON threads(parent_thread_id);

CREATE TABLE agent_runs (
    run_id               TEXT PRIMARY KEY,
    thread_id            TEXT NOT NULL REFERENCES threads(thread_id),
    provider_kind        TEXT NOT NULL
        CHECK (provider_kind IN ('acp', 'claude-native', 'codex-native')),
    provider_id          TEXT NOT NULL,
    model                TEXT NOT NULL,
    native_session_id    TEXT,
    handoff_from_run_id  TEXT REFERENCES agent_runs(run_id),
    status               TEXT NOT NULL
        CHECK (status IN ('running', 'idle', 'rate_limited', 'stopped', 'failed')),
    started_at           INTEGER NOT NULL,
    ended_at             INTEGER
);
CREATE INDEX idx_agent_runs_thread ON agent_runs(thread_id);

CREATE TABLE thread_events (
    seq           INTEGER PRIMARY KEY AUTOINCREMENT,
    thread_id     TEXT NOT NULL REFERENCES threads(thread_id),
    run_id        TEXT REFERENCES agent_runs(run_id),
    kind          TEXT NOT NULL,
    payload_json  TEXT NOT NULL,
    created_at    INTEGER NOT NULL
);
CREATE INDEX idx_thread_events_thread ON thread_events(thread_id, seq);
-- 追記専用。書き換えと削除は DB が拒否する。
CREATE TRIGGER thread_events_no_update BEFORE UPDATE ON thread_events
BEGIN
    SELECT RAISE(ABORT, 'thread_events is append-only');
END;
CREATE TRIGGER thread_events_no_delete BEFORE DELETE ON thread_events
BEGIN
    SELECT RAISE(ABORT, 'thread_events is append-only');
END;

CREATE TABLE usage_records (
    id                   INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id               TEXT NOT NULL REFERENCES agent_runs(run_id),
    model                TEXT NOT NULL,
    input_tokens         INTEGER CHECK (input_tokens IS NULL OR input_tokens >= 0),
    output_tokens        INTEGER CHECK (output_tokens IS NULL OR output_tokens >= 0),
    cache_read_tokens    INTEGER CHECK (cache_read_tokens IS NULL OR cache_read_tokens >= 0),
    cache_write_tokens   INTEGER CHECK (cache_write_tokens IS NULL OR cache_write_tokens >= 0),
    cost_usd             REAL CHECK (cost_usd IS NULL OR cost_usd >= 0),
    status               TEXT NOT NULL
        CHECK (status IN ('reported', 'not_reported', 'invalid')),
    recorded_at          INTEGER NOT NULL,
    -- 報告なしの記録に数値を入れない（不明を 0 で埋めさせない）。
    CHECK (status <> 'not_reported' OR (
        input_tokens IS NULL AND output_tokens IS NULL AND cache_read_tokens IS NULL
        AND cache_write_tokens IS NULL AND cost_usd IS NULL
    ))
);
CREATE INDEX idx_usage_records_run ON usage_records(run_id);

CREATE TABLE approval_items (
    item_id            TEXT PRIMARY KEY,
    thread_id          TEXT NOT NULL REFERENCES threads(thread_id),
    run_id             TEXT REFERENCES agent_runs(run_id),
    kind               TEXT NOT NULL CHECK (kind IN ('tool_permission', 'question')),
    version            INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    state              TEXT NOT NULL CHECK (state IN ('open', 'answered', 'cancelled')),
    payload_json       TEXT NOT NULL,
    resolution_json    TEXT,
    resolved_by        TEXT,
    created_at         INTEGER NOT NULL,
    resolved_at        INTEGER,
    CHECK ((state = 'open') = (resolved_at IS NULL)),
    CHECK (state <> 'answered' OR (resolution_json IS NOT NULL AND resolved_by IS NOT NULL))
);
CREATE INDEX idx_approval_items_state ON approval_items(state, created_at);
CREATE INDEX idx_approval_items_thread ON approval_items(thread_id);

-- 消したスレッドは、保管した状態のまま戻さない。
CREATE TRIGGER deleted_thread_insert BEFORE INSERT ON threads
WHEN NEW.deleted_at IS NOT NULL AND NEW.status <> 'archived'
BEGIN SELECT RAISE(ABORT, 'deleted thread must be archived'); END;
CREATE TRIGGER deleted_thread_update BEFORE UPDATE ON threads
WHEN (NEW.deleted_at IS NOT NULL AND NEW.status <> 'archived')
  OR (OLD.deleted_at IS NOT NULL AND NEW.deleted_at IS NULL)
BEGIN SELECT RAISE(ABORT, 'deleted thread cannot be restored'); END;

-- 添付の ID から、その記録を引くための索引。
CREATE INDEX idx_thread_events_attachment
    ON thread_events(json_extract(payload_json, '$.id'))
    WHERE kind = 'attachment_uploaded';

-- project_id が NULL の 1 行が全体用。解除後も版を残し、古い画面からの上書きを防ぐ。
CREATE TABLE saved_instructions (
    project_id TEXT REFERENCES projects(project_id) CHECK (project_id <> ''),
    body TEXT NOT NULL CHECK (length(CAST(body AS BLOB)) <= 4096 AND instr(body, char(0)) = 0),
    revision INTEGER NOT NULL CHECK (revision > 0)
);
CREATE UNIQUE INDEX idx_saved_instruction_scope ON saved_instructions(ifnull(project_id, ''));

-- 分岐にのみ使う完了点。再開用の agent_runs.native_session_id とは分ける。
CREATE TABLE history_points (
    seq INTEGER PRIMARY KEY REFERENCES thread_events(seq),
    run_id TEXT NOT NULL REFERENCES agent_runs(run_id),
    native_id TEXT NOT NULL CHECK(length(native_id)>0),
    turn_id TEXT NOT NULL CHECK(length(turn_id)>0)
);
CREATE TRIGGER history_point_scope BEFORE INSERT ON history_points
WHEN NOT EXISTS (
    SELECT 1 FROM thread_events e JOIN agent_runs r ON r.thread_id=e.thread_id
    WHERE e.seq=NEW.seq AND e.kind='assistant_message'
      AND r.run_id=NEW.run_id AND r.native_session_id=NEW.native_id
)
BEGIN
    SELECT RAISE(ABORT,'invalid history point');
END;

CREATE TABLE notifications (
 notification_id TEXT PRIMARY KEY,
 thread_id TEXT NOT NULL REFERENCES threads(thread_id),
 level TEXT NOT NULL CHECK (level IN ('info', 'warn', 'action')),
 title TEXT NOT NULL CHECK (length(trim(title)) > 0),
 body TEXT NOT NULL CHECK (length(trim(body)) > 0),
 created_at INTEGER NOT NULL,
 read_at INTEGER
);
CREATE INDEX idx_notifications_created ON notifications(created_at DESC, notification_id DESC);
CREATE INDEX idx_notifications_unread ON notifications(created_at DESC, notification_id DESC) WHERE read_at IS NULL;

CREATE TABLE thread_templates (
 template_id TEXT PRIMARY KEY NOT NULL,
 name TEXT NOT NULL CHECK(length(trim(name))>0 AND length(CAST(name AS BLOB))<=120),
 description TEXT NOT NULL CHECK(length(CAST(description AS BLOB))<=500),
 role TEXT NOT NULL CHECK(role IN ('coordinator','free')),
 profile TEXT CHECK(length(trim(profile))>0),
 default_title TEXT NOT NULL CHECK(length(trim(default_title))>0 AND length(CAST(default_title AS BLOB))<=200),
 instruction TEXT NOT NULL CHECK(length(CAST(instruction AS BLOB))<=4096 AND instr(instruction,char(0))=0),
 created_at INTEGER NOT NULL
);
CREATE TABLE template_sets (
 set_id TEXT PRIMARY KEY NOT NULL,
 name TEXT NOT NULL CHECK(length(trim(name))>0 AND length(CAST(name AS BLOB))<=120),
 description TEXT NOT NULL CHECK(length(CAST(description AS BLOB))<=500),
 members_json TEXT NOT NULL CHECK(json_valid(members_json) AND json_array_length(members_json) BETWEEN 1 AND 8),
 created_at INTEGER NOT NULL
);
CREATE VIEW invalid_template_sets AS
 SELECT s.set_id FROM template_sets s, json_each(s.members_json) m
 LEFT JOIN thread_templates t ON t.template_id=m.value->>'template_id'
 GROUP BY s.set_id
 HAVING count(*)<>count(DISTINCT m.value->>'slot') OR count(*)<>count(t.template_id)
 OR max(json_type(m.value,'$.slot')<>'text' OR trim(m.value->>'slot')=''
        OR json_type(m.value,'$.template_id')<>'text'
        OR json_type(m.value,'$.title') NOT IN ('text','null'));
CREATE TRIGGER validate_set_INSERT AFTER INSERT ON template_sets
 WHEN EXISTS(SELECT 1 FROM invalid_template_sets WHERE set_id=NEW.set_id)
 BEGIN SELECT RAISE(ABORT,'invalid_members'); END;
CREATE TABLE thread_template_links (
 thread_id TEXT PRIMARY KEY NOT NULL REFERENCES threads(thread_id),
 template_id TEXT REFERENCES thread_templates(template_id),
 peers_json TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(peers_json) AND json_type(peers_json)='object'),
 attached_at INTEGER NOT NULL
);
CREATE INDEX links_by_template ON thread_template_links(template_id);
INSERT INTO thread_templates VALUES
 ('tpl-director','ディレクター','','coordinator','director','ディレクター',
 '利用者との相談、要件整理、設計の合意に専念する。自分で実装せず、acz message で {{peer:lead}} に依頼する。',unixepoch()*1000),
 ('tpl-lead','リード','','coordinator','coordinator','リード',
 '作業の実行を統括し、acz spawn --profile implementer でワーカーに委任する。差分をレビューし、統合検証と採用を行う。許可は acz ask で求め、acz notify で報告する。{{peer:director}} への相談は設計の差し戻しなどに限る。',unixepoch()*1000);
INSERT INTO template_sets VALUES ('set-director-lead','ディレクター＋リード','',
 '[{"slot":"director","template_id":"tpl-director","title":null},{"slot":"lead","template_id":"tpl-lead","title":null}]',
 unixepoch()*1000);

CREATE TABLE rate_limit_resumes (
 thread_id TEXT PRIMARY KEY NOT NULL REFERENCES threads(thread_id) ON DELETE CASCADE,
 provider TEXT NOT NULL CHECK(provider <> ''),
 resume_at_ms INTEGER NOT NULL,
 attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
 weekly_required INTEGER NOT NULL DEFAULT 0 CHECK(weekly_required IN (0,1)),
 -- 利用枠を読みに行けないプロバイダでは、知らせで届いた値を、予約の根拠として残す。
 weekly_used_percent REAL
  CHECK(weekly_used_percent IS NULL OR weekly_used_percent BETWEEN 0 AND 100),
 snapshot_observed_at_ms INTEGER,
 created_at INTEGER NOT NULL,
 updated_at INTEGER NOT NULL,
 CHECK((weekly_used_percent IS NULL) = (snapshot_observed_at_ms IS NULL))
);
CREATE INDEX resumes_due ON rate_limit_resumes(resume_at_ms);

-- 利用枠の取得中に届いた操作も、発言などの確定と同時に古い予約を無効にする。
CREATE TRIGGER invalidate_resume AFTER INSERT ON thread_events
WHEN NEW.kind IN ('provider_selected','conversation_rewound','thread_stopped')
 OR (NEW.kind='user_message' AND json_extract(NEW.payload_json,'$.auto_resume') IS NOT 1)
BEGIN
 DELETE FROM rate_limit_resumes WHERE thread_id=NEW.thread_id;
 UPDATE threads SET resume_generation=resume_generation+1,
   resume_attempts=CASE
     WHEN NEW.kind='user_message' AND (
       json_type(NEW.payload_json,'$.speaker') IS NULL
       OR json_extract(NEW.payload_json,'$.speaker')='user'
     ) THEN 0 ELSE resume_attempts END
 WHERE thread_id=NEW.thread_id;
END;
"#;
