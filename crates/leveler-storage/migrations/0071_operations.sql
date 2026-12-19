CREATE TABLE operations (
    id TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    turn_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
    command_id TEXT NOT NULL,
    call_id TEXT NOT NULL,
    actor TEXT NOT NULL,
    run_id TEXT NOT NULL,
    action TEXT NOT NULL,
    admission TEXT NOT NULL,
    resource_hash TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    generation INTEGER NOT NULL CHECK (generation >= 0),
    attempt INTEGER NOT NULL CHECK (attempt >= 0),
    owner_runtime_id TEXT NOT NULL,
    owner_boot_id TEXT NOT NULL,
    owner_epoch INTEGER NOT NULL CHECK (owner_epoch > 0),
    state TEXT NOT NULL,
    outcome TEXT,
    evidence TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    dispatched_at TEXT,
    UNIQUE (session_id, command_id),
    CHECK (
        (state = 'prepared' AND dispatched_at IS NULL AND outcome IS NULL AND evidence IS NULL)
        OR (state IN ('dispatching', 'unresolved') AND dispatched_at IS NOT NULL
            AND outcome IS NULL AND evidence IS NULL)
        OR (state = 'settled' AND outcome IS NOT NULL AND evidence IS NOT NULL
            AND ((dispatched_at IS NOT NULL AND outcome IN ('applied', 'executed', 'no_effect'))
              OR (dispatched_at IS NULL AND outcome IN ('denied', 'cancelled_before_dispatch'))))
    )
);

CREATE INDEX idx_operations_recovery ON operations (session_id, task_id, state, owner_epoch);
