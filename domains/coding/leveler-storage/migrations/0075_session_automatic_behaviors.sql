-- Generic per-session policy for automatic post-turn side effects: idle
-- prompt/recap assists and automatic memory capture/Dream. An absent row means
-- the product defaults (both enabled), so ordinary sessions keep their
-- behavior. The host composition writes the row when it creates a session with
-- narrower execution semantics; Runtime code only consults this typed policy.
CREATE TABLE session_automatic_behaviors (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    automatic_assists INTEGER NOT NULL,
    automatic_memory INTEGER NOT NULL,
    updated_at TEXT NOT NULL
);

-- Sessions already associated with a persistent Bot from R1 keep the
-- idle-zero behavior immediately after upgrading.
INSERT INTO session_automatic_behaviors
    (session_id, automatic_assists, automatic_memory, updated_at)
SELECT session_id, 0, 0, created_at FROM session_identities WHERE kind = 'bot';