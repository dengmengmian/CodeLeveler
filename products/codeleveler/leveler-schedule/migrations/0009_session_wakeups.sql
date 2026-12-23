-- Session-scoped scheduled wakeups.
--
-- A session wakeup asks the owning runtime to start a new turn in one
-- existing session at a fixed interval. It is deliberately separate from
-- `schedule_definitions`: those are user-global unattended automations with
-- persisted grants, while a session wakeup inherits the session's live
-- permissions and never executes outside the runtime that holds the session.
-- The runtime remains the only authority for enqueueing and running turns; this
-- table only stores the durable schedule declaration and its pending state.

CREATE TABLE session_wakeups (
    id                TEXT PRIMARY KEY NOT NULL,
    session_id        TEXT NOT NULL,
    name              TEXT NOT NULL,
    prompt            TEXT NOT NULL,
    interval_secs     INTEGER NOT NULL,
    anchor_at         TEXT NOT NULL,
    next_run_at       TEXT NOT NULL,
    expires_at        TEXT,
    enabled           INTEGER NOT NULL DEFAULT 1,
    pending_since     TEXT,
    pending_merged    INTEGER NOT NULL DEFAULT 0,
    last_triggered_at TEXT,
    last_error        TEXT,
    trigger_count     INTEGER NOT NULL DEFAULT 0,
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);

CREATE INDEX session_wakeups_session
    ON session_wakeups (session_id, created_at);

CREATE INDEX session_wakeups_due
    ON session_wakeups (enabled, next_run_at);
