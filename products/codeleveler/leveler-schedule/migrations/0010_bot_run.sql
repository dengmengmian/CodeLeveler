-- R3 Bot automation handoff: the schedule run keeps the Bot automation run
-- identity it handed off to, so reconciliation observes the Bot run's terminal
-- fact instead of guessing from a session it never created.
ALTER TABLE schedule_runs ADD COLUMN bot_run_id TEXT;
