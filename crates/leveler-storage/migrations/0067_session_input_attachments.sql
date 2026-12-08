-- Images belong to the accepted input, not only to the client draft.
--
-- A steer can carry pictures from admission through the round that consumes
-- it, and a carried-forward (promoted) row must keep them across Esc or a
-- restart. The value is the client's attachment-ref JSON, opaque to storage
-- exactly like a transcript payload; the media bytes live in the media store.
ALTER TABLE session_inputs ADD COLUMN attachments TEXT NOT NULL DEFAULT '[]';
