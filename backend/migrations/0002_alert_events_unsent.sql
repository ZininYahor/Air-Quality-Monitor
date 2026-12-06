-- Retry queue of the schedule (crates/worker/src/jobs/cron.rs, retry_candidates):
-- only events Pushover has neither accepted nor refused are in this index, so
-- the 5-minute run reads just the pending rows of its time window instead of
-- scanning the newest alert_events. Settled events (the vast majority) leave
-- the index when sent_at or send_error is set; a quiet packet never touches it.
CREATE INDEX idx_alert_events_unsent ON alert_events(ts)
  WHERE sent_at IS NULL AND send_error IS NULL;
