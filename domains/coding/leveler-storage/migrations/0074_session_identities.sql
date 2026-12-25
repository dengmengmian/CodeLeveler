-- Generic product-identity reference attached to a Runtime session.
--
-- One session carries at most one identity reference (R1: a persistent Bot).
-- The referenced identity and its configuration live in their owning domain
-- store; this table only records association so every runtime source can
-- resolve session ownership without reading another database. Deleting the
-- session removes the association; deleting the product identity clears the
-- reference before the identity row is removed.
CREATE TABLE session_identities (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (length(kind) > 0),
    identity_id TEXT NOT NULL CHECK (length(identity_id) > 0),
    created_at TEXT NOT NULL
);
CREATE INDEX session_identities_by_identity
    ON session_identities(kind, identity_id);
