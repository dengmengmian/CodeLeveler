ALTER TABLE operations ADD COLUMN transcript_ordinal INTEGER
    CHECK (transcript_ordinal IS NULL OR transcript_ordinal >= 0);

CREATE INDEX idx_operations_unprojected ON operations (session_id)
    WHERE state = 'settled' AND outcome IN ('applied', 'executed') AND transcript_ordinal IS NULL;
