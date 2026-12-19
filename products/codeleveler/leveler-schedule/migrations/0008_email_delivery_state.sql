-- Mail sends record the provider's observed state separately from the run
-- status. A Sent-mailbox record is evidence of a Sent record, never proof of
-- delivery; both stay nullable so an unobserved fact is not invented.

ALTER TABLE schedule_runs ADD COLUMN native_sent_state TEXT;
ALTER TABLE schedule_runs ADD COLUMN native_delivery_state TEXT;
