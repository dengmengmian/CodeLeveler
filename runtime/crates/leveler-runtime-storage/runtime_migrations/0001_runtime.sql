-- Independent runtime. Product databases keep their own migration history.
CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    status TEXT NOT NULL,
    outcome TEXT,
    state TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE tasks (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL UNIQUE REFERENCES sessions(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL,
    owner_runtime_id TEXT,
    owner_epoch INTEGER NOT NULL DEFAULT 0,
    owner_boot_id TEXT
);

CREATE TABLE turns (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'user',
    payload TEXT,
    status TEXT NOT NULL DEFAULT 'running',
    finished_at TEXT,
    owner_boot_id TEXT
);

CREATE UNIQUE INDEX idx_turns_session ON turns(session_id, ordinal);

-- Only the standalone store has no domain-specific Running projection.
CREATE TRIGGER runtime_turn_open AFTER INSERT ON turns
BEGIN
    UPDATE sessions SET status='running', state='running', outcome=NULL, updated_at=NEW.created_at
    WHERE id=NEW.session_id;
END;

CREATE TABLE events (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    turn_id TEXT REFERENCES turns(id) ON DELETE SET NULL,
    sequence INTEGER NOT NULL,
    type TEXT NOT NULL,
    payload TEXT NOT NULL,
    created_at TEXT NOT NULL,
    schema_version INTEGER NOT NULL DEFAULT 1
);

CREATE UNIQUE INDEX idx_events_session_sequence_unique ON events(session_id, sequence);

CREATE INDEX idx_events_session_type_sequence ON events(session_id, type, sequence);

CREATE TABLE session_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    payload TEXT NOT NULL,
    created_at TEXT NOT NULL,
    turn_id TEXT REFERENCES turns(id),
    input_id TEXT
);

CREATE INDEX idx_session_messages ON session_messages(session_id, ordinal);

CREATE INDEX idx_session_messages_input
    ON session_messages(session_id, input_id);

CREATE TABLE session_inputs (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    -- Turn the input was admitted against. Nullable: a client may steer a
    -- session whose turn identity this process does not own.
    turn_id TEXT,
    content TEXT NOT NULL,
    -- 'pending' | 'consumed' | 'cancelled'
    state TEXT NOT NULL,
    -- Why the input was cancelled; empty otherwise.
    reason TEXT NOT NULL DEFAULT '',
    -- Transcript ordinal once consumed. Together with session_id this is the
    -- stable identity a client uses to deduplicate the live row against the
    -- persisted transcript.
    ordinal INTEGER,
    created_at TEXT NOT NULL,
    settled_at TEXT,
    origin_turn_id TEXT,
    revision INTEGER NOT NULL DEFAULT 0,
    edit_id TEXT,
    edit_expires_ms INTEGER,
    priority INTEGER NOT NULL DEFAULT 0,
    attachments TEXT NOT NULL DEFAULT '[]'
);

CREATE INDEX idx_session_inputs_pending
    ON session_inputs(session_id, state, created_at);

CREATE INDEX idx_session_inputs_ordinal
    ON session_inputs(session_id, ordinal);

CREATE TABLE model_requests (
    id TEXT PRIMARY KEY,
    session_id TEXT REFERENCES sessions(id) ON DELETE CASCADE,
    turn_id TEXT REFERENCES turns(id) ON DELETE SET NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    finish_reason TEXT,
    error_kind TEXT,
    latency_ms INTEGER,
    retry_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'round',
    provider_request_id TEXT,
    cached_input_tokens INTEGER,
    cost_usd_micros INTEGER,
    agent_id TEXT,
    reasoning_effort TEXT,
    reasoning_tokens INTEGER,
    attempt_ms INTEGER,
    connect_ms INTEGER,
    ttft_ms INTEGER,
    max_event_gap_ms INTEGER,
    projected_input_tokens INTEGER,
    projected_reasoning_tokens INTEGER,
    budget_scope TEXT,
    estimated_tokens INTEGER,
    error_detail TEXT
);

CREATE INDEX idx_model_requests_session ON model_requests(session_id);

CREATE INDEX idx_model_requests_session_kind ON model_requests(session_id, kind);

CREATE INDEX idx_model_requests_session_agent ON model_requests(session_id, agent_id);

CREATE INDEX idx_model_requests_budget_scope ON model_requests(session_id, budget_scope);
