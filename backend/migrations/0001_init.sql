-- Stage 1 schema. Meaning of every column: docs/backend-design.html.
-- All times are Unix seconds, UTC. Everything older than 30 days is deleted
-- by the schedule: samples and alert_events.

CREATE TABLE devices (
  id          INTEGER PRIMARY KEY,
  device_key  TEXT    NOT NULL UNIQUE,   -- device_id from the packet
  location    TEXT,
  firmware    TEXT,                      -- service.version from the packet
  first_seen  INTEGER NOT NULL,          -- server clock
  last_seen   INTEGER NOT NULL,          -- server clock: last accepted packet
  last_ts     INTEGER NOT NULL           -- time of the newest sample
);

CREATE TABLE samples (
  device_id   INTEGER NOT NULL REFERENCES devices(id),
  ts          INTEGER NOT NULL,          -- sample time
  temperature_celsius    REAL,           -- °C
  humidity_percent       REAL,           -- %
  pm1_0_mass             REAL,           -- µg/m³
  pm2_5_mass             REAL,
  pm4_0_mass             REAL,
  pm10_mass              REAL,
  pm0_5_count            REAL,           -- particles per cm³
  pm1_0_count            REAL,
  pm2_5_count            REAL,
  pm4_0_count            REAL,
  pm10_count             REAL,
  typical_particle_size  REAL,           -- µm
  sps30_fan_cleaning_age REAL,           -- hours
  sps30_device_status    REAL,           -- 0 = OK; sum of flags 1, 2, 4
  case_fan_speed         REAL,           -- rpm
  wifi_rssi              REAL,           -- dBm
  heap_free              REAL,           -- bytes
  extra       TEXT,                      -- JSON object with metrics the schema does not know
  PRIMARY KEY (device_id, ts)
) WITHOUT ROWID;

CREATE TABLE alert_rules (
  id          INTEGER PRIMARY KEY,
  device_id   INTEGER REFERENCES devices(id),          -- NULL = every device
  kind        TEXT    NOT NULL CHECK (kind IN ('threshold', 'offline', 'missing')),
  metric      TEXT,                                    -- for threshold and missing
  op          TEXT    CHECK (op IN ('gt', 'lt')),      -- bad when above or below fire_at
  fire_at     REAL,                                    -- threshold that fires the rule
  clear_at    REAL,                                    -- threshold that clears it
  hold_s      INTEGER NOT NULL,                        -- seconds the condition must hold
  title       TEXT    NOT NULL,
  priority    TEXT    NOT NULL DEFAULT 'normal'        -- loudness of the notification
              CHECK (priority IN ('quiet', 'normal', 'high')),
  enabled     INTEGER NOT NULL DEFAULT 1,
  updated_at  INTEGER NOT NULL
);

CREATE TABLE alert_state (
  rule_id     INTEGER NOT NULL REFERENCES alert_rules(id),
  device_id   INTEGER NOT NULL REFERENCES devices(id),
  state       TEXT    NOT NULL CHECK (state IN ('ok', 'pending', 'firing', 'clearing')),
  since       INTEGER NOT NULL,          -- when the current state began
  value       REAL,                      -- value at the transition into this state
  fired_at    INTEGER,                   -- when the alert fired; set while firing or clearing
  PRIMARY KEY (rule_id, device_id)
) WITHOUT ROWID;

CREATE TABLE alert_events (
  id           INTEGER PRIMARY KEY,
  rule_id      INTEGER NOT NULL,
  device_id    INTEGER NOT NULL,
  ts           INTEGER NOT NULL,
  kind         TEXT    NOT NULL CHECK (kind IN ('fired', 'resolved')),
  value        REAL,
  title        TEXT    NOT NULL,         -- notification title at the time of the event
  message      TEXT    NOT NULL,         -- notification text at the time of the event
  priority     TEXT    NOT NULL          -- loudness at the time of the event
               CHECK (priority IN ('quiet', 'normal', 'high')),
  sent_at      INTEGER,                  -- when Pushover accepted the message; NULL = not yet
  attempts     INTEGER NOT NULL DEFAULT 0,
  send_error   TEXT                      -- why Pushover refused it; set = no more retries
);
