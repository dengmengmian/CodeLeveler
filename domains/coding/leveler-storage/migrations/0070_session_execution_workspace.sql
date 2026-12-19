CREATE TABLE session_execution_workspaces (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    path TEXT NOT NULL UNIQUE,
    ready INTEGER NOT NULL DEFAULT 0 CHECK (ready IN (0, 1))
);
