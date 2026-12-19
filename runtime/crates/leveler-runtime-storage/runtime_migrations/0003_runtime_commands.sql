CREATE TABLE runtime_commands (
    id TEXT PRIMARY KEY NOT NULL,
    fingerprint TEXT NOT NULL,
    owner_boot_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'settled', 'unknown')),
    response TEXT,
    CHECK ((state = 'settled') = (response IS NOT NULL))
);
