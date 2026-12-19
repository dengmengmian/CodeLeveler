-- The working directory is part of a command requirement's mechanical
-- identity: `cargo test` from `src-tauri` and from the workspace root verify
-- different packages. Requirement declarations may name it; NULL keeps the
-- historical meaning (workspace root), so existing rows need no migration.
ALTER TABLE goal_requirement_events ADD COLUMN cwd TEXT;
