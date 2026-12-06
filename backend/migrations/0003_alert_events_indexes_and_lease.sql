-- 1. Hourly retention cleanup (`DELETE FROM alert_events WHERE ts < ?1`) uses
--    this index instead of scanning every row of alert_events.
CREATE INDEX idx_alert_events_ts ON alert_events(ts);

-- 2. In-flight delivery lease for Pushover sends (`notify::CLAIM_SQL` and
--    `cron::RETRY_SQL`): set to server `now` when a sender claims an event and
--    cleared once the send finishes, preventing concurrent ingest/cron
--    duplicate deliveries even when the device clock is behind server time.
ALTER TABLE alert_events ADD COLUMN claimed_at INTEGER;
