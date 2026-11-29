-- System reminders are a typed action. The title and body are the
-- notification itself; they are never stored as a shell command. The plan is
-- the last OS registration for the next occurrence and is operational state,
-- not part of the unattended-authorization identity.

ALTER TABLE schedule_definitions ADD COLUMN notify_title TEXT;
ALTER TABLE schedule_definitions ADD COLUMN notify_body TEXT;
ALTER TABLE schedule_definitions ADD COLUMN notify_plan TEXT;
