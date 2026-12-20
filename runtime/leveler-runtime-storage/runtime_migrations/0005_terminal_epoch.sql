-- Older terminal rows may lack a fencing epoch. Keep their payloads intact.
CREATE INDEX idx_events_terminal_epoch ON events(
    session_id,
    json_extract(payload, '$._terminal_task_id'),
    json_extract(payload, '$._terminal_owner_epoch'),
    sequence DESC
) WHERE type = 'task_finished' AND json_valid(payload);
