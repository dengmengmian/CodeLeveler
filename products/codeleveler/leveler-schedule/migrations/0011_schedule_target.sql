-- Explicit projectless schedule targets.
--
-- A schedule target is either one project directory or the no-project
-- runtime. `target_kind` makes projectless a positive durable fact rather
-- than an empty path or an omitted field. Existing project targets are
-- preserved byte-for-byte from the previous `workspace` column, which is
-- removed so there is only one authoritative target representation.

ALTER TABLE schedule_definitions ADD COLUMN target_workspace TEXT;
ALTER TABLE schedule_definitions ADD COLUMN target_kind TEXT NOT NULL DEFAULT 'project';
UPDATE schedule_definitions SET target_workspace = workspace;
ALTER TABLE schedule_definitions DROP COLUMN workspace;
