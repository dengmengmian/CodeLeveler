-- An attachment is owned by the session that imported it.
--
-- The media store is content-addressed and shared (dedupe + integrity), but a
-- sha256 is not an authorization token. An import is the durable fact that
-- makes an object part of THIS session's input; a message the session already
-- carries is the other permitted source (derived from the transcript, not a
-- second table). The row is removed with its session; unreferenced objects are
-- swept under the store's normal grace policy.
--
-- `admitted` separates a draft from history. A draft is stale after the media
-- grace window; an admitted picture is part of the session's durable record and
-- stays live even when a destructive `/compact` removes the original message
-- rows. It is the session's complete attachment index for exactly that case.
CREATE TABLE session_media (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    sha256     TEXT NOT NULL,
    created_at TEXT NOT NULL,
    admitted   INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session_id, sha256)
);
