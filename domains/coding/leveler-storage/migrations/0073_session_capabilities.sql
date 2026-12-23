-- Session-level capability activations for sessions whose activation is not
-- owned by a bound goal record (for example an ordinary Chat session).
-- Goal-bound activations stay in goal_capabilities under their goal. Rows are
-- append-only while the session lives and cascade when the session is deleted;
-- an old binary ignores this table and restores no session activation.
CREATE TABLE session_capabilities (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    capability_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (session_id, capability_id)
);
